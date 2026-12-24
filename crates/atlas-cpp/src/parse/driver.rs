use super::{Scope, Tu, Unit, args::absolute};
use atlas_common::mono_ir::{self, Lang, UnitIr};
use std::collections::{HashMap, HashSet};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub(crate) fn driver(name: &str) -> Option<PathBuf> {
    let driver = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let beside_libclang = std::env::var_os("LIBCLANG_PATH")
        .map(PathBuf::from)
        .or_else(crate::libclang::extra_dir)
        .and_then(|dir| {
            let dir = if dir.is_file() { dir.parent()? } else { &dir };
            let sibling_bin = dir.join("../bin");
            [dir, sibling_bin.as_path()]
                .into_iter()
                .map(|dir| dir.join(&driver))
                .find(|path| path.is_file())
        });
    beside_libclang
        .or_else(|| {
            std::env::split_paths(&std::env::var_os("PATH")?)
                .map(|dir| dir.join(&driver))
                .find(|p| p.is_file())
        })
        .and_then(|p| std::path::absolute(p).ok())
}

/// What turns off the instrumentation `args` ask for: the call graph reads no counters or coverage
/// regions. MC/DC is an error without coverage, and older drivers do not know its flag.
fn without_profile(args: &[String]) -> Vec<&'static str> {
    let mut off = vec!["-fno-profile-instr-generate", "-fno-coverage-mapping"];
    if args.iter().any(|a| a == "-fcoverage-mcdc") {
        off.push("-fno-coverage-mcdc");
    }
    off
}

fn clang_command(unit: &Unit, args: &[String], driver: &Path) -> Command {
    let mut cmd = Command::new(driver);
    cmd.current_dir(&unit.dir).args(args).stdin(Stdio::null());
    crate::worker::apply_absolute_search_env(&mut cmd);
    if args.iter().any(|a| a == "-include-pch") {
        cmd.args(["-Xclang", "-detailed-preprocessing-record"]);
    }
    cmd
}

pub(super) fn diagnose_failure(unit: &Unit, args: &[String], driver: &Path) -> Option<String> {
    let output = clang_command(unit, args, driver)
        .arg("-fsyntax-only")
        .arg(&unit.file)
        .output()
        .ok()?;
    String::from_utf8_lossy(&output.stderr)
        .lines()
        .find(|line| line.contains("error:"))
        .map(str::to_owned)
}

pub(super) fn emit_ir(
    unit: &Unit,
    scope: &Scope,
    args: &[String],
    driver: &Path,
) -> std::io::Result<UnitIr> {
    let mut clang = clang_command(unit, args, driver)
        .args(without_profile(args))
        .args([
            "-S",
            "-emit-llvm",
            "-gline-tables-only",
            // Keep complete-object constructors/destructors visible to the IR call graph, and keep
            // the compile command's -O* macros (for PCH compatibility) without running LLVM passes
            // or emitting lifetime markers that break NRVO dead-destructor matching.
            "-Xclang",
            "-mno-constructor-aliases",
            "-Xclang",
            "-disable-llvm-optzns",
            "-Xclang",
            "-disable-lifetime-markers",
            // The parser reads no columns, TBAA, llvm.ident or linker options.
            "-gno-column-info",
            "-Xclang",
            "-relaxed-aliasing",
            "-fno-ident",
            "-fno-autolink",
            "-w",
            "-Wno-error",
            "-o",
            "-",
        ])
        .arg(&unit.file)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = clang.stdout.take().unwrap();
    std::thread::scope(|s| {
        let ir = s.spawn(move || {
            mono_ir::parse_unit_ir(
                BufReader::with_capacity(256 * 1024, stdout),
                &scope.root,
                Lang::Cpp,
            )
        });
        let output = clang.wait_with_output()?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let reason = stderr
                .lines()
                .find(|l| l.contains("error:"))
                .or_else(|| stderr.lines().next())
                .unwrap_or("");
            return Err(std::io::Error::other(format!(
                "{} {}",
                output.status,
                reason.chars().take(320).collect::<String>()
            )));
        }
        ir.join().expect("IR reader")
    })
}

/// Per-unit phase times on stderr when `ATLAS_CPP_PROFILE` is set (C3-3): one line per unit,
/// `profile <file> <phase>=<seconds> … defs=<n> calls=<n>`. For finding where a large repository's
/// time goes; the data does not change.
pub(super) struct Profile {
    on: Option<Laps>,
}

