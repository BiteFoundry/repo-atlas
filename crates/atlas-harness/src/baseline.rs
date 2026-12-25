use crate::{
    config::{Baseline, ConfigDiagnostic, ConfigV2, UnopenedChanges},
    p4::{
        DirTraversal, MappingStatus, P4Client, P4Error, P4ErrorKind, P4ReadCmd::*, P4Response,
        PrintedFile, ScopeMapping, ScopeMappingSummary, base, field, filespec, indexed, local_key,
        number, resolve_where_by_depot, slash, under, unescape_p4_depot,
    },
};
use anyhow::{Context, Error, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::{Component, Path, PathBuf},
};

#[derive(Default, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestEntry {
    pub workspace_rel: String,
    pub analysis_rel: Option<String>,
    pub sha256: String,
    pub depot_file: Option<String>,
    pub have_rev: Option<u32>,
    pub file_type: Option<String>,
    pub head_rev: Option<u32>,
    pub digest: Option<String>,
    pub action: Option<String>,
    pub other_open: Vec<String>,
}
#[derive(Default, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub kind: String,
    pub p4_verified: bool,
    pub snapshot_id: String,
    pub created_at: String,
    pub client: Option<P4Client>,
    pub view_hash: Option<String>,
    pub have_hash: Option<String>,
    pub opened_hash: Option<String>,
    pub reconcile_hash: Option<String>,
    pub files: Vec<ManifestEntry>,
    pub symlinks: std::collections::BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mapping: Option<ScopeMappingSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub readonly_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unchecked_restored_symlinks: Vec<String>,
    pub effective_readonly: Vec<String>,
    pub shelves_detected: Vec<String>,
    pub warnings: Vec<String>,
    #[serde(skip)]
    pub link_outcome: Option<LinkOutcome>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntermediateLink {
    pub path: String,
    pub target: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct LinkIssue {
    pub logical_path: String,
    pub link_target: String,
    pub intermediate_links: Vec<IntermediateLink>,
    pub final_target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_group: Option<String>,
    pub reason: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct LinkReport {
    pub total_found: usize,
    pub shown: usize,
    pub omitted_details: usize,
    pub truncated: bool,
    pub scan_truncated: bool,
    pub unchecked_restored_symlinks: Vec<String>,
    pub items: Vec<LinkIssue>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct P4RecordDetail {
    pub stage: String,
    pub command: String,
    pub query_scope: Option<String>,
    pub scope_count: usize,
    pub record_index: usize,
    pub record_kind: String,
    pub present_fields: Vec<String>,
    pub mapping_resolved: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depot_file: Option<String>,
}

#[derive(Debug)]
pub struct LinkOutcome {
    pub completed: bool,
    pub report: LinkReport,
    pub all_items: Vec<LinkIssue>,
}

#[derive(Debug)]
pub enum BaselineError {
    P4LocalPathUnresolved {
        field: &'static str,
        reason: &'static str,
        fix: &'static str,
        detail: P4RecordDetail,
        mapping: Option<ScopeMappingSummary>,
    },
    P4RecordInvalid {
        field: &'static str,
        reason: &'static str,
        fix: &'static str,
        detail: P4RecordDetail,
        mapping: Option<ScopeMappingSummary>,
    },
    Inspection {
        link_outcome: Option<LinkOutcome>,
        stage: &'static str,
        reason: String,
        mapping: Option<ScopeMappingSummary>,
    },
    P4 {
        stage: &'static str,
        error: P4Error,
        mapping: Option<ScopeMappingSummary>,
    },
    NoHaveFiles {
        mapping: ScopeMappingSummary,
    },
    ExternalLinks {
        link_outcome: Option<LinkOutcome>,
        report: LinkReport,
        mapping: Option<ScopeMappingSummary>,
    },
    UnopenedChanges {
        link_outcome: Option<LinkOutcome>,
        action: String,
        path: String,
        shelves_detected: Vec<String>,
        mapping: Option<ScopeMappingSummary>,
    },
    UnsupportedFileType {
        link_outcome: Option<LinkOutcome>,
        file_type: String,
        path: String,
        mapping: Option<ScopeMappingSummary>,
    },
    Drift {
        link_outcome: Option<LinkOutcome>,
        reason: String,
        mapping: Option<ScopeMappingSummary>,
    },
}
impl BaselineError {
    pub(crate) fn links(&mut self) -> Option<&mut Option<LinkOutcome>> {
        use BaselineError::*;
        match self {
            ExternalLinks { link_outcome, .. }
            | UnopenedChanges { link_outcome, .. }
            | UnsupportedFileType { link_outcome, .. }
            | Drift { link_outcome, .. }
            | Inspection { link_outcome, .. } => Some(link_outcome),
            _ => None,
        }
    }
}
impl std::error::Error for BaselineError {}
impl std::fmt::Display for BaselineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::P4 { error, .. } => write!(f, "{error}"),
            Self::NoHaveFiles { .. } => {
                write!(f, "mapped P4 scope contains 0 synced (#have) files")
            }
            Self::ExternalLinks { report, .. } => write!(
                f,
                "{} invalid links (scanTruncated: {}): {:?}",
                report.total_found, report.scan_truncated, report.items
            ),
            Self::UnopenedChanges {
                action,
                path,
                shelves_detected,
                ..
            } => write!(
                f,
                "unopened {action}: {path} (shelvesDetected: {shelves_detected:?})"
            ),
            Self::UnsupportedFileType {
                file_type, path, ..
            } => write!(f, "unsupported P4 type {file_type} at {path}"),
            Self::P4LocalPathUnresolved { reason, .. } | Self::P4RecordInvalid { reason, .. } => {
                write!(f, "{reason}")
            }
            Self::Inspection { reason, .. } | Self::Drift { reason, .. } => write!(f, "{reason}"),
        }
    }
}

pub fn matches_path_prefix(path: &str, prefix: &str) -> bool {
    let p = local_key(prefix);
    let p = p.trim_end_matches('/');
    p.is_empty()
        || local_key(path)
            .strip_prefix(p)
            .is_some_and(|s| s.is_empty() || s.starts_with('/'))
}
fn input_paths(cfg: &ConfigV2) -> Result<Vec<PathBuf>> {
    cfg.workspace
        .external_inputs
        .iter()
        .chain(&cfg.workspace.static_generated_inputs)
        .map(|p| relative(p))
        .collect()
}
fn local_relative(path: &Path, source: &Path) -> Option<String> {
    let p = slash(&path.to_string_lossy());
    let s = slash(&source.to_string_lossy());
    matches_path_prefix(&p, &s).then(|| p[s.len()..].trim_start_matches('/').into())
}

pub fn in_editable_zone(
    cfg: &ConfigV2,
    readonly_files: &[String],
    mapping: Option<&ScopeMapping>,
    inputs: &[PathBuf],
    path: &Path,
) -> Result<bool> {
    let ws = &cfg.workspace;
    let source = relative(&name(&ws.source_subdir)?)?;
    let Some(rel) = local_relative(path, &source) else {
        return Ok(false);
    };
    let key = local_key(&rel);
    let matches = |p: &String| matches_path_prefix(&rel, p);
    Ok(ws.editable.iter().any(matches)
        && !ws.readonly.iter().any(matches)
        && !readonly_files.iter().any(|f| local_key(f) == key)
        && !inputs
            .iter()
            .any(|p| matches_path_prefix(&path.to_string_lossy(), &p.to_string_lossy()))
        && match mapping {
            Some(m) => m.eval_file(&rel)?.is_some(),
            None => true,
        })
}
pub fn editable_baseline_files<'a>(
    cfg: &ConfigV2,
    m: &'a Manifest,
) -> Result<BTreeMap<&'a str, &'a str>> {
    let mut files = BTreeMap::new();
    let mapping = m.mapping.clone().map(ScopeMapping);
    let inputs = input_paths(cfg)?;
    for e in &m.files {
        if let Some(rel) = e.analysis_rel.as_deref()
            && !m.symlinks.contains_key(&e.workspace_rel)
            && !(m.readonly_files.is_empty()
                && m.effective_readonly
                    .iter()
                    .any(|p| matches_path_prefix(rel, p)))
            && in_editable_zone(
                cfg,
                &m.readonly_files,
                mapping.as_ref(),
                &inputs,
                Path::new(&e.workspace_rel),
            )?
        {
            files.insert(e.workspace_rel.as_str(), rel);
        }
    }
    Ok(files)
}

pub fn inspect(cfg: &ConfigV2, client: Option<&P4Client>, full: bool) -> Result<Manifest> {
    snapshot(cfg, client, None, full, false)
}

pub fn collect(cfg: &ConfigV2, client: Option<&P4Client>, dest: &Path) -> Result<Manifest> {
    snapshot(cfg, client, Some(dest), true, false)
}

pub(crate) fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn s0_snapshot_id(manifest: &Manifest) -> Result<String> {
    let mut value = serde_json::to_value(manifest)?;
    let obj = value.as_object_mut().unwrap();
    obj.remove("snapshotId");
    obj.remove("createdAt");
    obj.remove("mapping");
    obj.remove("uncheckedRestoredSymlinks");
    value.sort_all_objects();
    let prefix = if manifest.kind == "prepared" {
        "prepared"
    } else {
        "p4-have"
    };
    Ok(format!(
        "{prefix}:{}",
        &sha(&serde_json::to_vec(&value)?)[..16]
    ))
}

fn relative(raw: &str) -> Result<PathBuf> {
    let path = PathBuf::from(slash(raw));
    ensure!(
        path.components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir)),
        "invalid workspace path {raw}"
    );
    Ok(crate::beam::lex_norm(&path))
}
fn name(path: &Path) -> Result<String> {
    Ok(slash(path.to_str().context("non-UTF8 path")?))
}
fn opt_str_field<'a>(r: &'a Value, key: &str) -> Result<Option<&'a str>, &'static str> {
    match &r[key] {
        Value::Null => Ok(None),
        Value::String(s) if !s.is_empty() => Ok(Some(s)),
        Value::String(_) => Err("empty P4 field"),
        _ => Err("non-string P4 field"),
    }
}
fn rows_hash(rows: &[Value]) -> Result<String> {
    let mut lines = rows
        .iter()
        .map(serde_json::to_string)
        .collect::<Result<Vec<_>, _>>()?;
    lines.sort();
    Ok(sha(lines.join("\n").as_bytes()))
}

fn view_hash(c: &P4Client, m: &Manifest) -> Result<String> {
    let mut spec = c.one(ClientOut)?;
    for key in ["Access", "Update"] {
        spec.as_object_mut().unwrap().remove(key);
    }
    ensure!(
        crate::p4::active_root(&spec, &c.orig_analysis_root)? == c.active_root
            && indexed(&spec, "View") == c.view
            && field(&spec, "LineEnd")? == c.line_end
            && field(&spec, "Options")? == c.options,
        BaselineError::Drift {
            link_outcome: None,
            reason: "P4 client changed since connect".into(),
            mapping: m.mapping.clone()
        }
    );
    Ok(sha(&serde_json::to_vec(&spec)?))
}

const MAX_LINK_DETAILS: usize = 50;
const MAX_SYMLINK_CHECKS: usize = 50_000;
#[derive(Default)]
struct LinkCollector {
    checked: BTreeSet<PathBuf>,
    collect_all: bool,
    all_items: Vec<LinkIssue>,
    report: LinkReport,
}
fn io_reason(e: std::io::Error) -> &'static str {
    if e.kind() == std::io::ErrorKind::PermissionDenied {
        "permission_denied"
    } else {
        "broken_target"
    }
}
fn trace_symlink(
    root: &Path,
    path: &Path,
    target: &Path,
    issue: &mut LinkIssue,
) -> std::result::Result<PathBuf, &'static str> {
    if target.as_os_str().is_empty() {
        return Err("broken_target");
    }
    let mut dir = path.parent().unwrap().to_owned();
    let mut remaining = target.to_owned();
    let mut seen = BTreeSet::new();
    loop {
        let mut parts = remaining.components();
        match parts.next() {
            None => return Ok(dir),
            Some(Component::CurDir) => {}
            Some(Component::ParentDir) if dir.pop() => {}
            Some(Component::Normal(p)) => {
                let link = dir.join(p);
                let abs = root.join(&link);
                let meta = abs.symlink_metadata().map_err(io_reason)?;
                if meta.is_symlink() {
                    let tail = parts.as_path();
                    if !seen.insert((dir.clone(), link.clone(), tail.to_owned())) {
                        return Err("symlink_loop");
                    }
                    if seen.len() >= 40 {
                        return Err("hop_limit_exceeded");
                    }
                    let next = fs::read_link(abs).map_err(io_reason)?;
                    issue.intermediate_links.push(IntermediateLink {
                        path: slash(&link.to_string_lossy()),
                        target: slash(&next.to_string_lossy()),
                    });
                    remaining = if tail.as_os_str().is_empty() {
                        next
                    } else {
                        next.join(tail)
                    };
                    continue;
                }
                if !meta.is_dir() && parts.clone().next().is_some() {
                    return Err("broken_target");
                }
                dir = link;
            }
            other => {
                issue.final_target = Some(slash(&dir.join(&remaining).to_string_lossy()));
                return Err(if !issue.intermediate_links.is_empty() {
                    "intermediate_symlink_escapes_workspace"
                } else if other == Some(Component::ParentDir) {
                    "escapes_workspace"
                } else {
                    "absolute_target"
                });
            }
        }
        remaining = parts.as_path().to_owned();
    }
}

