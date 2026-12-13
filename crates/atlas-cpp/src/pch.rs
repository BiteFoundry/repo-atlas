//! Reuse common system headers across units with the same command.
use crate::parse::{Scope, Unit, clang_args_with_tail, driver, is_c};
use std::collections::{BTreeMap, BTreeSet, HashMap, hash_map::Entry};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::{borrow::Cow, fs, process::Command};

pub(crate) struct GroupPch<'a> {
    pub(crate) units: Cow<'a, [Unit]>,
    dir: Option<PathBuf>,
    deps: BTreeMap<usize, Arc<[PathBuf]>>,
    external_only: BTreeSet<usize>,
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
            apply_includes(self.dir.as_ref().unwrap(), deps, paths);
        }
    }
    #[allow(dead_code)]
    pub(crate) fn is_external_only(&self, i: usize) -> bool {
        self.external_only.contains(&i)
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

/// A unit's included files with its PCH: none in `temp_dir`, the PCH's system inputs `deps`.
pub(crate) fn apply_includes(temp_dir: &Path, deps: &[PathBuf], paths: &mut Vec<PathBuf>) {
    paths.retain(|p| !p.starts_with(temp_dir));
    paths.extend_from_slice(deps);
    // Stable sort keeps libclang's spelling when module-file-info normalizes separators.
    paths.sort();
    paths.dedup();
}

/// A built PCH: its `-resource-dir`, its path, its temporary folder, its inputs, and whether
/// every input lies strictly outside the repository scope.
pub(crate) struct Pch {
    pub(crate) resource: Option<String>,
    pub(crate) path: PathBuf,
    pub(crate) dir: PathBuf,
    pub(crate) deps: Arc<[PathBuf]>,
    pub(crate) external_only: bool,
}

/// Makes a unit's `args` (compiler first) load the PCH.
pub(crate) fn use_pch(args: &mut Vec<String>, pch: &Pch) {
    args.extend(pch.resource.iter().map(|p| format!("-resource-dir={p}")));
    args.extend([
        "-include-pch".into(),
        pch.path.to_string_lossy().into_owned(),
    ]);
}

fn directive_lines(source: &str) -> Option<Vec<&str>> {
    let mut lines = Vec::new();
    let mut rest = source;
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

    Some(lines)
}

// Cache direct directives, not their closure: a header cycle can be entered from either end.
fn directives(path: &Path, unit: bool, scope: &Scope) -> Option<Vec<String>> {
    let source = scope.read_to_string(path).ok()?;

    let mut lines = directive_lines(&source)?;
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

/// A file's direct `<system>` names and the `"local"` headers found for it with a group's folders.
type Edges = (Vec<String>, Vec<PathBuf>);

fn edges(path: &Path, includes: Vec<String>, dirs: &[PathBuf], scope: &Scope) -> Option<Edges> {
    let (mut system, mut local) = (Vec::new(), Vec::new());
    for inc in includes {
        let name = &inc[1..];
        if inc.starts_with('<') {
            if !matches!(name, "cassert" | "assert.h") {
                system.push(name.to_owned());
            }
        } else if let Some(header) = std::iter::once(path.parent()?)
            .chain(dirs.iter().map(PathBuf::as_path))
            .map(|d| d.join(name))
            .find(|p| scope.exists(p))
        {
            local.push(scope.normalize(&header));
        }
    }
    Some((system, local))
}

fn candidates(
    file: &Path,
    dirs: &[PathBuf],
    seen: &mut HashMap<PathBuf, Edges>,
    scope: &Scope,
) -> Option<BTreeSet<String>> {
    let (system, mut queue) = edges(file, directives(file, true, scope)?, dirs, scope)?;
    let mut headers = BTreeSet::from_iter(system);
    let mut visited = BTreeSet::from([file.to_owned()]);
    while let Some(header) = queue.pop() {
        if !visited.insert(header.clone()) {
            continue;
        }
        let (system, local) = match seen.entry(header) {
            Entry::Occupied(e) => e.into_mut(),
            Entry::Vacant(e) => {
                let includes = directives(e.key(), false, scope).unwrap_or_default();
                let direct = edges(e.key(), includes, dirs, scope)?;
                e.insert(direct)
            }
        };
        headers.extend(system.iter().cloned());
        queue.extend(local.iter().cloned());
    }
    Some(headers)
}

/// `units`, those that share a PCH made to load it (`build`).
pub(crate) fn prepare<'a>(units: &'a [Unit], scope: &Scope) -> GroupPch<'a> {
    let built = Mutex::new(Vec::new());
    let mut result = build(units, scope, &|matches, pch| {
        if let Some(pch) = pch {
            built.lock().unwrap().push((matches.to_vec(), pch));
        }
    });
    for (matches, pch) in built.into_inner().unwrap() {
        for i in matches {
            use_pch(&mut result.units.to_mut()[i].args, &pch);
            result.deps.insert(i, pch.deps.clone());
            if pch.external_only {
                result.external_only.insert(i);
            }
        }
    }
    result
}

