//! GNU make `-n` build log -> `compile_commands.json` generator & CDB auditor (B5).
//! Implemented in Wave 3B Track 3B-2.
use crate::compdb::{self, Syntax};
use crate::parse::{self, Scope, Unit};
use crate::vfs::PathMap;
use crate::worker::ReplyHead;
use anyhow::{Context, bail};
use regex::Regex;
use serde::Serialize;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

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
    /// what is wrong with the commands, by class (`--semantic`)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<AuditIssue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semantic: Option<SemanticReport>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueClass {
    /// a `-D` whose value was split at a space, or whose name has one
    WhitespaceMacro,
    /// quotes of a shell left in the words, or a command with an open quote
    ShellQuote,
    /// an object, a library, an assembly file or a stray word where a source file is read
    NonSourceInput,
    /// a C standard for C++ or a C++ one for C
    LangStdMismatch,
    /// the builtin headers of GCC or of another clang in the search path
    ResourceHeaderCollision,
    /// OpenMP the parsing clang does not have
    OpenmpIssue,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditIssue {
    pub class: IssueClass,
    pub count: usize,
    /// a parse of one of the files showed it
    pub confirmed_by_semantic: bool,
    pub sample: Vec<IssueSample>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueSample {
    pub file: String,
    pub detail: String,
}

/// What parsing a few units of each configuration told.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SemanticReport {
    pub units: usize,
    /// sets of units with the same compiler, language, folder and options
    pub config_groups: usize,
    pub sampled_units: usize,
    pub clean_units: usize,
    pub error_units: usize,
    pub failed_units: usize,
    /// the units with errors, each with the first
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sample: Vec<IssueSample>,
}

pub struct AuditOptions<'a> {
    pub path: &'a Path,
    /// files outside it are counted
    pub root: Option<&'a Path>,
    pub path_map: &'a PathMap,
    /// checks the commands too, and parses a few units
    pub semantic: Option<SemanticOptions<'a>>,
}

pub struct SemanticOptions<'a> {
    pub scope: Scope,
    /// units parsed of each configuration
    pub sample_by_config: usize,
    /// units parsed in all
    pub max_samples: Option<usize>,
    pub jobs: usize,
    /// starts the processes that parse; none parses here
    pub worker: Option<&'a crate::WorkerCommand>,
}

const SAMPLE: usize = 20;
const COMPILERS: [&str; 8] = [
    "gcc", "g++", "cc", "c++", "clang", "clang++", "cl", "clang-cl",
];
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
    let at = crate::compdb::program_start(&words);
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
    audit_with(&AuditOptions {
        path,
        root,
        path_map,
        semantic: None,
    })
}

