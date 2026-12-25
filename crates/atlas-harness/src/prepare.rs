//! Prepared workspace builder for `atlas-harness prepare` (v0.6.0).
//!
//! Copies the baseline of a client to a directory that `vcs.baseline = "prepared"` accepts. What a link
//! reaches outside the declared inputs is copied below one external input folder, and the link points
//! straight at the copy.

use crate::{
    baseline::{self, PrepareScan},
    beam::lex_norm,
    cdb_remap::{self, Coverage, RemapPaths},
    config::{self, Baseline, ConfigV2, VcsArg},
    p4::{P4Client, local_key, slash},
    sandbox::{self, ProtectedContext, ProtectedPath, Stage},
};
use anyhow::{Context, Result, bail, ensure};
use atlas_common::cdb_path::PathMap;
use serde::Serialize;
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{ErrorKind, Write as _},
    path::{Component, Path, PathBuf},
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum PrepareVcsArg {
    /// What `vcs.baseline` of the configuration says.
    #[default]
    Auto,
    P4,
    /// A plain directory. Every file in it counts, except what is named `.git` or below it.
    Prepared,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum PrepareFormat {
    #[default]
    Text,
    Json,
}

#[derive(Debug, Clone, Default)]
pub struct PrepareOptions {
    pub repo: PathBuf,
    pub config: PathBuf,
    pub out: PathBuf,
    /// `<out>.manifest.json` by default.
    pub manifest: Option<PathBuf>,
    pub config_out: Option<PathBuf>,
    pub compile_commands: Option<PathBuf>,
    pub report: Option<PathBuf>,
    pub allow_external_root: Vec<PathBuf>,
    pub vcs: PrepareVcsArg,
    pub dry_run: bool,
    pub format: PrepareFormat,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrepareIssue {
    pub path: String,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparedLink {
    pub path: String,
    /// The file or folder in the output that the link points to.
    pub target: String,
    pub original_target: String,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrepareReport {
    pub dry_run: bool,
    pub source_root: PathBuf,
    pub out: PathBuf,
    pub manifest: PathBuf,
    pub config_out: Option<PathBuf>,
    pub snapshot_id: Option<String>,
    /// Regular files copied, those in `external_inputs` included.
    pub files: usize,
    pub external_inputs: Vec<String>,
    /// Folder in the output to the common root of what it holds.
    pub external_groups: BTreeMap<String, PathBuf>,
    pub links: Vec<PreparedLink>,
    pub skipped_broken_links: Vec<PrepareIssue>,
    pub readonly_files: Vec<String>,
    pub compile_commands: Option<PathBuf>,
    /// What stops a real run. Only a dry run returns them in a report.
    pub errors: Vec<PrepareIssue>,
}

impl PrepareReport {
    pub fn render(&self, format: PrepareFormat) -> Result<String> {
        if format == PrepareFormat::Json {
            return Ok(serde_json::to_string_pretty(self)?);
        }
        let mut lines = vec![format!(
            "{} {}: {} files, {} links, {} skipped",
            if self.dry_run { "plan" } else { "prepared" },
            self.out.display(),
            self.files,
            self.links.len(),
            self.skipped_broken_links.len()
        )];
        let groups = self.external_groups.iter();
        lines.extend(groups.map(|(group, root)| format!("external {group} <- {}", root.display())));
        let links = self.links.iter();
        lines.extend(links.map(|l| format!("link {} -> {}", l.path, l.target)));
        lines.extend(
            self.skipped_broken_links
                .iter()
                .map(|i| format!("skipped {i}")),
        );
        lines.extend(self.errors.iter().map(|i| format!("error {i}")));
        lines.extend(self.snapshot_id.iter().map(|id| format!("snapshot {id}")));
        Ok(lines.join("\n"))
    }
}

impl std::fmt::Display for PrepareIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.reason, self.path)?;
        match &self.target {
            Some(t) => write!(f, " -> {t}"),
            None => Ok(()),
        }
    }
}

/// The problems that stopped a run before it wrote anything.
#[derive(Debug)]
pub struct PrepareBlocked(pub Vec<PrepareIssue>);
impl std::error::Error for PrepareBlocked {}
impl std::fmt::Display for PrepareBlocked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "cannot prepare the workspace")?;
        self.0.iter().try_for_each(|i| write!(f, "\n{i}"))
    }
}

/// The root that the source paths of a prepared compilation database start with.
const PREPARED: &str = "/prepared";
const P4_FILES: [&str; 3] = [".p4tickets", ".p4config", ".p4enviro"];
const MAX_HOPS: usize = 40;

fn text(path: &Path) -> String {
    slash(&path.to_string_lossy())
}

struct Planner<'a> {
    scan: &'a PrepareScan<'a>,
    inputs: Vec<PathBuf>,
    protected: Vec<ProtectedPath>,
    allowed: Vec<PathBuf>,
    /// Normalized outputs, which no copied folder may hold.
    outputs: Vec<PathBuf>,
    plan: Plan,
}

#[derive(Default)]
struct Plan {
    /// Output path to source path. The sources below the root can have restored content.
    files: BTreeMap<PathBuf, PathBuf>,
    /// Output path to the output path that the link names, and whether that is a folder.
    links: BTreeMap<PathBuf, (PathBuf, bool)>,
    /// `local_key` of external sources to their path below `PREPARED`.
    copied: BTreeMap<String, String>,
    groups: BTreeMap<String, PathBuf>,
    skipped: Vec<PrepareIssue>,
    errors: Vec<PrepareIssue>,
}

