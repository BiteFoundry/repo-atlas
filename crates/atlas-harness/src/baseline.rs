use crate::{
    config::{Baseline, ConfigV2, UnopenedChanges},
    p4::{
        P4Client, P4ReadCmd::*, P4Response, escape_p4_wildcards, field, indexed, local_key, number,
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
    pub effective_readonly: Vec<String>,
    pub shelves_detected: Vec<String>,
    pub warnings: Vec<String>,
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

fn view_hash(c: &P4Client) -> Result<String> {
    let mut spec = c.one(ClientOut)?;
    for key in ["Access", "Update"] {
        spec.as_object_mut().unwrap().remove(key);
    }
    ensure!(
        crate::p4::active_root(&spec, &c.orig_analysis_root)? == c.active_root
            && indexed(&spec, "View") == c.view
            && field(&spec, "LineEnd")? == c.line_end
            && field(&spec, "Options")? == c.options,
        "P4 client changed since connect"
    );
    Ok(sha(&serde_json::to_vec(&spec)?))
}

struct Snapshot<'a> {
    cfg: &'a ConfigV2,
    root: PathBuf,
    source: PathBuf,
    inputs: Vec<PathBuf>,
    files: BTreeMap<PathBuf, ManifestEntry>,
    restore: BTreeMap<PathBuf, String>,
    excluded: BTreeSet<PathBuf>,
    m: Manifest,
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
        inputs: ws
            .external_inputs
            .iter()
            .chain(&ws.static_generated_inputs)
            .map(|p| relative(p))
            .collect::<Result<_>>()?,
        files: BTreeMap::new(),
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
    let scope = vec![format!(
        "{}/...",
        escape_p4_wildcards(name(&analysis)?.trim_end_matches('/'))
    )];
    if let Some(c) = client {
        ensure!(
            c.orig_analysis_root.canonicalize()? == analysis,
            "source_subdir differs from P4 analysis root"
        );
        s.have(c, &scope, full)?;
        if !full {
            return Ok(s.m);
        }
    }
    if client.is_some() {
        s.walk(s.source.clone(), false)?;
    } else {
        s.walk(PathBuf::new(), true)?;
    }
    for path in s.inputs.clone() {
        let abs = s.root.join(&path);
        ensure!(
            abs.canonicalize()? == abs,
            "input must be a real workspace path: {}",
            abs.display()
        );
        if client.is_some() {
            s.walk(path, true)?;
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
    let result = s.materialize(dest, client, &scope);
    if result.is_err()
        && let Some(dir) = dest
    {
        fs::remove_dir_all(dir).context("discard inconsistent snapshot")?;
    }
    result
}

impl Snapshot<'_> {
    fn analysis_rel(&self, path: &Path) -> Option<String> {
        path.strip_prefix(&self.source)
            .ok()
            .map(|p| slash(&p.to_string_lossy()))
    }
    fn editable(&self, path: &Path) -> bool {
        self.analysis_rel(path).is_some_and(|rel| {
            let matches = |p: &String| crate::triage::matches_readonly_prefix(&rel, p);
            self.cfg.workspace.editable.iter().any(matches)
                && !self.m.effective_readonly.iter().any(matches)
        }) && !self.inputs.iter().any(|p| path.starts_with(p))
    }

    fn local(source: &Path, c: &P4Client, r: &Value) -> Result<PathBuf> {
        let raw = slash(
            r["path"]
                .as_str()
                .or_else(|| r["clientFile"].as_str())
                .context("missing P4 local path")?,
        );
        let client = format!("//{}/", c.client_name);
        let path = if let Some(rel) = raw.strip_prefix(&client) {
            relative(&unescape_p4_depot(rel))?
        } else {
            let prefix = format!("{}/", name(&c.active_root)?.trim_end_matches('/'));
            ensure!(
                local_key(&raw).starts_with(&local_key(&prefix)),
                "P4 file outside active root {raw}"
            );
            relative(&raw[prefix.len()..])?
        };
        ensure!(
            path.starts_with(source),
            "P4 path outside analysis root {raw}"
        );
        Ok(path)
    }

    fn have(&mut self, c: &P4Client, scope: &[String], full: bool) -> Result<()> {
        let mut by_depot = BTreeMap::new();
        if full {
            self.m.view_hash = Some(view_hash(c)?);
            let have = c.records(Have(scope.to_vec()))?;
            ensure!(!have.is_empty(), "no have records in {}", scope[0]);
            self.m.have_hash = Some(rows_hash(&have)?);
            let mut requests = vec![];
            for r in &have {
                let depot = field(r, "depotFile")?;
                let rev = number(r, "haveRev")?;
                let path = Self::local(&self.source, c, r)?;
                ensure!(
                    by_depot.insert(depot.to_owned(), path).is_none(),
                    "duplicate P4 have record {depot}"
                );
                requests.push(format!("{depot}#{rev}"));
            }
            let files = entries(c.records(FilesAtRevs(requests.clone()))?)?;
            let stats = entries(c.records(FstatAtRevs(requests))?)?;
            let paths = by_depot.keys().cloned().collect::<Vec<_>>();
            let mapping = resolve_where(&paths, &c.records(Where(paths.clone()))?)?;
            for (depot, path) in &by_depot {
                let local = local_key(&name(&self.root.join(path))?);
                ensure!(
                    mapping.get(&local) == Some(depot),
                    "P4 where mismatch at {local}"
                );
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
            let rows = c.records(Where(scope.to_vec()))?;
            ensure!(
                !resolve_where(scope, &rows)?.is_empty(),
                "analysis root excluded by P4 view"
            );
            self.m
                .warnings
                .push("unknown: have revisions and unopened changes (use --full)".into());
        }
        let opened = c.records(Opened(scope.to_vec()))?;
        self.m.opened_hash = Some(rows_hash(&opened)?);
        let changes = if full {
            let rows = c.records(ReconcilePreview(scope.to_vec()))?;
            self.m.reconcile_hash = Some(rows_hash(&rows)?);
            rows
        } else {
            vec![]
        };
        let path_for = |r: &Value| match r["depotFile"].as_str().and_then(|d| by_depot.get(d)) {
            Some(path) => Ok(path.clone()),
            None => Self::local(&self.source, c, r),
        };
        let mut restore = BTreeSet::new();
        for r in opened {
            let path = path_for(&r)?;
            if let Some(rel) = self.analysis_rel(&path) {
                self.m.effective_readonly.push(rel);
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
            let path = path_for(&r)?;
            let action = field(&r, "action")?;
            let reject = self.cfg.vcs.unopened_changes == UnopenedChanges::Reject;
            let unopened = || {
                format!(
                    "unopened {action}: {} (shelvesDetected: {:?})",
                    path.display(),
                    self.m.shelves_detected
                )
            };
            match action {
                "edit" | "delete" | "move/delete" => {
                    ensure!(!reject, "{}", unopened());
                    ensure!(
                        self.files.contains_key(&path),
                        "missing have: {}",
                        path.display()
                    );
                    restore.insert(path);
                }
                "add" | "move/add" => {
                    ensure!(!reject || !self.editable(&path), "{}", unopened());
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
            let editable = self.editable(path);
            if editable || restoring {
                ensure!(
                    !mods.contains(['k', 'l'])
                        && !matches!(base, "utf16" | "ktext" | "kxtext")
                        && (!editable || !matches!(base, "binary" | "symlink" | "xbinary")),
                    "unsupported P4 type {ty} at {}",
                    path.display()
                );
            }
            if restoring {
                self.restore.insert(
                    path.clone(),
                    format!("{}#{}", e.depot_file.as_ref().unwrap(), e.have_rev.unwrap()),
                );
            }
        }
        self.m.p4_verified = full;
        Ok(())
    }

    fn walk(&mut self, path: PathBuf, include: bool) -> Result<()> {
        if self.excluded.contains(&path) {
            return Ok(());
        }
        let abs = self.root.join(&path);
        let meta = fs::symlink_metadata(&abs).with_context(|| name(&abs).unwrap_or_default())?;
        if meta.is_symlink() {
            if self.restore.contains_key(&path) {
                return Ok(());
            }
            if let Some(entry) = self.files.get(&path) {
                ensure!(
                    entry
                        .file_type
                        .as_deref()
                        .is_some_and(|t| t.starts_with("symlink")),
                    "unexpected disk link {}",
                    path.display()
                );
            }
            ensure!(
                !self.editable(&path) || !self.files.contains_key(&path),
                "editable symlink {}",
                path.display()
            );
            let target = fs::read_link(&abs)?;
            self.check_link(&path, &target)?;
            self.m.symlinks.insert(name(&path)?, name(&target)?);
            if let Some(rel) = self.analysis_rel(&path) {
                self.m.effective_readonly.push(rel);
            }
        } else if meta.is_dir() {
            for item in fs::read_dir(abs)? {
                self.walk(path.join(item?.file_name()), include)?;
            }
        } else if include {
            ensure!(meta.is_file(), "unsupported input {}", path.display());
            self.files.entry(path).or_default();
        }
        Ok(())
    }

    fn check_link(&self, path: &Path, target: &Path) -> Result<()> {
        ensure!(target.is_relative(), "absolute link {}", path.display());
        let mut resolved = path.parent().context("link at root")?.to_owned();
        for part in target.components() {
            match part {
                Component::Normal(p) => resolved.push(p),
                Component::CurDir => {}
                Component::ParentDir if resolved.pop() => {}
                _ => bail!("link escapes workspace: {}", path.display()),
            }
        }
        let real = self
            .root
            .join(path.parent().unwrap())
            .join(target)
            .canonicalize()?;
        ensure!(
            real == self.root.join(&resolved)
                && self
                    .cfg
                    .workspace
                    .external_inputs
                    .iter()
                    .any(|s| resolved.starts_with(s)),
            "link outside external_inputs: {}",
            path.display()
        );
        Ok(())
    }

    fn materialize(
        mut self,
        dest: Option<&Path>,
        client: Option<&P4Client>,
        scope: &[String],
    ) -> Result<Manifest> {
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
        let mut disk = BTreeMap::new();
        for (path, mut entry) in std::mem::take(&mut self.files) {
            let src = self.root.join(&path);
            let rel = name(&path)?;
            entry.workspace_rel = rel.clone();
            entry.analysis_rel = self.analysis_rel(&path);
            let readonly = self.inputs.iter().any(|p| path.starts_with(p));
            if readonly && let Some(a) = &entry.analysis_rel {
                self.m.effective_readonly.push(a.clone());
            }
            let restored = self.restore.contains_key(&path);
            let data = if let Some(spec) = self.restore.get(&path) {
                if dest.is_none() {
                    self.m.files.push(entry);
                    continue;
                }
                let f = printed.remove(spec).context("missing restoration")?;
                ensure!(
                    Some(&f.file_type) == entry.file_type.as_ref(),
                    "print type mismatch for {spec}"
                );
                if f.file_type.starts_with("symlink") {
                    let target = std::str::from_utf8(&f.data)?;
                    self.check_link(&path, Path::new(target))?;
                    self.m.symlinks.insert(rel.clone(), target.into());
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
                    name(&fs::read_link(self.root.join(rel))?)? == *target,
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
                ensure!(Some(view_hash(c)?) == self.m.view_hash, "P4 view changed");
                for (label, cmd, expected) in [
                    ("have", Have(scope.to_vec()), &self.m.have_hash),
                    ("opened", Opened(scope.to_vec()), &self.m.opened_hash),
                    (
                        "reconcile -n",
                        ReconcilePreview(scope.to_vec()),
                        &self.m.reconcile_hash,
                    ),
                ] {
                    ensure!(
                        Some(rows_hash(&c.records(cmd)?)?) == *expected,
                        "P4 {label} changed during collection"
                    );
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
        self.m.effective_readonly.sort();
        self.m.effective_readonly.dedup();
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
        let file=if key=="reconcile" && changed {"changed"}else{key};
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
            "where",
            vec![json!({"depotFile":"//d/...","path":product.join("...")})],
        )?;
        let c = P4Client::connect(&product)?;
        let quick = inspect(&cfg, Some(&c), false)?;
        assert!(quick.reconcile_hash.is_none() && quick.warnings[0].contains("unknown"));
        assert_eq!(
            fs::read_to_string(tmp.join("log"))?,
            "info\nclient\nwhere\nopened\nchanges\n"
        );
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
        cfg.vcs.unopened_changes = UnopenedChanges::RestoreHave;
        let plan = inspect(&cfg, Some(&c), true)?;
        assert!(plan.reconcile_hash.is_some());
        assert!(!fs::read_to_string(tmp.join("log"))?.contains("print"));
        let dest = tmp.join("dest");
        let m = collect(&cfg, Some(&c), &dest)?;
        assert!(m.p4_verified && m.snapshot_id.starts_with("p4-have:"));
        assert_eq!(m.shelves_detected, ["81"]);
        assert_eq!(m.effective_readonly, ["a"]);
        assert_eq!(m.files[0].other_open, ["other@ws"]);
        assert_eq!(m.files[0].head_rev, Some(9));
        assert_eq!(m.files[0].analysis_rel.as_deref(), Some("a"));
        assert_eq!(fs::read(dest.join("product/a"))?, b"\xff\n");
        assert_eq!(fs::read(dest.join("product/b"))?, b"have");
        assert_eq!(fs::read(product.join("a"))?, b"local");
        assert!(!dest.join("product/new").exists());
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
