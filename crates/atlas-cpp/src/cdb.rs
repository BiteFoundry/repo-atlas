//! GNU make `-n` build log -> `compile_commands.json` generator & CDB auditor (B5).
//! Implemented in Wave 3B Track 3B-2.
use crate::compdb::{self, Syntax};
use crate::vfs::PathMap;
use anyhow::{Context, bail};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

/// One command of a JSON compilation database, as written to `compile_commands.json`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CdbEntry {
    pub directory: String,
    pub file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    pub arguments: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct GenerateOptions {
    /// the repository folder; a relative `initial_dir` is in it
    pub root: PathBuf,
    /// the folder `make` was started in
    pub initial_dir: PathBuf,
    /// Capture group 1 sets the current directory relative to `initial_dir`.
    pub dir_marker: Option<regex::Regex>,
    pub path_map: PathMap,
    /// appended to every command (`--arg`)
    pub extra_args: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerateReport {
    pub entries: usize,
    pub unique_files: usize,
    pub lines_scanned: usize,
    pub skipped_non_compile: usize,
    pub dir_changes: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditReport {
    pub total_entries: usize,
    pub unique_files: usize,
    pub duplicate_files: usize,
    pub duplicate_sample: Vec<String>,
    pub missing_files: usize,
    pub missing_sample: Vec<String>,
    pub outside_repo: usize,
    pub outside_sample: Vec<String>,
    pub compilers: BTreeMap<String, usize>,
    pub standards: BTreeMap<String, usize>,
}

const SAMPLE: usize = 20;
const COMPILERS: [&str; 8] = [
    "gcc", "g++", "cc", "c++", "clang", "clang++", "cl", "clang-cl",
];
const WRAPPERS: [&str; 6] = ["exec", "time", "env", "ccache", "sccache", "distcc"];
const SOURCE_EXTENSIONS: [&str; 7] = ["c", "cc", "cpp", "cxx", "c++", "m", "mm"];
/// options whose next word is their value, never a source file
const VALUE_OPTIONS: [&str; 14] = [
    "-o",
    "-I",
    "-isystem",
    "-iquote",
    "-idirafter",
    "-include",
    "-MF",
    "-MT",
    "-MQ",
    "-D",
    "-U",
    "-x",
    "-arch",
    "-target",
];

/// A program's name without folder and `.exe`, lower case.
fn tool_name(word: &str) -> String {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    let name = name.to_ascii_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name).to_string()
}

/// `gcc`, `clang++`, `cl` …, also with a target prefix and a version (`x86_64-linux-gnu-g++-13`).
fn is_compiler(name: &str) -> bool {
    let base = match name.rsplit_once('-') {
        Some((head, version))
            if !version.is_empty() && version.chars().all(|c| c.is_ascii_digit() || c == '.') =>
        {
            head
        }
        _ => name,
    };
    COMPILERS
        .iter()
        .any(|c| base == *c || base.ends_with(&format!("-{c}")))
}

fn is_absolute(path: &str) -> bool {
    path.starts_with('/') || crate::paths::is_windows(path)
}

/// `rel` in `base` with `/`, without `.` and `..`: string work, so a log of a Linux build reads the
/// same on Windows.
fn join(base: &str, rel: &str) -> String {
    let whole = if is_absolute(rel) {
        rel.replace('\\', "/")
    } else {
        format!("{}/{rel}", base.replace('\\', "/"))
    };
    let head = match whole.as_str() {
        s if s.starts_with("//") => "//",
        s if s.starts_with('/') => "/",
        _ => "",
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in whole.split('/') {
        match part {
            "" | "." => {}
            ".." if parts
                .last()
                .is_some_and(|p| *p != ".." && !p.ends_with(':')) =>
            {
                parts.pop();
            }
            ".." if !head.is_empty() => {}
            part => parts.push(part),
        }
    }
    format!("{head}{}", parts.join("/"))
}

pub fn compile_dir_marker(pattern: &str) -> anyhow::Result<regex::Regex> {
    let re = regex::Regex::new(pattern)?;
    if re.captures_len() < 2 {
        bail!("--dir-marker 정규식에 디렉터리를 잡는 캡처 그룹 (...)이 필요함");
    }
    Ok(re)
}

/// The folder of `make[1]: Entering directory '/x'` (true) or `Leaving directory` (false), as
/// `make`, `gmake` and `synmake` write it.
fn directory_note(line: &str) -> Option<(bool, &str)> {
    let (enter, (tool, dir)) = match line.split_once(": Entering directory ") {
        Some(parts) => (true, parts),
        None => (false, line.split_once(": Leaving directory ")?),
    };
    let tool = tool.trim();
    let tool = tool.split_once('[').map_or(tool, |(name, _)| name);
    tool_name(tool)
        .ends_with("make")
        .then(|| (enter, dir.trim().trim_matches(['`', '\'', '"'])))
}

/// The commands of one shell line: split at `&&`, `||` and `;` outside quotes.
fn split_subcommands(line: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let (mut single, mut double) = (false, false);
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        let quoted = single || double;
        let cur = out.last_mut().expect("never empty");
        match c {
            '\\' if !single => {
                cur.push(c);
                cur.extend(chars.next());
            }
            ';' if !quoted => out.push(String::new()),
            '&' | '|' if !quoted && chars.peek() == Some(&c) => {
                chars.next();
                out.push(String::new());
            }
            c => {
                single ^= c == '\'' && !double;
                double ^= c == '"' && !single;
                cur.push(c);
            }
        }
    }
    out
}

/// The words of a command without what stands before the program: `@`, `-`, `+`, `FOO=bar`,
/// `exec`, `ccache`, `libtool --mode=compile` ….
fn program_words(mut words: Vec<String>) -> Vec<String> {
    if let Some(first) = words.first_mut() {
        *first = first.trim_start_matches(['@', '-', '+']).to_string();
    }
    let assignment = |w: &str| {
        w.split_once('=').is_some_and(|(name, _)| {
            !name.is_empty()
                && !name.starts_with(|c: char| c.is_ascii_digit())
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
    };
    let mut at = 0;
    while let Some(w) = words.get(at) {
        let name = tool_name(w);
        if name == "libtool" {
            at += 1;
            while words.get(at).is_some_and(|o| o.starts_with("--")) {
                at += 1;
            }
        } else if w.is_empty() || assignment(w) || WRAPPERS.contains(&name.as_str()) {
            at += 1;
        } else {
            break;
        }
    }
    words.split_off(at)
}

/// Where the C and C++ source files of a compile command are in `args`.
fn source_files(args: &[String]) -> Vec<usize> {
    let mut out = Vec::new();
    let mut value = false;
    for (i, a) in args.iter().enumerate().skip(1) {
        if std::mem::take(&mut value) {
            continue;
        }
        if a.starts_with('-') {
            value = VALUE_OPTIONS.contains(&a.as_str());
        } else if Path::new(a).extension().is_some_and(|e| {
            SOURCE_EXTENSIONS.contains(&e.to_string_lossy().to_ascii_lowercase().as_str())
        }) {
            out.push(i);
        }
    }
    out
}

fn scan_commands(
    line: &str,
    mut cwd: String,
    opts: &GenerateOptions,
    report: &mut GenerateReport,
    mut emit: impl FnMut(CdbEntry),
) {
    let mut open = 0;
    for command in split_subcommands(line) {
        let mut command = command.trim();
        while let Some(rest) = command.strip_prefix('(') {
            (command, open) = (rest.trim_start(), open + 1);
        }
        while let Some(rest) = command.strip_suffix(')').filter(|_| open > 0) {
            (command, open) = (rest.trim_end(), open - 1);
        }
        let words = program_words(compdb::split_command(command));
        let Some(program) = words.first() else {
            continue;
        };
        if program == "cd" {
            if let Some(dir) = words.get(1) {
                cwd = join(&cwd, dir);
                report.dir_changes += 1;
            }
            continue;
        }
        let found = if is_compiler(&tool_name(program)) {
            compile_entries(words, &cwd, opts)
        } else {
            Vec::new()
        };
        if found.is_empty() {
            report.skipped_non_compile += 1;
        }
        for e in found {
            emit(e);
        }
    }
}

/// The compile commands of a `make -n` (better `make -n -w`) log, in the log's order and each
/// once. An error when the log has none.
pub fn generate_from_str(
    log: &str,
    opts: &GenerateOptions,
) -> anyhow::Result<(Vec<CdbEntry>, GenerateReport)> {
    let log = log.replace("\\\r\n", "").replace("\\\n", "");
    let initial = if opts.initial_dir.is_absolute() {
        opts.initial_dir.clone()
    } else {
        opts.root.join(&opts.initial_dir)
    };
    let base_dir = join(&initial.to_string_lossy(), "");
    let mut stack = vec![base_dir.clone()];
    let mut entries: Vec<CdbEntry> = Vec::new();
    let mut seen = HashSet::new();
    let mut report = GenerateReport::default();
    for line in log.lines().map(str::trim).filter(|l| !l.is_empty()) {
        report.lines_scanned += 1;
        if let Some((enter, dir)) = directory_note(line) {
            report.dir_changes += 1;
            if enter {
                stack.push(join(&stack[stack.len() - 1], dir));
            } else if stack.len() > 1 {
                stack.pop();
            }
            continue;
        }
        if let Some(re) = &opts.dir_marker
            && let Some(caps) = re.captures(line)
            && let Some(m) = caps.get(1)
        {
            let dir = m.as_str().trim().trim_matches(['`', '\'', '"']);
            *stack.last_mut().expect("initial directory") = join(&base_dir, dir);
            report.dir_changes += 1;
            continue;
        }

        scan_commands(
            line,
            stack[stack.len() - 1].clone(),
            opts,
            &mut report,
            |e| {
                if seen.insert(e.clone()) {
                    entries.push(e);
                }
            },
        );
    }
    if entries.is_empty() {
        bail!(
            "컴파일 명령을 찾지 못함 (lines_scanned={})",
            report.lines_scanned
        );
    }
    if report.dir_changes == 0 && entries.iter().any(|e| !is_absolute(&e.file)) {
        report.warnings.push(
            "디렉터리 이동 표시(Entering directory / cd / --dir-marker)를 찾지 못함 — 서브디렉터리 빌드라면 --dir-marker 또는 make -w를 확인하세요".into(),
        );
    }
    report.entries = entries.len();
    let files: BTreeSet<String> = (entries.iter())
        .map(|e| join(&e.directory, &e.file))
        .collect();
    report.unique_files = files.len();
    Ok((entries, report))
}

/// One entry per source file of the compiler command `args` run in `cwd`; none when it does not
/// compile (no `-c`, no source file).
fn compile_entries(args: Vec<String>, cwd: &str, opts: &GenerateOptions) -> Vec<CdbEntry> {
    let msvc = compdb::is_msvc(&args);
    let syntax = if msvc { Syntax::Windows } else { Syntax::Gnu };
    let directory = opts.path_map.apply_str(cwd);
    let mut args = compdb::expand_response_files(args, Path::new(&directory), syntax);
    let sources = source_files(&args);
    let compiles = (args.iter().skip(1)).any(|a| a == "-c" || (msvc && a == "/c"));
    if !compiles || sources.is_empty() {
        return Vec::new();
    }
    args.extend(opts.extra_args.iter().cloned());
    compdb::map_arg_paths(&mut args, &opts.path_map);
    let output = compdb::extract_output(None, &args).map(|o| o.to_string_lossy().into_owned());
    (sources.iter())
        .map(|&i| CdbEntry {
            directory: directory.clone(),
            file: args[i].clone(),
            output: output.clone(),
            arguments: args.clone(),
        })
        .collect()
}

/// What a `compile_commands.json` holds: files compiled more than once, missing, or outside
/// `root`, and how many commands each compiler and language standard has.
pub fn audit(path: &Path, root: Option<&Path>, path_map: &PathMap) -> anyhow::Result<AuditReport> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("{} 읽기 실패", path.display()))?;
    let entries: Vec<compdb::Entry> = serde_json::from_str(&text)
        .with_context(|| format!("{} 형식 오류 (JSON compilation database)", path.display()))?;
    if entries.is_empty() {
        bail!("{}: 항목이 없음", path.display());
    }
    let base = path.parent().unwrap_or(Path::new("."));
    let root = root.map(|r| crate::paths::normalize_path(r, true));
    let mut report = AuditReport {
        total_entries: entries.len(),
        ..AuditReport::default()
    };
    let mut files: BTreeMap<PathBuf, usize> = BTreeMap::new();
    for e in entries {
        let dir = path_map.apply_path(&e.directory);
        let dir = if dir.is_absolute() {
            dir
        } else {
            base.join(dir)
        };
        let file = dir.join(path_map.apply_path(&e.file));
        *files
            .entry(crate::paths::normalize_path(&file, true))
            .or_default() += 1;
        let args = e.arguments.unwrap_or_else(|| {
            let command = e.command.unwrap_or_default();
            match compdb::command_syntax(&command) {
                Syntax::Gnu => compdb::split_command(&command),
                Syntax::Windows => compdb::split_windows(&command),
            }
        });
        let compiler = args.first().map(|c| tool_name(c)).unwrap_or_default();
        *report.compilers.entry(compiler).or_default() += 1;
        let standard = args.iter().rev().find_map(|a| {
            a.strip_prefix("-std=")
                .or_else(|| a.strip_prefix("/std:"))
                .or_else(|| a.strip_prefix("-std:"))
        });
        *report
            .standards
            .entry(standard.unwrap_or("default").to_string())
            .or_default() += 1;
    }
    report.unique_files = files.len();
    let note = |count: &mut usize, sample: &mut Vec<String>, file: &Path| {
        *count += 1;
        if sample.len() < SAMPLE {
            sample.push(file.to_string_lossy().replace('\\', "/"));
        }
    };
    for (file, commands) in &files {
        if *commands > 1 {
            note(
                &mut report.duplicate_files,
                &mut report.duplicate_sample,
                file,
            );
        }
        if !file.exists() {
            note(&mut report.missing_files, &mut report.missing_sample, file);
        }
        if root
            .as_ref()
            .is_some_and(|r| !crate::paths::within(file, r))
        {
            note(&mut report.outside_repo, &mut report.outside_sample, file);
        }
    }
    Ok(report)
}