impl Planner<'_> {
    fn issue(&mut self, path: &Path, reason: &str, target: Option<&Path>) {
        let issue = PrepareIssue {
            path: text(path),
            reason: reason.into(),
            target: target.map(text),
        };
        // A broken link is left out. Anything else stops the run.
        let list = match reason {
            "broken_target" | "symlink_loop" | "hop_limit_exceeded" => &mut self.plan.skipped,
            _ => &mut self.plan.errors,
        };
        if !list.contains(&issue) {
            list.push(issue);
        }
    }

    fn inside<'p>(&self, path: &'p Path) -> Option<&'p Path> {
        path.strip_prefix(self.scan.root()).ok()
    }

    /// The target of the link at `path`, None for anything else. The baseline comes before the disk.
    fn link_target(&self, path: &Path) -> Result<Option<PathBuf>, &'static str> {
        if let Some(rel) = self.inside(path) {
            if let Some(link) = self.scan.links().get(rel) {
                return Ok(Some(link.target.clone()));
            }
            if self.scan.excluded(rel) {
                return Err("broken_target");
            }
            if self.scan.files_under(rel).next().is_some() {
                return Ok(None);
            }
        }
        let meta = path.symlink_metadata().map_err(io_reason)?;
        if meta.is_symlink() {
            return fs::read_link(path).map(Some).map_err(io_reason);
        }
        Ok(None)
    }

    /// The path without links that `target` names from the folder `dir`.
    fn resolve(&self, dir: &Path, target: &Path) -> Result<PathBuf, &'static str> {
        let parts = |path: &Path| -> Vec<_> {
            let parts = path.components().rev();
            parts.map(|c| PathBuf::from(c.as_os_str())).collect()
        };
        if target.as_os_str().is_empty() {
            return Err("broken_target");
        }
        let mut at = dir.to_owned();
        let mut todo = parts(target);
        let mut hops = 0;
        while let Some(part) = todo.pop() {
            match part.components().next() {
                Some(Component::Normal(_)) => {
                    let next = at.join(&part);
                    let Some(target) = self.link_target(&next)? else {
                        at = next;
                        continue;
                    };
                    hops += 1;
                    if hops > MAX_HOPS {
                        return Err("hop_limit_exceeded");
                    }
                    todo.extend(parts(&target));
                }
                Some(Component::ParentDir) => {
                    at.pop();
                }
                Some(Component::CurDir) | None => (),
                // Windows spells a canonical drive differently.
                Some(Component::RootDir) => {
                    at.push(part);
                    at = at.canonicalize().map_err(io_reason)?;
                }
                Some(Component::Prefix(_)) => at = part,
            }
        }
        if self.inside(&at).is_none() {
            at = at.canonicalize().map_err(io_reason)?;
        }
        Ok(at)
    }

    /// Why `path`, which has no links in it, must not be copied.
    fn forbidden(&self, path: &Path) -> Option<String> {
        if let Err(e) =
            sandbox::validate_path_against_protected(&Stage::Index, path, &self.protected, true)
        {
            let rule = e.protected_rule.unwrap_or("path");
            return Some(format!("protected_path ({rule})"));
        }
        if self.inside(path).is_some() {
            return None;
        }
        let name = path.file_name().unwrap_or_default();
        if P4_FILES.iter().any(|f| name == *f) {
            return Some("protected_path (p4_credential)".into());
        }
        (!self.allowed.is_empty() && !self.allowed.iter().any(|r| path.starts_with(r)))
            .then(|| "outside_allow_external_root".into())
    }

    fn is_dir(&self, path: &Path) -> bool {
        match self.inside(path) {
            Some(rel) if self.scan.is_file(rel) => false,
            Some(rel) if self.scan.files_under(rel).next().is_some() => true,
            _ => path.is_dir(),
        }
    }

    /// Plans a copy of the file or folder `source` at `dest`, with what its links name in their place.
    fn copy(&mut self, source: &Path, dest: &Path, parents: &mut Vec<PathBuf>) -> Result<()> {
        if let Some(reason) = self.forbidden(source) {
            self.issue(source, &reason, None);
            return Ok(());
        }
        let rel = self.inside(source).map(Path::to_owned);
        if !self.is_dir(source) {
            if let Some(rel) = &rel
                && self.scan.editable(rel)?
            {
                self.issue(source, "internal_link_to_editable", None);
            } else if rel.is_some_and(|r| self.scan.is_file(&r)) || source.is_file() {
                self.plan.files.insert(dest.into(), source.into());
                self.record(source, dest);
            } else {
                self.issue(source, "unsupported_file", None);
            }
            return Ok(());
        }
        let real = config::normalized(source)?;
        let holds = |p: &PathBuf| p.starts_with(&real);
        if parents.iter().any(|p| p == source)
            || self.outputs.iter().any(holds)
            || rel.is_none() && self.scan.root().starts_with(source)
        {
            self.issue(source, "circular_directory", None);
            return Ok(());
        }
        let mut names = BTreeSet::new();
        match fs::read_dir(source) {
            Ok(items) => {
                let items: std::io::Result<Vec<_>> = items.collect();
                names.extend(items?.iter().map(|i| i.file_name()));
            }
            // The baseline can restore a folder that is gone.
            Err(e) if rel.is_some() && e.kind() == ErrorKind::NotFound => (),
            Err(e) => {
                self.issue(source, io_reason(e), None);
                return Ok(());
            }
        }
        if let Some(rel) = &rel {
            let below = self.scan.files_under(rel).map(|f| f.strip_prefix(rel));
            names.extend(below.filter_map(|f| Some(f.ok()?.iter().next()?.to_owned())));
        }
        self.record(source, dest);
        parents.push(source.into());
        for name in names {
            let path = source.join(&name);
            // The baseline has no `.git` either.
            if name == ".git" || self.inside(&path).is_some_and(|r| self.scan.excluded(r)) {
                continue;
            }
            let dest = dest.join(&name);
            match self.resolve(source, Path::new(&name)) {
                Ok(real) => {
                    self.copy(&real, &dest, parents)?;
                    self.record(&path, &dest);
                }
                Err(reason) => self.issue(&path, reason, None),
            }
        }
        parents.pop();
        Ok(())
    }

    fn record(&mut self, source: &Path, dest: &Path) {
        if self.inside(source).is_none() {
            let source = local_key(&source.to_string_lossy());
            (self.plan.copied).insert(source, format!("{PREPARED}/{}", text(dest)));
        }
    }

    /// Plans every link of the baseline and the external files that the report includes.
    fn plan(mut self, ext: &Path, includes: &BTreeSet<String>) -> Result<Plan> {
        let scan = self.scan;
        let mut targets = vec![];
        let mut items = BTreeSet::new();
        for (path, link) in scan.links() {
            let stop = ["symlink_loop", "hop_limit_exceeded", "permission_denied"]
                .into_iter()
                .find(|r| link.issue.as_deref() == Some(*r));
            let dir = scan.root().join(path.parent().unwrap());
            let input = link.forced == Some("external_input_root_is_symlink");
            let real = match stop.map_or_else(|| self.resolve(&dir, &link.target), Err) {
                Ok(real) => real,
                Err(reason) => {
                    // Without a declared input the output would be no valid baseline.
                    let reason = if input {
                        "broken_external_input"
                    } else {
                        reason
                    };
                    self.issue(path, reason, Some(&link.target));
                    continue;
                }
            };
            if input {
                // The input itself must be no link.
                self.copy(&real, path, &mut vec![])?;
            } else if let Some(reason) = link.forced {
                self.issue(path, reason, Some(&link.target));
            } else {
                targets.push((path, real.clone()));
                items.insert(real);
            }
        }
        let mut headers = vec![];
        for raw in includes {
            let path = Path::new(raw);
            if !path.is_absolute() || is_system(raw) {
                continue;
            }
            match self.resolve(path, path) {
                Ok(real) if self.inside(&real).is_none() && !is_system(&text(&real)) => {
                    headers.push(real.clone());
                    items.insert(real);
                }
                Err("permission_denied") => self.issue(path, "permission_denied", None),
                // A header that is gone cannot be copied, and one in the client already is.
                _ => (),
            }
        }

        // A declared input is in the output already. What lies below another item comes with it.
        let declared = |p: &Path| {
            self.inside(p).is_some_and(|r| {
                self.inputs.iter().any(|i| r.starts_with(i)) && scan.files_under(r).next().is_some()
            })
        };
        let folders: BTreeSet<_> = items.iter().filter(|p| self.is_dir(p)).cloned().collect();
        let mut top = items.clone();
        top.retain(|p| !declared(p) && !p.ancestors().skip(1).any(|a| folders.contains(a)));
        let external = top.iter().filter(|p| self.inside(p).is_none());
        let bases = external.map(|p| match folders.contains(p) {
            true => p.as_path(),
            false => p.parent().unwrap(),
        });
        let roots = common_roots(bases.collect());
        let group = |i: usize| ext.join(format!("ext-{i:02}"));
        let place = |p: &Path| match self.inside(p) {
            Some(rel) if declared(p) => rel.to_owned(),
            Some(rel) => ext.join("internal").join(rel),
            None => {
                let i = roots.iter().position(|r| p.starts_with(r)).unwrap();
                group(i).join(p.strip_prefix(&roots[i]).unwrap())
            }
        };
        let dests: BTreeMap<_, _> = (items.iter())
            .map(|p| (p.clone(), lex_norm(&place(p))))
            .collect();
        self.plan.groups = (roots.iter().enumerate())
            .map(|(i, root)| (text(&group(i)), root.clone()))
            .collect();
        for source in &top {
            self.copy(source, &dests[source], &mut vec![])?;
        }
        for (path, real) in targets {
            let link = (dests[&real].clone(), folders.contains(&real));
            self.plan.links.insert(path.clone(), link);
        }
        // The report names every header used, so the copies stand in for their include folders.
        for header in headers {
            let mut dest = dests[&header].as_path();
            for dir in header.ancestors().skip(1) {
                dest = dest.parent().unwrap();
                if dest == ext {
                    break;
                }
                self.record(dir, dest);
            }
        }
        // The other files of the baseline keep their place.
        for path in scan.files_under(Path::new("")) {
            let source = scan.root().join(path);
            if let Some(reason) = self.forbidden(&source) {
                self.issue(path, &reason, None);
            }
            self.plan.files.insert(path.clone(), source);
        }
        Ok(self.plan)
    }
}

