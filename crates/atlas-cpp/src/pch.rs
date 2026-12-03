//! Reuse common system headers across units with the same command.
use crate::parse::{Unit, clang_args, driver, is_c};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{borrow::Cow, fs, process::Command, sync::Arc};

pub(crate) struct GroupPch<'a> {
    pub(crate) units: Cow<'a, [Unit]>,
    dir: Option<PathBuf>,
    deps: BTreeMap<usize, Arc<[PathBuf]>>,
}

impl Drop for GroupPch<'_> {
    fn drop(&mut self) {
        if let Some(dir) = &self.dir {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

impl GroupPch<'_> {
    pub(crate) fn includes(&self, i: usize, paths: &mut Vec<PathBuf>) {
        if let Some(deps) = self.deps.get(&i) {
            paths.retain(|p| !p.starts_with(self.dir.as_ref().unwrap()));
            paths.extend_from_slice(deps);
            // Stable sort keeps libclang's spelling when module-file-info normalizes separators.
            paths.sort();
            paths.dedup();
        }
    }
    fn directory(&mut self) -> Option<&Path> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        if self.dir.is_none() {
            let seq = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("atlas-cpp-pch-{}-{seq}", std::process::id()));
            fs::create_dir(&dir).ok()?;
            self.dir = Some(dir);
        }
        self.dir.as_deref()
    }
}

// Cache direct directives, not their closure: a header cycle can be entered from either end.
fn directives(path: &Path, unit: bool) -> Option<Vec<String>> {
    let source = fs::read_to_string(path).ok()?;
    let mut lines = Vec::new();
    let mut rest = source.as_str();
    while !rest.trim_start().is_empty() {
        rest = rest.trim_start();
        if let Some(comment) = rest.strip_prefix("/*") {
            rest = comment.split_once("*/")?.1;
            continue;
        }
        let (line, next) = rest.split_once('\n').unwrap_or((rest, ""));
        rest = next;
        if let Some(directive) = line.strip_prefix('#') {
            lines.push(directive.split("//").next()?.trim());
        }
    }
    // The conventional outer #ifndef / #define pair only prevents repeat inclusion.
    if !unit
        && let [first, second, .., "endif"] = lines.as_slice()
        && let Some(guard) = first.strip_prefix("ifndef ")
        && second.strip_prefix("define ") == Some(guard)
    {
        lines = lines[2..lines.len() - 1].to_vec();
    }
    let mut includes = Vec::new();
    let mut depth = 0usize;
    let mut before_include = true;
    for directive in lines {
        let name = directive.split(|c: char| !c.is_ascii_alphabetic()).next()?;
        let arg = directive[name.len()..].trim_start();
        match name {
            "define" | "undef" if unit && before_include => return None,
            "if" | "ifdef" | "ifndef" => depth += 1,
            "endif" => depth = depth.saturating_sub(1),
            "include" => {
                before_include = false;
                let end = if arg.starts_with('<') { '>' } else { '"' };
                if depth == 0
                    && arg.starts_with(['<', '"'])
                    && let Some(i) = arg[1..].find(end)
                {
                    includes.push(arg[..=i].to_owned());
                }
            }
            _ => {}
        }
    }
    Some(includes)
}

fn search_dirs(args: &[String], cwd: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for flag in ["-iquote", "-I", "-isystem"] {
        for (i, arg) in args.iter().enumerate() {
            if arg == flag {
                dirs.extend(args.get(i + 1).map(|p| cwd.join(p)));
            } else if let Some(p) = arg.strip_prefix(flag) {
                dirs.push(cwd.join(p));
            }
        }
    }
    dirs
}

fn candidates(
    file: &Path,
    dirs: &[PathBuf],
    cache: &mut BTreeMap<PathBuf, Vec<String>>,
) -> Option<BTreeSet<String>> {
    let mut queue = vec![(file.to_owned(), directives(file, true)?)];
    let mut visited = BTreeSet::from([file.to_owned()]);
    let mut headers = BTreeSet::new();
    while let Some((path, includes)) = queue.pop() {
        for inc in includes {
            let name = &inc[1..];
            if inc.starts_with('<') {
                if !matches!(name, "cassert" | "assert.h") {
                    headers.insert(name.to_owned());
                }
            } else if let Some(header) = std::iter::once(path.parent()?)
                .chain(dirs.iter().map(PathBuf::as_path))
                .map(|d| d.join(name))
                .find(|p| p.is_file())
            {
                let header = crate::paths::canonical(&header);
                if visited.insert(header.clone()) {
                    let includes = cache
                        .entry(header.clone())
                        .or_insert_with(|| directives(&header, false).unwrap_or_default());
                    queue.push((header, includes.clone()));
                }
            }
        }
    }
    Some(headers)
}