/// [`audit`], with `semantic` also what is wrong with the commands.
pub fn audit_with(opts: &AuditOptions) -> anyhow::Result<AuditReport> {
    let (path, root, path_map) = (opts.path, opts.root, opts.path_map);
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
    let mut found = Findings::default();
    for e in entries {
        let dir = path_map.apply_path(&e.directory);
        let dir = if dir.is_absolute() {
            dir
        } else {
            base.join(dir)
        };
        let file = dir.join(path_map.apply_path(&e.file));
        if let Some(s) = &opts.semantic {
            check_entry(&e, &dir, &shown(&s.scope, &file), &mut found);
        }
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
    if let Some(s) = &opts.semantic {
        let units = compdb::read_with_options(path, path_map, s.scope.symlinks_keep)?;
        report.semantic = Some(check_units(&units, s, &mut found)?);
        report.issues = found.issues();
    }
    Ok(report)
}

/// The issues by class, file and what is wrong, each with whether a parse showed it.
#[derive(Default)]
struct Findings(BTreeMap<(IssueClass, String, String), bool>);

impl Findings {
    fn add(&mut self, class: IssueClass, file: &str, detail: String) {
        self.0.entry((class, file.into(), detail)).or_default();
    }

    /// A parse of `file` showed `class`: what is known of it, else `detail`, is confirmed.
    fn confirm(&mut self, class: IssueClass, file: &str, detail: &str) {
        let mut known = false;
        for ((c, f, _), confirmed) in &mut self.0 {
            if *c == class && f == file {
                (*confirmed, known) = (true, true);
            }
        }
        if !known {
            let detail = detail.to_owned();
            self.0.insert((class, file.into(), detail), true);
        }
    }

    fn issues(self) -> Vec<AuditIssue> {
        let mut issues: Vec<AuditIssue> = Vec::new();
        for ((class, file, detail), confirmed) in self.0 {
            if issues.last().is_none_or(|i| i.class != class) {
                issues.push(AuditIssue {
                    class,
                    count: 0,
                    confirmed_by_semantic: false,
                    sample: Vec::new(),
                });
            }
            let issue = issues.last_mut().expect("pushed");
            issue.count += 1;
            issue.confirmed_by_semantic |= confirmed;
            if issue.sample.len() < SAMPLE {
                issue.sample.push(IssueSample { file, detail });
            }
        }
        issues
    }
}

fn shown(scope: &Scope, file: &Path) -> String {
    let outside = || {
        let file = scope.normalize(file);
        file.to_string_lossy().replace('\\', "/")
    };
    scope.relative(file).unwrap_or_else(outside)
}

/// What no compiler reads as C or C++ by its name.
const NON_SOURCE_EXTENSIONS: [&str; 12] = [
    "a", "o", "obj", "so", "dylib", "dll", "lib", "lo", "la", "s", "asm", "rc",
];
/// path options that a quoted value may be joined to, those of the files written too
const PATH_OPTIONS: [&str; 11] = [
    "-isystem",
    "-iquote",
    "-idirafter",
    "-include",
    "--sysroot=",
    "-I",
    "-L",
    "-o",
    "-MF",
    "-MT",
    "-MQ",
];
/// the same of an MSVC command
const MSVC_PATH_OPTIONS: [&str; 14] = [
    "external:I",
    "imsvc",
    "FI",
    "Fo:",
    "Fd:",
    "Fe:",
    "Fp:",
    "Fo",
    "Fd",
    "Fe",
    "Fp",
    "I",
    "D",
    "U",
];
/// options other than [`VALUE_OPTIONS`] whose next word is their value
const OTHER_VALUE_OPTIONS: [&str; 17] = [
    "--param",
    "-L",
    "-l",
    "-T",
    "-u",
    "-z",
    "-G",
    "-A",
    "-MJ",
    "-framework",
    "-imultilib",
    "-iprefix",
    "-iwithprefix",
    "-iwithprefixbefore",
    "-dumpbase",
    "-dumpdir",
    "--serialize-diagnostics",
];

/// The language the last `-x` names.
fn explicit_lang(args: &[String]) -> Option<&str> {
    let mut last_first = args.iter().enumerate().rev();
    last_first.find_map(|(i, a)| match a.strip_prefix("-x")? {
        "" => args.get(i + 1).map(String::as_str),
        lang => Some(lang),
    })
}

/// Whether the file compiled is no source file by its name and no `-x` says it is one.
fn non_source(file: &Path, args: &[String]) -> bool {
    let ext = file.extension().map(|e| e.to_string_lossy().to_lowercase());
    ext.is_some_and(|e| NON_SOURCE_EXTENSIONS.contains(&e.as_str()))
        && !matches!(explicit_lang(args), Some("c" | "c++"))
}

/// Whether a word of `arguments`, of an MSVC command or not, still has the quotes a shell takes off.
/// A macro's value may be a string or a character (`-DMSG="a b"`), whose first quote no `\` stands
/// before, but its name is in none (`-D"NAME=1"`).
fn leftover_quotes(word: &str, msvc: bool) -> bool {
    let of_msvc = || {
        let option = word.strip_prefix(['/', '-']).filter(|_| msvc)?;
        (MSVC_PATH_OPTIONS.iter()).find_map(|o| option.strip_prefix(o))
    };
    let option = PATH_OPTIONS.iter().chain(&["-D", "-U"]);
    let value = (option.into_iter())
        .find_map(|o| word.strip_prefix(o))
        .or_else(of_msvc)
        .unwrap_or(word);
    let wrapped = |q: char| value.len() > 1 && value.starts_with(q) && value.ends_with(q);
    let escaped = (word.find('"')).is_some_and(|i| word[..i].ends_with('\\'));
    wrapped('"') || wrapped('\'') || escaped
}

/// Whether a quote of `command` is not closed. Only a Unix shell reads `'` as one.
fn open_quote(command: &str, syntax: Syntax) -> bool {
    let mut quote = None;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        match (c, quote) {
            ('\\', q) if q != Some('\'') => drop(chars.next()),
            (c, Some(q)) if c == q => quote = None,
            ('"', None) => quote = Some(c),
            ('\'', None) if matches!(syntax, Syntax::Gnu) => quote = Some(c),
            _ => {}
        }
    }
    quote.is_some()
}