impl LinkCollector {
    fn check(
        &mut self,
        root: &Path,
        path: &Path,
        target: std::io::Result<PathBuf>,
        forced: Option<&str>,
        external: &[String],
    ) -> Result<Option<String>> {
        let report = &mut self.report;
        if report.scan_truncated || !self.checked.insert(path.into()) {
            return Ok(None);
        }
        report.scan_truncated = self.checked.len() >= MAX_SYMLINK_CHECKS;
        let mut issue = LinkIssue {
            logical_path: name(path)?,
            ..Default::default()
        };
        let reason = match target.map_err(io_reason).and_then(|target| {
            issue.link_target = target.to_string_lossy().into_owned();
            trace_symlink(root, path, &target, &mut issue)
        }) {
            Err(reason) => forced
                .filter(|s| *s == "external_input_root_is_symlink")
                .unwrap_or(reason),
            Ok(resolved) => {
                issue.final_target = Some(name(&resolved)?);
                if let Some(reason) = forced {
                    reason
                } else if !issue.intermediate_links.is_empty() {
                    "intermediate_symlink_inside_workspace"
                } else if !external.iter().any(|s| resolved.starts_with(s)) {
                    "outside_external_inputs"
                } else {
                    return Ok(Some(issue.link_target));
                }
            }
        };
        report.total_found += 1;
        issue.reason = reason.into();
        if self.collect_all {
            let target = issue.final_target.as_deref().unwrap_or(&issue.link_target);
            issue.target_group = Some(
                Path::new(target)
                    .parent()
                    .map_or_else(|| target.to_owned(), |p| slash(&p.to_string_lossy())),
            );
            self.all_items.push(issue.clone());
        }
        if report.items.len() < MAX_LINK_DETAILS {
            report.items.push(issue);
        }
        report.shown = report.items.len();
        report.omitted_details = report.total_found - report.shown;
        report.truncated = report.omitted_details > 0;
        Ok(None)
    }
}

/// A link of the baseline as `prepare` sees it: nothing is rejected yet.
#[derive(Debug, PartialEq)]
pub(crate) struct ScannedLink {
    pub target: PathBuf,
    /// Why the link is no direct link into the external inputs.
    pub issue: Option<String>,
    /// What rejects the link wherever it points.
    pub forced: Option<&'static str>,
}

struct Snapshot<'a> {
    stage: &'static str,
    /// `workspace.external_inputs` and those of the prepared manifest.
    external: Vec<String>,
    /// Links by path when they are collected for `prepare` instead of checked.
    scan: Option<BTreeMap<PathBuf, ScannedLink>>,
    by_local_key: BTreeMap<String, PathBuf>,
    cfg: &'a ConfigV2,
    root: PathBuf,
    source: PathBuf,
    inputs: Vec<PathBuf>,
    files: BTreeMap<PathBuf, ManifestEntry>,
    by_depot: BTreeMap<String, PathBuf>,
    restore: BTreeMap<PathBuf, String>,
    excluded: BTreeSet<PathBuf>,
    mapping: Option<ScopeMapping>,
    reconcile: Vec<String>,
    links: LinkCollector,
    rejected: Option<BaselineError>,
    /// The size of the workspace files that `materialize` met.
    bytes: u64,
    m: Manifest,
}

pub(crate) fn with_mapping(
    mut e: Error,
    mapping: Option<ScopeMappingSummary>,
    stage: &'static str,
) -> Error {
    use BaselineError::*;
    if let Some(err) = e.downcast_mut::<BaselineError>() {
        match err {
            P4 { mapping: m, .. }
            | P4LocalPathUnresolved { mapping: m, .. }
            | P4RecordInvalid { mapping: m, .. }
            | Inspection { mapping: m, .. }
            | Drift { mapping: m, .. }
            | ExternalLinks { mapping: m, .. }
            | UnopenedChanges { mapping: m, .. }
            | UnsupportedFileType { mapping: m, .. } => *m = m.take().or(mapping),
            NoHaveFiles { .. } => {}
        }
        return e;
    }
    match e.downcast::<P4Error>() {
        Ok(error) => {
            let mapping = mapping.or_else(|| {
                if stage == "connect" {
                    return None;
                }
                Some(ScopeMappingSummary {
                    status: if error.kind == P4ErrorKind::Unmapped {
                        MappingStatus::Unmapped
                    } else {
                        MappingStatus::Indeterminate
                    },
                    direct_root_mapped: false,
                    rules: vec![],
                    query_scopes: vec![],
                })
            });
            P4 {
                error,
                mapping,
                stage,
            }
            .into()
        }
        Err(e) if e.is::<ConfigDiagnostic>() => e,
        Err(e) => Inspection {
            link_outcome: None,
            stage,
            reason: format!("{e:#}"),
            mapping,
        }
        .into(),
    }
}

pub(crate) fn validate_paths(cfg: &ConfigV2, path: &Path) -> Result<Vec<ConfigDiagnostic>> {
    cfg.diagnostics(path)
        .map_err(|e| with_mapping(e, None, "validate_paths"))
}

pub(crate) fn snapshot(
    cfg: &ConfigV2,
    client: Option<&P4Client>,
    dest: Option<&Path>,
    full: bool,
    collect_all: bool,
) -> Result<Manifest> {
    snapshot_with_bytes(cfg, client, dest, full, collect_all).map(|(m, _)| m)
}

/// `snapshot` and the total size of the workspace files. None when a fast plan did not scan them.
pub fn snapshot_with_bytes(
    cfg: &ConfigV2,
    client: Option<&P4Client>,
    dest: Option<&Path>,
    full: bool,
    collect_all: bool,
) -> Result<(Manifest, Option<u64>)> {
    snapshot_inner(cfg, client, dest, full, collect_all)
        .map_err(|e| with_mapping(e, None, "validate_root"))
}

fn open<'a>(
    cfg: &'a ConfigV2,
    client: Option<&P4Client>,
    collect_all: bool,
) -> Result<Snapshot<'a>> {
    let (client, root) = match cfg.vcs.baseline {
        Baseline::Prepared => (
            None,
            cfg.vcs
                .prepared_dir
                .as_deref()
                .context("missing prepared_dir")?,
        ),
        Baseline::Have => {
            let c = client.context("missing P4 client")?;
            (Some(c), c.active_root.as_path())
        }
        Baseline::Submitted => bail!("submitted unsupported"),
    };
    for e in validate_paths(cfg, root)? {
        if (e.field == "workspace.state_root" && !cfg.workspace.state_root.as_os_str().is_empty())
            || (e.field == "output.directory" && !cfg.output.directory.is_empty())
        {
            return Err(e.into());
        }
    }
    let root = root.canonicalize()?;
    let ws = &cfg.workspace;
    let source = relative(&name(&ws.source_subdir)?)?;
    let analysis = root.join(&source);
    ensure!(
        analysis.is_dir() && analysis.canonicalize()? == analysis,
        "invalid analysis root {}",
        analysis.display()
    );
    if let Some(c) = client {
        ensure!(
            c.orig_analysis_root.canonicalize()? == analysis,
            "source_subdir differs from P4 analysis root"
        );
    }
    Ok(Snapshot {
        stage: "validate_root",
        external: ws.external_inputs.clone(),
        scan: None,
        by_local_key: BTreeMap::new(),
        cfg,
        root,
        source,
        inputs: input_paths(cfg)?,
        mapping: None,
        reconcile: vec![],
        links: LinkCollector {
            collect_all,
            ..Default::default()
        },
        rejected: None,
        bytes: 0,
        files: BTreeMap::new(),
        by_depot: BTreeMap::new(),
        restore: BTreeMap::new(),
        excluded: BTreeSet::new(),
        m: Manifest {
            kind: if client.is_some() { "have" } else { "prepared" }.into(),
            created_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_secs()
                .to_string(),
            client: client.cloned(),
            effective_readonly: ws.readonly.clone(),
            ..Default::default()
        },
    })
}

fn snapshot_inner(
    cfg: &ConfigV2,
    client: Option<&P4Client>,
    dest: Option<&Path>,
    full: bool,
    collect_all: bool,
) -> Result<(Manifest, Option<u64>)> {
    let client = client.filter(|_| cfg.vcs.baseline == Baseline::Have);
    let mut s = open(cfg, client, collect_all)?;
    if let Some(c) = client {
        s.have(c, full)
            .map_err(|e| with_mapping(e, s.m.mapping.clone(), s.stage))?;
        if !full {
            return Ok((s.m, None));
        }
    }
    let declared = s.inputs.len();
    if client.is_none()
        && let Some(path) = &cfg.vcs.prepared_manifest
    {
        s.preload(path)?;
    }
    walk_workspace(&mut s, client, dest)
        .map_err(|e| with_mapping(e, s.m.mapping.clone(), s.stage))?;
    // Candidates know only the configured inputs, so files of the manifest's own are listed.
    let (inputs, added) = s.inputs.split_at(declared);
    for path in s.files.keys() {
        if added.iter().any(|p| path.starts_with(p))
            && in_editable_zone(cfg, &[], None, inputs, path)?
        {
            s.m.readonly_files.extend(local_relative(path, &s.source));
        }
    }
    let result = s.materialize(dest, client);
    if result.is_err()
        && let Some(dir) = dest
        && let Err(err) = fs::remove_dir_all(dir)
    {
        eprintln!(
            "warning: failed to discard inconsistent snapshot {}: {err}",
            dir.display()
        );
    }
    result.map(|(m, bytes)| (m, Some(bytes)))
}

/// The files and links of a baseline for `prepare`, with the contents `restore-have` restores.
pub(crate) struct PrepareScan<'a> {
    snapshot: Snapshot<'a>,
    client: Option<&'a P4Client>,
    printed: BTreeMap<PathBuf, PrintedFile>,
    /// Analysis-relative files that P4 has open or the baseline restores.
    pub readonly_files: Vec<String>,
}

/// Collects a baseline without rejecting its links. Without a client that is all of `prepared_dir`.
pub(crate) fn scan_for_prepare<'a>(
    cfg: &'a ConfigV2,
    client: Option<&'a P4Client>,
) -> Result<PrepareScan<'a>> {
    let mut s = open(cfg, client, true)?;
    s.scan = Some(BTreeMap::new());
    let (printed, readonly_files) =
        scan(&mut s, client).map_err(|e| with_mapping(e, s.m.mapping.clone(), s.stage))?;
    Ok(PrepareScan {
        snapshot: s,
        client,
        printed,
        readonly_files,
    })
}

type Restored = (BTreeMap<PathBuf, PrintedFile>, Vec<String>);
fn scan(s: &mut Snapshot, client: Option<&P4Client>) -> Result<Restored> {
    if let Some(c) = client {
        s.have(c, true)?;
    }
    let readonly = s.m.readonly_files.clone();
    walk_workspace(s, client, None)?;
    s.stage = "restore_print";
    let mut by_spec = match client {
        Some(c) => s.print_restored(c)?,
        None => BTreeMap::new(),
    };
    let mut printed = BTreeMap::new();
    for (path, spec) in s.restore.clone() {
        let f = by_spec.remove(&spec).context("missing restoration")?;
        if f.file_type.starts_with("symlink") {
            s.link(&path, Some(Path::new(std::str::from_utf8(&f.data)?)), None)?;
        }
        printed.insert(path, f);
    }
    ensure!(
        !s.links.report.scan_truncated,
        "scan_truncated: the workspace has {MAX_SYMLINK_CHECKS} or more symbolic links"
    );
    if let Some(e) = s.rejected.take() {
        return Err(e.into());
    }
    // From here on the report holds only links that appear later.
    s.links.report = LinkReport::default();
    Ok((printed, readonly))
}