fn io_reason(e: std::io::Error) -> &'static str {
    match e.kind() {
        ErrorKind::NotFound | ErrorKind::NotADirectory => "broken_target",
        ErrorKind::PermissionDenied => "permission_denied",
        // ELOOP on Linux and macOS, ERROR_CANT_RESOLVE_FILENAME on Windows.
        _ if matches!(e.raw_os_error(), Some(40 | 62 | 1921)) => "symlink_loop",
        _ => "unreadable_target",
    }
}

/// Merges sorted folders that share more than their first component, so that relative includes
/// between them still work.
fn common_roots(folders: BTreeSet<&Path>) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = vec![];
    for dir in folders {
        if let Some(last) = roots.last_mut() {
            let both = last.components().zip(dir.components());
            let same = both.take_while(|(a, b)| a == b).map(|(a, _)| a);
            let common: PathBuf = same.collect();
            if common == *last || common.ancestors().count() > 2 {
                *last = common;
                continue;
            }
        }
        roots.push(dir.into());
    }
    roots
}

const SYSTEM: &str = "/usr/include /usr/local/include /usr/lib /usr/lib64 /lib /lib64 \
    /Library/Developer /Applications/Xcode.app /System/Library";

/// Headers of the system or the compiler, which the build finds without a copy.
fn is_system(path: &str) -> bool {
    let path = slash(path);
    let lower = path.to_ascii_lowercase();
    SYSTEM
        .split(' ')
        .any(|dir| Path::new(&path).starts_with(dir))
        || path.contains("/lib/clang/")
        || lower.contains("/program files")
            && (lower.contains("/windows kits/") || lower.contains("/microsoft visual studio/"))
}

/// The path of `to` from the folder of `link`, both relative to the output.
fn relative_to_link(link: &Path, to: &Path) -> PathBuf {
    let from: Vec<_> = link.parent().unwrap().components().collect();
    let to: Vec<_> = to.components().collect();
    let same = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    std::iter::repeat_n(Component::ParentDir, from.len() - same)
        .chain(to[same..].iter().copied())
        .collect()
}

/// What this run created. Dropped without `keep`, it removes exactly that.
#[derive(Default)]
struct Created {
    paths: Vec<PathBuf>,
    /// A folder of ours that another function fills.
    tree: Option<PathBuf>,
    keep: bool,
}
impl Created {
    fn dirs(&mut self, dir: &Path) -> Result<()> {
        let missing: Vec<_> = dir.ancestors().take_while(|d| !d.is_dir()).collect();
        for d in missing.into_iter().rev() {
            fs::create_dir(d).with_context(|| format!("create {}", d.display()))?;
            self.paths.push(d.into());
        }
        Ok(())
    }
    fn file(&mut self, path: &Path, data: &[u8]) -> Result<()> {
        self.dirs(path.parent().context("missing output folder")?)?;
        let mut file = fs::File::create_new(path)
            .with_context(|| format!("create fresh {}", path.display()))?;
        self.paths.push(path.into());
        Ok(file.write_all(data)?)
    }
}
impl Drop for Created {
    fn drop(&mut self) {
        if self.keep {
            return;
        }
        let mut failed = self.tree.take().and_then(|d| fs::remove_dir_all(d).err());
        for path in self.paths.iter().rev() {
            let removed = match path.symlink_metadata() {
                Ok(m) if m.is_dir() => fs::remove_dir(path),
                Ok(_) => fs::remove_file(path).or_else(|_| fs::remove_dir(path)),
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e),
            };
            failed = failed.or(removed.err());
        }
        if let Some(e) = failed {
            eprintln!("warning: failed to discard an incomplete prepared workspace: {e}");
        }
    }
}

/// Gives a copy the permissions of its source. A restored file starts with the default ones.
fn set_mode(
    file: &Path,
    source: Option<fs::Metadata>,
    executable: bool,
    readonly: bool,
) -> Result<()> {
    let mut permissions = source.map_or_else(|| file.metadata(), Ok)?.permissions();
    #[cfg(unix)]
    if executable {
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(permissions.mode() | 0o111);
    }
    #[cfg(not(unix))]
    let _ = executable;
    if readonly {
        // On Unix this clears the write bits only.
        permissions.set_readonly(true);
    }
    Ok(fs::set_permissions(file, permissions)?)
}

fn create_link(target: &Path, link: &Path, dir: bool) -> Result<()> {
    #[cfg(unix)]
    let made = {
        let _ = dir;
        std::os::unix::fs::symlink(target, link)
    };
    #[cfg(windows)]
    let made = if dir {
        std::os::windows::fs::symlink_dir(target, link)
    } else {
        std::os::windows::fs::symlink_file(target, link)
    };
    made.with_context(|| format!("create link {}", link.display()))
}