/// The checks of a command run in `dir`: of its quotes as it is written, and of its macros and its
/// file with what its response files say.
fn check_entry(e: &compdb::Entry, dir: &Path, file: &str, found: &mut Findings) {
    let (words, syntax) = if let Some(words) = &e.arguments {
        let run = compdb::strip_wrappers(words.clone());
        let msvc = compdb::is_msvc(&run);
        for w in words.iter().filter(|w| leftover_quotes(w, msvc)) {
            found.add(IssueClass::ShellQuote, file, w.clone());
        }
        let syntax = (run.first()).map_or(Syntax::Gnu, |c| compdb::compiler_syntax(c));
        (run, syntax)
    } else {
        let command = e.command.as_deref().unwrap_or_default();
        let syntax = compdb::command_syntax(command);
        let split = match syntax {
            Syntax::Gnu => compdb::split_command(command),
            Syntax::Windows => compdb::split_windows(command),
        };
        if open_quote(command, syntax) {
            found.add(IssueClass::ShellQuote, file, "닫히지 않은 따옴표".into());
        }
        (compdb::strip_wrappers(split), syntax)
    };
    let mut words = compdb::expand_response_files(words, dir, syntax);
    let msvc = compdb::is_msvc(&words);
    for (i, w) in words.iter().enumerate().skip(1) {
        let define = w.strip_prefix("-D").map(|v| ("-D", v));
        // `/Data/a b.c` is a path
        let slash = || {
            let value = w.strip_prefix("/D").filter(|_| msvc)?;
            let name = value.split('=').next()?;
            (!name.contains('/')).then_some(("/D", value))
        };
        let (option, value) = match define.or_else(slash) {
            Some((option, "")) => (option, words.get(i + 1).map_or("", String::as_str)),
            Some(define) => define,
            None => continue,
        };
        // the parameters of a macro may have spaces, and one around the name is no part of it
        let ends = |c| matches!(c, '=' | '(') || (msvc && c == '#');
        let name = value.split(ends).next().unwrap_or_default().trim();
        if name.contains(char::is_whitespace) {
            found.add(
                IssueClass::WhitespaceMacro,
                file,
                format!("{option}{value}"),
            );
        }
    }
    if msvc {
        words = compdb::msvc_to_clang(&words, &e.file);
    }
    if non_source(&e.file, &words) {
        let name = e.file.file_name().unwrap_or_default();
        let name = name.to_string_lossy().into_owned();
        found.add(IssueClass::NonSourceInput, file, name);
    }
}

/// The words of a command that are neither an option, an option's value nor the source file, and
/// whether each is right after a `-D` option.
fn stray_words(unit: &Unit) -> Vec<(String, bool)> {
    let extra = parse::extra_positionals_for_audit(unit);
    let (args, mut left, mut out) = (&unit.args, extra.iter().peekable(), Vec::new());
    for (i, w) in args.iter().enumerate().skip(1) {
        let before = args[i - 1].as_str();
        if left.peek() != Some(&w) || VALUE_OPTIONS.contains(&before) {
            continue;
        }
        left.next();
        if !OTHER_VALUE_OPTIONS.contains(&before) {
            let joined = before.len() > 2 && before.starts_with("-D");
            out.push((w.clone(), joined || (i > 1 && args[i - 2] == "-D")));
        }
    }
    out
}

/// The language and the `-std=` that do not go together in the arguments libclang gets.
fn std_mismatch(file: &Path, args: &[String]) -> Option<String> {
    let std = (args.iter().rev())
        .find_map(|a| a.strip_prefix("-std=").or_else(|| a.strip_prefix("--std=")))?;
    let lang = explicit_lang(args);
    // Objective-C takes the C standards, but libclang's language of it is not C
    let objective_c = lang.map_or(file.extension().is_some_and(|e| e == "m"), |l| {
        matches!(l, "objective-c" | "objective-c-header")
    });
    if objective_c || lang.is_some_and(|l| l.starts_with("assembler")) {
        return None;
    }
    let cpp_std = std.starts_with("c++") || std.starts_with("gnu++");
    let c_std = !cpp_std && ["c", "gnu", "iso9899:"].iter().any(|p| std.starts_with(p));
    match parse::is_c(file, args) {
        true if cpp_std => Some(format!("C: -std={std}")),
        false if c_std => Some(format!("C++: -std={std}")),
        _ => None,
    }
}

/// The folders `args` search for headers, that of a `-resource-dir` too, each with the words that
/// name it.
fn search_dirs(args: &[String]) -> Vec<(Range<usize>, String)> {
    const SEARCH: [&str; 5] = ["-I", "-isystem", "-isystem-after", "-iquote", "-idirafter"];
    let mut out = Vec::new();
    for (i, a) in args.iter().enumerate() {
        let next = || args.get(i + 1).map(String::as_str);
        let (words, dir) = if SEARCH.contains(&a.as_str()) {
            (2, next().map(str::to_owned))
        } else if a == "-resource-dir" {
            (2, next().map(|d| format!("{d}/include")))
        } else {
            let dir = a.strip_prefix("-resource-dir=");
            (1, dir.map(|d| format!("{d}/include")))
        };
        if let Some(dir) = dir {
            let dir = dir.replace('\\', "/");
            out.push((i..i + words, dir.trim_end_matches('/').to_owned()));
        }
    }
    out
}

/// The folders in `args` with the builtin headers of GCC or of a clang other than `active`'s, and
/// whether that is certain: not of a clang when `active` is not known.
fn builtin_dirs(args: &[String], active: Option<&Path>) -> Vec<(String, bool)> {
    static GCC: LazyLock<Regex> =
        LazyLock::new(|| Regex::new("/lib[^/]*/gcc/.+/include(-fixed)?$").expect("regex"));
    static CLANG: LazyLock<Regex> =
        LazyLock::new(|| Regex::new("^(.*/lib[^/]*/clang/[^/]+)/include$").expect("regex"));
    let mut out = Vec::new();
    for (_, dir) in search_dirs(args) {
        if GCC.is_match(&dir) {
            out.push((dir, true));
        } else if let Some(of) = CLANG.captures(&dir) {
            let same =
                |a: &Path| crate::paths::canonical(a) == crate::paths::canonical(of[1].as_ref());
            if !active.is_some_and(same) {
                out.push((dir, active.is_some()));
            }
        }
    }
    out
}

