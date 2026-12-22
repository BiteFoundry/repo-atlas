use crate::{
    config::{Baseline, ConfigV2, UnopenedChanges},
    p4::{
        DirTraversal, MappingStatus, P4Client, P4Error, P4ErrorKind, P4ReadCmd::*, P4Response,
        ScopeMapping, ScopeMappingSummary, field, filespec, indexed, local_key, number,
        resolve_where, slash, unescape_p4_depot,
    },
};
use anyhow::{Context, Result, bail, ensure};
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
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntermediateLink {
    pub path: String,
    pub target: String,
}
#[derive(Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct LinkIssue {
    pub logical_path: String,
    pub link_target: String,
    pub intermediate_links: Vec<IntermediateLink>,
    pub final_target: Option<String>,
    pub reason: String,
}
#[derive(Debug, Serialize, Deserialize, Default)]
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

#[derive(Debug)]
pub enum BaselineError {
    P4 {
        error: P4Error,
        mapping: Option<ScopeMappingSummary>,
    },
    NoHaveFiles {
        mapping: ScopeMappingSummary,
    },
    ExternalLinks {
        report: LinkReport,
        mapping: Option<ScopeMappingSummary>,
    },
    UnopenedChanges {
        action: String,
        path: String,
        shelves_detected: Vec<String>,
        mapping: Option<ScopeMappingSummary>,
    },
    UnsupportedFileType {
        file_type: String,
        path: String,
        mapping: Option<ScopeMappingSummary>,
    },
    Drift {
        reason: String,
        mapping: Option<ScopeMappingSummary>,
    },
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
            Self::Drift { reason, .. } => write!(f, "{reason}"),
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
    snapshot(cfg, client, None, full)
}

pub fn collect(cfg: &ConfigV2, client: Option<&P4Client>, dest: &Path) -> Result<Manifest> {
    snapshot(cfg, client, Some(dest), true)
}

fn sha(bytes: &[u8]) -> String {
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
fn entries(rows: Vec<Value>) -> Result<BTreeMap<String, Value>> {
    rows.into_iter()
        .map(|r| Ok((field(&r, "depotFile")?.to_owned(), r)))
        .collect()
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
        if report.items.len() < MAX_LINK_DETAILS {
            issue.reason = reason.into();
            report.items.push(issue);
        }
        report.shown = report.items.len();
        report.omitted_details = report.total_found - report.shown;
        report.truncated = report.omitted_details > 0;
        Ok(None)
    }
}

struct Snapshot<'a> {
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
    m: Manifest,
}

