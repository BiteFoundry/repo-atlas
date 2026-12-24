use crate::{
    config::{ConfigV2, Execution},
    sandbox::{self, ProtectedContext, ProtectedPath, Stage},
};
use anyhow::{Context, Result, ensure};
use atlas_common::cdb_path::{
    PathMap, Syntax, command_syntax, compiler_syntax, expand_response_files_strict_checked,
    split_command, split_windows,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write as _,
    path::{Component, Path, PathBuf},
};

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemapPaths {
    pub original_root: PathBuf,
    pub workspace: PathBuf,
    pub gen_dir: PathBuf,
    pub input: PathBuf,
    pub cdb_dir: PathBuf,
    /// The folders and files that `@file` arguments may read, nested ones too.
    pub response_roots: Vec<PathBuf>,
}

/// `response_roots` of a database that the user supplies. One that a command generated can name any
/// host file, so its roots are what that command could read.
pub fn static_response_roots(cfg: &ConfigV2, original_root: &Path, input: &Path) -> Vec<PathBuf> {
    let ws = &cfg.workspace;
    let declared = ws.external_inputs.iter().chain(&ws.static_generated_inputs);
    let input_dir = std::path::absolute(input)
        .ok()
        .and_then(|p| p.parent().map(Path::to_owned))
        .or_else(|| {
            input
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(Path::to_owned)
        });
    declared
        .map(|p| original_root.join(p))
        .chain([original_root.into()])
        .chain(input_dir)
        .collect()
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidateIdentity {
    pub candidate_id: String,
    pub parent_snapshot_id: String,
    pub source_sha256: String,
    pub gen_sha256: String,
    pub cdb_sha256: String,
    pub binary_sha256: String,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnitCoverage {
    pub unit: String,
    pub includes: Vec<String>,
    pub status: String,
}
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Coverage {
    #[serde(default)]
    pub unit_coverage: Vec<UnitCoverage>,
    #[serde(default)]
    pub skipped_unit_files: Vec<String>,
    #[serde(default)]
    pub failed_units: Vec<String>,
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        write!(out, "{b:02x}").unwrap();
    }
    out
}

impl CandidateIdentity {
    pub fn compute(
        parent_snapshot_id: &str,
        source_sha256: &str,
        gen_sha256: &str,
        cdb_sha256: &str,
        binary_sha256: &str,
    ) -> Self {
        let mut hash = Sha256::new();
        for part in [
            parent_snapshot_id,
            source_sha256,
            gen_sha256,
            cdb_sha256,
            binary_sha256,
        ] {
            hash.update(part);
        }
        Self {
            candidate_id: format!("cand:{}", &hex(&hash.finalize())[..16]),
            parent_snapshot_id: parent_snapshot_id.into(),
            source_sha256: source_sha256.into(),
            gen_sha256: gen_sha256.into(),
            cdb_sha256: cdb_sha256.into(),
            binary_sha256: binary_sha256.into(),
        }
    }
}

#[derive(Deserialize, Serialize)]
struct Entry {
    directory: String,
    file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    output: Option<String>,
    #[serde(skip_serializing)]
    command: Option<String>,
    arguments: Option<Vec<String>>,
}

fn absolute(raw: &str) -> bool {
    Path::new(raw).has_root()
        || matches!(
            raw.as_bytes(),
            [b'a'..=b'z' | b'A'..=b'Z', b':', b'/' | b'\\', ..]
        )
}

fn resolve(base: &Path, raw: &str) -> PathBuf {
    let raw = raw.replace('\\', "/");
    let path = if absolute(&raw) {
        PathBuf::from(raw)
    } else {
        base.join(raw)
    };
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => (),
            _ => out.push(c),
        }
    }
    out
}