/// `unit` without `dirs` in its search path, the rest of its options as they are.
fn without_dirs(unit: &Unit, scope: &Scope, dirs: &[(String, bool)]) -> Unit {
    // the resource folder of the scope is no option of the command
    let scope = Scope {
        clang_resource_dir: None,
        ..scope.clone()
    };
    let mut args = parse::clang_args_for_scope(unit, &scope);
    for (words, dir) in search_dirs(&args).into_iter().rev() {
        if dirs.iter().any(|(d, _)| *d == dir) {
            args.drain(words);
        }
    }
    args.splice(..0, unit.args.first().cloned());
    Unit {
        args,
        ..unit.clone()
    }
}

/// Whether `args`, as libclang gets them, name a path in the folder of the command: the search
/// folders are absolute by now, but not every option's path, and not what goes to the frontend or
/// the preprocessor past the driver (`-Xclang`, `-Wp,`).
fn names_relative_path(args: &[String]) -> bool {
    const PATHS: [&str; 8] = [
        "-include-pch",
        "-include",
        "-imacros",
        "-isystem-after",
        "-isystem",
        "-iquote",
        "-idirafter",
        "-I",
    ];
    // their value is a path also when it is a bare name
    const PATH_VALUES: [&str; 3] = [
        "-fmodule-map-file",
        "-fmodule-file",
        "-fprebuilt-module-path",
    ];
    let mut words: Vec<&str> = Vec::new();
    for a in args {
        match a.strip_prefix("-Wp,") {
            Some(list) => words.extend(list.split(',')),
            None if a == "-Xclang" || a == "-Xpreprocessor" => {}
            None => words.push(a),
        }
    }
    words.iter().enumerate().any(|(i, w)| {
        let before = i.checked_sub(1).map_or("", |b| words[b]);
        if PATHS.contains(&before) {
            return !is_absolute(w);
        }
        if before == "-D" || w.starts_with("-D") || PATHS.contains(w) {
            return false;
        }
        if let Some(path) = PATHS.iter().find_map(|o| w.strip_prefix(o)) {
            return !is_absolute(path);
        }
        // of any other option, a value that reads as a path
        let (option, value) = w.split_once('=').unwrap_or(("", w));
        let path = PATH_VALUES.contains(&option) || value.contains(['/', '\\']);
        !value.starts_with('-') && path && !is_absolute(value)
    })
}

/// The units of each configuration, sorted, the configuration of the most units first.
fn config_groups(units: &[Unit], usable: &[usize], scope: &Scope) -> Vec<Vec<usize>> {
    let mut groups: BTreeMap<_, Vec<usize>> = BTreeMap::new();
    for &i in usable {
        let u = &units[i];
        let args = parse::clang_args_for_scope(u, scope);
        let driver = u.args.first().map(|a| tool_name(a));
        let key = (
            driver,
            parse::is_c(&u.file, &args),
            names_relative_path(&args).then_some(&u.dir),
            args,
        );
        groups.entry(key).or_default().push(i);
    }
    let mut groups: Vec<Vec<usize>> = groups.into_values().collect();
    for g in &mut groups {
        g.sort_by_key(|&i| (&units[i].file, &units[i].args, &units[i].dir));
    }
    // stable: groups of one size stay in the order of their configurations
    groups.sort_by_key(|g| Reverse(g.len()));
    groups
}