struct Outputs {
    out: PathBuf,
    manifest: PathBuf,
    config: Option<PathBuf>,
    normalized: Vec<PathBuf>,
}

/// Outputs may touch neither each other nor any input.
fn check_outputs(
    opts: &PrepareOptions,
    cfg: &ConfigV2,
    root: &Path,
    cdb: Option<&Path>,
) -> Result<Outputs> {
    let full = |p: &Path| -> Result<PathBuf> { Ok(lex_norm(&std::path::absolute(p)?)) };
    let out = full(&opts.out)?;
    let manifest = match &opts.manifest {
        Some(p) => full(p)?,
        None => {
            let mut name = out.file_name().context("--out has no name")?.to_owned();
            name.push(".manifest.json");
            out.with_file_name(name)
        }
    };
    let config = opts.config_out.as_deref().map(full).transpose()?;
    let named = [
        ("--out", Some(&out)),
        ("--manifest", Some(&manifest)),
        ("--config-out", config.as_ref()),
    ];
    let state = &cfg.workspace.state_root;
    let output = cfg
        .output
        .directory
        .replace("{state}", &state.to_string_lossy());
    let mut taken = vec![];
    for (name, path) in [
        ("the source workspace", Some(root)),
        ("<REPO>", Some(opts.repo.as_path())),
        ("workspace.state_root", Some(state.as_path())),
        ("output.directory", Some(Path::new(&output))),
        ("--config", Some(opts.config.as_path())),
        ("--report", opts.report.as_deref()),
        ("the compilation database", cdb),
    ] {
        if let Some(p) = path.filter(|p| !p.as_os_str().is_empty()) {
            taken.push((name, config::normalized(p)?));
        }
    }
    let mut normalized = vec![];
    for (name, path) in named {
        let Some(path) = path else { continue };
        let real = config::normalized(path)?;
        for (other, p) in &taken {
            ensure!(
                !real.starts_with(p) && !p.starts_with(&real),
                "{name} {} overlaps {other}",
                path.display()
            );
        }
        normalized.push(real.clone());
        taken.push((name, real));
        if opts.dry_run {
            continue;
        }
        match path.symlink_metadata() {
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            Err(e) => return Err(e).with_context(|| path.display().to_string()),
            Ok(_) => ensure!(
                name == "--out" && path.is_dir() && fs::read_dir(path)?.next().is_none(),
                "{name} {} already exists",
                path.display()
            ),
        }
    }
    Ok(Outputs {
        out,
        manifest,
        config,
        normalized,
    })
}

/// The workspace root of a plain directory, given its analysis folder or the root itself.
fn plain_root(repo: &Path, source: &Path) -> PathBuf {
    let source = lex_norm(source);
    let root = repo.ancestors().nth(source.components().count());
    root.filter(|_| repo.ends_with(&source))
        .unwrap_or(repo)
        .into()
}

/// The roots that take the original database to `PREPARED`, and the rules that take it from there
/// to a slot. Rules for generated paths stay in the configuration, below the new root.
fn path_maps(cfg: &ConfigV2, root: &Path, repo: &Path) -> Result<(PathMap, Vec<String>)> {
    let user = PathMap::parse(&cfg.cpp.path_map)?;
    let mut rules: Vec<_> = user
        .rules
        .iter()
        .filter_map(|(from, to)| {
            let rest = to.strip_prefix("{workspace}")?;
            Some((from.clone(), format!("{PREPARED}{rest}")))
        })
        .collect();
    let given = plain_root(&std::path::absolute(repo)?, &cfg.workspace.source_subdir);
    for path in [root, &given] {
        let from = text(path).trim_end_matches('/').to_owned();
        if !rules.iter().any(|(f, _)| *f == from) {
            rules.push((from, PREPARED.into()));
        }
    }
    rules.sort_by_key(|(from, _)| std::cmp::Reverse(from.len()));
    let map = PathMap { rules };
    let mut specs = vec![format!("{PREPARED}={{workspace}}")];
    for (from, to) in &user.rules {
        let spec = format!("{}={to}", map.apply_str(from));
        if !specs.contains(&spec) {
            specs.push(spec);
        }
    }
    Ok((map, specs))
}

/// The configuration that reads the output, still without its database.
fn prepared_config(
    opts: &PrepareOptions,
    config: &str,
    state_root: &Path,
    outputs: &Outputs,
    report: &PrepareReport,
) -> Result<ConfigV2> {
    let mut cfg: ConfigV2 = toml::from_str(config)?;
    cfg.workspace.state_root = state_root.into();
    cfg.vcs.baseline = Baseline::Prepared;
    cfg.vcs.prepared_dir = Some(outputs.out.clone());
    cfg.vcs.prepared_manifest = Some(outputs.manifest.clone());
    let ws = &mut cfg.workspace;
    for (list, added) in [
        (&mut ws.external_inputs, &report.external_inputs),
        (&mut ws.readonly, &report.readonly_files),
    ] {
        for path in added {
            if !list.contains(path) {
                list.push(path.clone());
            }
        }
    }
    let file = std::path::absolute(&opts.config)?;
    let dir = file.parent().context("missing config folder")?;
    let paths = [
        &mut cfg.cpp.cache_dir,
        &mut cfg.cpp.base_report,
        &mut cfg.execution.compiler_cache_dir,
        &mut cfg.rsi.coverage,
    ];
    for path in paths.into_iter().flatten() {
        *path = lex_norm(&dir.join(&*path));
    }
    Ok(cfg)
}