fn with_mapping(e: anyhow::Error, mapping: Option<ScopeMappingSummary>) -> anyhow::Error {
    match e.downcast::<P4Error>() {
        Ok(error) => {
            let mapping = mapping.or_else(|| {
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
            BaselineError::P4 { error, mapping }.into()
        }
        Err(e) => e,
    }
}

fn snapshot(
    cfg: &ConfigV2,
    client: Option<&P4Client>,
    dest: Option<&Path>,
    full: bool,
) -> Result<Manifest> {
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
    for e in cfg.diagnostics(root)? {
        if (e.field == "workspace.state_root" && !cfg.workspace.state_root.as_os_str().is_empty())
            || (e.field == "output.directory" && !cfg.output.directory.is_empty())
        {
            bail!("{}: {}", e.field, e.fix);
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
    let mut s = Snapshot {
        cfg,
        root,
        source,
        inputs: input_paths(cfg)?,
        mapping: None,
        reconcile: vec![],
        links: LinkCollector::default(),
        rejected: None,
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
    };
    if let Some(c) = client {
        ensure!(
            c.orig_analysis_root.canonicalize()? == analysis,
            "source_subdir differs from P4 analysis root"
        );
        s.have(c, full)
            .map_err(|e| with_mapping(e, s.m.mapping.clone()))?;
        if !full {
            return Ok(s.m);
        }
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
    let summary = s.m.mapping.clone();
    let result = s
        .materialize(dest, client)
        .map_err(|e| with_mapping(e, summary));
    if result.is_err()
        && let Some(dir) = dest
    {
        fs::remove_dir_all(dir).context("discard inconsistent snapshot")?;
    }
    result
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

    fn local(source: &Path, c: &P4Client, r: &Value) -> Result<PathBuf> {
        let raw = slash(
            r["path"]
                .as_str()
                .or_else(|| r["clientFile"].as_str())
                .context("missing P4 local path")?,
        );
        let client = format!("//{}/", c.client_name);
        let path = if local_key(&raw).starts_with(&local_key(&client)) {
            relative(&unescape_p4_depot(&raw[client.len()..]))?
        } else {
            let prefix = format!("{}/", name(&c.active_root)?.trim_end_matches('/'));
            ensure!(
                local_key(&raw).starts_with(&local_key(&prefix)),
                "P4 file outside active root {raw}"
            );
            relative(&raw[prefix.len()..])?
        };
        let rel = local_relative(&path, source).context("P4 path outside analysis root")?;
        Ok(source.join(rel))
    }

    fn have(&mut self, c: &P4Client, full: bool) -> Result<()> {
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
        let by_depot = &mut self.by_depot;
        if full {
            self.m.view_hash = Some(view_hash(c, &self.m)?);
            let have = c.records(Have(scope.to_vec()))?;
            if have.is_empty() {
                return Err(BaselineError::NoHaveFiles {
                    mapping: self.m.mapping.clone().unwrap(),
                }
                .into());
            }
            self.m.have_hash = Some(rows_hash(&have)?);
            let mut requests = vec![];
            for r in &have {
                let depot = field(r, "depotFile")?;
                let rev = number(r, "haveRev")?;
                let path = Self::local(&self.source, c, r)?;
                if self
                    .mapping
                    .as_ref()
                    .unwrap()
                    .eval_file(&name(path.strip_prefix(&self.source)?)?)?
                    .as_deref()
                    != Some(depot)
                {
                    return Err(P4Error::new(
                        P4ErrorKind::Indeterminate,
                        "have",
                        "scope depot mismatch",
                    )
                    .into());
                }
                ensure!(
                    by_depot.insert(depot.to_owned(), path).is_none(),
                    "duplicate P4 have record {depot}"
                );
                requests.push(format!("{depot}#{rev}"));
            }
            let files = entries(c.records(FilesAtRevs(requests.clone()))?)?;
            let stats = entries(c.records(FstatAtRevs(requests))?)?;
            let paths = by_depot.keys().cloned().collect::<Vec<_>>();
            let mapping = resolve_where(&paths, &c.records(WhereFiles(paths.clone()))?)?;
            for (depot, path) in by_depot.iter() {
                let local = local_key(&name(&self.root.join(path))?);
                if mapping.get(&local) != Some(depot) {
                    return Err(P4Error::new(
                        P4ErrorKind::Indeterminate,
                        "where",
                        &format!("mapping mismatch at {local}"),
                    )
                    .into());
                }
                let file = &files[depot];
                let stat = &stats[depot];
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
                    depot_file: Some(depot.clone()),
                    have_rev: Some(number(file, "rev")?),
                    file_type: Some(field(file, "type")?.into()),
                    action: Some(field(file, "action")?.into()),
                    head_rev: Some(number(stat, "headRev")?),
                    digest: stat["digest"].as_str().map(String::from),
                    other_open,
                    ..Default::default()
                };
                ensure!(
                    self.files.insert(path.clone(), entry).is_none(),
                    "duplicate mapping {local}"
                );
            }
        } else {
            self.m
                .warnings
                .push("unknown: have revisions and unopened changes (use --full)".into());
        }
        let opened = c.records(Opened(scope.to_vec()))?;
        self.m.opened_hash = Some(rows_hash(&opened)?);
        let changes = if full {
            self.reconcile = self.collect_reconcile_scopes()?;
            let rows = self.preview(c)?;
            self.m.reconcile_hash = Some(rows_hash(&rows)?);
            rows
        } else {
            vec![]
        };
        let mut restore = BTreeSet::new();
        for r in opened {
            let path = self.record_path(c, &r)?;
            if let Some(rel) = self.analysis_rel(&path) {
                self.m.readonly_files.push(rel);
            }
            if self.files.contains_key(&path) {
                restore.insert(path);
            } else {
                self.excluded.insert(path);
            }
        }
        // A rejected collection has no manifest. Include the observed shelf IDs in its diagnostic.
        for r in c.records(ShelvedChanges(c.client_name.clone()))? {
            self.m
                .shelves_detected
                .push(number(&r, "change")?.to_string());
        }
        for r in changes {
            let path = self.record_path(c, &r)?;
            let action = field(&r, "action")?;
            let reject = self.cfg.vcs.unopened_changes == UnopenedChanges::Reject;
            if reject
                && (!matches!(action, "add" | "move/add") || self.editable(&path)?)
                && self.rejected.is_none()
            {
                self.rejected = Some(BaselineError::UnopenedChanges {
                    action: action.into(),
                    path: name(&path)?,
                    shelves_detected: self.m.shelves_detected.clone(),
                    mapping: self.m.mapping.clone(),
                })
            }
            match action {
                "edit" | "delete" | "move/delete" => {
                    ensure!(
                        self.files.contains_key(&path),
                        "missing have: {}",
                        path.display()
                    );
                    restore.insert(path);
                }
                "add" | "move/add" => {
                    self.excluded.insert(path.clone());
                    self.m
                        .warnings
                        .push(format!("excluded {action}: {}", path.display()));
                }
                _ => bail!("unexpected reconcile action {action}"),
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
            reason: format!("P4 {label} changed during collection"),
            mapping: self.m.mapping.clone(),
        }
        .into()
    }

    fn check_links(&mut self) -> Result<()> {
        let mut report = std::mem::take(&mut self.links.report);
        if report.total_found > 0 || report.scan_truncated {
            report.unchecked_restored_symlinks = self.m.unchecked_restored_symlinks.clone();
            return Err(BaselineError::ExternalLinks {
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

    fn record_path(&self, c: &P4Client, row: &Value) -> Result<PathBuf> {
        let path = match row["depotFile"].as_str().and_then(|d| self.by_depot.get(d)) {
            Some(p) => p.clone(),
            None => Self::local(&self.source, c, row)?,
        };
        let rel = self.analysis_rel(&path).unwrap();
        ensure!(
            self.mapping.as_ref().unwrap().eval_file(&rel)?.is_some(),
            "unmapped P4 path {rel}"
        );
        Ok(path)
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
                self.walk(path.join(item?.file_name()), include, scopes.as_deref_mut())?;
            }
        } else if include && !self.excluded.contains(&path) {
            ensure!(meta.is_file(), "unsupported input {}", path.display());
            self.files.entry(path).or_default();
        }
        Ok(())
    }

    fn link(&mut self, path: &Path, printed: Option<&Path>, forced: Option<&str>) -> Result<()> {
        let target = printed
            .map(|p| Ok(p.to_owned()))
            .unwrap_or_else(|| fs::read_link(self.root.join(path)));
        let reason = if self.inputs.iter().any(|p| p.starts_with(path)) {
            Some("external_input_root_is_symlink")
        } else {
            forced.or(self.editable(path)?.then_some("editable_symlink"))
        };
        if let Some(target) = self.links.check(
            &self.root,
            path,
            target,
            reason,
            &self.cfg.workspace.external_inputs,
        )? && !self.excluded.contains(path)
        {
            self.m.symlinks.insert(name(path)?, target);
            if let Some(rel) = self.analysis_rel(path) {
                self.m.readonly_files.push(rel)
            }
        }
        Ok(())
    }

    fn materialize(mut self, dest: Option<&Path>, client: Option<&P4Client>) -> Result<Manifest> {
        let mut printed = BTreeMap::new();
        if dest.is_some()
            && let Some(c) = client
            && !self.restore.is_empty()
        {
            let P4Response::Raw(raw) =
                c.exec(PrintBatchRaw(self.restore.values().cloned().collect()))?
            else {
                unreachable!()
            };
            for f in raw {
                printed.insert(format!("{}#{}", f.depot_file, f.rev), f);
            }
        }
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
                    self.m.files.push(entry);
                    continue;
                }
                let f = printed.remove(spec).context("missing restoration")?;
                if Some(&f.file_type) != entry.file_type.as_ref() {
                    return Err(P4Error::new(
                        P4ErrorKind::Indeterminate,
                        "print",
                        &format!("type mismatch for {spec}"),
                    )
                    .into());
                }
                f.data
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
                if restored
                    && entry
                        .file_type
                        .as_deref()
                        .and_then(|ty| ty.split_once('+'))
                        .is_some_and(|(_, mods)| mods.contains('x'))
                {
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
                let rows = self.preview(c)?;
                if Some(rows_hash(&rows)?) != self.m.reconcile_hash {
                    return Err(self.drift("reconcile -n"));
                }
                for row in &rows {
                    self.record_path(c, row)?;
                }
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
        Ok(self.m)
    }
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
            cfg: &cfg,
            source: "product".into(),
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
        s.walk(s.source.clone(), false, None)?;
        s.check_links()?;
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
        write("have", have)?;
        write("where", mappings)?;
        write("files", files.clone())?;
        write("fstat", stats)?;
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
