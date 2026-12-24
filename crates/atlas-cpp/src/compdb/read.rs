use super::{
    Entry, Syntax, Target,
    args::{Output, compiler_syntax, names_object, output_option, strip_wrappers},
    command_syntax, expand_response_files, file_api_targets, is_msvc, msvc_to_clang, split_command,
    split_windows,
};
use crate::parse::Unit;
use anyhow::{Context, bail};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// `args` with `-isysroot sdk` after the compiler when they name no sysroot: on macOS the
/// compilers find the SDK themselves (`xcrun`), libclang does not.
pub fn with_sysroot(mut args: Vec<String>, sdk: &str) -> Vec<String> {
    let named = args
        .iter()
        .any(|a| a == "-isysroot" || a.starts_with("-isysroot") || a.starts_with("--sysroot"));
    if !named && !args.is_empty() {
        args.splice(1..1, ["-isysroot".to_string(), sdk.to_string()]);
    }
    args
}

/// The macOS SDK: `SDKROOT`, else `xcrun --show-sdk-path`. None elsewhere.
fn macos_sdk() -> Option<String> {
    if crate::libclang::Os::current() != crate::libclang::Os::Macos {
        return None;
    }
    if let Some(s) = std::env::var_os("SDKROOT").and_then(|s| s.into_string().ok())
        && !s.is_empty()
    {
        return Some(s);
    }
    let out = std::process::Command::new("xcrun")
        .arg("--show-sdk-path")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let s = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (out.status.success() && !s.is_empty()).then_some(s)
}

/// The object output path from the database entry, or `-o` / `/Fo` in pre-normalization `args`.
pub(crate) fn extract_output(output: Option<PathBuf>, args: &[String]) -> Option<PathBuf> {
    if let Some(p) = output.filter(|p| !p.as_os_str().is_empty()) {
        return Some(p);
    }
    let mut it = args.iter().skip(1);
    while let Some(a) = it.next() {
        if a == "-o" {
            return it.next().filter(|s| !s.is_empty()).map(PathBuf::from);
        }
        if let Some(rest) = (a.strip_prefix("-o")).filter(|s| !s.is_empty() && !names_object(a)) {
            return Some(PathBuf::from(rest));
        }
        if let Some(o) = a.strip_prefix('/').or_else(|| a.strip_prefix('-')) {
            if o == "Fo" || o == "Fo:" {
                return it.next().filter(|s| !s.is_empty()).map(PathBuf::from);
            }
            if let Some(rest) = o
                .strip_prefix("Fo:")
                .or_else(|| o.strip_prefix("Fo"))
                .filter(|s| !s.is_empty())
            {
                return Some(PathBuf::from(rest));
            }
        }
    }
    None
}

/// The units of a `compile_commands.json`, in the file's order: one per source file and
/// [`configuration`], so a file compiled with other macros (`-DA` in one target, `-DB` in
/// another) is one unit for each. Commands of a file with one configuration are one unit with all
/// their outputs, and so are the commands of a CMake static and shared library pair that differ
/// only in the shared library's export macros ([`export_pair`]). Either way the unit is the same
/// whatever the order of the commands. `command` strings are split as [`command_syntax`] says,
/// response files are read, MSVC commands become clang options ([`msvc_to_clang`]), and on macOS
/// the SDK is added when the command names none.
pub fn read(path: &Path) -> anyhow::Result<Vec<Unit>> {
    read_with_options(path, &crate::vfs::PathMap::default(), false)
}

/// `--path-map` on the paths a command names: the values of the include options (their own word
/// or joined) and the words that are no option (the source file).
pub(crate) fn map_arg_paths(args: &mut [String], map: &crate::vfs::PathMap) {
    const OPTIONS: [&str; 6] = [
        "-isystem-after",
        "-isystem",
        "-iquote",
        "-idirafter",
        "-include",
        "-I",
    ];
    let mut value = false;
    for a in args.iter_mut().skip(1) {
        if value || !a.starts_with('-') {
            *a = map.apply_str(a);
            value = false;
        } else if OPTIONS.contains(&a.as_str()) {
            value = true;
        } else if let Some(o) = OPTIONS.iter().find(|o| a.starts_with(**o)) {
            *a = format!("{o}{}", map.apply_str(&a[o.len()..]));
        }
    }
}