/// The checks of the commands as a build reads them, then of what a few of them parse to.
fn check_units(
    units: &[Unit],
    opts: &SemanticOptions,
    found: &mut Findings,
) -> anyhow::Result<SemanticReport> {
    let scope = &opts.scope;
    let active = (scope.clang_resource_dir.clone()).or_else(parse::detect_resource_dir);
    let names: Vec<String> = units.iter().map(|u| shown(scope, &u.file)).collect();
    let mut builtin = Vec::new();
    let mut usable = Vec::new();
    for (i, (u, name)) in units.iter().zip(&names).enumerate() {
        // one with its quotes left is told as that
        let strays = stray_words(u).into_iter();
        for (word, after_define) in strays.filter(|(w, _)| !leftover_quotes(w, false)) {
            let class = if after_define && !u.dir.join(&word).exists() {
                IssueClass::WhitespaceMacro
            } else {
                IssueClass::NonSourceInput
            };
            found.add(class, name, word);
        }
        let args = parse::clang_args_for_scope(u, scope);
        let dirs = builtin_dirs(&args, active.as_deref());
        for (dir, _) in dirs.iter().filter(|(_, certain)| *certain) {
            found.add(IssueClass::ResourceHeaderCollision, name, dir.clone());
        }
        builtin.push(dirs);
        if non_source(&u.file, &u.args) {
            continue;
        }
        if let Some(detail) = std_mismatch(&u.file, &args) {
            found.add(IssueClass::LangStdMismatch, name, detail);
        }
        if u.file.is_file() {
            usable.push(i);
        }
    }

    let groups = config_groups(units, &usable, scope);
    let ranks = opts
        .sample_by_config
        .min(groups.first().map_or(0, Vec::len));
    // the first of each group, then the second of each
    let mut picked: Vec<(usize, usize)> = (0..ranks)
        .flat_map(|rank| {
            let of = move |(g, units): (usize, &Vec<usize>)| Some((g, *units.get(rank)?));
            groups.iter().enumerate().filter_map(of)
        })
        .collect();
    picked.truncate(opts.max_samples.unwrap_or(usize::MAX));
    let mut report = SemanticReport {
        units: units.len(),
        config_groups: groups.len(),
        sampled_units: picked.len(),
        ..SemanticReport::default()
    };
    let sampled: Vec<Unit> = picked.iter().map(|&(_, i)| units[i].clone()).collect();
    // as a build does, but for each configuration: one with no answer is parsed as one that needs
    // it, and fails as that
    let needs: Vec<bool> = if scope.clang_resource_dir.is_none() {
        let mut firsts = HashMap::new();
        for (k, &(g, _)) in picked.iter().enumerate() {
            firsts.entry(g).or_insert(k);
        }
        let (of, probes): (Vec<usize>, Vec<Unit>) =
            (firsts.into_iter().map(|(g, k)| (g, sampled[k].clone()))).unzip();
        let answers = opts.resource_needs(&probes)?;
        let answers: HashMap<_, _> = of.into_iter().zip(answers).collect();
        (picked.iter())
            .map(|(g, _)| answers[g].unwrap_or(true))
            .collect()
    } else {
        vec![false; sampled.len()]
    };
    let heads = opts.parse(&sampled, &needs, active.as_deref())?;
    let mut suspects = Vec::new();
    let mut sources = SourceLines::new();
    for (k, (&(_, i), head)) in picked.iter().zip(heads).enumerate() {
        let name = &names[i];
        let said = said(&head);
        let mut issues = semantic_issues(&said);
        if issues.iter().all(|(c, _)| *c != IssueClass::OpenmpIssue) {
            let mut errors = head.diagnostics.iter();
            let of_directive = errors.find(|d| of_openmp_directive(scope, d, &mut sources));
            issues.extend(of_directive.map(|d| (IssueClass::OpenmpIssue, &*d.message)));
        }
        for (class, text) in issues {
            found.confirm(class, name, text);
        }
        if !builtin[i].is_empty() {
            let trouble = builtin_trouble(scope, &builtin[i], &said);
            suspects.push((k, i, trouble));
        }
        match (&head.failed, head.error_count) {
            (Some(_), _) => report.failed_units += 1,
            (None, 0) => {
                report.clean_units += 1;
                continue;
            }
            _ => report.error_units += 1,
        }
        if report.sample.len() < SAMPLE {
            let error = head.failed.or(head.errors.into_iter().next());
            report.sample.push(IssueSample {
                file: name.clone(),
                detail: error.unwrap_or_default(),
            });
        }
    }
    for (i, text) in opts.collisions(units, &builtin, suspects, &needs, active.as_deref())? {
        let detail = format!("{}: {text}", builtin[i][0].0);
        found.confirm(IssueClass::ResourceHeaderCollision, &names[i], &detail);
    }
    Ok(report)
}

/// An error of a parse: the file it is in and what it says.
type Said = (String, String);

/// A sampled unit with builtin headers of another compiler in its search path: its place among the
/// samples and among the units, and its errors that may come of them ([`builtin_trouble`]).
type Suspect = (usize, usize, Vec<Said>);