/// Builds the prepared workspace, or with `dry_run` only reports what it would hold.
pub fn run(opts: &PrepareOptions) -> Result<PrepareReport> {
    let config = crate::read(&opts.config)?;
    let shown = || opts.config.display().to_string();
    ensure!(
        config::version(&config).with_context(shown)? == 2,
        "prepare requires version = 2"
    );
    let mut cfg: ConfigV2 = toml::from_str(&config).with_context(shown)?;
    // The generated configuration must name the same folder from any working directory.
    let state = &mut cfg.workspace.state_root;
    if !state.as_os_str().is_empty() {
        *state = text(&config::normalized(state)?).into();
    }
    cfg.vcs.baseline = match (opts.vcs, cfg.vcs.baseline) {
        (PrepareVcsArg::P4, _) => Baseline::Have,
        (PrepareVcsArg::Prepared, _) => Baseline::Prepared,
        (PrepareVcsArg::Auto, Baseline::Submitted) => bail!("submitted unsupported"),
        (PrepareVcsArg::Auto, baseline) => baseline,
    };
    let repo = (opts.repo.canonicalize()).with_context(|| opts.repo.display().to_string())?;
    let client = match cfg.vcs.baseline {
        Baseline::Have => Some(P4Client::connect(&repo)?),
        _ => None,
    };
    let git = repo.ancestors().any(|d| d.join(".git").exists());
    let vcs = match opts.vcs {
        PrepareVcsArg::P4 => VcsArg::P4,
        _ => VcsArg::Auto,
    };
    config::resolve_vcs(vcs, Some(&cfg.vcs), git, client.is_some())?;
    let root = match &client {
        Some(c) => c.active_root.canonicalize()?,
        None => plain_root(&repo, &cfg.workspace.source_subdir),
    };
    if client.is_none() {
        cfg.vcs.prepared_dir = Some(root.clone());
    }
    // A command makes the database anew unless a static one is given.
    let configured = cfg
        .cpp
        .compile_commands
        .as_ref()
        .filter(|p| !p.as_os_str().is_empty() && (cfg.cpp.cdb_cmd.is_none() || p.is_file()));
    let cdb = (opts.compile_commands.as_ref().or(configured))
        .map(std::path::absolute)
        .transpose()?;
    let outputs = check_outputs(opts, &cfg, &root, cdb.as_deref())?;

    let mut includes = BTreeSet::new();
    if let Some(path) = &opts.report {
        let shown = || format!("build report {}", path.display());
        let report: Coverage =
            serde_json::from_slice(&fs::read(path).with_context(shown)?).with_context(shown)?;
        ensure!(
            !report.unit_coverage.is_empty(),
            "{} has no unitCoverage",
            shown()
        );
        includes.extend(report.unit_coverage.into_iter().flat_map(|u| u.includes));
    }
    let allowed = (opts.allow_external_root.iter())
        .map(|p| p.canonicalize().with_context(|| p.display().to_string()))
        .collect::<Result<Vec<_>>>()?;

    let mut scan = baseline::scan_for_prepare(&cfg, client.as_ref())?;
    let ext = ["external_inputs", "_atlas_external_inputs"]
        .into_iter()
        .find(|name| {
            root.join(name).symlink_metadata().is_err()
                && scan.files_under(Path::new(name)).next().is_none()
        })
        .context("both external_inputs and _atlas_external_inputs exist in the workspace")?;
    let declared = (cfg.workspace.external_inputs.iter()).map(|p| lex_norm(Path::new(p)));
    let planner = Planner {
        scan: &scan,
        inputs: declared.collect(),
        protected: sandbox::protected_paths(
            &cfg.execution,
            &ProtectedContext {
                runs_dir: cfg.workspace.state_root.clone(),
                ..Default::default()
            },
        ),
        allowed,
        outputs: outputs.normalized.clone(),
        plan: Plan::default(),
    };
    let mut plan = planner.plan(Path::new(ext), &includes)?;

    let ext_dir = outputs.out.join(ext);
    let (map, specs) = path_maps(&cfg, &root, &opts.repo)?;
    let slot = cfg.workspace.state_root.join("plan");
    let paths = cdb.as_ref().map(|input| RemapPaths {
        response_roots: cdb_remap::static_response_roots(&cfg, &root, input),
        original_root: root.clone(),
        workspace: slot.join("src"),
        gen_dir: slot.join("gen"),
        input: input.clone(),
        cdb_dir: ext_dir.join("cdb"),
    });
    if let Some(paths) = &paths
        && let Err(e) = cdb_remap::remap_with_extra_roots(paths, &map, &plan.copied, false)
    {
        plan.errors.push(PrepareIssue {
            path: text(&paths.input),
            reason: format!("cdb_remap_failed ({e:#})"),
            target: None,
        });
    }
    let uses_ext = paths.is_some() || plan.files.keys().any(|p| p.starts_with(ext));
    let mut report = PrepareReport {
        dry_run: opts.dry_run,
        source_root: root.clone(),
        out: outputs.out.clone(),
        manifest: outputs.manifest.clone(),
        config_out: outputs.config.clone(),
        files: plan.files.len(),
        external_inputs: uses_ext.then(|| ext.to_owned()).into_iter().collect(),
        external_groups: std::mem::take(&mut plan.groups),
        links: (plan.links.iter())
            .map(|(path, (target, _))| PreparedLink {
                path: text(path),
                target: text(target),
                original_target: text(&scan.links()[path].target),
            })
            .collect(),
        skipped_broken_links: std::mem::take(&mut plan.skipped),
        readonly_files: scan.readonly_files.clone(),
        errors: std::mem::take(&mut plan.errors),
        ..Default::default()
    };
    if opts.dry_run {
        return Ok(report);
    }
    if !report.errors.is_empty() {
        return Err(PrepareBlocked(report.errors).into());
    }

    let mut created = Created::default();
    created.dirs(&outputs.out)?;
    let mut rows = BTreeMap::new();
    let mut hashes = vec![];
    let ws = &cfg.workspace;
    let inputs: Vec<_> = (ws.external_inputs.iter().chain(&ws.static_generated_inputs))
        .map(|p| lex_norm(Path::new(p)))
        .chain([ext.into()])
        .collect();
    for (dest, source) in &plan.files {
        let readonly = inputs.iter().any(|i| dest.starts_with(i));
        let restored = source
            .strip_prefix(&root)
            .ok()
            .and_then(|rel| scan.restored(rel));
        let file = outputs.out.join(dest);
        let hash;
        if let Some((data, executable)) = restored {
            hash = baseline::sha(data);
            created.file(&file, data)?;
            set_mode(&file, None, executable, readonly)?;
        } else {
            let data = read_plain(source)?;
            hash = baseline::sha(&data);
            created.file(&file, &data)?;
            set_mode(&file, Some(source.metadata()?), false, readonly)?;
            hashes.push((source, hash.clone()));
        }
        rows.insert(text(dest), (hash, Some(text(source))));
    }
    let mut symlinks = BTreeMap::new();
    for (path, (target, dir)) in &plan.links {
        let link = outputs.out.join(path);
        created.dirs(link.parent().unwrap())?;
        if *dir {
            // An empty folder has no file that would create it.
            created.dirs(&outputs.out.join(target))?;
        }
        create_link(&relative_to_link(path, target), &link, *dir)?;
        created.paths.push(link.clone());
        let stored = fs::read_link(&link)?.to_string_lossy().into_owned();
        symlinks.insert(text(path), stored);
    }

    let mut prepared =
        prepared_config(opts, &config, &cfg.workspace.state_root, &outputs, &report)?;
    if let Some(paths) = &paths {
        created.dirs(&paths.cdb_dir)?;
        created.tree = Some(paths.cdb_dir.clone());
        cdb_remap::remap_with_extra_roots(paths, &map, &plan.copied, true)?;
        let input = paths.cdb_dir.join("compile_commands.json");
        let mut files = vec![(input.clone(), Some(text(&paths.input)))];
        let rsp = paths.cdb_dir.join("rsp");
        if rsp.is_dir() {
            for item in fs::read_dir(rsp)? {
                files.push((item?.path(), None));
            }
        }
        report.files += files.len();
        for (path, original) in files {
            let hash = baseline::sha(&fs::read(&path)?);
            set_mode(&path, Some(path.metadata()?), false, true)?;
            rows.insert(text(path.strip_prefix(&outputs.out)?), (hash, original));
        }
        prepared.cpp.cdb_cmd = None;
        prepared.cpp.compile_commands = Some(input.clone());
        prepared.cpp.path_map = specs;
        // No path of the client may be left in what a slot will compile.
        let slot = RemapPaths {
            original_root: root.clone(),
            workspace: paths.workspace.clone(),
            gen_dir: paths.gen_dir.clone(),
            input: input.clone(),
            cdb_dir: slot.join("cdb"),
            response_roots: cdb_remap::static_response_roots(&prepared, &root, &input),
        };
        cdb_remap::mapped_digest(&prepared, &slot).context("check the prepared database")?;
        report.compile_commands = Some(input);
    }

    scan.verify_unchanged()?;
    for (path, hash) in hashes {
        ensure!(
            baseline::sha(&read_plain(path)?) == hash,
            "source changed: {}",
            path.display()
        );
    }

    let files: Vec<_> = rows
        .iter()
        .map(|(path, (sha256, original))| {
            json!({"workspaceRel": path, "sha256": sha256, "originalPath": original})
        })
        .collect();
    let manifest = json!({
        "files": files,
        "symlinks": symlinks,
        "externalInputs": report.external_inputs,
        "readonlyFiles": report.readonly_files,
    });
    created.file(&outputs.manifest, &serde_json::to_vec_pretty(&manifest)?)?;
    if let Some(path) = &outputs.config {
        let toml = toml::to_string_pretty(&prepared)?;
        let parsed: ConfigV2 = toml::from_str(&toml).context("read the generated configuration")?;
        ensure!(
            serde_json::to_value(&parsed)? == serde_json::to_value(&prepared)?,
            "the generated configuration does not read back"
        );
        created.file(path, toml.as_bytes())?;
        prepared = parsed;
    }
    let m = baseline::inspect(&prepared, None, true).context("check the prepared workspace")?;
    ensure!(
        !m.snapshot_id.is_empty() && baseline::s0_snapshot_id(&m)? == m.snapshot_id,
        "the prepared snapshot ID is not stable"
    );
    report.snapshot_id = Some(m.snapshot_id);
    created.keep = true;
    Ok(report)
}