/// Takes the indices of units and the PCH that serves them, or none.
pub(crate) type Publish<'a> = dyn Fn(&[usize], Option<Arc<Pch>>) + Sync + 'a;

/// Builds PCHs for the groups of `units` with the same command and hands each unit to `publish`
/// once: first those in no group; then a group's as soon as their PCH is built, its others when it
/// has built what it can. The result owns the PCHs' folder.
pub(crate) fn build<'a>(units: &'a [Unit], scope: &Scope, publish: &Publish) -> GroupPch<'a> {
    let mut result = GroupPch {
        units: Cow::Borrowed(units),
        dir: None,
        deps: BTreeMap::new(),
        external_only: BTreeSet::new(),
    };
    let cxx = driver("clang++");
    let mut groups: BTreeMap<_, Vec<usize>> = BTreeMap::new();
    for (i, u) in units.iter().enumerate().filter(|_| cxx.is_some()) {
        let args = clang_args_with_tail(u, scope);
        let incompatible = |a: &String| {
            ["-x", "-include", "-imacros"]
                .iter()
                .any(|flag| a.starts_with(flag))
        };
        if !is_c(&u.file, &args) && !args.iter().any(incompatible) {
            groups.entry((&u.dir, args)).or_default().push(i);
        }
    }
    let mut groups: Vec<_> = groups
        .into_iter()
        .filter(|(_, indices)| indices.len() >= 2)
        .collect();
    if !groups.is_empty() && result.directory().is_none() {
        groups.clear();
    }
    let grouped: BTreeSet<_> = groups.iter().flat_map(|g| g.1.iter().copied()).collect();
    let alone: Vec<_> = (0..units.len()).filter(|i| !grouped.contains(i)).collect();
    publish(&alone, None);
    let (Some(cxx), Some(dir)) = (cxx, result.dir.clone()) else {
        return result;
    };
    // the groups build at once, a run of them per core
    let per = groups
        .len()
        .div_ceil(std::thread::available_parallelism().map_or(1, |n| n.get()));
    std::thread::scope(|s| {
        for run in groups.chunks(per) {
            let (dir, cxx) = (&dir, &cxx);
            s.spawn(move || {
                for ((cwd, args), indices) in run {
                    let group = Group {
                        dir,
                        cwd,
                        args,
                        cxx,
                        scope,
                    };
                    group.prepare_group(units, indices, publish);
                }
            });
        }
    });
    result
}

fn select_headers(eligible: &[(usize, BTreeSet<String>)]) -> (BTreeSet<String>, Vec<usize>) {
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
        if matching.len() >= 2 && subset.len() * matching.len() > headers.len() * matches.len() {
            (headers, matches) = (subset, matching);
        }
    }

    (headers, matches)
}

struct Group<'a> {
    dir: &'a Path,
    cwd: &'a Path,
    args: &'a [String],
    cxx: &'a Path,
    scope: &'a Scope,
}