impl SemanticOptions<'_> {
    /// Whether each unit finds no builtin headers ([`crate::worker::resource_needs`]).
    fn resource_needs(&self, units: &[Unit]) -> anyhow::Result<Vec<Option<bool>>> {
        crate::worker::resource_needs(self.worker, self.jobs, units, self.scope.force_cpp)
    }

    /// Parses `units`, those that `needs` says so with the builtin headers in `resource`.
    fn parse(
        &self,
        units: &[Unit],
        needs: &[bool],
        resource: Option<&Path>,
    ) -> anyhow::Result<Vec<ReplyHead>> {
        let mut heads: Vec<_> = units.iter().map(|_| None).collect();
        for with in [false, true] {
            let (at, units): (Vec<usize>, Vec<Unit>) = (units.iter().enumerate())
                .filter(|(k, _)| needs[*k] == with)
                .map(|(k, u)| (k, u.clone()))
                .unzip();
            if units.is_empty() {
                continue;
            }
            let mut scope = self.scope.clone();
            if with {
                scope.clang_resource_dir = resource.map(Path::to_path_buf);
            }
            crate::worker::run(
                &scope,
                &units,
                &vec![true; units.len()],
                self.jobs,
                self.worker,
                None,
                None,
                None,
                crate::worker::Out::Heads(&mut |k, head| heads[at[k]] = Some(head)),
                &mut |_| {},
                None,
            )?;
        }
        (heads.into_iter())
            .map(|head| head.context("파싱 결과가 모자람"))
            .collect()
    }

    /// The suspects whose trouble goes when the folders `builtin` has of them, and nothing else, are
    /// left out of their search path, each with what it was.
    fn collisions(
        &self,
        units: &[Unit],
        builtin: &[Vec<(String, bool)>],
        suspects: Vec<Suspect>,
        needs: &[bool],
        resource: Option<&Path>,
    ) -> anyhow::Result<Vec<(usize, String)>> {
        let clean = |i: usize| without_dirs(&units[i], &self.scope, &builtin[i]);
        let (told, silent): (Vec<_>, Vec<_>) =
            (suspects.into_iter()).partition(|(_, _, trouble)| !trouble.is_empty());
        let mut out = Vec::new();

        let cleaned: Vec<Unit> = told.iter().map(|&(_, i, _)| clean(i)).collect();
        let needs: Vec<bool> = told.iter().map(|&(k, _, _)| needs[k]).collect();
        let heads = self.parse(&cleaned, &needs, resource)?;
        for ((_, i, trouble), head) in told.into_iter().zip(heads) {
            // a parse that failed as a whole says nothing of its headers
            let still = said(&head);
            let gone = |t: &Said| !still.contains(t);
            if head.failed.is_none()
                && let Some((_, text)) = trouble.into_iter().find(gone)
            {
                out.push((i, text));
            }
        }

        // a unit that includes none of them says nothing: are they found at all?
        let pairs: Vec<Unit> = (silent.iter())
            .flat_map(|&(_, i, _)| [units[i].clone(), clean(i)])
            .collect();
        let answers = self.resource_needs(&pairs)?;
        for (&(_, i, _), found) in silent.iter().zip(answers.chunks(2)) {
            if found == [Some(true), Some(false)] {
                out.push((i, "stddef.h, stdarg.h를 찾지 못함".into()));
            }
        }
        Ok(out)
    }
}

fn said(head: &ReplyHead) -> Vec<Said> {
    (head.diagnostics.iter())
        .map(|d| (d.file.clone(), d.message.clone()))
        .chain(head.failed.iter().map(|f| (String::new(), f.clone())))
        .collect()
}

/// The issues the errors of a parse (file and message) tell of, each with the first such message.
fn semantic_issues(said: &[Said]) -> Vec<(IssueClass, &str)> {
    static STD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            "invalid argument '-std=[^']*' not allowed with|unknown type name '(class|namespace)'",
        )
        .expect("regex")
    });
    static OPENMP: LazyLock<Regex> = LazyLock::new(|| {
        // clang writes OpenMP so; a name in the code may have it in any other case
        Regex::new(
            "'omp\\.h' file not found|unsupported (option|argument) .*[-/ ]f?openmp|#pragma omp\\b|'omp (parallel|for|simd|sections|section|single|master|masked|critical|barrier|taskwait|taskgroup|atomic|flush|ordered|task|taskloop|target|teams|distribute|cancel|cancellation|declare|threadprivate|loop|scope|depobj|scan|tile|unroll|nothing|error|assume|metadirective|requires|allocate|dispatch)[a-z ]*' (directive|construct|region|clause|cannot|is not|must|may)|\\bOpenMP (directive|clause|construct|region|loop|version|executable|target|offloading|for loop|simd region|structured block)|\\bthe statement for 'atomic\\b|\\bmust have explicitly specified data sharing attributes\\b",
        )
        .expect("regex")
    });
    let classes = [
        (IssueClass::LangStdMismatch, &STD),
        (IssueClass::OpenmpIssue, &OPENMP),
    ];
    let first = |re: &Regex| {
        let mut messages = said.iter().map(|(_, m)| m.as_str());
        messages.find(|m| re.is_match(m))
    };
    (classes.into_iter())
        .filter_map(|(class, re)| Some((class, first(re)?)))
        .collect()
}

/// The lines of the files that errors are in, each file read once; none of one that cannot be read.
type SourceLines = HashMap<PathBuf, Option<Vec<String>>>;