/// Reads a file whose path has no links in it, which also means none since the plan was made.
fn read_plain(path: &Path) -> Result<Vec<u8>> {
    let shown = || path.display().to_string();
    ensure!(
        path.canonicalize().with_context(shown)? == path && path.symlink_metadata()?.is_file(),
        "invalid disk source {}",
        shown()
    );
    fs::read(path).with_context(shown)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::temp;
    use serde_json::Value;

    fn plain(path: PathBuf) -> PathBuf {
        PathBuf::from(slash(&path.canonicalize().unwrap().to_string_lossy()))
    }
    fn put(path: &Path, data: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }
    /// A client in `ws` with the analysis folder `product`, and its configuration.
    fn fixture(tag: &str) -> (PathBuf, PrepareOptions) {
        let tmp = plain(temp(tag));
        put(&tmp.join("ws/product/src/main.cc"), "int main() {}\n");
        put(&tmp.join("ws/product/lib/lib.cc"), "int lib;\n");
        put(
            &tmp.join("rsi.toml"),
            &format!(
                "version = 2\n[vcs]\nbaseline = 'prepared'\n[workspace]\nstate_root = '{}'\n\
                 source_subdir = 'product'\neditable = ['src']\n[cpp]\ncache_dir = 'cache'\n\
                 cdb_cmd = ['make-cdb']\npath_map = ['{}/product/gen={{gen_dir}}']\n\
                 [rsi]\ncoverage = 'side/../cov.json'\n\
                 [output]\ndirectory = '{{state}}/out'\n[execution.stage.build]\nnetwork = true\n",
                text(&tmp.join("state")),
                text(&tmp.join("ws")),
            ),
        );
        let opts = PrepareOptions {
            repo: tmp.join("ws/product"),
            config: tmp.join("rsi.toml"),
            out: tmp.join("out/ws"),
            ..Default::default()
        };
        (tmp, opts)
    }
    fn manifest(report: &PrepareReport) -> Value {
        serde_json::from_slice(&fs::read(&report.manifest).unwrap()).unwrap()
    }

    #[test]
    fn copies_a_plain_tree_and_remaps_its_database() -> Result<()> {
        let (tmp, mut opts) = fixture("prepare-cdb");
        let root = tmp.join("ws");
        let product = root.join("product");
        put(&product.join("flags.rsp"), "-Iinc -include gen/g.h");
        let cdb = tmp.join("cdb.json");
        put(
            &cdb,
            &json!([{"directory": product, "file": "src/main.cc",
                "arguments": ["cc", "@flags.rsp", "-c", "src/main.cc"]}])
            .to_string(),
        );
        opts.compile_commands = Some(cdb.clone());
        // in another folder than the configuration it is made from
        let config_out = tmp.join("made/prepared.toml");
        fs::create_dir(tmp.join("made"))?;
        opts.config_out = Some(config_out.clone());
        opts.dry_run = true;
        let plan = run(&opts)?;
        assert_eq!((plan.files, plan.errors.len()), (3, 0));
        assert!(plan.render(PrepareFormat::Text)?.starts_with("plan "));
        assert!(!tmp.join("out").exists() && !config_out.exists());

        opts.dry_run = false;
        let report = run(&opts)?;
        assert_eq!(report.manifest, tmp.join("out/ws.manifest.json"));
        assert_eq!(report.external_inputs, ["external_inputs"]);
        // Three sources, the database and its response file.
        assert_eq!(report.files, 5);
        let m = manifest(&report);
        assert!(m["files"].as_array().unwrap().iter().all(|f| {
            f["sha256"].as_str().unwrap().len() == 64
                && (!f["originalPath"].is_null()
                    || f["workspaceRel"].as_str().unwrap().contains("rsp/"))
        }));
        let folder = tmp.join("out/ws/external_inputs/cdb");
        let rsp = fs::read_dir(folder.join("rsp"))?.next().unwrap()?.path();
        for file in [folder.join("compile_commands.json"), rsp] {
            assert!(file.metadata()?.permissions().readonly());
            let data = slash(&fs::read_to_string(file)?).replace("//", "/");
            assert!(
                data.contains("/prepared/product") && !data.contains(&text(&root)),
                "{data}"
            );
        }

        let made: ConfigV2 = toml::from_str(&fs::read_to_string(&config_out)?)?;
        assert_eq!(made.vcs.baseline, Baseline::Prepared);
        assert_eq!(made.rsi.coverage, Some(tmp.join("cov.json")));
        assert!(made.cpp.cdb_cmd.is_none());
        assert_eq!(made.cpp.cache_dir, Some(tmp.join("cache")));
        assert_eq!(
            made.cpp.path_map,
            ["/prepared={workspace}", "/prepared/product/gen={gen_dir}"]
        );
        let seen = baseline::inspect(&made, None, true)?.snapshot_id;
        assert_eq!(Some(&seen), report.snapshot_id.as_ref());
        assert_eq!(
            baseline::collect(&made, None, &tmp.join("s0"))?.snapshot_id,
            seen
        );

        // Nothing that exists is replaced.
        assert!(
            run(&opts)
                .unwrap_err()
                .to_string()
                .contains("already exists")
        );
        assert_eq!(manifest(&report), m);

        // A source path that no rule maps stops the run before it writes.
        opts.out = tmp.join("other/ws");
        opts.config_out = None;
        put(
            &cdb,
            &json!([{"directory": product, "file": "a.cc",
                "arguments": ["cc", format!("-DROOT={}", root.display())]}])
            .to_string(),
        );
        assert!(
            run(&opts)
                .unwrap_err()
                .to_string()
                .contains("cdb_remap_failed")
        );
        assert!(!tmp.join("other").exists());
        fs::remove_dir_all(tmp)?;
        Ok(())
    }

    #[test]
    fn git_entries_are_not_copied() -> Result<()> {
        let (tmp, opts) = fixture("prepare-git");
        put(&tmp.join("ws/.git/index"), "\0index");
        put(&tmp.join("ws/product/lib/.git"), "gitdir: elsewhere\n");
        // A linked folder outside the workspace is a clone as well.
        put(&tmp.join("sdk/a.h"), "a");
        put(&tmp.join("sdk/.git/HEAD"), "ref: refs/heads/main\n");
        put(&tmp.join("sdk/sub/.git"), "gitdir: ../.git/modules/sub\n");
        #[cfg(unix)]
        std::os::unix::fs::symlink(tmp.join("sdk"), tmp.join("ws/product/lib/sdk"))?;
        let report = run(&opts)?;
        let m = manifest(&report);
        let rows = m["files"].as_array().unwrap().iter();
        let rows: Vec<_> = rows.map(|f| f["workspaceRel"].as_str().unwrap()).collect();
        assert!(!rows.iter().any(|p| p.contains(".git")), "{rows:?}");
        assert_eq!(rows.len(), if cfg!(unix) { 3 } else { 2 });
        let out = &opts.out;
        assert!(!out.join(".git").exists() && !out.join("product/lib/.git").exists());
        #[cfg(unix)]
        {
            let sdk = out.join("product/lib/sdk");
            assert_eq!(fs::read(sdk.join("a.h"))?, b"a");
            assert!(!sdk.join(".git").exists() && !sdk.join("sub/.git").exists());
        }
        fs::remove_dir_all(tmp)?;
        Ok(())
    }

    #[test]
    fn outputs_overlap_nothing_and_a_failure_removes_only_its_own_files() -> Result<()> {
        let (tmp, opts) = fixture("prepare-guard");
        type Change = (&'static str, fn(&mut PrepareOptions, &Path));
        let changes: [Change; 7] = [
            ("source workspace", |o, t| o.out = t.join("ws/product/out")),
            ("source workspace", |o, t| o.out = t.into()),
            ("state_root", |o, t| o.out = t.join("state/x")),
            ("--config", |o, _| o.config_out = Some(o.config.clone())),
            ("--out", |o, _| o.manifest = Some(o.out.join("m.json"))),
            ("--manifest", |o, t| {
                o.manifest = Some(t.join("m"));
                o.config_out = Some(t.join("x/../m"));
            }),
            ("--report", |o, t| {
                o.report = Some(t.join("r.json"));
                o.manifest = o.report.clone();
            }),
        ];
        for (other, change) in changes {
            let mut opts = opts.clone();
            opts.dry_run = true;
            change(&mut opts, &tmp);
            let err = run(&opts).unwrap_err().to_string();
            assert!(err.contains("overlaps") && err.contains(other), "{err}");
        }
        fs::create_dir_all(&opts.out)?;
        {
            let mut created = Created::default();
            created.file(&opts.out.join("a/b"), b"x")?;
            set_mode(&opts.out.join("a/b"), None, false, true)?;
            created.file(&tmp.join("new/m.json"), b"x")?;
            assert!(created.file(&opts.config, b"x").is_err());
        }
        assert!(opts.config.exists() && !tmp.join("new").exists());
        assert!(fs::read_dir(&opts.out)?.next().is_none());
        put(&opts.out.join("mine"), "x");
        assert!(
            run(&opts)
                .unwrap_err()
                .to_string()
                .contains("already exists")
        );
        assert!(opts.out.join("mine").exists());
        fs::remove_dir_all(tmp)?;
        Ok(())
    }

    #[test]
    fn external_folders_share_a_root_and_system_headers_stay() {
        let paths = ["/a/x.d", "/p/sdk/inc", "/p/sdk/lib/z", "/p/tool", "/q"].map(Path::new);
        let roots = common_roots(paths.into());
        let want = ["/a/x.d", "/p/sdk", "/p/tool", "/q"].map(PathBuf::from);
        assert_eq!(roots, want);
        assert!(
            is_system("/usr/include/stdio.h") && is_system("/opt/llvm/lib/clang/20/include/a.h")
        );
        assert!(is_system(
            r"C:\Program Files (x86)\Windows Kits\10\Include\a.h"
        ));
        assert!(!is_system("/usr/includes/a.h") && !is_system("/proj/shared/a.h"));
        let to = relative_to_link(Path::new("product/a/link"), Path::new("ext/ext-00/f"));
        assert_eq!(text(&to), "../../ext/ext-00/f");
    }

    #[cfg(unix)]
    mod links {
        use super::*;
        use std::os::unix::fs::{PermissionsExt, symlink};

        fn reasons(issues: &[PrepareIssue]) -> Vec<(&str, &str)> {
            issues
                .iter()
                .map(|i| (i.path.as_str(), i.reason.as_str()))
                .collect()
        }

        #[test]
        fn mixed_links_become_direct_links_to_readonly_copies() -> Result<()> {
            let (tmp, mut opts) = fixture("prepare-links");
            let product = tmp.join("ws/product");
            let sdk = tmp.join("sdk");
            put(&sdk.join("tool.sh"), "#!/bin/sh\n");
            fs::set_permissions(sdk.join("tool.sh"), fs::Permissions::from_mode(0o755))?;
            put(&sdk.join("inc/api.h"), "#pragma once\n");
            put(&sdk.join("inc/used.h"), "");
            put(&sdk.join("dir/deep/f"), "f");
            put(&tmp.join("elsewhere/nested"), "n");
            symlink(tmp.join("elsewhere/nested"), sdk.join("dir/nested"))?;
            symlink("missing", sdk.join("dir/dangling"))?;
            symlink(sdk.join("tool.sh"), product.join("lib/tool"))?;
            symlink("../../../sdk/dir", product.join("lib/dir"))?;
            symlink("dir/deep/f", product.join("lib/through"))?;
            symlink(product.join("lib/lib.cc"), product.join("lib/own"))?;
            symlink("own", product.join("lib/own2"))?;
            symlink("nowhere", product.join("lib/broken"))?;
            symlink("loop", product.join("lib/loop"))?;
            let report = tmp.join("report.json");
            put(
                &report,
                &json!({"unitCoverage": [{"unit": "a.cc", "status": "ok", "includes":
                    ["src/a.h", "/usr/include/stdio.h", sdk.join("inc/used.h"), sdk.join("gone.h")]}]})
                .to_string(),
            );
            let cdb = tmp.join("cdb.json");
            put(
                &cdb,
                &json!([{"directory": product, "file": "src/main.cc", "arguments":
                    ["cc", format!("-I{}/inc", sdk.display()), format!("-I{}/none", sdk.display())]}])
                .to_string(),
            );
            opts.compile_commands = Some(cdb);
            opts.report = Some(report);
            opts.dry_run = true;
            let plan = run(&opts)?;
            assert!(plan.errors.is_empty(), "{:?}", plan.errors);
            assert!(!opts.out.exists());
            let dangling = text(&sdk.join("dir/dangling"));
            let mut skipped = reasons(&plan.skipped_broken_links);
            skipped.sort();
            assert_eq!(
                skipped,
                [
                    (dangling.as_str(), "broken_target"),
                    ("product/lib/broken", "broken_target"),
                    ("product/lib/loop", "symlink_loop"),
                ]
            );

            opts.dry_run = false;
            let done = run(&opts)?;
            assert_eq!(done.links, plan.links);
            let out = &opts.out;
            let links = manifest(&done)["symlinks"].clone();
            for (link, target) in &links.as_object().unwrap().clone() {
                let path = out
                    .join(link)
                    .parent()
                    .unwrap()
                    .join(target.as_str().unwrap());
                assert!(!path.symlink_metadata()?.is_symlink(), "{link}");
            }
            let own = "../../external_inputs/internal/product/lib/lib.cc";
            assert_eq!(links["product/lib/own"], own);
            assert_eq!(links["product/lib/own2"], own);
            let tool = out
                .join("product/lib/tool")
                .metadata()?
                .permissions()
                .mode();
            assert_eq!(tool & 0o777, 0o555);
            assert_eq!(fs::read(out.join("product/lib/dir/nested"))?, b"n");
            assert_eq!(fs::read(out.join("product/lib/through"))?, b"f");
            // The folder came once, for the link to it and the link below it.
            let files = manifest(&done)["files"].as_array().unwrap().clone();
            let deep = |f: &&Value| f["originalPath"] == json!(sdk.join("dir/deep/f"));
            assert_eq!(files.iter().filter(deep).count(), 1);
            let cdb = fs::read_to_string(done.compile_commands.unwrap())?;
            assert!(cdb.contains("-I/prepared/external_inputs/ext-00"), "{cdb}");
            assert!(cdb.contains(&format!("-I{}/none", sdk.display())), "{cdb}");
            // The client is as before.
            assert_eq!(
                fs::read_link(product.join("lib/own"))?,
                product.join("lib/lib.cc")
            );

            // The old configuration needs only the two paths.
            let mut cfg: ConfigV2 = toml::from_str(&fs::read_to_string(&opts.config)?)?;
            cfg.vcs.prepared_dir = Some(out.clone());
            assert!(baseline::inspect(&cfg, None, true).is_err());
            cfg.vcs.prepared_manifest = Some(done.manifest);
            assert_eq!(
                Some(baseline::inspect(&cfg, None, true)?.snapshot_id),
                done.snapshot_id
            );
            fs::remove_dir_all(tmp)?;
            Ok(())
        }

        #[test]
        fn unsafe_links_stop_the_run() -> Result<()> {
            let (tmp, mut opts) = fixture("prepare-unsafe");
            let product = tmp.join("ws/product");
            put(&tmp.join("state/runs/secret"), "");
            put(&tmp.join("ok/f"), "");
            put(&tmp.join("no/f"), "");
            put(&tmp.join("no/.p4tickets"), "");
            symlink(tmp.join("no/f"), tmp.join("ok/nested"))?;
            put(&tmp.join("round/f"), "");
            symlink(".", tmp.join("round/again"))?;
            for (link, target) in [
                ("src/link", tmp.join("ok/f")),
                ("lib/state", tmp.join("state/runs/secret")),
                ("lib/ticket", tmp.join("no/.p4tickets")),
                ("lib/denied", tmp.join("no/f")),
                ("lib/nested", tmp.join("ok")),
                ("lib/edit", product.join("src/main.cc")),
                ("lib/edits", product.join("src")),
                ("lib/round", tmp.join("round")),
            ] {
                symlink(target, product.join(link))?;
            }
            opts.allow_external_root = vec![tmp.join("ok"), tmp.join("round")];
            let err = run(&opts).unwrap_err();
            let mut found = reasons(&err.downcast_ref::<PrepareBlocked>().unwrap().0);
            found.sort();
            let at = |p: &str| text(&tmp.join(p));
            let want = [
                (at("no/.p4tickets"), "protected_path (p4_credential)"),
                (at("no/f"), "outside_allow_external_root"),
                (at("round"), "circular_directory"),
                (at("state/runs/secret"), "protected_path (runs)"),
                (at("ws/product/src/main.cc"), "internal_link_to_editable"),
                ("product/src/link".into(), "editable_symlink"),
            ];
            let want: Vec<_> = want.iter().map(|(p, r)| (p.as_str(), *r)).collect();
            assert_eq!(found, want);
            assert!(!opts.out.exists());
            // Without a list only the protected folder and the client itself are out of bounds.
            symlink(&tmp, product.join("lib/above"))?;
            opts.allow_external_root.clear();
            opts.dry_run = true;
            let errors = run(&opts)?.errors;
            assert!(reasons(&errors).contains(&(text(&tmp).as_str(), "protected_path (runs)")));
            fs::remove_dir_all(tmp)?;
            Ok(())
        }

        #[test]
        fn a_linked_external_input_becomes_a_folder() -> Result<()> {
            let (tmp, opts) = fixture("prepare-input");
            put(&tmp.join("sdk/a.h"), "a");
            put(&tmp.join("ws/external_inputs/mine"), "");
            symlink(tmp.join("sdk"), tmp.join("ws/shared"))?;
            let text = fs::read_to_string(&opts.config)?;
            put(
                &opts.config,
                &text.replace("editable =", "external_inputs = ['shared']\neditable ="),
            );
            symlink(tmp.join("sdk/a.h"), tmp.join("ws/product/lib/a.h"))?;
            let report = run(&opts)?;
            assert!(!opts.out.join("shared").symlink_metadata()?.is_symlink());
            assert_eq!(fs::read(opts.out.join("shared/a.h"))?, b"a");
            assert_eq!(report.links[0].target, "_atlas_external_inputs/ext-00/a.h");
            fs::remove_dir_all(tmp)?;
            Ok(())
        }
    }
}