// A missing output can still have an existing parent linked into the client.
fn real_path(path: &Path) -> Result<PathBuf> {
    for ancestor in path.ancestors() {
        match ancestor.canonicalize() {
            Ok(real) => return Ok(real.join(path.strip_prefix(ancestor)?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(path.to_owned())
}

fn under(path: &Path, root: &Path) -> bool {
    if cfg!(windows) || root.to_string_lossy().as_bytes().get(1) == Some(&b':') {
        Path::new(&path.to_string_lossy().to_ascii_lowercase())
            .starts_with(root.to_string_lossy().to_ascii_lowercase())
    } else {
        path.starts_with(root)
    }
}

struct Original {
    root: PathBuf,
    real: PathBuf,
}
impl Original {
    fn new(paths: &RemapPaths) -> Result<Self> {
        let root = resolve(
            &std::env::current_dir()?,
            &paths.original_root.to_string_lossy(),
        );
        Ok(Self {
            real: real_path(&root)?,
            root,
        })
    }
    fn check(&self, flag: &str, path: &Path) -> Result<()> {
        // Even SDK prefixes cannot exempt a client path or an alias of it.
        ensure!(
            !under(path, &self.root) && !under(&real_path(path)?, &self.real),
            "{flag}: original source path {}",
            path.display()
        );
        Ok(())
    }
}

fn quote(word: &str, syntax: Syntax) -> String {
    if syntax == Syntax::Gnu {
        return format!("'{}'", word.replace('\'', "'\\''"));
    }
    let mut out = String::from("\"");
    let mut slashes = 0;
    for c in word.chars() {
        if c == '"' {
            out.extend(std::iter::repeat_n('\\', slashes + 1));
        }
        out.push(c);
        slashes = if c == '\\' { slashes + 1 } else { 0 };
    }
    out.extend(std::iter::repeat_n('\\', slashes));
    out.push('"');
    out
}

const FLAGS: &[&str] = &[
    "-include-pch",
    "-isysroot",
    "/external:I",
    "/Fo:",
    // Before its prefix -isystem.
    "-isystem-after",
    "-isystem",
    "-iquote",
    "-idirafter",
    "-include",
    "-imacros",
    "--sysroot",
    "-I",
    "-o",
    "/I",
    "/FI",
    "/Fo",
];

/// Long options that only look like `-o` with a joined path.
const NOT_OUTPUT: &[&str] = &["-openmp", "-object-file-name"];

/// Which response files a database may read.
struct Responses {
    roots: Vec<PathBuf>,
    protected: Vec<ProtectedPath>,
}
impl Responses {
    fn new(execution: &Execution, paths: &RemapPaths) -> Result<Self> {
        let roots = paths.response_roots.iter();
        Ok(Self {
            roots: roots
                .map(|p| {
                    let p = if p.as_os_str().is_empty() {
                        Path::new(".")
                    } else {
                        p.as_path()
                    };
                    real_path(&std::path::absolute(p)?)
                })
                .collect::<Result<_>>()?,
            protected: sandbox::protected_paths(execution, &ProtectedContext::default()),
        })
    }
    fn check(&self, real: &Path) -> std::io::Result<()> {
        let allowed = self.roots.iter().any(|root| under(real, root))
            && !sandbox::is_p4_credential(real)
            && sandbox::validate_path_against_protected(&Stage::Cdb, real, &self.protected, true)
                .is_ok();
        if allowed {
            return Ok(());
        }
        Err(std::io::Error::other(format!(
            "response file outside the allowed inputs: {}",
            real.display()
        )))
    }
}

struct Database {
    map: PathMap,
    /// `local_key` of each external path with a copy, and where the copy is.
    copied: BTreeMap<String, String>,
    original: Original,
    responses: Responses,
    dir: PathBuf,
    files: BTreeMap<String, Vec<u8>>,
}
impl Database {
    fn copy_of(&self, path: &Path) -> Result<Option<&String>> {
        if self.copied.is_empty() {
            return Ok(None);
        }
        let find = |p: &Path| self.copied.get(&crate::p4::local_key(&p.to_string_lossy()));
        Ok(match find(path) {
            None => find(&real_path(path)?),
            copy => copy,
        })
    }
    fn path(&self, base: &Path, flag: &str, raw: &str) -> Result<String> {
        let source = resolve(base, raw);
        let mapped = self.map.apply_path(&source);
        let path = if mapped == source
            && let Some(copy) = self.copy_of(&source)?
        {
            copy.into()
        } else {
            resolve(base, &mapped.to_string_lossy())
        };
        self.original.check(flag, &path)?;
        Ok(path.to_string_lossy().into_owned())
    }
    fn rewrite(&mut self, entry: &mut Entry, base: &Path) -> Result<()> {
        let dir = resolve(base, &entry.directory);
        let path = |flag: &str, raw: &str| self.path(&dir, flag, raw);
        entry.directory = self.path(base, "directory", &entry.directory)?;
        entry.file = path("file", &entry.file)?;
        if let Some(output) = &mut entry.output {
            *output = path("output", output)?;
        }
        let (mut args, syntax) = if let Some(args) = entry.arguments.take() {
            let syntax = compiler_syntax(args.first().context("empty arguments")?);
            (args, syntax)
        } else {
            let command = entry
                .command
                .as_deref()
                .context("missing command or arguments")?;
            let syntax = command_syntax(command);
            (
                match syntax {
                    Syntax::Gnu => split_command(command),
                    Syntax::Windows => split_windows(command),
                },
                syntax,
            )
        };
        let compiler = args.first_mut().context("empty command")?;
        if compiler.contains(['/', '\\']) {
            *compiler = path("compiler", compiler)?;
        }

        // Keep flag/value pairing across response file boundaries.
        let mut pending = None;
        for arg in args.iter_mut().skip(1) {
            let rsp = arg.starts_with('@') && arg.len() > 1;
            let mut expanded;
            let words = if rsp {
                expanded = expand_response_files_strict_checked(
                    vec![arg.clone()],
                    &dir,
                    syntax,
                    &mut |real| self.responses.check(real),
                )?;
                expanded.as_mut_slice()
            } else {
                std::slice::from_mut(arg)
            };
            for word in words.iter_mut() {
                let map = |flag: &str, raw: &str| self.path(&dir, flag, raw);
                if let Some(flag) = pending.take() {
                    *word = map(flag, word)?;
                } else if let Some(flag) = FLAGS
                    .iter()
                    .copied()
                    .find(|f| word.starts_with(f))
                    .filter(|f| *f != "-o" || !NOT_OUTPUT.iter().any(|o| word.starts_with(o)))
                {
                    let value = &word[flag.len()..];
                    if value.is_empty() {
                        pending = Some(flag);
                    } else {
                        let value = value.strip_prefix('=').unwrap_or(value);
                        *word =
                            format!("{}{}", &word[..word.len() - value.len()], map(flag, value)?);
                    }
                } else if let Some((flag, value)) = word.split_once('=')
                    && absolute(value.trim_matches('"'))
                {
                    self.original
                        .check(flag, &resolve(&dir, value.trim_matches('"')))?;
                } else if !word.starts_with('-')
                    && (word.contains(['/', '\\']) || Path::new(word).extension().is_some())
                    && !(word.starts_with('/')
                        && !word[1..].contains('/')
                        && syntax == Syntax::Windows
                        && !word.contains('.'))
                {
                    *word = map("argument", word)?;
                }
            }
            if rsp {
                let data = words
                    .iter()
                    .map(|w| quote(w, syntax))
                    .collect::<Vec<_>>()
                    .join(" ");
                let name = format!("rsp/{}.rsp", &hex(&Sha256::digest(&data))[..16]);
                *arg = format!("@{}", self.dir.join(&name).display());
                self.files.insert(name, data.into_bytes());
            }
        }
        ensure!(pending.is_none(), "missing path for {pending:?}");
        entry.arguments = Some(args);
        Ok(())
    }
}

fn mapped(config: &ConfigV2, paths: &RemapPaths) -> Result<Database> {
    let input = std::path::absolute(&paths.input)?;
    let slot = paths
        .workspace
        .parent()
        .context("workspace missing parent")?;
    let specs: Vec<_> = config
        .cpp
        .path_map
        .iter()
        .map(|s| {
            s.replace("{workspace}", &paths.workspace.to_string_lossy())
                .replace("{gen_dir}", &paths.gen_dir.to_string_lossy())
                .replace("{build_dir}", &slot.join("build").to_string_lossy())
                .replace("{tmp}", &slot.join("tmp").to_string_lossy())
                .replace("{cdb}", &paths.cdb_dir.to_string_lossy())
                .replace("{cdb_out}", &input.to_string_lossy())
        })
        .collect();
    database(
        PathMap::parse(&specs)?,
        BTreeMap::new(),
        &config.execution,
        paths,
    )
}

fn database(
    map: PathMap,
    copied: BTreeMap<String, String>,
    execution: &Execution,
    paths: &RemapPaths,
) -> Result<Database> {
    let input = std::path::absolute(&paths.input)?;
    ensure!(
        input.symlink_metadata()?.is_file(),
        "expected regular CDB {}",
        input.display()
    );
    let mut entries: Vec<Entry> = serde_json::from_slice(&fs::read(&input)?)?;
    let mut db = Database {
        map,
        copied,
        original: Original::new(paths)?,
        responses: Responses::new(execution, paths)?,
        dir: std::path::absolute(&paths.cdb_dir)?,
        files: BTreeMap::new(),
    };
    for (index, entry) in entries.iter_mut().enumerate() {
        db.rewrite(entry, input.parent().unwrap())
            .map_err(|e| anyhow::anyhow!("CDB entry {index}: {e:#}"))?;
    }
    db.files.insert(
        "compile_commands.json".into(),
        serde_json::to_vec_pretty(&entries)?,
    );
    Ok(db)
}

fn digest(db: &Database) -> String {
    let mut hash = Sha256::new();
    for data in db.files.values() {
        hash.update(data);
    }
    hex(&hash.finalize())
}

pub(crate) fn mapped_digest(config: &ConfigV2, paths: &RemapPaths) -> Result<String> {
    Ok(digest(&mapped(config, paths)?))
}

/// Return the digest of the remapped database and response files.
pub fn remap(config: &ConfigV2, paths: &RemapPaths) -> Result<String> {
    write_database(mapped(config, paths)?, paths)
}

/// `remap` with the given `roots` in place of `cpp.path_map`. A path that no root maps goes to its
/// copy in `copied`, keyed by `local_key`. Without `write` only the digest is computed.
pub fn remap_with_extra_roots(
    paths: &RemapPaths,
    roots: &PathMap,
    copied: &BTreeMap<String, String>,
    write: bool,
) -> Result<String> {
    let db = database(roots.clone(), copied.clone(), &Execution::default(), paths)?;
    if write {
        write_database(db, paths)
    } else {
        Ok(digest(&db))
    }
}

fn write_database(db: Database, paths: &RemapPaths) -> Result<String> {
    let mut hash = Sha256::new();
    let source = paths.input.canonicalize()?;
    for (name, data) in db.files {
        let target = db.dir.join(name);
        db.original.check("CDB output", &target)?;
        ensure!(
            real_path(&target)? != source,
            "CDB output would overwrite input"
        );
        fs::create_dir_all(target.parent().unwrap())?;
        // Never truncate the input through a hard link left in the output directory.
        if target.try_exists()? {
            fs::remove_file(&target)?;
        }
        fs::File::create_new(target)?.write_all(&data)?;
        hash.update(data);
    }
    Ok(hex(&hash.finalize()))
}

pub fn check_generated(paths: &RemapPaths, headers: &[PathBuf]) -> Result<()> {
    let original = Original::new(paths)?;
    for header in headers {
        let data = fs::read(header).with_context(|| header.display().to_string())?;
        for (i, line) in String::from_utf8_lossy(&data)
            .trim_start_matches('\u{feff}')
            .lines()
            .enumerate()
        {
            let Some(rest) = line
                .trim_start()
                .strip_prefix('#')
                .and_then(|s| s.trim_start().strip_prefix("include"))
            else {
                continue;
            };
            let rest = rest.trim_start();
            let end = match rest.chars().next() {
                Some('"') => '"',
                Some('<') => '>',
                _ => continue,
            };
            if let Some((raw, _)) = rest[1..].split_once(end)
                && absolute(raw)
            {
                let location = format!("{}:{} #include", header.display(), i + 1);
                // The compiler follows symlinks before processing '..' in the header.
                if Path::new(raw).is_absolute() {
                    original.check(&location, Path::new(raw))?;
                }
                original.check(&location, &resolve(&paths.gen_dir, raw))?;
            }
        }
    }
    Ok(())
}

fn read_full_report(path: &Path, base: &atlas_model::Atlas) -> Result<Coverage> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Full {
        lang: String,
        targets_from: String,
        translation_units: usize,
        functions: Option<usize>,
        #[serde(flatten)]
        coverage: Coverage,
    }
    let shown = || format!("build report {}", path.display());
    let r: Full =
        serde_json::from_slice(&fs::read(path).with_context(shown)?).with_context(shown)?;
    let units = &r.coverage.unit_coverage;
    ensure!(
        matches!(r.lang.as_str(), "cpp" | "c")
            && !r.targets_from.trim().is_empty()
            && !units.is_empty()
            && units.iter().all(|u| !u.unit.trim().is_empty())
            && r.translation_units == units.len()
            && (base.base.functions.is_empty() || r.functions.unwrap_or(0) > 0),
        "{}: not the report of a complete C/C++ build",
        shown()
    );
    Ok(r.coverage)
}

/// The coverage of a complete C/C++ `build --report` of `base`. Shard and pch-warm reports fail.
pub fn load_full_report(path: &Path, base: &atlas_model::Atlas) -> Result<Coverage> {
    let coverage = read_full_report(path, base)?;
    let mut covered: Vec<_> = coverage.unit_coverage.iter().map(|u| &u.unit).collect();
    let mut expected: Vec<_> = (base.compile_config.iter())
        .flat_map(|c| &c.units)
        .collect();
    covered.sort();
    expected.sort();
    ensure!(
        covered == expected,
        "build report {}: unitCoverage differs from the atlas's compileConfig.units",
        path.display()
    );
    Ok(coverage)
}

/// `load_full_report` for an atlas that may predate `compileConfig.units`. Also returns the report's
/// units, one per configuration, for the caller to compare and store.
pub fn load_full_report_legacy(
    path: &Path,
    base: &atlas_model::Atlas,
) -> Result<(Coverage, Vec<String>)> {
    let recorded = (base.compile_config.as_ref()).is_some_and(|c| !c.units.is_empty());
    let coverage = if recorded {
        load_full_report(path, base)?
    } else {
        read_full_report(path, base)?
    };
    let units = coverage.unit_coverage.iter();
    let units = units.map(|u| u.unit.clone()).collect();
    Ok((coverage, units))
}

fn is_header(file: &str) -> bool {
    let ext = Path::new(file)
        .extension()
        .unwrap_or_default()
        .to_ascii_lowercase();
    matches!(
        ext.to_str(),
        Some("h" | "hh" | "hpp" | "hxx" | "inl" | "inc" | "ipp" | "tpp" | "cuh")
    )
}

/// Why a candidate's coverage is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoverageError {
    /// A TU got worse, or a changed one failed. Indexing again cannot help.
    Regression(String),
    /// The candidate's index lacks a TU that the change affects.
    Incomplete(String),
}
impl std::fmt::Display for CoverageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Regression(s) => write!(f, "coverage regression: {s}"),
            Self::Incomplete(s) => write!(f, "incomplete coverage: {s}"),
        }
    }
}
impl std::error::Error for CoverageError {}