/// Whether an error is in a `#pragma omp` line, for those whose message does not say OpenMP
/// (`argument to 'num_threads' clause must be …`), or about the form of the statement after it. A
/// name that the code does not have is no matter of OpenMP's there either.
fn of_openmp_directive(scope: &Scope, d: &parse::DiagRecord, sources: &mut SourceLines) -> bool {
    static DIRECTIVE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s*#\s*pragma\s+omp\b").expect("regex"));
    // what clang says of a loop's variable for a directive alone
    static STATEMENT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new("^variable must be of integer or (pointer|random access iterator) type")
            .expect("regex")
    });
    if d.category != "other" || d.file.is_empty() {
        return false;
    }
    let (overlay, roots) = (scope.overlay.as_deref(), &scope.include_roots);
    let file = crate::vfs::resolve_relative(&scope.root, overlay, roots, &d.file);
    let lines = sources.entry(file).or_insert_with_key(|file| {
        let text = std::fs::read(file).ok()?;
        let text = String::from_utf8_lossy(&text);
        Some(text.lines().map(str::to_owned).collect())
    });
    let Some(lines) = lines else { return false };
    let Some(at) = (d.line as usize)
        .checked_sub(1)
        .filter(|&i| i < lines.len())
    else {
        return false;
    };
    let directive = |at: usize| {
        // the directive may go on over lines that end with a `\`
        let ended = (lines[..at].iter()).rposition(|l| !l.trim_end().ends_with('\\'));
        DIRECTIVE.is_match(&lines[ended.map_or(0, |i| i + 1)])
    };
    directive(at)
        || STATEMENT.is_match(&d.message)
            && (code_before(lines, at).is_some_and(directive)
                || enclosing_for_header(lines, at)
                    .and_then(|header| code_before(lines, header))
                    .is_some_and(directive))
}

/// Strips leading whitespace and inline `/* ... */` block comments from a single line.
fn strip_leading_block_comments(mut s: &str) -> &str {
    loop {
        s = s.trim_start();
        let Some(rest) = s.strip_prefix("/*") else {
            return s;
        };
        let Some(end) = rest.find("*/") else {
            return s;
        };
        s = &rest[end + 2..];
    }
}

/// Whether `line` starts a `for` loop header (`for (...)`, `/* ... */ for (...)`, or multiline `for\n(`).
fn is_for_start(line: &str) -> bool {
    let trimmed = strip_leading_block_comments(line);
    trimmed.strip_prefix("for").is_some_and(|rest| {
        rest.is_empty() || rest.starts_with(|c: char| c.is_whitespace() || c == '(')
    })
}

/// Finds the `for` header line enclosing `at` (either `at` itself or an earlier line of a
/// multiline `for (...)` header with no intervening block/directive boundary).
fn enclosing_for_header(lines: &[String], at: usize) -> Option<usize> {
    if is_for_start(&lines[at]) {
        return Some(at);
    }
    let mut cur = at;
    for _ in 0..32 {
        cur = code_before(lines, cur)?;
        let line = lines[cur].trim();
        if line.starts_with('#') || line.contains('{') || line.contains('}') {
            return None;
        }
        if is_for_start(line) {
            return Some(cur);
        }
    }
    None
}

/// The last line before `at` that is neither blank nor a comment.
fn code_before(lines: &[String], mut at: usize) -> Option<usize> {
    while at > 0 {
        at -= 1;
        let line = lines[at].trim();
        if line.ends_with("*/") {
            at = lines[..=at].iter().rposition(|l| l.contains("/*"))?;
            if !lines[at].trim_start().starts_with("/*") {
                return Some(at);
            }
        } else if !line.is_empty() && !line.starts_with("//") {
            return Some(at);
        }
    }
    None
}