impl PrepareScan<'_> {
    pub fn root(&self) -> &Path {
        &self.snapshot.root
    }
    pub fn links(&self) -> &BTreeMap<PathBuf, ScannedLink> {
        self.snapshot.scan.as_ref().unwrap()
    }
    /// Baseline files at or below `path`, links excluded.
    pub fn files_under<'b>(&'b self, path: &'b Path) -> impl Iterator<Item = &'b PathBuf> {
        (self.snapshot.files.range(path.to_owned()..))
            .map(|(p, _)| p)
            .take_while(move |p| p.starts_with(path))
            .filter(|p| !self.links().contains_key(*p))
    }
    pub fn is_file(&self, path: &Path) -> bool {
        self.snapshot.files.contains_key(path) && !self.links().contains_key(path)
    }
    /// Whether the file is on disk but not in the baseline.
    pub fn excluded(&self, path: &Path) -> bool {
        self.snapshot.excluded.contains(path)
    }
    pub fn editable(&self, path: &Path) -> Result<bool> {
        self.snapshot.editable(path)
    }
    /// The depot content and executable bit of a file the baseline restores.
    pub fn restored(&self, path: &Path) -> Option<(&[u8], bool)> {
        let f = self.printed.get(path)?;
        Some((&f.data, executable_type(&f.file_type)))
    }
    /// Fails when the links or the P4 state changed since the scan.
    pub fn verify_unchanged(&mut self) -> Result<()> {
        for (path, link) in self.links() {
            ensure!(
                self.printed.contains_key(path)
                    || fs::read_link(self.root().join(path)).ok().as_ref() == Some(&link.target),
                "link changed {}",
                path.display()
            );
        }
        let s = &mut self.snapshot;
        if let Some(c) = self.client {
            s.verify_drift(c)
                .map_err(|e| with_mapping(e, s.m.mapping.clone(), s.stage))?;
        }
        Ok(())
    }
}

fn walk_workspace(s: &mut Snapshot, client: Option<&P4Client>, dest: Option<&Path>) -> Result<()> {
    s.stage = "walk_workspace";
    if client.is_some() {
        s.walk(s.source.clone(), false, None)?;
    } else {
        s.walk(PathBuf::new(), true, None)?;
    }
    for path in s.inputs.clone() {
        if s.accessible(&path, true)? && client.is_some() {
            s.walk(path, true, None)?
        }
    }
    if let Some(dir) = dest {
        s.stage = "prepare_destination";
        let mut parent = std::path::absolute(dir)?;
        while !parent.try_exists()? {
            ensure!(parent.pop(), "missing destination ancestor");
        }
        ensure!(
            !parent.canonicalize()?.starts_with(&s.root),
            "destination overlaps source"
        );
        if let Some(parent) = dir.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::create_dir(dir).with_context(|| format!("create fresh snapshot {}", dir.display()))?;
    }
    Ok(())
}

