//! GNU make `-n` build log -> `compile_commands.json` generator & CDB auditor (B5).
//! Implemented in Wave 3B Track 3B-2.
use crate::compdb::{self, Syntax};
use crate::parse::{self, Scope, Unit};
use crate::vfs::PathMap;
use anyhow::{Context, bail};
use regex::Regex;
use serde::Serialize;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashSet};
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
            check_entry(&e, &shown(&s.scope, &file), &mut found);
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
/// path options that a quoted value may be joined to
const PATH_OPTIONS: [&str; 7] = [
    "-isystem",
    "-iquote",
    "-idirafter",
    "-include",
    "--sysroot=",
    "-I",
    "-L",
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

/// Whether a word of `arguments` still has the quotes a shell takes off. A macro's value may be a
/// string or a character (`-DMSG="a b"`), whose first quote no `\` stands before.
fn leftover_quotes(word: &str) -> bool {
    let option = PATH_OPTIONS.iter().find_map(|o| word.strip_prefix(o));
    let value = option.unwrap_or(word);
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

/// The checks of a command as it is written.
fn check_entry(e: &compdb::Entry, file: &str, found: &mut Findings) {
    let split;
    let words = if let Some(words) = &e.arguments {
        for w in words.iter().filter(|w| leftover_quotes(w)) {
            found.add(IssueClass::ShellQuote, file, w.clone());
        }
        words
    } else {
        let command = e.command.as_deref().unwrap_or_default();
        let syntax = compdb::command_syntax(command);
        split = match syntax {
            Syntax::Gnu => compdb::split_command(command),
            Syntax::Windows => compdb::split_windows(command),
        };
        if open_quote(command, syntax) {
            found.add(IssueClass::ShellQuote, file, "닫히지 않은 따옴표".into());
        }
        &split
    };
    for (i, w) in words.iter().enumerate().skip(1) {
        let value = match w.strip_prefix("-D") {
            Some("") => words.get(i + 1).map_or("", String::as_str),
            Some(value) => value,
            None => continue,
        };
        // the parameters of a macro may have spaces, and one around the name is no part of it
        let name = value.split(['=', '(']).next().unwrap_or_default().trim();
        if name.contains(char::is_whitespace) {
            found.add(IssueClass::WhitespaceMacro, file, format!("-D{value}"));
        }
    }
    if non_source(&e.file, words) {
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

/// The folders in `args` with the builtin headers of GCC or of a clang other than `active`'s, and
/// whether that is certain: not of a clang when `active` is not known.
fn builtin_dirs(args: &[String], active: Option<&Path>) -> Vec<(String, bool)> {
    static GCC: LazyLock<Regex> =
        LazyLock::new(|| Regex::new("/lib[^/]*/gcc/.+/include(-fixed)?$").expect("regex"));
    static CLANG: LazyLock<Regex> =
        LazyLock::new(|| Regex::new("^(.*/lib[^/]*/clang/[^/]+)/include$").expect("regex"));
    const SEARCH: [&str; 5] = ["-I", "-isystem", "-isystem-after", "-iquote", "-idirafter"];
    let mut out = Vec::new();
    for (i, a) in args.iter().enumerate() {
        let next = || args.get(i + 1).map(String::as_str);
        let dir = if SEARCH.contains(&a.as_str()) {
            next().map(str::to_owned)
        } else if a == "-resource-dir" {
            next().map(|d| format!("{d}/include"))
        } else {
            (a.strip_prefix("-resource-dir=")).map(|d| format!("{d}/include"))
        };
        let Some(dir) = dir.map(|d| d.replace('\\', "/")) else {
            continue;
        };
        let dir = dir.trim_end_matches('/');
        if GCC.is_match(dir) {
            out.push((dir.to_owned(), true));
        } else if let Some(of) = CLANG.captures(dir) {
            let same =
                |a: &Path| crate::paths::canonical(a) == crate::paths::canonical(of[1].as_ref());
            if !active.is_some_and(same) {
                out.push((dir.to_owned(), active.is_some()));
            }
        }
    }
    out
}

/// The units of each configuration, sorted, the configuration of the most units first.
fn config_groups(units: &[Unit], usable: &[usize], scope: &Scope) -> Vec<Vec<usize>> {
    let mut groups: BTreeMap<_, Vec<usize>> = BTreeMap::new();
    for &i in usable {
        let u = &units[i];
        let args = parse::clang_args_for_scope(u, scope);
        // the search folders are absolute by now, other options may name a path in the folder
        let relative = args.iter().any(|a| {
            let value = a.split_once('=').map_or(a.as_str(), |(_, v)| v);
            !a.starts_with("-D")
                && !value.starts_with('-')
                && value.contains('/')
                && !is_absolute(value)
        });
        let driver = u.args.first().map(|a| tool_name(a));
        let key = (
            driver,
            parse::is_c(&u.file, &args),
            relative.then_some(&u.dir),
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
    let mut scope = opts.scope.clone();
    let active = (scope.clang_resource_dir.clone()).or_else(parse::detect_resource_dir);
    let names: Vec<String> = units.iter().map(|u| shown(&scope, &u.file)).collect();
    let mut builtin = Vec::new();
    let mut usable = Vec::new();
    for (i, (u, name)) in units.iter().zip(&names).enumerate() {
        // one with its quotes left is told as that
        let strays = stray_words(u).into_iter();
        for (word, after_define) in strays.filter(|(w, _)| !leftover_quotes(w)) {
            let class = if after_define && !u.dir.join(&word).exists() {
                IssueClass::WhitespaceMacro
            } else {
                IssueClass::NonSourceInput
            };
            found.add(class, name, word);
        }
        let args = parse::clang_args_for_scope(u, &scope);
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

    let groups = config_groups(units, &usable, &scope);
    let ranks = opts
        .sample_by_config
        .min(groups.first().map_or(0, Vec::len));
    let mut picked: Vec<usize> = (0..ranks)
        .flat_map(|rank| groups.iter().filter_map(move |g| g.get(rank).copied()))
        .collect();
    picked.truncate(opts.max_samples.unwrap_or(usize::MAX));
    let mut report = SemanticReport {
        units: units.len(),
        config_groups: groups.len(),
        sampled_units: picked.len(),
        ..SemanticReport::default()
    };
    let sampled: Vec<Unit> = picked.iter().map(|&i| units[i].clone()).collect();
    let Some(first) = sampled.first() else {
        return Ok(report);
    };
    // as a build does
    if scope.clang_resource_dir.is_none() && parse::probe_needs_resource_dir(first, scope.force_cpp)
    {
        scope.clang_resource_dir = active;
    }
    let mut heads: Vec<_> = sampled.iter().map(|_| None).collect();
    crate::worker::run(
        &scope,
        &sampled,
        &vec![true; sampled.len()],
        opts.jobs,
        opts.worker,
        None,
        None,
        None,
        crate::worker::Out::Heads(&mut |k, head| heads[k] = Some(head)),
        &mut |_| {},
        None,
    )?;
    for (&i, head) in picked.iter().zip(heads) {
        let head = head.context("파싱 결과가 모자람")?;
        let name = &names[i];
        let said: Vec<(&str, &str)> = (head.diagnostics.iter())
            .map(|d| (d.file.as_str(), d.message.as_str()))
            .chain(head.failed.as_deref().map(|f| ("", f)))
            .collect();
        for (class, text) in semantic_issues(&said) {
            found.confirm(class, name, text);
        }
        if let Some(text) = builtin_trouble(&units[i], &scope, &builtin[i], &said) {
            let detail = format!("{}: {text}", builtin[i][0].0);
            found.confirm(IssueClass::ResourceHeaderCollision, name, &detail);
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
    Ok(report)
}

/// The issues the errors of a parse (file and message) tell of, each with the first such message.
fn semantic_issues<'s>(said: &[(&str, &'s str)]) -> Vec<(IssueClass, &'s str)> {
    static STD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            "invalid argument '-std=[^']*' not allowed with|unknown type name '(class|namespace)'",
        )
        .expect("regex")
    });
    static OPENMP: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new("'omp\\.h' file not found|(?i:unsupported option.*openmp|openmp|#pragma omp)")
            .expect("regex")
    });
    let classes = [
        (IssueClass::LangStdMismatch, &STD),
        (IssueClass::OpenmpIssue, &OPENMP),
    ];
    let first = |re: &Regex| said.iter().map(|(_, m)| *m).find(|m| re.is_match(m));
    (classes.into_iter())
        .filter_map(|(class, re)| Some((class, first(re)?)))
        .collect()
}

/// How the parse of `unit` shows that the builtin headers in `dirs` are not those of the clang that
/// parses: an error in or about them, or none are found with its options where they are without.
fn builtin_trouble(
    unit: &Unit,
    scope: &Scope,
    dirs: &[(String, bool)],
    said: &[(&str, &str)],
) -> Option<String> {
    static BUILTIN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new("__builtin_|'(stddef|stdarg|stdint|limits|float|\\w*intrin)\\.h' file not found")
            .expect("regex")
    });
    if dirs.is_empty() {
        return None;
    }
    let inside = |file: &str| {
        let dir_of = |(d, _): &(String, bool)| scope.normalize(Path::new(d));
        // a file in the repository is told relative to it
        let file = scope.root.join(file);
        dirs.iter().any(|d| file.starts_with(dir_of(d)))
    };
    let error = said.iter().find(|(f, m)| inside(f) || BUILTIN.is_match(m));
    if let Some((_, message)) = error {
        return Some((*message).to_owned());
    }
    let plain = Unit {
        args: unit.args.iter().take(1).cloned().collect(),
        ..unit.clone()
    };
    let needs = |u: &Unit| parse::probe_needs_resource_dir(u, scope.force_cpp);
    (needs(unit) && !needs(&plain)).then(|| "stddef.h, stdarg.h를 찾지 못함".into())
}
