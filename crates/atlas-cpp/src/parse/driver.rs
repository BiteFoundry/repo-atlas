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
pub(super) fn includes(
    parsed: &clang::TranslationUnit,
    unit: &Unit,
    args: &[String],
    mut directives: HashMap<PathBuf, Vec<Option<PathBuf>>>,
) -> (Vec<PathBuf>, bool) {
    let mut roots = vec![unit.file.clone()];
    let push_root = |roots: &mut Vec<PathBuf>, f: &str| {
        if !f.is_empty() {
            roots.push(absolute(&unit.dir, f).into());
        }
    };
    let observe_forwarded = |roots: &mut Vec<PathBuf>, word: &str, expect_file: &mut bool| {
        if std::mem::take(expect_file) {
            push_root(roots, word);
            return;
        }
        if matches!(word, "-include" | "-imacros") {
            *expect_file = true;
        } else if !word.starts_with("-include-pch")
            && let Some(rest) = word
                .strip_prefix("-include")
                .or_else(|| word.strip_prefix("-imacros"))
        {
            push_root(roots, rest.strip_prefix('=').unwrap_or(rest));
        }
    };
    let (mut fe_file, mut pp_file) = (false, false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-Xclang" => {
                if let Some(word) = it.next() {
                    observe_forwarded(&mut roots, word, &mut fe_file);
                }
            }
            "-Xpreprocessor" => {
                if let Some(word) = it.next() {
                    observe_forwarded(&mut roots, word, &mut pp_file);
                }
            }
            f if f.starts_with("-Wp,") => {
                for word in f["-Wp,".len()..].split(',') {
                    observe_forwarded(&mut roots, word, &mut pp_file);
                }
            }
            "-include" | "-imacros" => {
                if let Some(f) = it.next() {
                    push_root(&mut roots, f);
                }
            }
            f if f.starts_with("-include-pch") => {}
            f => {
                if let Some(rest) = f
                    .strip_prefix("-include")
                    .or_else(|| f.strip_prefix("-imacros"))
                {
                    push_root(&mut roots, rest);
                }
            }
        }
    }
    let mut seen = HashSet::new();
    let mut missing = false;
    let mut stack = Vec::new();
    for r in roots {
        match parsed.get_file(&r) {
            Some(f) => stack.push(f.get_path()),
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