/// How many configurations of each TU have a status. A file can be compiled more than once.
#[derive(Default)]
struct StatusCounts<'a> {
    total: BTreeMap<&'a str, usize>,
    ok: BTreeMap<&'a str, usize>,
    error: BTreeMap<&'a str, usize>,
    failed: BTreeMap<&'a str, usize>,
}
fn count(counts: &BTreeMap<&str, usize>, unit: &str) -> usize {
    counts.get(unit).copied().unwrap_or(0)
}
impl<'a> StatusCounts<'a> {
    fn new(coverage: &'a Coverage) -> Self {
        let mut c = Self::default();
        for u in &coverage.unit_coverage {
            let unit = u.unit.as_str();
            *c.total.entry(unit).or_default() += 1;
            let status = match u.status.as_str() {
                "ok" => &mut c.ok,
                "error" => &mut c.error,
                "failed" => &mut c.failed,
                _ => continue,
            };
            *status.entry(unit).or_default() += 1;
        }
        // A failure can be in either list or both.
        let mut listed = BTreeMap::<&str, usize>::new();
        for line in &coverage.failed_units {
            let unit = line
                .split_once(": ")
                .map_or(line.as_str(), |(unit, _)| unit);
            *listed.entry(unit).or_default() += 1;
        }
        for (unit, n) in listed {
            let failed = c.failed.entry(unit).or_default();
            *failed = n.max(*failed);
        }
        c
    }
    fn bad(&self, unit: &str) -> usize {
        count(&self.error, unit) + count(&self.failed, unit)
    }
}