fn read_unit(
    e: Entry,
    path: &Path,
    base: &Path,
    path_map: &crate::vfs::PathMap,
    symlinks_keep: bool,
    sdk: &mut Option<Option<String>>,
) -> anyhow::Result<Unit> {
    let dir = path_map.apply_path(&e.directory);
    let dir = if dir.is_absolute() {
        dir
    } else {
        base.join(dir)
    };
    let dir = crate::paths::normalize_path(&dir, symlinks_keep);
    let raw_file = path_map.apply_path(&e.file);
    let file = if raw_file.is_absolute() {
        raw_file
    } else {
        dir.join(raw_file)
    };
    let file = crate::paths::normalize_path(&file, symlinks_keep);
    let (args, syntax) = match (e.arguments, e.command) {
        (Some(a), _) => {
            let a = strip_wrappers(a);
            let s = a.first().map_or(Syntax::Gnu, |c| compiler_syntax(c));
            (a, s)
        }
        (None, Some(c)) => {
            let s = command_syntax(&c);
            let words = match s {
                Syntax::Gnu => split_command(&c),
                Syntax::Windows => split_windows(&c),
            };
            (strip_wrappers(words), s)
        }
        (None, None) => bail!(
            "{}: {}의 항목에 arguments도 command도 없음",
            path.display(),
            file.display()
        ),
    };
    let mut args = expand_response_files(args, &dir, syntax);
    let output = extract_output(e.output, &args);
    if is_msvc(&args) {
        args = msvc_to_clang(&args, &file);
    }
    if let Some(s) = sdk.get_or_insert_with(macos_sdk) {
        args = with_sysroot(args, s);
    }
    if !path_map.is_empty() {
        map_arg_paths(&mut args, path_map);
    }
    Ok(Unit {
        file,
        dir,
        args,
        outputs: output.into_iter().collect(),
    })
}

/// [`read`] with `--path-map` applied to each command's folder, file and include paths, and the
/// folder and file normalized as `--symlinks` says (never with a `\\?\` prefix).
pub fn read_with_options(
    path: &Path,
    path_map: &crate::vfs::PathMap,
    symlinks_keep: bool,
) -> anyhow::Result<Vec<Unit>> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("{} 읽기 실패", path.display()))?;
    let entries: Vec<Entry> = serde_json::from_str(&text)
        .with_context(|| format!("{} 형식 오류 (JSON compilation database)", path.display()))?;
    let base = path.parent().unwrap_or(Path::new("."));
    let mut seen: std::collections::HashMap<PathBuf, usize> = std::collections::HashMap::new();
    let mut files: Vec<Vec<Unit>> = Vec::new();
    let mut sdk: Option<Option<String>> = None;
    for e in entries {
        let unit = read_unit(e, path, base, path_map, symlinks_keep, &mut sdk)?;
        match seen.get(&unit.file) {
            Some(&i) => files[i].push(unit),
            None => {
                seen.insert(unit.file.clone(), files.len());
                files.push(vec![unit]);
            }
        }
    }
    // the File API reply next to the commands, read only when a file has two configurations
    let mut targets: Option<Vec<Target>> = None;
    let mut out = Vec::new();
    for variants in files {
        let mut variants = merge_same(variants);
        if variants.len() > 1 {
            let targets = targets
                .get_or_insert_with(|| file_api_targets(base).ok().flatten().unwrap_or_default());
            merge_export_pairs(&mut variants, targets);
        }
        out.extend(variants);
    }
    Ok(out)
}

/// What decides the code a command compiles: its folder, its options other than the output files,
/// and the macros its `-D` and `-U` options leave defined, read in order.
fn configuration(u: &Unit) -> (&Path, Vec<Cow<'_, str>>, BTreeMap<&str, &str>) {
    let (mut options, mut macros) = (Vec::new(), BTreeMap::new());
    let mut it = u.args.iter().map(String::as_str);
    while let Some(a) = it.next() {
        let Some(flag @ ("-D" | "-U")) = a.get(..2) else {
            match output_option(a) {
                Output::No(a) => options.push(a),
                Output::Alone => {}
                Output::WithNext => drop(it.next()),
            }
            continue;
        };
        let name = match &a[2..] {
            "" => it.next().unwrap_or_default(),
            name => name,
        };
        if flag == "-D" {
            let (k, v) = name.split_once('=').unwrap_or((name, "1"));
            macros.insert(k, v);
        } else {
            macros.remove(name);
        }
    }
    (&u.dir, options, macros)
}

/// One unit per [`configuration`]: the one with the least arguments, with every output.
pub(super) fn merge_same(mut variants: Vec<Unit>) -> Vec<Unit> {
    variants.sort_by(|a, b| (&a.args, &a.dir, &a.outputs).cmp(&(&b.args, &b.dir, &b.outputs)));
    // each unit's first one of its configuration
    let first: Vec<usize> = {
        let mut seen = HashMap::new();
        (variants.iter().enumerate())
            .map(|(k, u)| *seen.entry(configuration(u)).or_insert(k))
            .collect()
    };
    let mut out: Vec<Unit> = Vec::new();
    let mut at: HashMap<usize, usize> = HashMap::new();
    for (u, f) in variants.into_iter().zip(first) {
        match at.get(&f) {
            Some(&o) => out[o].outputs.extend(u.outputs),
            None => {
                at.insert(f, out.len());
                out.push(u);
            }
        }
    }
    for u in &mut out {
        u.outputs.sort();
        u.outputs.dedup();
    }
    out
}