impl Snapshot<'_> {
    fn analysis_rel(&self, path: &Path) -> Option<String> {
        local_relative(path, &self.source)
    }
    fn editable(&self, path: &Path) -> Result<bool> {
        in_editable_zone(
            self.cfg,
            &self.m.readonly_files,
            self.mapping.as_ref(),
            &self.inputs,
            path,
        )
    }

    fn prefixes(&self) -> (String, String) {
        let root = slash(&self.root.to_string_lossy());
        let client = &self.m.client.as_ref().unwrap().client_name;
        let active = format!("{}/", root.trim_end_matches('/'));
        (local_key(&active), local_key(&format!("//{client}/")))
    }

    fn query_scope(&self, scopes: &[String], r: &Value) -> Option<String> {
        if let [s] = scopes {
            return Some(s.clone());
        }
        let depot = field(r, "depotFile").ok();
        let known = depot.and_then(|d| self.by_depot.get(d));
        let absolute = |p: &PathBuf| local_key(&self.root.join(p).to_string_lossy());
        let origin = matches!(
            self.stage,
            "collect_files" | "collect_fstat" | "verify_where"
        );
        let path = if let Some(p) = known.filter(|_| origin) {
            absolute(p)
        } else if let Ok(p) = field(r, "path") {
            local_key(p)
        } else if let Ok(cf) = field(r, "clientFile") {
            let (root, client) = self.prefixes();
            let k = local_key(cf);
            match (k.starts_with(&root), k.starts_with(&client)) {
                (true, false) => k,
                (false, true) => {
                    local_key(&(root + &unescape_p4_depot(&slash(cf)[client.len()..])))
                }
                _ => return None,
            }
        } else if let Some(p) = known {
            absolute(p)
        } else {
            let d = depot?;
            let map = self.mapping.as_ref()?;
            let mut found = BTreeSet::new();
            for rule in map.0.rules.iter().filter(|r| r.active) {
                let prefix = base(&rule.depot);
                let mut rel = PathBuf::from(&rule.local_rel);
                if rule.recursive && under(d, prefix) {
                    rel.push(unescape_p4_depot(&d[prefix.len() + 1..]));
                } else if rule.depot != d {
                    continue;
                }
                if map.eval_file(&name(&rel).ok()?).ok()?.as_deref() == Some(d) {
                    found.insert(absolute(&self.source.join(rel)));
                }
            }
            (found.len() == 1).then(|| found.pop_first().unwrap())?
        };
        let mut matches = vec![];
        for s in scopes {
            let k = local_key(&unescape_p4_depot(s));
            let recursive = k.ends_with("/...");
            if (recursive && under(&path, base(&k))) || (!recursive && k == path) {
                matches.push((base(&k).len(), s));
            }
        }
        matches.sort_unstable();
        let (best, s) = matches.pop()?;
        matches
            .last()
            .is_none_or(|(n, _)| *n != best)
            .then(|| s.clone())
    }

    fn record_error(&self, i: usize, r: &Value, path: bool, reason: &'static str) -> Error {
        use BaselineError::*;
        let mapping = self.m.mapping.clone();
        let scopes = &mapping.as_ref().unwrap().query_scopes;
        let (command, field, scopes) = match self.stage {
            "collect_have" => ("have", "vcs.have", scopes),
            "collect_files" => ("files", "vcs.have", scopes),
            "collect_fstat" => ("fstat", "vcs.have", scopes),
            "verify_where" => ("where", "vcs.have", scopes),
            "collect_opened" => ("opened", "vcs.opened", scopes),
            _ => ("reconcile -n", "vcs.unopened_changes", &self.reconcile),
        };
        let present_fields: Vec<_> = r.as_object().unwrap().keys().cloned().collect();
        let file = |k: &String| {
            matches!(
                k.as_str(),
                "depotFile" | "path" | "clientFile" | "action" | "haveRev" | "rev" | "workRev"
            )
        };
        let kind = match (present_fields.iter().any(file), r.get("data")) {
            (true, _) => "file",
            (_, Some(_)) => "message",
            _ => "unknown",
        };
        let detail = P4RecordDetail {
            command: command.into(),
            stage: self.stage.into(),
            query_scope: self.query_scope(scopes, r),
            scope_count: scopes.len(),
            record_index: i,
            record_kind: kind.into(),
            present_fields,
            mapping_resolved: true,
            depot_file: crate::p4::field(r, "depotFile").ok().map(String::from),
        };
        let fix = "check P4 file records and client mapping";
        if path {
            anyhow!(P4LocalPathUnresolved {
                field,
                reason,
                fix,
                detail,
                mapping
            })
        } else {
            anyhow!(P4RecordInvalid {
                field,
                reason,
                fix,
                detail,
                mapping
            })
        }
    }

    fn resolve_local(&self, r: &Value, raw: Option<&str>) -> Result<Option<PathBuf>, &'static str> {
        let (root, client) = self.prefixes();
        let depot = opt_str_field(r, "depotFile")?;
        let parse = |s: &str| {
            let p = relative(s).ok()?;
            Some(self.source.join(self.analysis_rel(&p)?))
        };
        let parse_direct_local = |s: &str| {
            local_key(s).strip_prefix(&root)?;
            parse(&slash(s)[root.len()..])
        };
        let parse_client_syntax = |s: &str| parse(&unescape_p4_depot(&slash(s)[client.len()..]));
        let key = |p: &PathBuf| local_key(&p.to_string_lossy());
        let parse_client_file_candidates = |cf: &str| {
            let k = local_key(cf);
            let (active, syntax) = (k.starts_with(&root), k.starts_with(&client));
            if !active && !syntax {
                return Err("P4 clientFile is outside active client root");
            }
            let a = parse_direct_local(cf);
            let b = syntax.then(|| parse_client_syntax(cf)).flatten();
            let mut paths: Vec<_> = a.into_iter().chain(b).collect();
            paths.dedup_by_key(|p| key(p));
            if paths.is_empty() {
                return Err("P4 clientFile is outside analysis root");
            }
            Ok(paths)
        };
        let mut paths = match opt_str_field(r, "clientFile")? {
            Some(cf) => parse_client_file_candidates(cf)?,
            None => vec![],
        };
        if let Some(p) = raw.or(opt_str_field(r, "path")?) {
            let p = parse_direct_local(p).ok_or("P4 path outside analysis root")?;
            if !paths.is_empty() && !paths.iter().any(|a| key(a) == key(&p)) {
                return Err("P4 path and clientFile conflict");
            }
            paths = vec![p];
        }
        if let Some(known) = depot.and_then(|d| self.by_depot.get(d)) {
            if !paths.is_empty() && !paths.iter().any(|a| key(a) == key(known)) {
                return Err("P4 record path conflicts with verified have mapping");
            }
            return Ok(Some(known.clone()));
        }
        if paths.is_empty() {
            let missing = "Cannot resolve a unique local path for a P4 record";
            return depot.map(|_| None).ok_or(missing);
        }
        let map = self.mapping.as_ref().unwrap();
        let verify_mapping = |p: &PathBuf| {
            let d = map.eval_file(&self.analysis_rel(p).unwrap()).ok().flatten();
            d.is_some() && (depot.is_none() || depot == d.as_deref())
        };
        paths.retain(verify_mapping);
        let mut p = paths.pop().ok_or("scope depot mismatch")?;
        if !paths.is_empty() {
            return Err("ambiguous P4 clientFile matches both active root and client syntax");
        }
        if let Some(canonical) = self.by_local_key.get(&key(&p)) {
            let entry = self.files.get(canonical);
            let have = entry.and_then(|e| e.depot_file.as_deref());
            if depot.is_some() && (have != depot || !verify_mapping(canonical)) {
                return Err("P4 record conflicts with case-equivalent have file");
            }
            p = canonical.clone()
        }
        Ok(Some(p))
    }

    fn resolve_record_paths(&self, c: &P4Client, rows: &[Value]) -> Result<Vec<PathBuf>> {
        let fail = |i, e| self.record_error(i, &rows[i], true, e);
        let mut paths = vec![PathBuf::new(); rows.len()];
        let mut batch = vec![];
        for (i, r) in rows.iter().enumerate() {
            match self.resolve_local(r, None).map_err(|e| fail(i, e))? {
                Some(p) => paths[i] = p,
                None => batch.push((i, field(r, "depotFile")?)),
            }
        }
        if !batch.is_empty() {
            for (i, raw) in self.where_paths(c, rows, batch)? {
                let local = self.resolve_local(&rows[i], Some(&raw));
                paths[i] = local.map_err(|e| fail(i, e))?.unwrap();
            }
        }
        Ok(paths)
    }

    fn where_paths(
        &self,
        c: &P4Client,
        rows: &[Value],
        batch: Vec<(usize, &str)>,
    ) -> Result<Vec<(usize, String)>> {
        let fail = |i, e| self.record_error(i, &rows[i], true, e);
        let unmapped = "P4 depotFile is unmapped in client view";
        let multiple = "P4 depotFile resolves to multiple local paths";
        let mut seen = BTreeSet::new();
        let mut deps = vec![];
        for &(_, d) in &batch {
            if seen.insert(d) {
                deps.push(d.to_owned());
            }
        }
        let result = c.records(WhereFiles(deps.clone()));
        let paths = result.and_then(|r| resolve_where_by_depot(&deps, &r));
        let paths = paths.map_err(|e| {
            if let Some(err) = e.downcast_ref::<P4Error>()
                && err.kind == P4ErrorKind::Unmapped
            {
                if let Some(&(i, _)) = batch.iter().find(|(_, d)| Some(*d) == err.path.as_deref()) {
                    return fail(i, unmapped);
                }
                let msg = "cannot attribute unmapped where batch";
                return P4Error::new(P4ErrorKind::Indeterminate, "where", msg).into();
            }
            e
        })?;
        let mut out = vec![];
        for (i, d) in batch {
            match paths.get(d).map(Vec::as_slice).unwrap_or_default() {
                [p] => out.push((i, p.clone())),
                [] => return Err(fail(i, unmapped)),
                _ => return Err(fail(i, multiple)),
            }
        }
        Ok(out)
    }

    fn have(&mut self, c: &P4Client, full: bool) -> Result<()> {
        self.stage = "discover_mapping";
        let mapping =
            ScopeMapping::discover(c, &self.root.join(&self.source), &name(&self.source)?)?;
        let scope = mapping.0.query_scopes.clone();
        self.m.mapping = Some(mapping.summary());
        if mapping.status() != MappingStatus::Mapped {
            let kind = if mapping.status() == MappingStatus::Unmapped {
                P4ErrorKind::Unmapped
            } else {
                P4ErrorKind::Indeterminate
            };
            return Err(P4Error::new(kind, "where", "no effective mapping").into());
        }
        self.mapping = Some(mapping);
        if full {
            self.stage = "verify_view";
            self.m.view_hash = Some(view_hash(c, &self.m)?);
            self.stage = "collect_have";
            let have = c.records(Have(scope.to_vec()))?;
            if have.is_empty() {
                return Err(BaselineError::NoHaveFiles {
                    mapping: self.m.mapping.clone().unwrap(),
                }
                .into());
            }
            self.m.have_hash = Some(rows_hash(&have)?);
            let mut requests = vec![];
            let paths = self.resolve_record_paths(c, &have)?;
            let mut have_index = BTreeMap::new();
            for (i, (r, path)) in have.iter().zip(paths).enumerate() {
                let invalid = |_| self.record_error(i, r, false, "invalid P4 have record");
                let depot = field(r, "depotFile").map_err(invalid)?;
                let rev = number(r, "haveRev").map_err(invalid)?;
                let key = local_key(&name(&path)?);
                if have_index.insert(depot, i).is_some()
                    || self.by_local_key.insert(key, path.clone()).is_some()
                {
                    return Err(self.record_error(i, r, false, "duplicate P4 have record"));
                }
                self.by_depot.insert(depot.to_owned(), path);
                requests.push(format!("{depot}#{rev}"));
            }
            self.stage = "collect_files";
            let file_rows = c.records(FilesAtRevs(requests.clone()))?;
            let mut files = BTreeMap::new();
            let mut pending = BTreeSet::from_iter(requests.clone());
            for (i, file) in file_rows.iter().enumerate() {
                let invalid = |_| self.record_error(i, file, false, "invalid P4 files record");
                let depot = field(file, "depotFile").map_err(invalid)?;
                let rev = number(file, "rev").map_err(invalid)?;
                let ty = field(file, "type").map_err(invalid)?;
                let action = field(file, "action").map_err(invalid)?;
                if !pending.remove(&format!("{depot}#{rev}")) {
                    return Err(self.record_error(i, file, false, "unexpected P4 files record"));
                }
                files.insert(depot, (rev, ty, action));
            }
            let missing = |cmd: &str, pending: BTreeSet<String>| -> Result<()> {
                if let Some(p) = pending.first() {
                    let msg = format!("missing p4 {cmd} response for {p}");
                    return Err(P4Error::new(P4ErrorKind::Indeterminate, cmd, &msg).into());
                }
                Ok(())
            };
            missing("files", pending)?;
            self.stage = "collect_fstat";
            let mut pending = BTreeSet::from_iter(requests.clone());
            let stat_rows = c.records(FstatAtRevs(requests))?;
            for (i, stat) in stat_rows.iter().enumerate() {
                let invalid = |_| self.record_error(i, stat, false, "invalid P4 fstat record");
                let depot = field(stat, "depotFile").map_err(invalid)?;
                let rev = number(stat, "haveRev").map_err(invalid)?;
                let head_rev = number(stat, "headRev").map_err(invalid)?;
                if !pending.remove(&format!("{depot}#{rev}")) {
                    return Err(self.record_error(i, stat, false, "unexpected P4 fstat record"));
                }
                self.resolve_local(stat, None)
                    .map_err(|e| self.record_error(i, stat, true, e))?;
                let path = &self.by_depot[depot];
                let (rev, ty, action) = files[depot];
                let mut other_open = indexed(stat, "otherOpen");
                if other_open.is_empty()
                    && let Some(v) = stat.get("otherOpen")
                {
                    if let Some(a) = v.as_array() {
                        other_open = a
                            .iter()
                            .filter_map(Value::as_str)
                            .map(String::from)
                            .collect();
                    } else if v != 0 && v != "0" {
                        other_open.push(v.as_str().map_or_else(|| v.to_string(), String::from));
                    }
                }
                let entry = ManifestEntry {
                    depot_file: Some(depot.to_owned()),
                    have_rev: Some(rev),
                    file_type: Some(ty.into()),
                    action: Some(action.into()),
                    head_rev: Some(head_rev),
                    digest: stat["digest"].as_str().map(String::from),
                    other_open,
                    ..Default::default()
                };
                self.files.insert(path.clone(), entry);
            }
            missing("fstat", pending)?;
            self.stage = "verify_where";
            let batch: Vec<_> = have_index.into_iter().map(|(d, i)| (i, d)).collect();
            for (i, raw) in self.where_paths(c, &have, batch)? {
                let r = &have[i];
                let path = &self.by_depot[field(r, "depotFile")?];
                if local_key(&raw) != local_key(&name(&self.root.join(path))?) {
                    return Err(self.record_error(i, r, true, "P4 where mapping mismatch"));
                }
            }
        } else {
            self.m
                .warnings
                .push("unknown: have revisions and unopened changes (use --full)".into());
        }
        self.stage = "collect_opened";
        let opened = c.records(Opened(scope.to_vec()))?;
        self.m.opened_hash = Some(rows_hash(&opened)?);
        let mut restore = BTreeSet::new();
        let paths = self.resolve_record_paths(c, &opened)?;
        for (i, (r, path)) in opened.iter().zip(paths).enumerate() {
            if let Some(rel) = self.analysis_rel(&path) {
                self.m.readonly_files.push(rel);
            }
            let invalid = |reason| self.record_error(i, r, false, reason);
            let action =
                field(r, "action").map_err(|_| invalid("missing or invalid P4 opened action"))?;
            let add = match action {
                "edit" | "delete" | "move/delete" | "integrate" => false,
                "add" | "move/add" | "branch" => true,
                _ => return Err(invalid("unexpected P4 opened action")),
            };
            if !full {
                continue;
            }
            if self.files.contains_key(&path) {
                ensure!(
                    !add,
                    invalid("opened add conflicts with existing have file")
                );
                restore.insert(path);
            } else {
                ensure!(
                    add,
                    invalid("opened tracked file missing from have baseline")
                );
                self.excluded.insert(path);
            }
        }
        self.stage = "collect_shelves";
        // A rejected collection has no manifest. Include the observed shelf IDs in its diagnostic.
        for r in c.records(ShelvedChanges(c.client_name.clone()))? {
            self.m
                .shelves_detected
                .push(number(&r, "change")?.to_string());
        }
        if !full {
            self.protect();
            return Ok(());
        }
        self.stage = "collect_reconcile";
        self.reconcile = self.collect_reconcile_scopes()?;
        let changes = self.preview(c)?;
        self.m.reconcile_hash = Some(rows_hash(&changes)?);
        let paths = self.resolve_record_paths(c, &changes)?;
        for (i, (r, path)) in changes.iter().zip(paths).enumerate() {
            let action = field(r, "action")
                .map_err(|_| self.record_error(i, r, false, "invalid reconcile action"))?;
            let reject = self.cfg.vcs.unopened_changes == UnopenedChanges::Reject;
            if reject
                && (!matches!(action, "add" | "move/add") || self.editable(&path)?)
                && self.rejected.is_none()
            {
                self.rejected = Some(BaselineError::UnopenedChanges {
                    link_outcome: None,
                    action: action.into(),
                    path: name(&path)?,
                    shelves_detected: self.m.shelves_detected.clone(),
                    mapping: self.m.mapping.clone(),
                })
            }
            let invalid = |reason| self.record_error(i, r, false, reason);
            match action {
                "edit" | "delete" | "move/delete" => {
                    ensure!(
                        self.files.contains_key(&path),
                        invalid("reconcile change missing from have baseline")
                    );
                    restore.insert(path);
                }
                "add" | "move/add" => {
                    ensure!(
                        !self.files.contains_key(&path),
                        invalid("reconcile add conflicts with existing have file")
                    );
                    self.excluded.insert(path.clone());
                    self.m
                        .warnings
                        .push(format!("excluded {action}: {}", path.display()));
                }
                _ => return Err(invalid("unexpected reconcile action")),
            }
        }
        for (path, e) in &self.files {
            let ty = e.file_type.as_deref().unwrap();
            let (base, mods) = ty.split_once('+').unwrap_or((ty, ""));
            let restoring = restore.contains(path);
            let editable = self.editable(path)?;
            if (editable || restoring)
                && (mods.contains(['k', 'l'])
                    || matches!(base, "utf16" | "ktext" | "kxtext")
                    || editable && matches!(base, "binary" | "xbinary"))
            {
                return Err(BaselineError::UnsupportedFileType {
                    link_outcome: None,
                    file_type: ty.into(),
                    path: name(path)?,
                    mapping: self.m.mapping.clone(),
                }
                .into());
            }
            if restoring {
                self.m.readonly_files.push(self.analysis_rel(path).unwrap());
                self.restore.insert(
                    path.clone(),
                    format!("{}#{}", e.depot_file.as_ref().unwrap(), e.have_rev.unwrap()),
                );
            }
        }
        self.protect();
        self.m.p4_verified = full;
        Ok(())
    }

    fn drift(&self, label: &str) -> anyhow::Error {
        BaselineError::Drift {
            link_outcome: None,
            reason: format!("P4 {label} changed during collection"),
            mapping: self.m.mapping.clone(),
        }
        .into()
    }

    fn verify_drift(&mut self, c: &P4Client) -> Result<()> {
        self.stage = "verify_drift";
        let scope = &self.mapping.as_ref().unwrap().0.query_scopes;
        for (label, changed) in [
            ("view", Some(view_hash(c, &self.m)?) != self.m.view_hash),
            (
                "have",
                Some(rows_hash(&c.records(Have(scope.clone()))?)?) != self.m.have_hash,
            ),
            (
                "opened",
                Some(rows_hash(&c.records(Opened(scope.clone()))?)?) != self.m.opened_hash,
            ),
            (
                "reconcile scopes",
                self.collect_reconcile_scopes()? != self.reconcile,
            ),
        ] {
            if changed {
                return Err(self.drift(label));
            }
        }
        self.check_links()?;
        self.stage = "verify_reconcile_drift";
        let rows = self.preview(c)?;
        if Some(rows_hash(&rows)?) != self.m.reconcile_hash {
            return Err(self.drift("reconcile -n"));
        }
        self.resolve_record_paths(c, &rows)?;
        Ok(())
    }

    /// The restored files by `depot#rev`, all of them and of the expected type.
    fn print_restored(&self, c: &P4Client) -> Result<BTreeMap<String, PrintedFile>> {
        if self.restore.is_empty() {
            return Ok(BTreeMap::new());
        }
        let P4Response::Raw(raw) =
            c.exec(PrintBatchRaw(self.restore.values().cloned().collect()))?
        else {
            unreachable!()
        };
        let printed: BTreeMap<_, _> = raw
            .into_iter()
            .map(|f| (format!("{}#{}", f.depot_file, f.rev), f))
            .collect();
        for (path, spec) in &self.restore {
            let f = printed.get(spec).context("missing restoration")?;
            if Some(&f.file_type) != self.files[path].file_type.as_ref() {
                let msg = format!("type mismatch for {spec}");
                return Err(P4Error::new(P4ErrorKind::Indeterminate, "print", &msg).into());
            }
        }
        Ok(printed)
    }

    /// Takes the inputs and read-only files of a prepared manifest before links are checked.
    fn preload(&mut self, manifest: &Path) -> Result<()> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Extra {
            #[serde(default)]
            external_inputs: Vec<String>,
            #[serde(default)]
            readonly_files: Vec<String>,
        }
        let shown = || format!("prepared manifest {}", manifest.display());
        let value: Value =
            serde_json::from_slice(&fs::read(manifest).with_context(shown)?).with_context(shown)?;
        // Without "files" the manifest is a plain map from path to hash.
        if value.get("files").is_none() {
            return Ok(());
        }
        let extra: Extra = serde_json::from_value(value).with_context(shown)?;
        for raw in &extra.external_inputs {
            let path = relative(raw)?;
            self.external.push(name(&path)?);
            if !self.inputs.contains(&path) {
                self.inputs.push(path);
            }
        }
        self.m.readonly_files.extend(extra.readonly_files);
        Ok(())
    }

    fn check_links(&mut self) -> Result<()> {
        let mut report = std::mem::take(&mut self.links.report);
        report.unchecked_restored_symlinks = self.m.unchecked_restored_symlinks.clone();
        self.m.link_outcome = Some(LinkOutcome {
            completed: true,
            report: report.clone(),
            all_items: std::mem::take(&mut self.links.all_items),
        });
        if report.total_found > 0 || report.scan_truncated {
            return Err(BaselineError::ExternalLinks {
                link_outcome: self.m.link_outcome.take(),
                report,
                mapping: self.m.mapping.clone(),
            }
            .into());
        }
        Ok(())
    }

    fn protect(&mut self) {
        self.m.readonly_files.sort();
        self.m.readonly_files.dedup();
        self.m
            .effective_readonly
            .extend_from_slice(&self.m.readonly_files);
        self.m.effective_readonly.sort();
        self.m.effective_readonly.dedup();
    }

    fn preview(&self, c: &P4Client) -> Result<Vec<Value>> {
        if self.reconcile.is_empty() {
            return Ok(vec![]);
        }
        c.records(ReconcilePreview(self.reconcile.clone()))
    }

    fn collect_reconcile_scopes(&mut self) -> Result<Vec<String>> {
        let mut scopes = BTreeSet::new();
        let rules: Vec<_> = self
            .mapping
            .as_ref()
            .unwrap()
            .query_rules()
            .map(|r| (self.source.join(&r.local_rel), r.recursive))
            .collect();
        for (path, recursive) in rules {
            if self.accessible(&path, false)? {
                if recursive {
                    self.walk(path, false, Some(&mut scopes))?;
                } else {
                    scopes.insert(filespec(&self.root, &name(&path)?, false));
                }
            }
        }
        let covered: BTreeSet<_> = scopes.iter().map(|s| local_key(s)).collect();
        for path in self.by_depot.values().cloned().collect::<Vec<_>>() {
            let spec = filespec(&self.root, &name(&path)?, false);
            if !covered.contains(&local_key(&spec))
                && !path.ancestors().skip(1).any(|p| {
                    covered.contains(&local_key(&filespec(
                        &self.root,
                        &p.to_string_lossy(),
                        true,
                    )))
                })
                && self.accessible(&path, false)?
            {
                scopes.insert(spec);
            }
        }
        Ok(scopes.into_iter().collect())
    }

    fn accessible(&mut self, path: &Path, input: bool) -> Result<bool> {
        for p in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
            if !input && p == path {
                break;
            }
            match self.root.join(p).symlink_metadata() {
                Ok(m) if m.is_symlink() => {
                    self.link(
                        p,
                        None,
                        Some(if input {
                            "external_input_root_is_symlink"
                        } else {
                            "unexpected_disk_symlink"
                        }),
                    )?;
                    return Ok(false);
                }
                Err(e) if !input && e.kind() == std::io::ErrorKind::NotFound => break,
                m => {
                    m?;
                }
            }
        }
        Ok(true)
    }

    // The same traversal splits preview scopes and scans mapped disk entries.
    fn walk(
        &mut self,
        path: PathBuf,
        include: bool,
        mut scopes: Option<&mut BTreeSet<String>>,
    ) -> Result<()> {
        let abs = self.root.join(&path);
        let meta = match abs.symlink_metadata() {
            Err(e) if !include && e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            m => m?,
        };
        if !include {
            let rel = self.analysis_rel(&path).unwrap();
            let map = self.mapping.as_ref().unwrap();
            if meta.is_dir() {
                match map.dir_traversal(&rel)? {
                    DirTraversal::Skip => return Ok(()),
                    DirTraversal::JumpTargets(targets) => {
                        for t in targets {
                            let p = self.source.join(t);
                            if self.accessible(&p, false)? {
                                self.walk(p, false, scopes.as_deref_mut())?
                            }
                        }
                        return Ok(());
                    }
                    DirTraversal::DirectScan => {
                        if let Some(set) = &mut scopes
                            && !map.has_exclusion_under(&rel)
                        {
                            set.insert(filespec(&self.root, &name(&path)?, true));
                            return Ok(());
                        }
                    }
                }
            } else if map.eval_file(&rel)?.is_none() {
                if meta.is_symlink()
                    && map
                        .0
                        .rules
                        .iter()
                        .any(|r| r.active && matches_path_prefix(&r.local_rel, &rel))
                {
                    self.link(&path, None, Some("unexpected_disk_symlink"))?;
                }
                return Ok(());
            } else if let Some(set) = scopes {
                set.insert(filespec(&self.root, &name(&path)?, false));
                return Ok(());
            }
        }
        if meta.is_symlink() {
            if !self.restore.contains_key(&path) {
                let unexpected = self
                    .files
                    .get(&path)
                    .and_then(|e| e.file_type.as_ref())
                    .is_some_and(|t| !t.starts_with("symlink"));
                self.link(&path, None, unexpected.then_some("unexpected_disk_symlink"))?;
            }
        } else if meta.is_dir() {
            for item in fs::read_dir(abs)? {
                let item = item?.file_name();
                // A copied tree is no Git checkout: `.git` is no baseline entry, whatever it is.
                if include && item == ".git" {
                    continue;
                }
                self.walk(path.join(item), include, scopes.as_deref_mut())?;
            }
        } else if include && !self.excluded.contains(&path) {
            ensure!(meta.is_file(), "unsupported input {}", path.display());
            self.files.entry(path).or_default();
        }
        Ok(())
    }

    fn link(
        &mut self,
        path: &Path,
        printed: Option<&Path>,
        forced: Option<&'static str>,
    ) -> Result<()> {
        let target = printed
            .map(|p| Ok(p.to_owned()))
            .unwrap_or_else(|| fs::read_link(self.root.join(path)));
        let reason = if self.inputs.iter().any(|p| p.starts_with(path)) {
            Some("external_input_root_is_symlink")
        } else {
            forced.or(self.editable(path)?.then_some("editable_symlink"))
        };
        let known = self.links.all_items.len();
        let valid = self
            .links
            .check(&self.root, path, target, reason, &self.external)?;
        if let Some(scan) = &mut self.scan {
            let issue = self.links.all_items.get(known);
            if let Some(target) = valid.as_ref().or(issue.map(|i| &i.link_target))
                && !self.excluded.contains(path)
            {
                let link = ScannedLink {
                    target: target.into(),
                    issue: issue.map(|i| i.reason.clone()),
                    forced: reason,
                };
                scan.insert(path.into(), link);
            }
            return Ok(());
        }
        if let Some(target) = valid
            && !self.excluded.contains(path)
        {
            self.m.symlinks.insert(name(path)?, target);
            if let Some(rel) = self.analysis_rel(path) {
                self.m.readonly_files.push(rel)
            }
        }
        Ok(())
    }

    fn materialize(
        mut self,
        dest: Option<&Path>,
        client: Option<&P4Client>,
    ) -> Result<(Manifest, u64)> {
        let m = self.materialize_inner(dest, client).map_err(|e| {
            let mut e = with_mapping(e, self.m.mapping.clone(), self.stage);
            if let Some(slot) = e
                .downcast_mut::<BaselineError>()
                .and_then(BaselineError::links)
                && slot.is_none()
            {
                *slot = self.m.link_outcome.take();
            }
            e
        })?;
        Ok((m, self.bytes))
    }
    fn materialize_inner(
        &mut self,
        dest: Option<&Path>,
        client: Option<&P4Client>,
    ) -> Result<Manifest> {
        self.stage = "restore_print";
        let mut printed = match client {
            Some(c) if dest.is_some() => self.print_restored(c)?,
            _ => BTreeMap::new(),
        };
        for (path, spec) in self.restore.clone() {
            if self.files[&path]
                .file_type
                .as_ref()
                .unwrap()
                .starts_with("symlink")
            {
                if let Some(f) = printed.get(&spec) {
                    self.link(&path, Some(Path::new(std::str::from_utf8(&f.data)?)), None)?;
                } else {
                    self.m.unchecked_restored_symlinks.push(name(&path)?);
                }
            }
        }
        self.check_links()?;
        if let Some(e) = self.rejected.take() {
            return Err(e.into());
        }
        self.stage = "materialize";
        let mut disk = BTreeMap::new();
        for (path, mut entry) in std::mem::take(&mut self.files) {
            let src = self.root.join(&path);
            let rel = name(&path)?;
            entry.workspace_rel = rel.clone();
            entry.analysis_rel = self.analysis_rel(&path);
            let readonly = self.inputs.iter().any(|p| path.starts_with(p));
            let restored = self.restore.contains_key(&path);
            let data = if let Some(spec) = self.restore.get(&path) {
                if dest.is_none() {
                    // Not printed: the opened file is about as large.
                    self.bytes += src.symlink_metadata().map_or(0, |m| m.len());
                    self.m.files.push(entry);
                    continue;
                }
                printed.remove(spec).context("missing restoration")?.data
            } else if let Some(target) = self.m.symlinks.get(&rel) {
                target.as_bytes().to_vec()
            } else {
                ensure!(
                    src.canonicalize().with_context(|| rel.clone())? == src
                        && fs::symlink_metadata(&src)?.is_file(),
                    "invalid disk source {rel}"
                );
                fs::read(&src)?
            };
            entry.sha256 = sha(&data);
            self.bytes += data.len() as u64;
            if dest.is_some() && !restored && !self.m.symlinks.contains_key(&rel) {
                disk.insert(src.clone(), entry.sha256.clone());
            }
            if let Some(dir) = dest
                && !self.m.symlinks.contains_key(&rel)
            {
                let out = dir.join(&path);
                fs::create_dir_all(out.parent().unwrap())?;
                let mut file = fs::File::create_new(out)?;
                file.write_all(&data)?;
                let mut permissions = if disk.contains_key(&src) {
                    src.metadata()?.permissions()
                } else {
                    file.metadata()?.permissions()
                };
                #[cfg(unix)]
                if restored && entry.file_type.as_deref().is_some_and(executable_type) {
                    use std::os::unix::fs::PermissionsExt;
                    permissions.set_mode(permissions.mode() | 0o111);
                }
                if readonly {
                    permissions.set_readonly(true);
                }
                file.set_permissions(permissions)?;
            }
            self.m.files.push(entry);
        }
        for (rel, target) in &self.m.symlinks {
            if !self.restore.contains_key(Path::new(rel)) {
                ensure!(
                    fs::read_link(self.root.join(rel))?.to_string_lossy() == *target,
                    "link changed {rel}"
                );
            }
            if let Some(dir) = dest {
                let out = dir.join(rel);
                fs::create_dir_all(out.parent().unwrap())?;
                #[cfg(unix)]
                std::os::unix::fs::symlink(target, &out)?;
                #[cfg(windows)]
                if self.root.join(rel).parent().unwrap().join(target).is_dir() {
                    std::os::windows::fs::symlink_dir(target, &out)?;
                } else {
                    std::os::windows::fs::symlink_file(target, &out)?;
                }
            }
        }
        if let Some(c) = client {
            if dest.is_some() {
                self.verify_drift(c)?;
            }
        } else if let Some(path) = &self.cfg.vcs.prepared_manifest {
            verify_prepared(&self.m, path)?;
        }
        if dest.is_some() {
            for (path, hash) in disk {
                ensure!(
                    path.canonicalize()? == path && sha(&fs::read(&path)?) == hash,
                    "source changed: {}",
                    path.display()
                );
            }
        }
        self.protect();
        self.m.shelves_detected.sort();
        self.m.warnings.sort();
        if dest.is_some() || self.restore.is_empty() {
            self.m.snapshot_id = s0_snapshot_id(&self.m)?;
        }
        Ok(std::mem::take(&mut self.m))
    }
}