/// The time of the phase now running, the unit's file and the phases done.
type Laps = (std::time::Instant, String, Vec<(&'static str, f64)>);

impl Profile {
    pub(super) fn start(unit: &Unit) -> Self {
        let on = std::env::var_os("ATLAS_CPP_PROFILE").map(|_| {
            (
                std::time::Instant::now(),
                unit.file.to_string_lossy().into_owned(),
                Vec::new(),
            )
        });
        Self { on }
    }

    pub(super) fn lap(&mut self, phase: &'static str) {
        if let Some((t, _, laps)) = &mut self.on {
            laps.push((phase, t.elapsed().as_secs_f64()));
            *t = std::time::Instant::now();
        }
    }

    pub(super) fn finish(&self, tu: &Tu) {
        if let Some((_, file, laps)) = &self.on {
            let mut line = format!("profile {file}");
            for (p, s) in laps {
                line.push_str(&format!(" {p}={s:.4}"));
            }
            let calls: usize = tu.defs.iter().map(|d| d.calls.len()).sum();
            line.push_str(&format!(" defs={} calls={calls}", tu.defs.len()));
            eprintln!("{line}");
        }
    }
}

/// The files `parsed` read, starting from the source file and the `-include` and `-imacros`
/// files of `args`, through each file's `#include` directives; and whether a directive named a
/// file clang did not find.
/// Extracts forced-include (`-include`/`-imacros`) paths from `args`, returning `(path, forwarded)`.
pub(crate) fn forced_include_entries(args: &[String]) -> Vec<(&str, bool)> {
    const OTHER_VAL_OPTS: [&str; 14] = [
        "-D",
        "-U",
        "-x",
        "-target",
        "-arch",
        "-I",
        "-isystem",
        "-isystem-after",
        "-iquote",
        "-idirafter",
        "-include-pch",
        "-fmodule-map-file",
        "--sysroot",
        "-resource-dir",
    ];
    enum Expect {
        None,
        File,
        Skip,
    }
    fn observe_forwarded<'a>(out: &mut Vec<(&'a str, bool)>, word: &'a str, expect: &mut Expect) {
        const OTHER_VAL_OPTS: [&str; 14] = [
            "-D",
            "-U",
            "-x",
            "-target",
            "-arch",
            "-I",
            "-isystem",
            "-isystem-after",
            "-iquote",
            "-idirafter",
            "-include-pch",
            "-fmodule-map-file",
            "--sysroot",
            "-resource-dir",
        ];
        match std::mem::replace(expect, Expect::None) {
            Expect::None => {}
            Expect::File => {
                if !word.is_empty() {
                    out.push((word, true));
                }
                return;
            }
            Expect::Skip => return,
        }
        if matches!(word, "-include" | "-imacros") {
            *expect = Expect::File;
        } else if OTHER_VAL_OPTS.contains(&word) {
            *expect = Expect::Skip;
        } else if !word.starts_with("-include-pch")
            && let Some(rest) = word
                .strip_prefix("-include")
                .or_else(|| word.strip_prefix("-imacros"))
        {
            let f = rest.strip_prefix('=').unwrap_or(rest);
            if !f.is_empty() {
                out.push((f, true));
            }
        }
    }
    let mut out = Vec::new();
    let (mut fe, mut pp) = (Expect::None, Expect::None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-Xclang" => {
                if let Some(word) = it.next() {
                    observe_forwarded(&mut out, word, &mut fe);
                }
            }
            "-Xpreprocessor" => {
                if let Some(word) = it.next() {
                    observe_forwarded(&mut out, word, &mut pp);
                }
            }
            f if f.starts_with("-Wp,") => {
                for word in f["-Wp,".len()..].split(',') {
                    observe_forwarded(&mut out, word, &mut pp);
                }
            }
            "-include" | "-imacros" => {
                if let Some(f) = it.next()
                    && !f.is_empty()
                {
                    out.push((f, false));
                }
            }
            f if OTHER_VAL_OPTS.contains(&f) => {
                let _ = it.next();
            }
            f if f.starts_with("-include-pch") => {}
            f => {
                if let Some(rest) = f
                    .strip_prefix("-include")
                    .or_else(|| f.strip_prefix("-imacros"))
                    && !rest.is_empty()
                {
                    out.push((rest, false));
                }
            }
        }
    }
    out
}

/// Whether `args` forwards any `-include` or `-imacros` through `-Xclang`, `-Xpreprocessor`, or `-Wp,`.
pub(crate) fn has_forwarded_forced_include(args: &[String]) -> bool {
    forced_include_entries(args)
        .into_iter()
        .any(|(_, forwarded)| forwarded)
}