/// Folds each shared library's unit into the static library's unit it is an [`export_pair`]
/// with: one unit, the static library's arguments, both outputs (so both targets own it).
fn merge_export_pairs(variants: &mut Vec<Unit>, targets: &[Target]) {
    let mut i = 0;
    while i < variants.len() {
        let Some(j) = (0..variants.len())
            .find(|&j| j != i && export_pair(&variants[i], &variants[j], targets))
        else {
            i += 1;
            continue;
        };
        let shared = variants.remove(j);
        if j < i {
            i -= 1;
        }
        let outputs = &mut variants[i].outputs;
        outputs.extend(shared.outputs);
        outputs.sort();
        outputs.dedup();
    }
}

/// Whether `s` (a STATIC_LIBRARY's command) and `d` (a SHARED_LIBRARY's, of the same file) compile
/// the same code: their options match ignoring `-fPIC`/`-fpic`, and every macro they disagree on is
/// an export macro (`*_EXPORTS`, `*_EXPORT`, `*_DLL`, `*_SHARED`, `*_STATIC`). When File API
/// targets are present, each differing macro must be declared by that library's compile group (so
/// `/MD`'s `-D_DLL` is excluded). When no File API reply is present, `d` must add at least one
/// `*_EXPORTS` or `*_EXPORT` macro.
pub(super) fn export_pair(s: &Unit, d: &Unit, targets: &[Target]) -> bool {
    let ((s_dir, s_options, s_macros), (d_dir, d_options, d_macros)) =
        (configuration(s), configuration(d));
    let same_options = s_options
        .iter()
        .map(|a| &**a)
        .filter(|&a| !matches!(a, "-fPIC" | "-fpic"))
        .eq(d_options
            .iter()
            .map(|a| &**a)
            .filter(|&a| !matches!(a, "-fPIC" | "-fpic")));
    if s_dir != d_dir || !same_options {
        return false;
    }
    let is_export = |k: &str| {
        ["_EXPORTS", "_EXPORT", "_DLL", "_SHARED", "_STATIC"]
            .iter()
            .any(|x| k.ends_with(x))
    };
    let mut diffs = s_macros
        .keys()
        .chain(d_macros.keys())
        .copied()
        .filter(|k| s_macros.get(k) != d_macros.get(k));
    if targets.is_empty() {
        let mut has_shared_export = false;
        let all_export = diffs.all(|k| {
            if !s_macros.contains_key(k)
                && d_macros.contains_key(k)
                && (k.ends_with("_EXPORTS") || k.ends_with("_EXPORT"))
            {
                has_shared_export = true;
            }
            is_export(k)
        });
        return all_export && has_shared_export;
    }
    let (s_groups, d_groups) = (
        group_defines(s, "STATIC_LIBRARY", targets),
        group_defines(d, "SHARED_LIBRARY", targets),
    );
    let declared = |groups: &[&[String]], k: &str, v: &str| {
        groups.iter().any(|g| {
            g.iter()
                .any(|d| d.split_once('=').unwrap_or((d, "1")) == (k, v))
        })
    };
    !s_groups.is_empty()
        && !d_groups.is_empty()
        && diffs.all(|k| {
            is_export(k)
                && s_macros.get(k).is_none_or(|v| declared(&s_groups, k, v))
                && d_macros.get(k).is_none_or(|v| declared(&d_groups, k, v))
        })
}

/// The File API compile definitions of `u`'s file in each target of `kind` whose object folder
/// (`CMakeFiles/<target>.dir`) holds one of `u`'s outputs.
fn group_defines<'a>(u: &Unit, kind: &str, targets: &'a [Target]) -> Vec<&'a [String]> {
    let built = |t: &Target| {
        u.outputs.iter().any(|o| {
            let o = o.to_string_lossy();
            let parts: Vec<&str> = o.split(['/', '\\']).collect();
            (parts.windows(2))
                .any(|w| w[0] == "CMakeFiles" && w[1].strip_suffix(".dir") == Some(&t.name))
        })
    };
    (targets.iter())
        .filter(|t| t.kind == kind && built(t))
        .filter_map(|t| {
            let i = (t.sources.iter()).position(|s| crate::paths::simplify(s.clone()) == u.file)?;
            let group = (*t.source_groups.get(i)?)?;
            t.compile_defines.get(group).map(Vec::as_slice)
        })
        .collect()
}