/// Accepts the errors and failures that both `s0` and `parent` have, unless the change affects the
/// failed TU. A regression is reported before a gap.
pub fn check_coverage_v2(
    s0: &Coverage,
    parent: &Coverage,
    candidate: &Coverage,
    changed_files: &[String],
) -> std::result::Result<(), CoverageError> {
    let [first, before, now] = [s0, parent, candidate].map(StatusCounts::new);
    let allowed_failed = |u: &str| count(&first.failed, u).min(count(&before.failed, u));
    let allowed_bad = |u: &str| first.bad(u).min(before.bad(u));

    let changed: BTreeSet<&str> = changed_files.iter().map(String::as_str).collect();
    let mut affected = BTreeSet::new();
    let mut included = BTreeSet::new();
    for u in parent.unit_coverage.iter().chain(&candidate.unit_coverage) {
        if changed.contains(u.unit.as_str()) {
            affected.insert(u.unit.as_str());
        }
        for h in u.includes.iter().filter(|h| changed.contains(h.as_str())) {
            affected.insert(&u.unit);
            included.insert(h.as_str());
        }
    }
    let mut unmapped = vec![];
    for file in changed {
        if !is_header(file) {
            affected.insert(file);
        } else if !included.contains(file) && !affected.contains(file) {
            unmapped.push(file);
        }
    }
    let expected: BTreeMap<&str, usize> = (affected.into_iter())
        .map(|u| (u, count(&before.total, u).max(count(&now.total, u)).max(1)))
        .collect();

    let mut worse = vec![];
    for (&u, &failed) in &now.failed {
        if failed > allowed_failed(u) {
            worse.push(format!("new failed TU {u}"));
        } else if failed > 0 && expected.contains_key(u) {
            worse.push(format!("changed TU {u} failed"));
        }
    }
    for (&u, &errors) in &now.error {
        // A failure that is allowed uses up its share of the allowed bad configurations.
        let matched = count(&now.failed, u).min(allowed_failed(u));
        if errors > allowed_bad(u).saturating_sub(matched) {
            worse.push(format!("new errors in TU {u}"));
        }
    }
    if !worse.is_empty() {
        return Err(CoverageError::Regression(worse.join(", ")));
    }

    let mut gaps: Vec<_> = (unmapped.iter())
        .map(|h| format!("no affected TU for header {h}"))
        .collect();
    for (u, want) in expected {
        let valid = count(&now.ok, u) + count(&now.error, u).min(allowed_bad(u));
        if candidate.skipped_unit_files.iter().any(|s| s == u) {
            gaps.push(format!("skipped TU {u}"));
        } else if valid < want {
            gaps.push(format!("TU {u} has {valid} of {want} configurations"));
        }
    }
    if gaps.is_empty() {
        Ok(())
    } else {
        Err(CoverageError::Incomplete(gaps.join(", ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atlas_common::cdb_path::expand_response_files_strict;
    use serde_json::json;

    fn fixture(name: &str) -> Result<RemapPaths> {
        let root = std::env::temp_dir().join(format!("atlas cdb {name} {}", std::process::id()));
        fs::create_dir(&root)?;
        fs::create_dir(root.join("client"))?;
        Ok(RemapPaths {
            original_root: root.join("client"),
            workspace: root.join("frozen-src"),
            gen_dir: root.join("gen"),
            input: root.join("raw.json"),
            cdb_dir: root.join("cdb"),
            response_roots: vec![root],
        })
    }

    #[test]
    fn relative_nested_and_msvc() -> Result<()> {
        let p = fixture("nested")?;
        let mut cfg = ConfigV2::default();
        let root = p.original_root.display();
        cfg.cpp.path_map = vec![
            format!("{root}={{workspace}}"),
            format!("{root}/generated={{gen_dir}}"),
            format!("{root}/out={{build_dir}}"),
        ];
        let original=json!([{"directory":"./client","file":"./main.cpp","output":"out/main.obj","command":"cl.exe /c main.cpp @first /Foout/main.obj"},
        {"directory":"client","file":"main.c","arguments":["/usr/bin/cc","-Iinc","--sysroot=out","-include","generated/g.h","-o","out/a","main.c"]}]).to_string();
        fs::write(&p.input, &original)?;
        fs::write(p.original_root.join("first"), "/I\"inc dir\" @second")?;
        let second = p.original_root.join("second");
        assert!(remap(&cfg, &p).unwrap_err().to_string().contains("second"));
        fs::write(&second, "@first")?;
        assert!(remap(&cfg, &p).unwrap_err().to_string().contains("cycle"));
        fs::write(&second, "/FI generated/g.h /Iinc /FIgenerated/h.h")?;
        fs::create_dir(&p.cdb_dir)?;
        fs::hard_link(&p.input, p.cdb_dir.join("compile_commands.json"))?;
        let hash = remap(&cfg, &p)?;
        assert_eq!(hash.len(), 64);
        assert_eq!(remap(&cfg, &p)?, hash);
        assert_eq!(fs::read_to_string(&p.input)?, original);
        let db: Vec<Entry> =
            serde_json::from_slice(&fs::read(p.cdb_dir.join("compile_commands.json"))?)?;
        assert_eq!(Path::new(&db[0].directory), p.workspace);
        assert_eq!(Path::new(&db[0].file), p.workspace.join("main.cpp"));
        let build = p.workspace.with_file_name("build");
        assert_eq!(
            Path::new(db[0].output.as_ref().unwrap()),
            build.join("main.obj")
        );
        let args = db[0].arguments.clone().unwrap();
        assert!(Path::new(&args[3][1..]).starts_with(p.cdb_dir.join("rsp")));
        let args = expand_response_files_strict(args, &p.workspace, Syntax::Windows)?;
        assert_eq!(args[1], "/c");
        assert_eq!(Path::new(&args[3][2..]), p.workspace.join("inc dir"));
        assert_eq!(args[4], "/FI");
        assert_eq!(Path::new(&args[5]), p.gen_dir.join("g.h"));
        assert_eq!(Path::new(&args[6][2..]), p.workspace.join("inc"));
        assert_eq!(Path::new(&args[7][3..]), p.gen_dir.join("h.h"));
        assert_eq!(Path::new(&args[8][3..]), build.join("main.obj"));
        let args = db[1].arguments.as_ref().unwrap();
        assert_eq!(Path::new(&args[2]["--sysroot=".len()..]), build);
        assert_eq!(Path::new(&args[4]), p.gen_dir.join("g.h"));
        fs::write(second, "/FIother.h")?;
        assert_ne!(remap(&cfg, &p)?, hash);
        let mut same = p;
        let root = same.input.parent().unwrap().to_owned();
        same.input = root.join("compile_commands.json");
        same.cdb_dir = root.clone();
        fs::write(&same.input, "[]")?;
        assert!(remap(&cfg, &same).is_err());
        assert_eq!(fs::read_to_string(&same.input)?, "[]");
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn sdk_cannot_exempt_client_or_generated_includes() -> Result<()> {
        let p = fixture("leak")?;
        let mut cfg = ConfigV2::default();
        cfg.cpp
            .allowed_external_prefixes
            .push(p.original_root.clone());
        fs::write(
            &p.input,
            json!([{"directory":".","file":"main.cpp","arguments":["cl","@outer"]}]).to_string(),
        )?;
        let root = p.input.parent().unwrap();
        fs::write(root.join("outer"), "@inner")?;
        fs::write(root.join("inner"), "/FIclient/bad.h")?;
        let err = remap(&cfg, &p).unwrap_err().to_string();
        for part in ["entry 0", "/FI", "bad.h"] {
            assert!(err.contains(part), "{err}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&p.original_root, root.join("sdk"))?;
            fs::write(root.join("inner"), "/I sdk/missing")?;
            assert!(remap(&cfg, &p).unwrap_err().to_string().contains("/I"));
        }
        let header = root.join("generated.h");
        #[cfg(unix)]
        {
            fs::create_dir(p.original_root.join("sub"))?;
            std::os::unix::fs::symlink(p.original_root.join("sub"), root.join("alias"))?;
            fs::write(
                &header,
                format!("#include \"{}/alias/../bad.h\"", root.display()),
            )?;
            assert!(check_generated(&p, std::slice::from_ref(&header)).is_err());
        }
        for delimiters in [('"', '"'), ('<', '>')] {
            fs::write(
                &header,
                format!(
                    "#pragma once\n # include {}{}/bad.h{}",
                    delimiters.0,
                    p.original_root.display(),
                    delimiters.1
                ),
            )?;
            let err = check_generated(&p, std::slice::from_ref(&header))
                .unwrap_err()
                .to_string();
            assert!(
                err.contains("generated.h:2") && err.contains("bad.h"),
                "{err}"
            );
        }
        fs::write(&header, "#include <vector>\n#include \"relative.h\"")?;
        check_generated(&p, &[header])?;
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn long_clang_options_keep_their_operands() -> Result<()> {
        let p = fixture("flags")?;
        let mut cfg = ConfigV2::default();
        cfg.cpp.path_map = vec![format!("{}={{workspace}}", p.original_root.display())];
        let args = [
            "cc",
            "-isystem-after",
            "inc",
            "-isystem-afterinc",
            "-isysteminc",
            "-object-file-name=test.o",
            "-fobjc-arc",
            "-openmp",
            "-oout.o",
        ];
        let entry = json!([{"directory": "client", "file": "a.cc", "arguments": args}]);
        fs::write(&p.input, entry.to_string())?;
        let db = mapped(&cfg, &p)?;
        let db: Vec<Entry> = serde_json::from_slice(&db.files["compile_commands.json"])?;
        let got = db[0].arguments.as_ref().unwrap();
        let inc = p.workspace.join("inc");
        assert_eq!(got[1], args[1]);
        assert_eq!(Path::new(&got[2]), inc);
        for (word, flag) in [(&got[3], "-isystem-after"), (&got[4], "-isystem")] {
            assert_eq!(Path::new(word.strip_prefix(flag).unwrap()), inc);
        }
        assert_eq!(got[5..8], args[5..8]);
        assert_eq!(Path::new(&got[8][2..]), p.workspace.join("out.o"));
        fs::remove_dir_all(p.input.parent().unwrap())?;
        Ok(())
    }

    #[test]
    fn response_files_stay_inside_their_roots() -> Result<()> {
        let mut p = fixture("roots")?;
        let root = p.input.parent().unwrap().to_owned();
        let mut cfg = ConfigV2::default();
        cfg.cpp.path_map = vec![format!("{}={{workspace}}", p.original_root.display())];
        cfg.workspace.external_inputs = vec!["../declared".into()];
        for dir in ["frozen-src", "reports", "declared", "outside"] {
            fs::create_dir(root.join(dir))?;
        }
        for file in [
            "client/secret.rsp",
            "outside/secret.rsp",
            "declared/ok.rsp",
            "reports/ok.rsp",
            "reports/.p4tickets",
        ] {
            fs::write(root.join(file), "-DTOP_SECRET")?;
        }
        p.input = root.join("reports/raw.json");
        let run = |p: &RemapPaths, target: &str| -> Result<String> {
            let target = root.join(target);
            let shown = target.display();
            fs::write(root.join("reports/nested.rsp"), format!("'@{shown}'"))?;
            let mut errors = vec![];
            for word in [
                format!("@{shown}"),
                format!("@{}", root.join("reports/nested.rsp").display()),
            ] {
                // The folder the database claims is no reason to trust a file.
                let entry = json!([{"directory": target.parent(), "file": "/x/a.cc",
                    "arguments": ["/usr/bin/cc", word]}]);
                fs::write(&p.input, entry.to_string())?;
                let _ = fs::remove_dir_all(&p.cdb_dir);
                if let Err(e) = remap(&cfg, p) {
                    assert!(!p.cdb_dir.exists());
                    errors.push(e.to_string());
                }
            }
            assert!(matches!(errors.len(), 0 | 2), "{errors:?}");
            Ok(errors.join("\n"))
        };
        let refused = "response file outside the allowed inputs";
        // Generated: the slot only.
        p.response_roots = vec![p.workspace.clone(), root.join("reports")];
        for target in [
            "client/secret.rsp",
            "outside/secret.rsp",
            "declared/ok.rsp",
            "reports/.p4tickets",
        ] {
            let err = run(&p, target)?;
            assert!(
                err.contains(refused) && !err.contains("TOP_SECRET"),
                "{err}"
            );
        }
        assert_eq!(run(&p, "reports/ok.rsp")?, "");
        // Supplied by the user: the client, the database's folder and the declared inputs.
        p.response_roots = static_response_roots(&cfg, &p.original_root, &p.input);
        for target in ["client/secret.rsp", "declared/ok.rsp", "reports/ok.rsp"] {
            assert_eq!(run(&p, target)?, "", "{target}");
        }
        for target in ["outside/secret.rsp", "reports/.p4tickets"] {
            assert!(run(&p, target)?.contains(refused), "{target}");
        }
        #[cfg(unix)]
        {
            let link = root.join("reports/link.rsp");
            std::os::unix::fs::symlink(root.join("outside/secret.rsp"), link)?;
            assert!(run(&p, "reports/link.rsp")?.contains(refused));
        }
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn response_quoting_and_identity() {
        for word in ["", r#"a\' b\"c\\"#, "a b", "'x'"] {
            assert_eq!(split_command(&quote(word, Syntax::Gnu)), [word]);
            assert_eq!(split_windows(&quote(word, Syntax::Windows)), [word]);
        }
        let id = CandidateIdentity::compute("a", "b", "c", "", "");
        assert_eq!(id.candidate_id, "cand:ba7816bf8f01cfea");
    }

    fn statuses(units: &[(&str, &str)]) -> Coverage {
        let unit = |(unit, status): &(&str, &str)| UnitCoverage {
            unit: (*unit).into(),
            includes: vec!["api.h".into()],
            status: (*status).into(),
        };
        Coverage {
            unit_coverage: units.iter().map(unit).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn coverage_counts_new_failures_and_errors_per_configuration() {
        let of = |list: &[&str]| statuses(&list.iter().map(|s| ("a.cc", *s)).collect::<Vec<_>>());
        let changed = ["other.cc".to_string()];
        for (before, after, regressed) in [
            (&["failed", "ok"][..], &["failed", "error"][..], true),
            (
                &["failed", "error", "ok"],
                &["failed", "error", "error"],
                true,
            ),
            (&["failed"], &["error"], false),
            (&["error"], &["failed"], true),
            (&["ok"], &["error"], true),
            (&["failed", "error"], &["failed", "error"], false),
            (&["error", "error"], &["ok", "error"], false),
        ] {
            let mut next = of(after);
            next.unit_coverage
                .extend(statuses(&[("other.cc", "ok")]).unit_coverage);
            let got = check_coverage_v2(&of(before), &of(before), &next, &changed);
            assert_eq!(got.is_err(), regressed, "{before:?} {after:?} {got:?}");
            assert!(!matches!(got, Err(CoverageError::Incomplete(_))));
            // The parent got better than S0, so S0's failures are no excuse any more.
            let ok = of(&vec!["ok"; before.len()]);
            let got = check_coverage_v2(&of(before), &ok, &next, &changed);
            assert_eq!(got.is_err(), after.iter().any(|s| *s != "ok"));
        }
        // A failure in both lists counts once, one that only failedUnits has counts too.
        let mut both = of(&["failed", "ok"]);
        both.failed_units.push("a.cc: no such file: x".into());
        assert_eq!(StatusCounts::new(&both).failed["a.cc"], 1);
        both.failed_units.push("a.cc: crashed".into());
        assert_eq!(StatusCounts::new(&both).failed["a.cc"], 2);
        let mut next = of(&["failed", "ok"]);
        next.failed_units.push("b.cc: crashed".into());
        let got = check_coverage_v2(&of(&["failed", "ok"]), &of(&["failed", "ok"]), &next, &[]);
        assert!(matches!(got, Err(CoverageError::Regression(s)) if s.contains("b.cc")));
    }

    #[test]
    fn affected_units_need_every_configuration_and_regressions_come_first() {
        let check = |parent: &Coverage, next: &Coverage, file: &str| {
            check_coverage_v2(parent, parent, next, &[file.into()])
        };
        let incomplete = |r| matches!(r, Err(CoverageError::Incomplete(_)));
        let regression = |r| matches!(r, Err(CoverageError::Regression(_)));
        let two = statuses(&[("a.cc", "ok"), ("a.cc", "ok"), ("b.cc", "ok")]);
        assert_eq!(check(&two, &two, "api.h"), Ok(()));
        assert_eq!(check(&two, &two, "a.cc"), Ok(()));
        for status in ["skipped", "someday"] {
            let next = statuses(&[("a.cc", "ok"), ("a.cc", status), ("b.cc", "ok")]);
            assert!(incomplete(check(&two, &next, "api.h")));
            assert_eq!(check(&two, &next, "b.cc"), Ok(()));
        }
        assert!(incomplete(check(
            &two,
            &statuses(&[("b.cc", "ok")]),
            "a.cc"
        )));
        assert!(incomplete(check(&two, &two, "new.cc")));
        assert!(incomplete(check(&two, &two, "unused.h")));
        let mut skipped = statuses(&[("a.cc", "ok"), ("a.cc", "ok"), ("b.cc", "ok")]);
        skipped.skipped_unit_files.push("a.cc".into());
        assert!(incomplete(check(&two, &skipped, "a.cc")));

        // An old error stays valid when its TU changes, an old failure does not.
        let error = statuses(&[("a.cc", "error")]);
        assert_eq!(check(&error, &error, "a.cc"), Ok(()));
        let failed = statuses(&[("a.cc", "failed"), ("b.cc", "ok")]);
        assert_eq!(check(&failed, &failed, "b.cc"), Ok(()));
        assert!(regression(check(&failed, &failed, "a.cc")));
        let both = statuses(&[("a.cc", "ok"), ("b.cc", "error")]);
        assert!(regression(check(&two, &both, "a.cc")));
    }

    #[test]
    fn legacy_report_supplies_the_units() -> Result<()> {
        let p = fixture("legacy")?;
        let mut base = crate::fixture::atlas(&[("f", 1, "int f;")], &[], &[], &[]);
        let mut report = json!({"lang": "cpp", "targetsFrom": "cdb.json", "translationUnits": 2,
            "functions": 1, "unitCoverage": [{"unit": "a.cc", "includes": [], "status": "ok"},
                {"unit": "a.cc", "includes": [], "status": "error"}]});
        fs::write(&p.input, report.to_string())?;
        assert!(load_full_report(&p.input, &base).is_err());
        let (coverage, units) = load_full_report_legacy(&p.input, &base)?;
        assert_eq!(units, ["a.cc", "a.cc"]);
        assert_eq!(coverage.unit_coverage.len(), 2);
        base.compile_config = Some(serde_json::from_value(json!({"units": ["b.cc"]}))?);
        assert!(load_full_report_legacy(&p.input, &base).is_err());
        base.compile_config = None;
        report["translationUnits"] = json!(3);
        fs::write(&p.input, report.to_string())?;
        assert!(load_full_report_legacy(&p.input, &base).is_err());
        fs::remove_dir_all(p.input.parent().unwrap())?;
        Ok(())
    }

    #[test]
    fn copies_stand_in_for_external_paths_only() -> Result<()> {
        let p = fixture("copies")?;
        let ext = p.input.parent().unwrap().join("ext");
        let word = |dir: &str| format!("-I{}", ext.join(dir).display());
        let entry = json!([{"directory": p.original_root, "file": "a.cc",
            "arguments": ["cc", word("inc"), word("other")]}]);
        fs::write(&p.input, entry.to_string())?;
        let from = crate::p4::slash(&p.original_root.to_string_lossy());
        let roots = PathMap::parse(&[format!("{from}=/prepared")])?;
        let key = crate::p4::local_key(&ext.join("inc").to_string_lossy());
        let copied = BTreeMap::from([(key, "/prepared/ext/inc".to_string())]);
        let digest = remap_with_extra_roots(&p, &roots, &copied, false)?;
        assert!(!p.cdb_dir.exists());
        assert_eq!(remap_with_extra_roots(&p, &roots, &copied, true)?, digest);
        let db: Vec<Entry> =
            serde_json::from_slice(&fs::read(p.cdb_dir.join("compile_commands.json"))?)?;
        let args = db[0].arguments.as_ref().unwrap();
        assert_eq!(Path::new(&db[0].file), Path::new("/prepared/a.cc"));
        assert_eq!(Path::new(&args[1][2..]), Path::new("/prepared/ext/inc"));
        assert_eq!(Path::new(&args[2][2..]), ext.join("other"));
        fs::remove_dir_all(p.input.parent().unwrap())?;
        Ok(())
    }

    #[test]
    fn coverage_requires_parent_and_candidate_tus() -> Result<()> {
        let unit = |s: &str| UnitCoverage {
            unit: s.into(),
            includes: vec!["api.h".into()],
            status: "ok".into(),
        };
        let coverage = |s: &str| Coverage {
            unit_coverage: vec![unit(s)],
            skipped_unit_files: vec![],
            failed_units: vec![],
        };
        let parent = coverage("old.cc");
        let mut next = coverage("new.cc");
        let check = |c: &Coverage| check_coverage_v2(&parent, &parent, c, &["api.h".into()]);
        assert!(check(&next).unwrap_err().to_string().contains("old.cc"));
        next.unit_coverage.push(unit("old.cc"));
        check(&next)?;
        for file in ["missing.cc", "unused.h"] {
            assert!(check_coverage_v2(&parent, &parent, &next, &[file.into()]).is_err());
        }
        next.failed_units.push("another.cc".into());
        assert!(check(&next).is_err());
        next.failed_units.clear();
        next.skipped_unit_files.push("new.cc".into());
        assert!(check(&next).is_err());
        next.skipped_unit_files.clear();
        next.unit_coverage[0].status = "failed".into();
        assert!(check(&next).is_err());
        Ok(())
    }

    #[test]
    fn bare_relative_cdb_filename_resolves_static_response_roots() -> Result<()> {
        let mut p = fixture("bare-cdb")?;
        let mut cfg = ConfigV2::default();
        cfg.workspace.editable = vec!["src".into()];
        let roots =
            static_response_roots(&cfg, &p.original_root, Path::new("compile_commands.json"));
        assert!(roots.iter().all(|r| !r.as_os_str().is_empty()));
        p.response_roots = roots;
        // Also ensure an empty path passed directly to Responses::new does not fail.
        p.response_roots.push(PathBuf::new());
        let entry = json!([{"directory": ".", "file": "a.cc",
            "arguments": ["cc", "-c", "a.cc"]}]);
        fs::write(&p.input, entry.to_string())?;
        let digest = remap(&cfg, &p)?;
        assert_eq!(digest.len(), 64);
        fs::remove_dir_all(p.input.parent().unwrap())?;
        Ok(())
    }
}