/// Whether `args` contains any relative `-include` or `-imacros` path (direct or forwarded).
pub(crate) fn has_relative_forced_include(args: &[String]) -> bool {
    forced_include_entries(args)
        .into_iter()
        .any(|(f, _)| Path::new(f).is_relative())
}

/// Forwarded (`-Xclang`/`-Xpreprocessor`/`-Wp,`) header search directories in `args`, for cache
/// shadow-path invalidation on relative forced includes.
pub(crate) fn forwarded_search_dirs(args: &[String]) -> Vec<PathBuf> {
    const SEARCH: [&str; 5] = ["-iquote", "-I", "-isystem-after", "-isystem", "-idirafter"];
    const SKIP_VAL: [&str; 7] = [
        "-D",
        "-U",
        "-x",
        "-include",
        "-imacros",
        "-include-pch",
        "-fmodule-map-file",
    ];
    enum State {
        None,
        Dir,
        Skip,
    }
    fn step(out: &mut Vec<PathBuf>, word: &str, state: &mut State) {
        match std::mem::replace(state, State::None) {
            State::None => {}
            State::Dir => {
                if !word.is_empty() && word != "-" && !word.starts_with('=') {
                    out.push(PathBuf::from(word));
                }
                return;
            }
            State::Skip => return,
        }
        if SEARCH.contains(&word) {
            *state = State::Dir;
        } else if SKIP_VAL.contains(&word) {
            *state = State::Skip;
        } else if let Some(rest) = SEARCH.iter().find_map(|f| word.strip_prefix(f))
            && !rest.is_empty()
            && rest != "-"
            && !rest.starts_with('=')
        {
            out.push(PathBuf::from(rest));
        }
    }
    let mut out = Vec::new();
    let (mut fe, mut pp) = (State::None, State::None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-Xclang" => {
                if let Some(w) = it.next() {
                    step(&mut out, w, &mut fe);
                }
            }
            "-Xpreprocessor" => {
                if let Some(w) = it.next() {
                    step(&mut out, w, &mut pp);
                }
            }
            f if f.starts_with("-Wp,") => {
                for w in f["-Wp,".len()..].split(',') {
                    step(&mut out, w, &mut pp);
                }
            }
            _ => {}
        }
    }
    out
}

pub(super) fn includes(
    parsed: &clang::TranslationUnit,
    unit: &Unit,
    args: &[String],
    mut directives: HashMap<PathBuf, Vec<Option<PathBuf>>>,
    forced_includes: &[Option<PathBuf>],
) -> (Vec<PathBuf>, bool) {
    let resource_include = args.iter().enumerate().rev().find_map(|(i, a)| {
        if a == "-resource-dir" {
            args.get(i + 1).map(|d| Path::new(d).join("include"))
        } else {
            a.strip_prefix("-resource-dir=")
                .map(|d| Path::new(d).join("include"))
        }
    });
    let mut seen = HashSet::new();
    let mut missing = false;
    let mut stack = Vec::new();
    let mut resolved_forced: Vec<PathBuf> = Vec::new();
    for entry in forced_includes {
        match entry {
            Some(path) => {
                resolved_forced.push(path.clone());
                stack.push(path.clone());
            }
            None => missing = true,
        }
    }
    let forced_entries = forced_include_entries(args);
    let forced_count = forced_entries.len();
    let mut roots = vec![(unit.file.clone(), false)];
    for (f, _) in forced_entries {
        roots.push((PathBuf::from(f), true));
    }
    for (r, is_forced) in roots {
        let resolved = if r.is_absolute() {
            r.clone()
        } else {
            absolute(&unit.dir, &r.to_string_lossy()).into()
        };
        let found = parsed.get_file(&resolved).or_else(|| {
            if is_forced && r.is_relative() {
                resource_include
                    .as_deref()
                    .and_then(|inc| parsed.get_file(inc.join(&r)))
            } else {
                None
            }
        });
        match found {
            Some(f) => stack.push(f.get_path()),
            None if is_forced
                && r.is_relative()
                && (resolved_forced
                    .iter()
                    .any(|p| p.ends_with(crate::paths::lexical(&r)))
                    || (!forced_includes.is_empty()
                        && resolved_forced.len() >= forced_count
                        && !missing)) => {}
            None => missing = true,
        }
    }
    while let Some(path) = stack.pop() {
        let targets = directives.remove(&path).unwrap_or_default();
        seen.insert(path);
        for target in targets {
            match target {
                Some(path) => stack.push(path),
                None => missing = true,
            }
        }
    }
    let mut out: Vec<_> = seen.into_iter().collect();
    out.sort();
    (out, missing)
}