/// The errors that the builtin headers in `dirs`, not those of the clang that parses, may be the
/// cause of: those in or about such headers.
fn builtin_trouble(scope: &Scope, dirs: &[(String, bool)], said: &[Said]) -> Vec<Said> {
    static BUILTIN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new("__builtin_|'(stddef|stdarg|stdint|limits|float|\\w*intrin)\\.h' file not found")
            .expect("regex")
    });
    let inside = |file: &str| {
        let dir_of = |(d, _): &(String, bool)| scope.normalize(Path::new(d));
        // a file in the repository is told relative to it
        let file = scope.root.join(file);
        dirs.iter().any(|d| file.starts_with(dir_of(d)))
    };
    (said.iter())
        .filter(|(f, m)| (!f.is_empty() && inside(f)) || BUILTIN.is_match(m))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str, files: &[(&str, &str)]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("atlas-cdb-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (name, text) in files {
            let path = dir.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        crate::paths::canonical(&dir)
    }

    #[test]
    fn openmp_is_told_by_its_diagnostics_not_by_a_name() {
        let openmp = |m: &str| {
            let said = [(String::new(), m.to_owned())];
            let found = semantic_issues(&said);
            found == [(IssueClass::OpenmpIssue, m)]
        };
        for m in [
            "'omp.h' file not found",
            "unsupported option '-fopenmp' for target 'x'",
            "unsupported argument 'libx' to option '-fopenmp='",
            "unexpected OpenMP clause 'private' in directive '#pragma omp barrier'",
            "expected an OpenMP directive",
            "statement after '#pragma omp for' must be a for loop",
            "increment expression must cause 'i' to increase on each iteration of OpenMP for loop",
            "'break' statement cannot be used in OpenMP simd region",
            "the statement for 'atomic' must be an expression statement of form '++x;'",
            "the statement for 'atomic capture' must be a compound statement of form '{v = x;}'",
            "statement in 'omp sections' directive must be enclosed into a section region",
            "variable 'x' must have explicitly specified data sharing attributes",
        ] {
            assert!(openmp(m), "{m}");
        }
        for m in [
            "use of undeclared identifier 'my_openmp_flag'",
            "use of undeclared identifier 'openmp'",
            "'openmp.h' file not found",
            "unknown type name 'OpenMP'",
            "GCC does not allow variable declarations in for loop initializers before C99",
            "address argument to atomic operation must be a pointer to _Atomic type",
            // of a directive only on the line after one
            "variable must be of integer or pointer type",
        ] {
            assert!(!openmp(m), "{m}");
        }
    }

    /// Each file is read for its first error only.
    #[test]
    fn the_lines_of_a_file_are_read_once() {
        let text = "#pragma omp parallel num_threads(0)\n{ int x = 1; }\n";
        let dir = temp("omp-lines", &[("a.c", text)]);
        let scope = Scope {
            root: dir.clone(),
            ..Scope::default()
        };
        let error = |file: &str, line| parse::DiagRecord {
            file: file.into(),
            line,
            category: "other".into(),
            ..Default::default()
        };
        let mut sources = SourceLines::new();
        assert!(!of_openmp_directive(
            &scope,
            &error("gone.c", 1),
            &mut sources
        ));
        assert!(of_openmp_directive(&scope, &error("a.c", 1), &mut sources));
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(of_openmp_directive(&scope, &error("a.c", 1), &mut sources));
        for line in [0, 2, 3] {
            assert!(!of_openmp_directive(
                &scope,
                &error("a.c", line),
                &mut sources
            ));
        }
        assert_eq!(sources.len(), 2);
    }

    #[test]
    fn quotes_left_in_an_attached_output_path_are_found() {
        for option in ["-o", "-MF", "-MT", "-MQ"] {
            for msvc in [false, true] {
                assert!(leftover_quotes(&format!("{option}\"out dir/a.o\""), msvc));
                assert!(leftover_quotes(&format!("{option}'out dir/a.o'"), msvc));
                assert!(!leftover_quotes(&format!("{option}out dir/a.o"), msvc));
            }
        }
        for option in ["Fo", "Fd", "Fe", "Fp"] {
            for word in ["/", "-"].map(|start| format!("{start}{option}")) {
                assert!(leftover_quotes(&format!("{word}\"obj dir/a.obj\""), true));
                assert!(leftover_quotes(&format!("{word}:\"obj dir/a.obj\""), true));
                assert!(!leftover_quotes(&format!("{word}obj dir/a.obj"), true));
                // a path, or no option, of another compiler
                assert!(!leftover_quotes(&format!("{word}\"a.obj\""), false));
            }
        }
        assert!(!leftover_quotes("-object-file-name=\"a\"", false));
    }

    #[test]
    fn a_path_in_the_commands_folder_is_told_by_its_option() {
        for (args, relative) in [
            (&["-imacros", "config.h"][..], true),
            (&["-imacrosconfig.h"], true),
            (&["-Xclang", "-include-pch", "-Xclang", "a.pch"], true),
            (&["-Wp,-imacros,config.h"], true),
            (&["-fmodule-map-file=sub\\m.map"], true),
            (&["-Xclang", "-fmodule-map-file=module.modulemap"], true),
            (&["-fmodule-map-file=/x/module.modulemap"], false),
            (&["-imacros", "/x/config.h", "-I", "/x"], false),
            (&["-imacros", "C:\\x\\config.h"], false),
            (&["-DA=a/b", "-D", "B=a/b", "-std=c11", "-w"], false),
            (&["-DF(a,b)=a/b", "-Wp,-DG=a/b"], false),
        ] {
            let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
            assert_eq!(names_relative_path(&args), relative, "{args:?}");
        }
    }

    /// Each configuration gets the builtin headers if its own probe asks for them.
    #[test]
    fn units_are_parsed_with_what_their_configuration_needs() {
        let text = "#include <stddef.h>\n";
        let dir = temp(
            "needs",
            &[("a.c", text), ("b.c", text), ("res/include/stddef.h", "")],
        );
        let unit = |name: &str| Unit {
            file: dir.join(name),
            dir: dir.clone(),
            args: vec!["cc".into(), "-nostdlibinc".into()],
            outputs: Vec::new(),
        };
        let options = SemanticOptions {
            scope: Scope {
                root: dir.clone(),
                clang_resource_dir: Some(dir.join("none")),
                no_ir: true,
                ..Scope::default()
            },
            sample_by_config: 1,
            max_samples: None,
            jobs: 1,
            worker: None,
        };
        let units = [unit("a.c"), unit("b.c")];
        for needs in [[false, true], [true, false], [true, true]] {
            let heads = options
                .parse(&units, &needs, Some(&dir.join("res")))
                .unwrap();
            let clean: Vec<bool> = heads.iter().map(|h| h.error_count == 0).collect();
            assert_eq!(clean, needs);
            assert_eq!((&*heads[0].file, &*heads[1].file), ("a.c", "b.c"));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