pub(crate) fn prepare(units: &[Unit]) -> GroupPch<'_> {
    let mut result = GroupPch {
        units: Cow::Borrowed(units),
        dir: None,
        deps: BTreeMap::new(),
    };
    let Some(cxx) = driver("clang++") else {
        return result;
    };
    let mut groups: BTreeMap<_, Vec<usize>> = BTreeMap::new();
    for (i, u) in units.iter().enumerate() {
        let args = clang_args(u);
        let incompatible = |a: &String| {
            ["-x", "-include", "-imacros"]
                .iter()
                .any(|flag| a.starts_with(flag))
                || (a.starts_with("-O") && a != "-O0")
        };
        if !is_c(&u.file, &args) && !args.iter().any(incompatible) {
            groups.entry((&u.dir, args)).or_default().push(i);
        }
    }
    let groups: Vec<_> = groups
        .into_iter()
        .filter(|(_, indices)| indices.len() >= 2)
        .collect();
    if groups.is_empty() {
        return result;
    }
    let Some(dir) = result.directory().map(Path::to_path_buf) else {
        return result;
    };
    // the groups build at once, a run of them per core; their PCHs apply in the groups' order
    let per = groups
        .len()
        .div_ceil(std::thread::available_parallelism().map_or(1, |n| n.get()));
    let built: Vec<Built> = std::thread::scope(|s| {
        let runs: Vec<_> = groups
            .chunks(per)
            .map(|run| {
                s.spawn(|| {
                    run.iter()
                        .flat_map(|((cwd, args), indices)| {
                            prepare_group(units, &dir, cwd, args, indices, &cxx)
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        runs.into_iter()
            .flat_map(|run| run.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
            .collect()
    });
    for (matches, resource, pch, deps) in built {
        for i in matches {
            let args = &mut result.units.to_mut()[i].args;
            args.extend(resource.iter().map(|p| format!("-resource-dir={p}")));
            args.extend(["-include-pch".into(), pch.to_string_lossy().into_owned()]);
            result.deps.insert(i, deps.clone());
        }
    }
    result
}

/// A group's PCH: the units it serves, its `-resource-dir`, its path and its system inputs.
type Built = (Vec<usize>, Option<String>, PathBuf, Arc<[PathBuf]>);

fn prepare_group(
    units: &[Unit],
    dir: &Path,
    cwd: &Path,
    args: &[String],
    indices: &[usize],
    cxx: &Path,
) -> Vec<Built> {
    let mut built = Vec::new();
    let dirs = search_dirs(args, cwd);
    let mut cache = BTreeMap::new();
    let mut eligible: Vec<_> = indices
        .iter()
        .filter_map(|&i| Some((i, candidates(&units[i].file, &dirs, &mut cache)?)))
        .collect();
    for pass in 0..2 {
        let mut counts = BTreeMap::new();
        for h in eligible.iter().flat_map(|(_, headers)| headers) {
            *counts.entry(h).or_insert(0usize) += 1;
        }
        let (mut headers, mut matches) = (BTreeSet::new(), Vec::new());
        for percent in [80, 75, 70, 50] {
            let threshold = (percent * eligible.len()).div_ceil(100);
            let subset: BTreeSet<_> = counts
                .iter()
                .filter(|(_, n)| **n >= threshold)
                .map(|(&h, _)| h.clone())
                .collect();
            let matching: Vec<_> = eligible
                .iter()
                .filter_map(|(i, h)| h.is_superset(&subset).then_some(*i))
                .collect();
            if matching.len() >= 2 && subset.len() * matching.len() > headers.len() * matches.len()
            {
                (headers, matches) = (subset, matching);
            }
        }
        if matches.is_empty() {
            break;
        }
        let hpp = dir.join(format!("group_{}_{pass}.hpp", indices[0]));
        let pch = hpp.with_extension("pch");
        let text = headers
            .into_iter()
            .map(|h| format!("#include <{h}>\n"))
            .collect::<String>();
        if fs::write(&hpp, text).is_err() {
            break;
        }
        // the templates the headers use are instantiated once, in the PCH, where the compiler can
        const INSTANTIATE: &str = "-fpch-instantiate-templates";
        let compile = |instantiate: bool| {
            Command::new(cxx)
                .current_dir(cwd)
                .args(args)
                .args(instantiate.then_some(INSTANTIATE))
                .args(["-MMD", "-MP", "-MF"])
                .arg(hpp.with_extension("d"))
                .args(["-Xclang", "-detailed-preprocessing-record"])
                .args(["-x", "c++-header"])
                .arg(&hpp)
                .args(["-Wno-error", "-o"])
                .arg(&pch)
                .output()
        };
        let compiled = match compile(true) {
            // a compiler without the flag names it in its error
            Ok(out)
                if !out.status.success()
                    && String::from_utf8_lossy(&out.stderr).contains(INSTANTIATE) =>
            {
                compile(false)
            }
            other => other,
        };
        // -MP exposes project headers. The PCH input table includes nested system headers
        // skipped by libclang's per-TU inclusion walk.
        if compiled.is_ok_and(|out| out.status.success())
            && fs::read_to_string(hpp.with_extension("d"))
                .is_ok_and(|d| !d.lines().any(|l| l.ends_with(':')))
            && let Ok(info) = Command::new(cxx)
                .arg("-module-file-info")
                .arg(&pch)
                .output()
            && info.status.success()
        {
            let info = String::from_utf8_lossy(&info.stdout);
            let fields = info.lines().map(str::trim_start);
            let resource = fields
                .clone()
                .find(|l| l.starts_with("Resource dir"))
                .and_then(|l| l.split('\'').nth(1))
                .map(str::to_owned);
            let inputs = fields.filter_map(|l| l.strip_prefix("Input file: "));
            let deps: Arc<[PathBuf]> = inputs
                .filter_map(|p| p.strip_suffix(" [System]"))
                .map(PathBuf::from)
                .collect();
            eligible.retain(|(i, _)| matches.binary_search(i).is_err());
            built.push((matches, resource, pch, deps));
        } else {
            break;
        }
    }
    built
}