impl Group<'_> {
    /// A group's passes in order: a pass is built only after the one before it.
    fn prepare_group(&self, units: &[Unit], indices: &[usize], publish: &Publish) {
        let mut rest = indices.to_vec();
        let dirs = search_dirs(self.args, self.cwd);
        let mut seen = HashMap::new();
        let mut eligible: Vec<_> = indices
            .iter()
            .filter_map(|&i| Some((i, candidates(&units[i].file, &dirs, &mut seen, self.scope)?)))
            .collect();
        for pass in 0..2 {
            let (headers, matches) = select_headers(&eligible);
            if matches.is_empty() {
                break;
            }

            let Some(pch) = self.build_pass(indices[0], pass, headers) else {
                break;
            };
            eligible.retain(|(i, _)| matches.binary_search(i).is_err());
            rest.retain(|i| matches.binary_search(i).is_err());

            publish(&matches, Some(Arc::new(pch)));
        }
        publish(&rest, None);
    }

    fn build_pass(&self, first: usize, pass: usize, headers: BTreeSet<String>) -> Option<Pch> {
        let hpp = self.dir.join(format!("group_{first}_{pass}.hpp"));
        let pch = hpp.with_extension("pch");
        let text = headers
            .into_iter()
            .map(|h| format!("#include <{h}>\n"))
            .collect::<String>();

        fs::write(&hpp, text).ok()?;
        // the templates the headers use are instantiated once, in the PCH, where the compiler can
        const INSTANTIATE: &str = "-fpch-instantiate-templates";
        let compile = |instantiate: bool| {
            Command::new(self.cxx)
                .current_dir(self.cwd)
                .args(self.args)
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
            && let Ok(info) = Command::new(self.cxx)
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

            Some(Pch {
                resource,
                path: pch,
                dir: self.dir.to_owned(),
                deps,
                external_only: false,
            })
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The walk before the group cache (8dae45c): each unit follows its own `"local"` includes.
    fn walk(
        file: &Path,
        dirs: &[PathBuf],
        cache: &mut BTreeMap<PathBuf, Vec<String>>,
    ) -> Option<BTreeSet<String>> {
        let scope = Scope::default();
        let mut queue = vec![(file.to_owned(), directives(file, true, &scope)?)];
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
                        let includes = cache.entry(header.clone()).or_insert_with(|| {
                            directives(&header, false, &scope).unwrap_or_default()
                        });
                        queue.push((header, includes.clone()));
                    }
                }
            }
        }
        Some(headers)
    }

    #[test]
    fn group_cache_finds_what_each_walk_found() {
        let root = std::env::temp_dir().join(format!("atlas-cpp-pch-edges-{}", std::process::id()));
        let files = [
            // a cycle, entered from either end
            (
                "a.h",
                "#include \"b.h\"\n#include <vector>\n#include <cassert>\n",
            ),
            ("b.h", "#include \"a.h\"\n#include <map>\n"),
            ("cycle_a.cc", "#include \"a.h\"\n"),
            ("cycle_b.cc", "#include \"b.h\"\n"),
            // one name in two folders: each is found from the folder of the file that includes it
            ("x/util.h", "#include <set>\n"),
            ("x/one.h", "#include \"util.h\"\n"),
            ("y/util.h", "#include <list>\n"),
            ("y/two.h", "#include \"util.h\"\n"),
            ("one.cc", "#include \"x/one.h\"\n"),
            ("two.cc", "#include \"y/two.h\"\n"),
            // -I is searched before -isystem, whatever their order in the command
            ("inc/cfg.h", "#include <deque>\n"),
            ("sys/cfg.h", "#include <queue>\n"),
            ("sys/other.h", "#include \"cfg.h\"\n"),
            ("other.cc", "#include \"other.h\"\n"),
            ("cfg.cc", "#include \"cfg.h\"\n"),
        ];
        for (path, text) in files {
            fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            fs::write(root.join(path), text).unwrap();
        }
        let args = ["-isystem", "sys", "-Iinc"].map(String::from);
        let dirs = search_dirs(&args, &root);
        let expected: [(&str, &[&str]); 6] = [
            ("cycle_a.cc", &["map", "vector"]),
            ("cycle_b.cc", &["map", "vector"]),
            ("one.cc", &["set"]),
            ("two.cc", &["list"]),
            ("other.cc", &["queue"]),
            ("cfg.cc", &["deque"]),
        ];
        // one group: its units share the cache, in this order
        let (mut seen, mut cache) = (HashMap::new(), BTreeMap::new());
        let scope = Scope::default();
        for (unit, headers) in expected {
            let file = root.join(unit);
            let found = candidates(&file, &dirs, &mut seen, &scope);
            assert_eq!(found, walk(&file, &dirs, &mut cache), "{unit}");
            assert_eq!(found, Some(headers.iter().map(|h| h.to_string()).collect()));
        }
        fs::remove_dir_all(root).unwrap();
    }
}