fn executable_type(ty: &str) -> bool {
    ty.split_once('+')
        .is_some_and(|(_, mods)| mods.contains('x'))
}

fn verify_prepared(m: &Manifest, path: &Path) -> Result<()> {
    let expected: Value = serde_json::from_slice(&fs::read(path)?)?;
    let mut hashes = BTreeMap::new();
    let files = expected.get("files").unwrap_or(&expected);
    if let Some(rows) = files.as_array() {
        for row in rows {
            let path = field(row, "workspaceRel")?;
            ensure!(
                hashes.insert(path, field(row, "sha256")?).is_none(),
                "duplicate prepared file {path}"
            );
        }
    } else {
        for (path, hash) in files.as_object().context("invalid prepared manifest")? {
            hashes.insert(path, hash.as_str().context("invalid prepared sha256")?);
        }
    }
    // A manifest from before v0.12.0 lists what a Git clone keeps in `.git`.
    hashes.retain(|path, _| !path.split('/').any(|s| s == ".git"));
    for entry in &m.files {
        ensure!(
            hashes.remove(entry.workspace_rel.as_str()) == Some(&entry.sha256),
            "prepared manifest mismatch: {}",
            entry.workspace_rel
        );
    }
    ensure!(
        hashes.is_empty(),
        "missing prepared files: {:?}",
        hashes.keys()
    );
    if let Some(links) = expected.get("symlinks") {
        ensure!(
            *links == serde_json::to_value(&m.symlinks)?,
            "prepared symlinks mismatch"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{env, process::Command};

    fn temp(tag: &str) -> PathBuf {
        let path = env::temp_dir().join(format!(
            "atlas-s0-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(path.join("ws/product")).unwrap();
        let real = path.canonicalize().unwrap();
        real.to_str()
            .and_then(|s| s.strip_prefix(r"\\?\"))
            .map(PathBuf::from)
            .unwrap_or(real)
    }
    fn config(tmp: &Path) -> ConfigV2 {
        let mut cfg = ConfigV2::default();
        cfg.workspace.source_subdir = "product".into();
        cfg.workspace.state_root = tmp.join("state");
        cfg.output.directory = "{state}/out".into();
        cfg.workspace.editable = vec!["a".into(), "b".into()];
        cfg
    }
    #[test]
    fn readonly_boundaries_and_legacy_hash() -> Result<()> {
        let mut cfg = config(Path::new("tmp"));
        cfg.workspace.editable = vec!["core/".into(), "modA2".into()];
        cfg.workspace.readonly = vec!["modA".into()];
        let mut m = Manifest {
            effective_readonly: vec!["core/math.c".into()],
            ..Default::default()
        };
        for p in ["core/math.c", "core/math.cpp", "modA2/file"] {
            m.files.push(ManifestEntry {
                analysis_rel: Some(p.into()),
                workspace_rel: format!("product/{p}"),
                ..Default::default()
            });
        }
        let legacy = serde_json::to_value(&m)?;
        for k in ["readonlyFiles", "mapping", "uncheckedRestoredSymlinks"] {
            assert!(legacy.get(k).is_none())
        }
        let id = s0_snapshot_id(&serde_json::from_value(legacy)?)?;
        assert_eq!(editable_baseline_files(&cfg, &m)?.len(), 2);
        m.unchecked_restored_symlinks
            .push("product/core/link".into());
        assert_eq!(s0_snapshot_id(&m)?, id);
        m.readonly_files = m.effective_readonly.clone();
        assert_ne!(s0_snapshot_id(&m)?, id);
        assert_eq!(
            editable_baseline_files(&cfg, &m)?
                .into_values()
                .collect::<Vec<_>>(),
            ["core/math.cpp", "modA2/file"]
        );
        assert!(!matches_path_prefix("modA2", "modA"));
        Ok(())
    }

    #[test]
    fn scan_limit_fails_closed() -> Result<()> {
        let mut links = LinkCollector {
            checked: (0..MAX_SYMLINK_CHECKS - 1)
                .map(|i| PathBuf::from(i.to_string()))
                .collect(),
            ..Default::default()
        };
        links.check(
            Path::new("."),
            Path::new("last"),
            Ok("..".into()),
            None,
            &[],
        )?;
        assert!(links.report.scan_truncated);
        Ok(())
    }

    #[test]
    fn unc_client_overlap_and_case_equivalent_have() -> Result<()> {
        let root = PathBuf::from("//host/share");
        let cfg = ConfigV2::default();
        let mapping = ScopeMapping::build(
            &root,
            "//host",
            crate::p4::WhereScopeOutput {
                rows: vec![json!({"depotFile":"//d/...","path":"//host/share/..."})],
                ..Default::default()
            },
            &[],
        )?;
        let mut s = Snapshot {
            cfg: &cfg,
            stage: "collect_opened",
            source: PathBuf::new(),
            external: vec![],
            scan: None,
            inputs: vec![],
            files: BTreeMap::new(),
            by_depot: BTreeMap::new(),
            by_local_key: BTreeMap::new(),
            restore: BTreeMap::new(),
            excluded: BTreeSet::new(),
            reconcile: vec![],
            rejected: None,
            bytes: 0,
            links: LinkCollector::default(),
            m: Manifest {
                client: Some(P4Client {
                    client_name: "host".into(),
                    active_root: root.clone(),
                    ..Default::default()
                }),
                mapping: Some(mapping.summary()),
                ..Default::default()
            },
            mapping: Some(mapping),
            root,
        };
        let resolve = |s: &Snapshot, r: Value| s.resolve_local(&r, None);
        let row = json!({"clientFile":"//host/share/a.cc"});
        assert!(resolve(&s, row.clone()).unwrap_err().contains("ambiguous"));
        let mut direct = row.clone();
        direct["path"] = json!("//host/share/a.cc");
        assert_eq!(resolve(&s, direct).unwrap(), Some("a.cc".into()));
        let mut by_depot = row.clone();
        by_depot["depotFile"] = json!("//d/share/a.cc");
        assert_eq!(resolve(&s, by_depot).unwrap(), Some("share/a.cc".into()));
        assert_eq!(
            resolve(&s, json!({"clientFile":"//host/a %2540"})).unwrap(),
            Some("a %40".into())
        );
        for path in [json!(""), json!(3), json!("//host/share/b.cc")] {
            assert!(resolve(&s, json!({"path":path,"clientFile":"//host/a.cc"})).is_err());
        }
        let canonical = PathBuf::from("a.cc");
        s.by_local_key.insert(local_key("a.cc"), canonical.clone());
        s.files.insert(
            canonical.clone(),
            ManifestEntry {
                depot_file: Some("//d/a.cc".into()),
                ..Default::default()
            },
        );
        s.by_depot.insert("//d/a.cc".into(), canonical.clone());
        assert!(resolve(&s, row).is_err());
        let mut opened = json!({"action":"edit","clientFile":"//host/A.cc"});
        let expected = if cfg!(windows) {
            canonical
        } else {
            "A.cc".into()
        };
        assert_eq!(resolve(&s, opened.clone()).unwrap(), Some(expected));
        opened["depotFile"] = json!("//d/A.cc");
        assert_eq!(resolve(&s, opened).is_err(), cfg!(windows));
        s.source = "product".into();
        assert!(
            resolve(
                &s,
                json!({"clientFile":"//host/other/a.cc","depotFile":"//d/a.cc"})
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn deep_exclusions_jump_and_missing_have() -> Result<()> {
        let tmp = temp("scopes");
        let cfg = config(&tmp);
        let root = tmp.join("ws");
        let analysis = root.join("product");
        let mut rows = vec![];
        for p in [
            "modA/...",
            "-modA/src/gen/...",
            "modA/src/gen/keep.h",
            "single.h",
            "-modA/link",
        ] {
            let rel = p.trim_start_matches('-');
            let sign = if rel == p { "" } else { "-" };
            rows.push(json!({"depotFile":format!("{sign}//d/{rel}"),"path":analysis.join(rel)}));
        }
        let mapping = ScopeMapping::build(
            &analysis,
            "//ws/product",
            crate::p4::WhereScopeOutput {
                rows,
                ..Default::default()
            },
            &[],
        )?;
        assert_eq!(mapping.0.query_scopes.len(), 2);
        let mut s = Snapshot {
            stage: "collect_reconcile",
            by_local_key: BTreeMap::new(),
            cfg: &cfg,
            bytes: 0,
            source: "product".into(),
            external: vec![],
            scan: None,
            inputs: vec![],
            files: BTreeMap::new(),
            by_depot: BTreeMap::from([(
                "//d/modA/src/missing".into(),
                PathBuf::from("product/modA/src/missing"),
            )]),
            restore: BTreeMap::new(),
            excluded: BTreeSet::new(),
            mapping: Some(mapping),
            reconcile: vec![],
            links: LinkCollector::default(),
            rejected: None,
            m: Manifest::default(),
            root,
        };
        fs::create_dir_all(analysis.join("modA/src/gen"))?;
        fs::create_dir_all(analysis.join("modA/src/lib"))?;
        for p in [
            "modA/src/gen/keep.h",
            "modA/src/gen/ignore",
            "modA/test",
            "unmapped",
        ] {
            fs::write(analysis.join(p), "")?
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink("/outside", analysis.join("modA/link"))?;
        let scopes = s.collect_reconcile_scopes()?;
        let mut expected = [
            "modA/src/gen/keep.h",
            "modA/src/lib/...",
            "modA/src/missing",
            "modA/test",
            "single.h",
        ]
        .map(|p| filespec(&analysis, p, false));
        expected.sort();
        assert_eq!(scopes, expected);
        s.reconcile = scopes.clone();
        s.m.mapping = Some(s.mapping.as_ref().unwrap().summary());
        s.m.client = Some(P4Client {
            client_name: "ws".into(),
            active_root: s.root.clone(),
            ..Default::default()
        });
        let keep = "modA/src/gen/keep.h";
        for row in [
            json!({"path":analysis.join(keep)}),
            json!({"clientFile":format!("//ws/product/{keep}")}),
            json!({"depotFile":format!("//d/{keep}")}),
        ] {
            let err = s
                .record_error(2, &row, true, "conflict")
                .downcast::<BaselineError>()
                .unwrap();
            let BaselineError::P4LocalPathUnresolved { detail, .. } = err else {
                panic!("{err}")
            };
            assert_eq!(detail.query_scope, Some(filespec(&analysis, keep, false)));
            assert_eq!(detail.scope_count, scopes.len());
            assert_eq!(detail.record_index, 2);
            assert_eq!(detail.command, "reconcile -n");
        }
        let single = filespec(&analysis, "single.h", false);
        let row = json!({"clientFile":"//ws/product/single.h","depotFile":"//d/modA/src/missing"});
        assert_eq!(s.query_scope(&scopes, &row), Some(single));
        s.stage = "collect_fstat";
        let scopes_have = &s.m.mapping.as_ref().unwrap().query_scopes;
        assert_eq!(
            s.query_scope(scopes_have, &row),
            Some(filespec(&analysis, "modA", true))
        );
        let recursive = filespec(&analysis, "modA/src", true);
        let mut overlap = vec![filespec(&analysis, "modA", true), recursive.clone()];
        let file = filespec(&analysis, "modA/src/a #.h", false);
        let r = json!({"path":analysis.join("modA/src/a #.h")});
        assert_eq!(s.query_scope(&overlap, &r), Some(recursive));
        overlap.push(file.clone());
        assert_eq!(s.query_scope(&overlap, &r), Some(file));

        s.walk(s.source.clone(), false, None)?;
        s.check_links()?;
        s.links.report.scan_truncated = true;
        let err = s.check_links().unwrap_err();
        let Some(BaselineError::ExternalLinks {
            link_outcome: Some(scan),
            ..
        }) = err.downcast_ref()
        else {
            panic!("{err}")
        };
        assert!(scan.completed && scan.report.scan_truncated && scan.all_items.is_empty());
        fs::write(analysis.join("modA/src/new"), "")?;
        assert_ne!(s.collect_reconcile_scopes()?, scopes);
        fs::remove_dir_all(tmp)?;
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn link_resolution_order_loops_and_limits() -> Result<()> {
        use std::os::unix::fs::symlink;
        let tmp = temp("trace");
        let root = tmp.join("ws");
        fs::create_dir_all(root.join("shared/sub"))?;
        fs::write(root.join("shared/file"), "")?;
        symlink("../shared/sub", root.join("product/dir"))?;
        symlink("../../outside", root.join("product/out"))?;
        symlink("cycle", root.join("product/cycle"))?;
        symlink("grow/more", root.join("product/grow"))?;
        symlink(".", root.join("product/again"))?;
        let trace = |target: &str| {
            trace_symlink(
                &root,
                Path::new("product/link"),
                Path::new(target),
                &mut LinkIssue::default(),
            )
        };
        assert_eq!(trace("dir/../file"), Ok("shared/file".into()));
        assert_eq!(trace("again/again/dir/../file"), Ok("shared/file".into()));
        assert_eq!(
            trace("out/../file"),
            Err("intermediate_symlink_escapes_workspace")
        );
        assert_eq!(trace("cycle"), Err("symlink_loop"));
        assert_eq!(trace("grow"), Err("hop_limit_exceeded"));
        assert_eq!(trace("absent"), Err("broken_target"));
        let mut cfg = config(&tmp);
        cfg.vcs.baseline = Baseline::Prepared;
        cfg.vcs.prepared_dir = Some(root.clone());
        for i in 0..55 {
            symlink("/outside", root.join(format!("product/extra{i}")))?
        }
        let err = inspect(&cfg, None, true)
            .unwrap_err()
            .downcast::<BaselineError>()
            .unwrap();
        let BaselineError::ExternalLinks { report, .. } = err else {
            panic!("{err}")
        };
        assert_eq!(
            (report.total_found, report.shown, report.omitted_details),
            (60, 50, 10)
        );
        assert!(report.truncated && !report.scan_truncated);
        fs::remove_dir_all(tmp)?;
        Ok(())
    }

    #[test]
    fn prepared_hashes_links_and_overlap() -> Result<()> {
        let tmp = temp("prepared");
        let root = tmp.join("ws");
        let mut cfg = config(&tmp);
        cfg.vcs.baseline = Baseline::Prepared;
        cfg.vcs.prepared_dir = Some(root.clone());
        cfg.workspace.external_inputs = vec!["shared/support".into()];
        cfg.workspace.static_generated_inputs = vec!["gen".into()];
        fs::create_dir_all(root.join("shared/support"))?;
        fs::write(root.join("shared/support/h.h"), "header")?;
        fs::write(root.join("gen"), "generated")?;
        fs::write(root.join("product/a"), "source")?;
        #[cfg(unix)]
        std::os::unix::fs::symlink("../shared/support", root.join("product/support"))?;
        let mut m = inspect(&cfg, None, false)?;
        assert!(!m.p4_verified && m.snapshot_id.starts_with("prepared:"));
        assert_eq!(m.files.len(), 3);
        assert!(!cfg.workspace.state_root.exists());
        let id = m.snapshot_id.clone();
        let (sized, bytes) = snapshot_with_bytes(&cfg, None, None, true, false)?;
        assert_eq!(
            (&sized.snapshot_id, s0_snapshot_id(&sized)?),
            (&id, id.clone())
        );
        let files = "header".len() + "generated".len() + "source".len();
        assert_eq!(bytes, Some(files as u64));
        m.snapshot_id.clear();
        m.created_at.clear();
        assert_eq!(s0_snapshot_id(&m)?, id);
        let manifest = tmp.join("manifest.json");
        fs::write(&manifest, serde_json::to_vec(&m)?)?;
        cfg.vcs.prepared_manifest = Some(manifest);
        let dest = tmp.join("state/src");
        assert_eq!(collect(&cfg, None, &dest)?.snapshot_id, id);
        assert!(dest.join("gen").metadata()?.permissions().readonly());
        assert!(
            dest.join("shared/support/h.h")
                .metadata()?
                .permissions()
                .readonly()
        );
        #[cfg(unix)]
        assert_eq!(fs::read(dest.join("product/support/h.h"))?, b"header");
        fs::write(root.join("product/a"), "changed")?;
        assert!(
            inspect(&cfg, None, true)
                .unwrap_err()
                .to_string()
                .contains("mismatch")
        );
        cfg.vcs.prepared_manifest = None;
        cfg.output.directory = root.join("out").display().to_string();
        assert!(inspect(&cfg, None, false).is_err());
        cfg.output.directory = "{state}/out".into();
        cfg.workspace.state_root = tmp.clone();
        assert!(inspect(&cfg, None, false).is_err());
        fs::remove_dir_all(tmp)?;
        Ok(())
    }

    #[test]
    fn prepared_skips_git_entries() -> Result<()> {
        let tmp = temp("prepared-git");
        let root = tmp.join("ws");
        let mut cfg = config(&tmp);
        cfg.vcs.baseline = Baseline::Prepared;
        cfg.vcs.prepared_dir = Some(root.clone());
        for (path, data) in [("a", "source"), ("sub/b", "nested"), ("linked/c", "c")] {
            fs::create_dir_all(root.join("product").join(path).parent().unwrap())?;
            fs::write(root.join("product").join(path), data)?;
        }
        let plain = inspect(&cfg, None, false)?;
        // A clone at the root, the pointer of a worktree and a clone further down.
        fs::create_dir_all(root.join(".git/objects"))?;
        fs::write(root.join(".git/index"), "\0index")?;
        fs::write(root.join(".git/objects/o"), "object")?;
        fs::write(root.join("product/.git"), "gitdir: ../.git/worktrees/w\n")?;
        fs::create_dir_all(root.join("product/sub/.git"))?;
        fs::write(root.join("product/sub/.git/HEAD"), "ref: refs/heads/main\n")?;
        #[cfg(unix)]
        std::os::unix::fs::symlink("../../.git", root.join("product/linked/.git"))?;
        let m = inspect(&cfg, None, false)?;
        assert_eq!(m.snapshot_id, plain.snapshot_id);
        let seen: Vec<_> = m.files.iter().map(|f| f.workspace_rel.as_str()).collect();
        assert_eq!(seen, ["product/a", "product/linked/c", "product/sub/b"]);
        assert!(m.symlinks.is_empty());

        // A manifest of v0.11.0 lists what the clones hold.
        let mut legacy = serde_json::to_value(&m)?;
        let row = |p: &str| json!({"workspaceRel": p, "sha256": sha(b"old")});
        let rows = legacy["files"].as_array_mut().unwrap();
        rows.extend([".git/index", "product/.git", "product/sub/.git/HEAD"].map(row));
        let manifest = tmp.join("manifest.json");
        fs::write(&manifest, legacy.to_string())?;
        cfg.vcs.prepared_manifest = Some(manifest.clone());
        assert_eq!(inspect(&cfg, None, true)?.snapshot_id, plain.snapshot_id);
        let dest = tmp.join("state/src");
        assert_eq!(collect(&cfg, None, &dest)?.snapshot_id, plain.snapshot_id);
        assert!(!dest.join(".git").exists() && !dest.join("product/.git").exists());
        assert!(!dest.join("product/sub/.git").exists());
        // Only a whole path component named `.git` is left out.
        let rows = legacy["files"].as_array_mut().unwrap();
        rows.push(row("product/.github/x"));
        fs::write(&manifest, legacy.to_string())?;
        let err = inspect(&cfg, None, true).unwrap_err().to_string();
        assert!(err.contains("missing prepared files"), "{err}");
        fs::remove_dir_all(tmp)?;
        Ok(())
    }

    #[test]
    fn manifest_inputs_and_readonly_files_load_before_the_links() -> Result<()> {
        let tmp = temp("preload");
        let root = tmp.join("ws");
        let mut cfg = config(&tmp);
        cfg.vcs.baseline = Baseline::Prepared;
        cfg.vcs.prepared_dir = Some(root.clone());
        // An empty prefix makes the whole analysis folder editable.
        cfg.workspace.editable.push(String::new());
        fs::create_dir_all(root.join("product/ext"))?;
        fs::write(root.join("product/ext/h.h"), "h")?;
        fs::write(root.join("product/a"), "a")?;
        fs::write(root.join("product/b"), "b")?;
        #[cfg(unix)]
        std::os::unix::fs::symlink("ext/h.h", root.join("product/link"))?;
        let link = if cfg!(unix) {
            json!({"product/link": "ext/h.h"})
        } else {
            json!({})
        };
        let row = |p: &str, s: &str| json!({"workspaceRel": p, "sha256": sha(s.as_bytes())});
        let mut manifest = json!({
            "files": [row("product/a", "a"), row("product/b", "b"), row("product/ext/h.h", "h")],
            "symlinks": link,
            "externalInputs": ["product/ext"],
            "readonlyFiles": ["a", "link"],
        });
        let path = tmp.join("manifest.json");
        cfg.vcs.prepared_manifest = Some(path.clone());
        fs::write(&path, manifest.to_string())?;
        let m = inspect(&cfg, None, true)?;
        let editable = editable_baseline_files(&cfg, &m)?;
        assert_eq!(editable.into_values().collect::<Vec<_>>(), ["b"]);
        let copy = collect(&cfg, None, &tmp.join("copy"))?;
        assert_eq!(copy.snapshot_id, m.snapshot_id);
        let input = tmp.join("copy/product/ext/h.h").metadata()?;
        assert!(input.permissions().readonly());

        manifest["files"][0]["sha256"] = json!(sha(b"other"));
        fs::write(&path, manifest.to_string())?;
        let err = inspect(&cfg, None, true).unwrap_err().to_string();
        assert!(err.contains("mismatch: product/a"), "{err}");
        manifest["externalInputs"] = json!(["../outside"]);
        fs::write(&path, manifest.to_string())?;
        let err = inspect(&cfg, None, true).unwrap_err().to_string();
        assert!(err.contains("invalid workspace path"), "{err}");
        fs::remove_dir_all(tmp)?;
        Ok(())
    }

    #[test]
    fn prepare_scan_refuses_a_truncated_link_list() -> Result<()> {
        let tmp = temp("scan-limit");
        let mut cfg = config(&tmp);
        cfg.vcs.baseline = Baseline::Prepared;
        cfg.vcs.prepared_dir = Some(tmp.join("ws"));
        let mut s = open(&cfg, None, true)?;
        s.scan = Some(BTreeMap::new());
        s.links.report.scan_truncated = true;
        let err = scan(&mut s, None).unwrap_err().to_string();
        assert!(err.contains("scan_truncated"), "{err}");
        fs::remove_dir_all(tmp)?;
        Ok(())
    }

    /// `prepare` on the mock client: `a` is open for edit and `b` is a restored link to `escape`.
    #[cfg(unix)]
    fn prepares_restored_files(tmp: &Path, cfg: &ConfigV2) -> Result<()> {
        use crate::prepare::{PrepareOptions, PrepareVcsArg, run};
        fs::write(tmp.join("escape"), "outside")?;
        let text = toml::to_string(cfg)?.replacen("version = 0", "version = 2", 1);
        fs::write(tmp.join("p4.toml"), &text)?;
        let mut opts = PrepareOptions {
            repo: tmp.join("ws/product"),
            config: tmp.join("p4.toml"),
            out: tmp.join("prepared"),
            vcs: PrepareVcsArg::P4,
            dry_run: true,
            ..Default::default()
        };
        let plan = run(&opts)?;
        assert!(plan.errors.is_empty() && !opts.out.exists());
        assert_eq!(plan.links[0].target, "external_inputs/ext-00/escape");
        opts.dry_run = false;
        let report = run(&opts)?;
        assert_eq!(report.links, plan.links);
        assert_eq!(report.readonly_files, ["a", "b"]);
        assert_eq!(fs::read(opts.out.join("product/a"))?, b"a");
        assert_eq!(fs::read(opts.out.join("product/b"))?, b"outside");
        assert_eq!(fs::read(tmp.join("ws/product/a"))?, b"local");
        // The client's own configuration plus the two paths keeps the open files read-only.
        let mut next: ConfigV2 = toml::from_str(&text)?;
        next.vcs.baseline = Baseline::Prepared;
        next.vcs.prepared_dir = Some(opts.out);
        next.vcs.prepared_manifest = Some(report.manifest);
        next.workspace.editable.push("c".into());
        let m = inspect(&next, None, true)?;
        let editable = editable_baseline_files(&next, &m)?;
        assert_eq!(editable.into_values().collect::<Vec<_>>(), ["c"]);
        Ok(())
    }

    // The mock runs as a real process. Only the nested test receives its PATH.
    const MOCK: &str = r#"
    use std::{env,fs,io::{self,Write}};
    fn main(){
        let mut args:Vec<_>=env::args().skip(1).collect();
        let cwd=env::current_dir().unwrap();
        assert!(cwd.ends_with("product"));
        let dir=cwd.parent().unwrap().parent().unwrap();
        if args.last().unwrap()!="info"{assert_eq!(args.drain(..2).collect::<Vec<_>>(),["-c","ws"]);}
        assert_eq!(args.remove(0),"-ztag");
        let raw=args.remove(0)=="-G";
        let mut input=String::new();
        if args[0]=="-x"{
            assert_eq!(args.drain(..2).collect::<Vec<_>>(),["-x","-"]);
            input=io::read_to_string(io::stdin()).unwrap();
        }
        let key=args[0].as_str();
        match key{
            "info"=>assert_eq!(args.len(),1),
            "client"=>assert_eq!(args,["client","-o"]),
            "changes"=>assert_eq!(args,["changes","-s","shelved","-c","ws"]),
            "reconcile"=>assert_eq!(args,["reconcile","-n"]),
            "have"|"opened"=>assert!(input.ends_with("/product/...\n")),
            "where"=>{},
            "files"|"fstat"=>assert_eq!(input,"//d/a#1\n//d/b#2\n//d/c#4\n"),
            "print"=>{assert!(raw);assert_eq!(input,"//d/a#1\n//d/b#2\n");},
            _=>panic!("unexpected p4 command"),
        }
        let mut log=fs::OpenOptions::new().create(true).append(true).open(dir.join("log")).unwrap();
        writeln!(log,"{}",key).unwrap();
        let changed=dir.join("drift").exists() && dir.join("failed/product/a").exists();
        if key=="where" && dir.join("failed-where").exists(){
            println!("{}",fs::read_to_string(dir.join("failed-where")).unwrap());
            std::process::exit(1)
        }
        let file=if key=="where" && input.ends_with("/...\n"){"scope"}else if key=="reconcile" && changed {"changed"}else{key};
        io::stdout().write_all(&fs::read(dir.join(file)).unwrap()).unwrap();
    }
    "#;

    #[test]
    fn have_batch_and_drift() -> Result<()> {
        let Some(tmp) = env::var_os("ATLAS_S0_MOCK_DIR") else {
            let tmp = temp("mock");
            fs::write(tmp.join("mock.rs"), MOCK)?;
            let status = Command::new("rustc")
                .current_dir(&tmp)
                .args(["--edition=2021", "mock.rs", "-o"])
                .arg(format!("p4{}", env::consts::EXE_SUFFIX))
                .status()?;
            ensure!(status.success(), "compile mock p4");
            let status = Command::new(env::current_exe()?)
                .env("PATH", &tmp)
                .env("ATLAS_S0_MOCK_DIR", &tmp)
                .args([
                    "--exact",
                    "baseline::tests::have_batch_and_drift",
                    "--nocapture",
                ])
                .status()?;
            fs::remove_dir_all(tmp)?;
            ensure!(status.success(), "mock client test");
            return Ok(());
        };
        let tmp = PathBuf::from(tmp);
        let mut cfg = config(&tmp);
        let root = tmp.join("ws");
        let product = root.join("product");
        let write = |key: &str, rows: Vec<Value>| {
            fs::write(
                tmp.join(key),
                rows.iter()
                    .map(Value::to_string)
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
        };
        write(
            "info",
            vec![json!({"clientName":"ws","serverAddress":"mock","userName":"me"})],
        )?;
        write(
            "client",
            vec![
                json!({"Root":tmp.join("other"),"AltRoots0":root,"Options":"noallwrite","LineEnd":"unix","View0":"//d/... //ws/product/..."}),
            ],
        )?;
        write(
            "opened",
            vec![
                json!({"depotFile":"//d/a","clientFile":"//ws/product/a","change":"default","action":"edit"}),
            ],
        )?;
        write("changes", vec![json!({"change":"81"})])?;
        write(
            "scope",
            vec![json!({"depotFile":"//d/...","path":product.join("...")})],
        )?;
        let c = P4Client::connect(&product)?;
        let quick = inspect(&cfg, Some(&c), false)?;
        assert!(quick.reconcile_hash.is_none() && quick.warnings[0].contains("unknown"));
        assert_eq!(
            fs::read_to_string(tmp.join("log"))?,
            "info\nclient\nwhere\nopened\nchanges\n"
        );
        for (msg, kind) in [
            ("no permission: private", P4ErrorKind::Permission),
            ("not in client view", P4ErrorKind::Unmapped),
            ("session has expired", P4ErrorKind::ConnectionOrAuth),
        ] {
            write(
                "failed-where",
                vec![json!({"severity":2,"generic":17,"data":msg})],
            )?;
            let e = inspect(&cfg, Some(&c), false)
                .unwrap_err()
                .downcast::<BaselineError>()
                .unwrap();
            assert!(!e.to_string().contains("private"));
            assert!(matches!(e,BaselineError::P4{error,..} if error.kind==kind));
        }
        fs::remove_file(tmp.join("failed-where"))?;
        let mut have = vec![];
        let mut mappings = vec![];
        let mut files = vec![];
        let mut stats = vec![];
        for (p, rev) in [("a", 1), ("b", 2), ("c", 4)] {
            fs::write(product.join(p), "local")?;
            let depot = format!("//d/{p}");
            have.push(json!({"depotFile":depot,"clientFile":product.join(p),"haveRev":rev}));
            mappings.push(json!({"depotFile":depot,"path":product.join(p)}));
            files.push(json!({"depotFile":depot,"type":"text","action":"edit","rev":rev}));
            stats.push(json!({"depotFile":depot,"haveRev":rev,"headRev":"9","otherOpen0":"other@ws","digest":"abc"}));
        }
        write("have", vec![])?;
        let error = inspect(&cfg, Some(&c), true)
            .unwrap_err()
            .downcast::<BaselineError>()
            .unwrap();
        assert!(
            matches!(error,BaselineError::NoHaveFiles{mapping} if mapping.status==MappingStatus::Mapped)
        );
        write("have", have.clone())?;
        write("where", mappings.clone())?;
        write("files", files.clone())?;
        stats[1]["clientFile"] = json!("//ws/product/b");
        write("fstat", stats.clone())?;
        let failure = |full| {
            inspect(&cfg, Some(&c), full)
                .unwrap_err()
                .downcast::<BaselineError>()
                .unwrap()
        };
        let opened = fs::read(tmp.join("opened"))?;
        for row in [
            json!({"clientFile":"//ws/product/a"}),
            json!({"clientFile":"//ws/product/a","action":""}),
            json!({"clientFile":"//ws/product/a","action":12}),
            json!({"clientFile":"//ws/product/a","action":"unknown"}),
        ] {
            write("opened", vec![row])?;
            for full in [false, true] {
                let err = failure(full);
                assert!(
                    matches!(&err,BaselineError::P4RecordInvalid{detail,mapping:Some(_),..} if detail.stage=="collect_opened" && detail.record_index==0),
                    "{err}"
                );
            }
        }
        for (file, action) in [("new", "edit"), ("a", "add"), ("b", "branch")] {
            write(
                "opened",
                vec![json!({"clientFile":format!("//ws/product/{file}"),"action":action})],
            )?;
            assert!(
                matches!(failure(true),BaselineError::P4RecordInvalid{detail,..} if detail.stage=="collect_opened")
            );
        }
        fs::write(tmp.join("opened"), opened)?;
        write(
            "reconcile",
            vec![json!({"clientFile":"//ws/product/a","action":"add"})],
        )?;
        assert!(
            matches!(failure(true),BaselineError::P4RecordInvalid{detail,..} if detail.stage=="collect_reconcile")
        );
        let check_path = |stage: &str, index: usize| {
            let err = failure(true);
            let BaselineError::P4LocalPathUnresolved {
                detail,
                mapping: Some(mapping),
                ..
            } = err
            else {
                panic!("{err}")
            };
            assert_eq!(detail.stage, stage);
            assert_eq!(detail.record_index, index);
            assert_eq!(detail.depot_file.as_deref(), Some("//d/b"));
            assert_eq!(mapping.status, MappingStatus::Mapped);
        };
        let mut conflicting = stats.clone();
        conflicting[1]["clientFile"] = json!("//ws/product/c");
        conflicting.swap(1, 2);
        write("fstat", conflicting)?;
        check_path("collect_fstat", 2);
        write("fstat", stats[..2].to_vec())?;
        let missing = failure(true);
        assert!(
            missing
                .to_string()
                .contains("missing p4 fstat response for //d/c#4")
        );
        assert!(matches!(
            missing,
            BaselineError::P4 {
                stage: "collect_fstat",
                mapping: Some(_),
                ..
            }
        ));
        write("fstat", stats)?;
        let mut unattributed = mappings.clone();
        unattributed.push(json!({"data":"not in client view","level":1}));
        write("where", unattributed)?;
        assert!(matches!(
            failure(true),
            BaselineError::P4 { stage: "verify_where", error, .. }
                if error.kind == P4ErrorKind::Indeterminate && error.command == "where"
        ));
        let mut multiple = mappings.clone();
        multiple.push(json!({"depotFile":"//d/b","path":product.join("other")}));
        write("where", multiple)?;
        check_path("verify_where", 1);
        let mut depot_only = have.clone();
        for row in &mut depot_only {
            row.as_object_mut().unwrap().remove("clientFile");
        }
        write("have", depot_only)?;
        check_path("collect_have", 1);
        write("where", vec![mappings[0].clone(), mappings[2].clone()])?;
        check_path("collect_have", 1);
        write("where", mappings)?;
        write("reconcile", vec![])?;
        let before = fs::read_to_string(tmp.join("log"))?.len();
        assert!(inspect(&cfg, Some(&c), true)?.p4_verified);
        let calls = fs::read_to_string(tmp.join("log"))?;
        assert_eq!(
            &calls[before..],
            "where\nclient\nhave\nwhere\nfiles\nfstat\nwhere\nopened\nchanges\nreconcile\n"
        );
        let mut duplicate = have.clone();
        duplicate.push(have[0].clone());
        write("have", duplicate)?;
        assert!(matches!(
            failure(true),
            BaselineError::P4RecordInvalid { detail, .. }
                if detail.stage == "collect_have" && detail.record_index == 3
        ));
        write("have", have)?;
        let mut duplicate = files.clone();
        duplicate[2] = duplicate[0].clone();
        write("files", duplicate)?;
        assert!(
            matches!(failure(true),BaselineError::P4RecordInvalid{detail,..} if detail.stage=="collect_files" && detail.record_index==2)
        );
        write("files", files.clone())?;
        write(
            "reconcile",
            vec![
                json!({"depotFile":"//d/b","action":"edit"}),
                json!({"clientFile":"//ws/product/new","action":"add"}),
            ],
        )?;
        write("changed", vec![])?;
        use crate::p4::tests::printed;
        fs::write(
            tmp.join("print"),
            [
                printed("//d/a", "1", "text", b"\xff\n"),
                printed("//d/b", "2", "text", b"have"),
            ]
            .concat(),
        )?;
        assert!(
            inspect(&cfg, Some(&c), true)
                .unwrap_err()
                .to_string()
                .contains("unopened edit")
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let old = fs::read(tmp.join("reconcile"))?;
            cfg.workspace.editable.push("new".into());
            write(
                "reconcile",
                vec![json!({"clientFile":"//ws/product/new","action":"add"})],
            )?;
            symlink("/outside", product.join("new"))?;
            symlink("../../../outside", product.join("link_dir"))?;
            symlink("link_dir/../x", product.join("other"))?;
            let err = inspect(&cfg, Some(&c), true)
                .unwrap_err()
                .downcast::<BaselineError>()
                .unwrap();
            let BaselineError::ExternalLinks { report, .. } = err else {
                panic!("{err}")
            };
            assert_eq!(report.total_found, 3);
            assert!(
                report
                    .items
                    .iter()
                    .any(|i| i.reason == "intermediate_symlink_escapes_workspace")
            );
            for p in ["new", "link_dir", "other"] {
                fs::remove_file(product.join(p))?
            }
            assert!(
                inspect(&cfg, Some(&c), true)
                    .unwrap_err()
                    .to_string()
                    .contains("unopened add")
            );
            fs::write(tmp.join("reconcile"), old)?;
        }
        cfg.vcs.unopened_changes = UnopenedChanges::RestoreHave;
        let plan = inspect(&cfg, Some(&c), true)?;
        assert!(plan.reconcile_hash.is_some());
        assert!(!fs::read_to_string(tmp.join("log"))?.contains("print"));
        let dest = tmp.join("dest");
        let m = collect(&cfg, Some(&c), &dest)?;
        assert!(m.p4_verified && m.snapshot_id.starts_with("p4-have:"));
        assert_eq!(m.shelves_detected, ["81"]);
        assert_eq!(m.effective_readonly, ["a", "b"]);
        assert_eq!(m.readonly_files, ["a", "b"]);
        assert_eq!(m.files[0].other_open, ["other@ws"]);
        assert_eq!(m.files[0].head_rev, Some(9));
        assert_eq!(m.files[0].analysis_rel.as_deref(), Some("a"));
        assert_eq!(fs::read(dest.join("product/a"))?, b"\xff\n");
        assert_eq!(fs::read(dest.join("product/b"))?, b"have");
        assert_eq!(fs::read(product.join("a"))?, b"local");
        assert!(!dest.join("product/new").exists());
        let scan = scan_for_prepare(&cfg, Some(&c))?;
        assert_eq!(scan.readonly_files, ["a", "b"]);
        assert_eq!(
            scan.restored(Path::new("product/a")),
            Some((&b"\xff\n"[..], false))
        );
        assert!(scan.restored(Path::new("product/c")).is_none());
        drop(scan);
        files[1]["type"] = json!("symlink");
        write("files", files.clone())?;
        let plan = inspect(&cfg, Some(&c), true)?;
        assert_eq!(plan.unchecked_restored_symlinks, ["product/b"]);
        let print = fs::read(tmp.join("print"))?;
        fs::write(
            tmp.join("print"),
            [
                printed("//d/a", "1", "text", b"a"),
                printed("//d/b", "2", "symlink", b"../../escape"),
            ]
            .concat(),
        )?;
        // The link comes from the depot, not from the file on disk.
        let mut scan = scan_for_prepare(&cfg, Some(&c))?;
        let want = ScannedLink {
            target: "../../escape".into(),
            issue: Some("escapes_workspace".into()),
            forced: None,
        };
        assert_eq!(scan.links(), &BTreeMap::from([("product/b".into(), want)]));
        assert!(!scan.is_file(Path::new("product/b")) && scan.is_file(Path::new("product/c")));
        scan.verify_unchanged()?;
        drop(scan);
        #[cfg(unix)]
        prepares_restored_files(&tmp, &cfg)?;
        let invalid = tmp.join("invalid");
        let err = collect(&cfg, Some(&c), &invalid)
            .unwrap_err()
            .downcast::<BaselineError>()
            .unwrap();
        assert!(
            matches!(err,BaselineError::ExternalLinks{report,..} if report.items[0].reason=="escapes_workspace")
        );
        assert!(!invalid.exists());
        fs::write(tmp.join("print"), print)?;
        files[1]["type"] = json!("text");
        write("files", files.clone())?;
        fs::write(tmp.join("drift"), "")?;
        let failed = tmp.join("failed");
        let err = collect(&cfg, Some(&c), &failed).unwrap_err();
        assert!(err.to_string().contains("reconcile -n changed"), "{err:#}");
        assert!(!failed.exists());
        files[1]["type"] = json!("text+k");
        write("files", files.clone())?;
        assert!(
            inspect(&cfg, Some(&c), true)
                .unwrap_err()
                .to_string()
                .contains("text+k")
        );
        files.pop();
        write("files", files)?;
        assert!(
            inspect(&cfg, Some(&c), true)
                .unwrap_err()
                .to_string()
                .contains("missing p4 files")
        );
        Ok(())
    }
}
