use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    process::{Command, Stdio},
};

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum P4ReadCmd {
    Info,
    ClientOut,
    WhereScope(Vec<String>),
    WhereFiles(Vec<String>),
    Have(Vec<String>),
    FilesAtRevs(Vec<String>),
    FstatAtRevs(Vec<String>),
    Opened(Vec<String>),
    ShelvedChanges(String),
    ReconcilePreview(Vec<String>),
    PrintBatchRaw(Vec<String>),
}

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct P4Client {
    pub orig_analysis_root: PathBuf,
    pub server_address: String,
    pub user_name: String,
    pub client_name: String,
    pub active_root: PathBuf,
    pub line_end: String,
    pub options: String,
    pub view: Vec<String>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrintedFile {
    pub depot_file: String,
    pub rev: u32,
    #[serde(rename = "type")]
    pub file_type: String,
    pub data: Vec<u8>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum P4Response {
    Records(Vec<Value>),
    Scope(WhereScopeOutput),
    Raw(Vec<PrintedFile>),
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct WhereScopeOutput {
    pub rows: Vec<Value>,
    pub had_not_in_view: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum P4ErrorKind {
    Unmapped,
    Permission,
    ConnectionOrAuth,
    UnsupportedView,
    Indeterminate,
}

#[derive(Debug)]
pub struct P4Error {
    pub kind: P4ErrorKind,
    pub command: String,
    pub batch_summary: Option<String>,
    pub path: Option<String>,
    pub severity: Option<u32>,
    pub generic: Option<u32>,
    pub detail: String,
}
impl std::error::Error for P4Error {}
impl std::fmt::Display for P4Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "p4 {}", self.command)?;
        if let Some(b) = &self.batch_summary {
            write!(f, " ({b})")?;
        }
        write!(f, " failed: {}", self.detail)?;
        if let Some(p) = &self.path {
            write!(f, " at {p}")?;
        }
        if let Some(n) = self.severity {
            write!(f, ", severity {n}")?;
        }
        if let Some(n) = self.generic {
            write!(f, ", generic {n}")?;
        }
        Ok(())
    }
}
impl P4Error {
    pub(crate) fn new(kind: P4ErrorKind, command: &str, detail: &str) -> Self {
        Self {
            kind,
            command: command.into(),
            detail: detail.into(),
            path: None,
            batch_summary: None,
            severity: None,
            generic: None,
        }
    }
}
fn unsupported(path: &str, detail: &str) -> anyhow::Error {
    let mut e = P4Error::new(P4ErrorKind::UnsupportedView, "where", detail);
    e.path = Some(path.into());
    e.into()
}

impl P4Client {
    pub(crate) fn where_scope(&self, scope: &str) -> Result<WhereScopeOutput> {
        let P4Response::Scope(s) = self.exec(P4ReadCmd::WhereScope(vec![scope.into()]))? else {
            unreachable!()
        };
        Ok(s)
    }

    pub fn connect(orig_analysis_root: &Path) -> Result<Self> {
        let mut c = Self {
            orig_analysis_root: std::path::absolute(orig_analysis_root)
                .map_err(|e| P4Error::new(P4ErrorKind::Indeterminate, "info", &e.to_string()))?,
            ..Self::default()
        };
        let info = c.one(P4ReadCmd::Info)?;
        c.server_address = command_field("info", &info, "serverAddress")?.into();
        c.user_name = command_field("info", &info, "userName")?.into();
        c.client_name = command_field("info", &info, "clientName")?.into();
        let spec = c.one(P4ReadCmd::ClientOut)?;
        c.active_root = active_root(&spec, &c.orig_analysis_root)?;
        c.view = indexed(&spec, "View");
        c.line_end = command_field("client", &spec, "LineEnd")?.into();
        c.options = command_field("client", &spec, "Options")?.into();
        Ok(c)
    }

    pub(crate) fn one(&self, cmd: P4ReadCmd) -> Result<Value> {
        let command = match cmd {
            P4ReadCmd::Info => "info",
            P4ReadCmd::ClientOut => "client",
            _ => unreachable!(),
        };
        let mut rows = self.records(cmd)?;
        ensure!(
            rows.len() == 1,
            P4Error::new(
                P4ErrorKind::Indeterminate,
                command,
                "expected one P4 record"
            )
        );
        Ok(rows.remove(0))
    }

    pub(crate) fn records(&self, cmd: P4ReadCmd) -> Result<Vec<Value>> {
        match self.exec(cmd)? {
            P4Response::Records(r) => Ok(r),
            _ => bail!("expected tagged P4 records"),
        }
    }

    /// Batch arguments are already encoded filespecs. Keep command names and options fixed.
    pub fn exec(&self, cmd: P4ReadCmd) -> Result<P4Response> {
        use P4ReadCmd::*;
        let raw = matches!(cmd, PrintBatchRaw(_));
        let (args, paths): (&[&str], Option<&Vec<String>>) = match &cmd {
            Info => (&["info"], None),
            ClientOut => (&["client", "-o"], None),
            WhereScope(p) | WhereFiles(p) => (&["where"], Some(p)),
            Have(p) => (&["have"], Some(p)),
            FilesAtRevs(p) => (&["files"], Some(p)),
            FstatAtRevs(p) => (
                &[
                    "fstat",
                    "-Ol",
                    "-T",
                    "depotFile,clientFile,haveRev,headRev,headType,action,otherOpen,digest",
                ],
                Some(p),
            ),
            Opened(p) => (&["opened"], Some(p)),
            ShelvedChanges(name) => (&["changes", "-s", "shelved", "-c", name], None),
            ReconcilePreview(p) => (&["reconcile", "-n"], Some(p)),
            PrintBatchRaw(p) => (&["print"], Some(p)),
        };
        let mut p = Command::new("p4");
        p.current_dir(&self.orig_analysis_root);
        if !self.client_name.is_empty() {
            p.args(["-c", &self.client_name]);
        }
        p.args(["-ztag", if raw { "-G" } else { "-Mj" }]);
        if let Some(paths) = paths {
            ensure!(
                !paths.is_empty()
                    && paths.iter().all(|s| !s.is_empty()
                        && !s.starts_with('-')
                        && !s.contains(['\n', '\r', '\0'])),
                "invalid p4 {} batch",
                args[0]
            );
            p.args(["-x", "-"]).stdin(Stdio::piped());
        } else {
            p.stdin(Stdio::null());
        }
        let error = |kind, detail: &str| {
            let mut e = P4Error::new(kind, args[0], detail);
            e.batch_summary = paths.map(|p| format!("{} paths, starting at {}", p.len(), p[0]));
            e
        };
        let connection = |_| {
            error(
                P4ErrorKind::ConnectionOrAuth,
                "connection or authentication",
            )
        };
        let mut child = p
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(connection)?;
        let stdin = child.stdin.take();
        let (output, written) = std::thread::scope(|scope| -> std::io::Result<_> {
            let write = scope.spawn(move || -> std::io::Result<()> {
                if let (Some(mut pipe), Some(paths)) = (stdin, paths) {
                    for path in paths {
                        writeln!(pipe, "{path}")?;
                    }
                }
                Ok(())
            });
            let output = child.wait_with_output()?;
            Ok((output, write.join().unwrap()))
        })
        .map_err(connection)?;
        let clean_io = output.stderr.is_empty() && written.is_ok();
        let failed = !output.status.success() || !clean_io;
        if let PrintBatchRaw(paths) = &cmd {
            if failed {
                return Err(error(P4ErrorKind::ConnectionOrAuth, "command failed").into());
            }
            return parse_print(&output.stdout, paths, &self.line_end)
                .map(P4Response::Raw)
                .map_err(|e| error(P4ErrorKind::Indeterminate, &e.to_string()).into());
        }
        let parsed = classify_mj_records(&cmd, &output.stdout, error);
        if failed {
            use P4ErrorKind::*;
            match &parsed {
                Err(e)
                    if e.downcast_ref::<P4Error>().is_some_and(|e| match e.kind {
                        Permission | ConnectionOrAuth | UnsupportedView => true,
                        Unmapped => clean_io,
                        Indeterminate => false,
                    }) => {}
                Ok(s) if s.had_not_in_view && s.rows.is_empty() && clean_io => {
                    return Err(error(Unmapped, "not in client view").into());
                }
                _ => return Err(error(ConnectionOrAuth, "command failed").into()),
            }
        }
        let result = parsed?;
        if matches!(cmd, WhereScope(_)) {
            return Ok(P4Response::Scope(result));
        }
        let rows = result.rows;
        if let WhereFiles(paths) = &cmd {
            resolve_where_entries(paths, &rows)?;
        }
        Ok(P4Response::Records(rows))
    }
}

pub(crate) fn field<'a>(r: &'a Value, key: &str) -> Result<&'a str> {
    r[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .with_context(|| format!("missing P4 {key}"))
}
fn command_field<'a>(command: &str, row: &'a Value, key: &str) -> Result<&'a str> {
    field(row, key)
        .map_err(|e| P4Error::new(P4ErrorKind::Indeterminate, command, &e.to_string()).into())
}
pub(crate) fn number(r: &Value, key: &str) -> Result<u32> {
    r[key]
        .as_u64()
        .and_then(|n| n.try_into().ok())
        .or_else(|| r[key].as_str()?.parse().ok())
        .with_context(|| format!("invalid P4 {key}"))
}

const FILE_STAT_KEYS: [&str; 7] = [
    "depotFile",
    "clientFile",
    "path",
    "action",
    "haveRev",
    "rev",
    "workRev",
];

fn has_file_keys(r: &Value) -> bool {
    FILE_STAT_KEYS.iter().any(|key| r.get(*key).is_some())
}

fn has_int_level(r: &Value) -> bool {
    let level = &r["level"];
    level.is_i64()
        || level.is_u64()
        || level.as_str().is_some_and(|s| {
            let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
            !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
        })
}

fn is_permission_text(msg: &str) -> bool {
    [
        "no permission",
        "don't have permission",
        "not permitted",
        "protected namespace",
        "access denied",
        "permission denied",
    ]
    .iter()
    .any(|s| msg.contains(s))
}

fn is_connection_text(msg: &str) -> bool {
    [
        "connect to server failed",
        "session has expired",
        "perforce password",
        "not logged in",
        "invalid client",
        "unknown - use 'client'",
    ]
    .iter()
    .any(|s| msg.contains(s))
}

fn is_benign_file_info_suffix(msg: &str) -> bool {
    msg.rsplit_once(" - ").is_some_and(|(_, rhs)| {
        let rhs = rhs.trim_end_matches(['\r', '\n']);
        matches!(rhs, "empty, assuming text." | "unreadable, assuming text.")
            || rhs.starts_with("must sync/resolve ")
            || rhs.starts_with("also opened by ")
    })
}

fn is_empty_result_text(cmd: &P4ReadCmd, msg: &str, generic: Option<u32>) -> bool {
    use P4ReadCmd::*;
    match cmd {
        Have(_) => msg.contains("file(s) not on client"),
        Opened(_) => msg.contains("file(s) not opened on this client"),
        ReconcilePreview(_) => msg.contains("no file(s) to reconcile"),
        ShelvedChanges(_) => {
            msg.contains("no such file(s)")
                || generic == Some(17)
                    && ["no changes", "no shelved changes", "no matching changes"]
                        .iter()
                        .any(|s| msg.contains(s))
        }
        _ => false,
    }
}

fn classify_mj_records(
    cmd: &P4ReadCmd,
    data: &[u8],
    error: impl Fn(P4ErrorKind, &str) -> P4Error,
) -> Result<WhereScopeOutput> {
    use P4ErrorKind::*;
    use P4ReadCmd::*;
    let mut out = WhereScopeOutput::default();
    let mut failure = None;
    for row in serde_json::Deserializer::from_slice(data).into_iter::<Value>() {
        let mut r = row
            .ok()
            .filter(Value::is_object)
            .ok_or_else(|| error(Indeterminate, "invalid P4 JSON"))?;
        let code = r.get("code").map(|v| v.as_str().unwrap_or_default());
        if !matches!(code, None | Some("stat" | "info" | "error")) {
            failure.get_or_insert_with(|| error(Indeterminate, "unexpected P4 record code"));
            continue;
        }
        let diagnostic =
            code == Some("error") || r.get("severity").is_some() || r.get("generic").is_some();
        let info = !diagnostic
            && (code == Some("info") || code.is_none() && has_int_level(&r))
            && !has_file_keys(&r);
        if diagnostic || info && r["data"].is_string() {
            let (severity, generic) = if diagnostic {
                (number(&r, "severity").ok(), number(&r, "generic").ok())
            } else {
                (None, None)
            };
            let msg = r["data"].as_str().unwrap_or_default().to_ascii_lowercase();
            let kind = if code == Some("stat") {
                Indeterminate
            } else if info && is_benign_file_info_suffix(&msg) {
                continue;
            } else if generic == Some(6) || is_permission_text(&msg) {
                Permission
            } else if matches!(generic, Some(36 | 38)) || is_connection_text(&msg) {
                ConnectionOrAuth
            } else if msg.contains("not in client view") {
                if matches!(cmd, WhereScope(_) | WhereFiles(_))
                    && (info || severity.is_some_and(|s| s <= 3))
                {
                    out.had_not_in_view = true;
                    continue;
                }
                Indeterminate
            } else if info
                || severity == Some(2)
                    && !has_file_keys(&r)
                    && matches!(generic, None | Some(17))
                    && (code.is_none() || code == Some("error") && generic == Some(17))
                    && is_empty_result_text(cmd, &msg, generic)
            {
                continue;
            } else if code != Some("error") && matches!(severity, Some(0 | 1)) && generic.is_none()
            {
                if has_file_keys(&r) {
                    r.sort_all_objects();
                    out.rows.push(r);
                }
                continue;
            } else {
                Indeterminate
            };
            let mut e = error(kind, "P4 error record");
            e.severity = severity;
            e.generic = generic;
            if kind == Permission {
                return Err(e.into());
            }
            if failure.is_none() || kind == ConnectionOrAuth {
                failure = Some(e);
            }
        } else if info && code == Some("info") {
            failure.get_or_insert_with(|| error(Indeterminate, "invalid P4 info record"));
        } else {
            r.sort_all_objects();
            out.rows.push(r);
        }
    }
    if let Some(e) = failure {
        return Err(e.into());
    }
    if let WhereFiles(requested) = cmd
        && out.had_not_in_view
    {
        let (mapped, _) = apply_where_rows(&out.rows)?;
        let active_depots: BTreeSet<_> = mapped.values().map(|(_, depot)| depot.as_str()).collect();
        let active_locals: BTreeSet<_> = mapped.keys().map(String::as_str).collect();
        let missing = requested.iter().find(|req| {
            !active_depots.contains(req.as_str())
                && !active_locals.contains(local_key(&unescape_p4_depot(req)).as_str())
        });
        return Err(P4Error {
            path: missing.cloned(),
            ..error(Unmapped, "not in client view")
        }
        .into());
    }
    Ok(out)
}

#[cfg(test)]
fn parse_json(data: &[u8]) -> Result<Vec<Value>> {
    if serde_json::from_slice::<Value>(data).ok() == Some(serde_json::json!({"severity":2})) {
        return Ok(vec![]);
    }
    Ok(classify_mj_records(&P4ReadCmd::Info, data, |k, d| P4Error::new(k, "info", d))?.rows)
}

pub(crate) fn indexed(r: &Value, key: &str) -> Vec<String> {
    if let Some(items) = r[key].as_array() {
        return items
            .iter()
            .filter_map(Value::as_str)
            .map(String::from)
            .collect();
    }
    let mut items: Vec<_> = r
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| {
            Some((
                k.strip_prefix(key)?.parse::<usize>().ok()?,
                v.as_str()?.to_owned(),
            ))
        })
        .collect();
    items.sort();
    items.into_iter().map(|(_, v)| v).collect()
}

pub fn escape_p4_wildcards(s: &str) -> String {
    s.replace('%', "%25")
        .replace('@', "%40")
        .replace('#', "%23")
        .replace('*', "%2A")
}
pub fn unescape_p4_depot(s: &str) -> String {
    s.replace("%40", "@")
        .replace("%23", "#")
        .replace("%2A", "*")
        .replace("%2a", "*")
        .replace("%25", "%")
}

pub(crate) fn slash(path: &str) -> String {
    let s = path.replace('\\', "/");
    if let Some(rest) = s.strip_prefix("//?/UNC/") {
        return format!("//{rest}");
    }
    s.strip_prefix("//?/").unwrap_or(&s).to_owned()
}
pub(crate) fn local_key(path: &str) -> String {
    let mut s = slash(path);
    if cfg!(windows) && !s.starts_with('/')
        || s.as_bytes().get(1) == Some(&b':')
        || s.starts_with("//")
    {
        s.make_ascii_lowercase();
    }
    s
}

pub(crate) fn active_root(spec: &Value, path: &Path) -> Result<PathBuf> {
    let path = local_key(&path.to_string_lossy());
    std::iter::once(command_field("client", spec, "Root")?.to_owned())
        .chain(indexed(spec, "AltRoots"))
        .filter_map(|root| {
            let resolved = std::fs::canonicalize(&root)
                .ok()
                .map(|p| slash(&p.to_string_lossy()))
                .unwrap_or_else(|| slash(&root));
            let r = local_key(&resolved);
            path.strip_prefix(r.trim_end_matches('/'))
                .is_some_and(|s| s.is_empty() || s.starts_with('/'))
                .then_some(resolved)
        })
        .max_by_key(String::len)
        .map(PathBuf::from)
        .ok_or_else(|| {
            P4Error::new(
                P4ErrorKind::Unmapped,
                "client",
                "analysis root outside P4 Root and AltRoots",
            )
            .into()
        })
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MappingStatus {
    Mapped,
    Unmapped,
    Indeterminate,
}
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RuleKind {
    Include,
    Exclude,
    Overlay,
}
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MappingRuleSummary {
    pub order: usize,
    pub kind: RuleKind,
    pub local_rel: String,
    pub recursive: bool,
    pub depot: String,
    pub active: bool,
}
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ScopeMappingSummary {
    pub status: MappingStatus,
    pub direct_root_mapped: bool,
    pub rules: Vec<MappingRuleSummary>,
    pub query_scopes: Vec<String>,
}
#[derive(Debug, PartialEq, Eq)]
pub enum DirTraversal {
    DirectScan,
    JumpTargets(Vec<String>),
    Skip,
}
#[derive(Debug)]
pub struct ScopeMapping(pub(crate) ScopeMappingSummary);

pub fn split_view_line(line: &str) -> Option<(String, String)> {
    let mut quoted = false;
    let mut parts = line
        .split(|c: char| {
            if c == '"' {
                quoted = !quoted
            }
            !quoted && c.is_whitespace()
        })
        .filter(|s| !s.is_empty())
        .map(|s| s.replace('"', ""));
    let pair = (parts.next()?, parts.next()?);
    (parts.next().is_none() && !quoted).then_some(pair)
}

pub(crate) fn base(s: &str) -> &str {
    s.strip_suffix("/...").unwrap_or(s)
}
fn wildcard(s: &str) -> bool {
    s.contains('*') || s.contains("...") || s.contains("%%")
}
pub(crate) fn under(rel: &str, dir: &str) -> bool {
    if dir.is_empty() {
        !rel.is_empty()
    } else {
        rel.strip_prefix(dir).is_some_and(|s| s.starts_with('/'))
    }
}
impl MappingRuleSummary {
    fn covers(&self, rel: &str, recursive: bool) -> bool {
        let dir = local_key(&self.local_rel);
        let path = local_key(rel);
        (self.recursive == recursive && path == dir) || self.recursive && under(&path, &dir)
    }
    fn map(&self, rel: &str) -> String {
        let rel = slash(rel);
        let suffix = rel[self.local_rel.len()..].trim_start_matches('/');
        if suffix.is_empty() {
            base(&self.depot).into()
        } else {
            format!("{}/{}", base(&self.depot), escape_p4_wildcards(suffix))
        }
    }
}
// Once overlays have been checked against each preceding region, the last match wins.
fn evaluate(rules: &[MappingRuleSummary], rel: &str, recursive: bool) -> Option<String> {
    rules
        .iter()
        .rev()
        .find(|r| r.covers(rel, recursive))
        .filter(|r| r.kind != RuleKind::Exclude)
        .map(|r| r.map(rel))
}
pub(crate) fn filespec(root: &Path, rel: &str, recursive: bool) -> String {
    let mut s = escape_p4_wildcards(slash(&root.join(rel).to_string_lossy()).trim_end_matches('/'));
    if recursive {
        s.push_str("/...")
    }
    s
}

impl ScopeMapping {
    pub fn status(&self) -> MappingStatus {
        self.0.status
    }
    pub fn summary(&self) -> ScopeMappingSummary {
        self.0.clone()
    }
    pub fn eval_file(&self, rel: &str) -> Result<Option<String>> {
        Ok(evaluate(&self.0.rules, rel, false))
    }
    pub fn eval_recursive_interior(&self, rel: &str) -> Result<Option<String>> {
        Ok(evaluate(&self.0.rules, rel, true))
    }
    pub fn has_exclusion_under(&self, dir: &str) -> bool {
        self.0.rules.iter().any(|r| {
            r.kind == RuleKind::Exclude && under(&local_key(&r.local_rel), &local_key(dir))
        })
    }
    pub fn dir_traversal(&self, dir: &str) -> Result<DirTraversal> {
        if self.eval_recursive_interior(dir)?.is_some() {
            return Ok(DirTraversal::DirectScan);
        }
        let paths: Vec<_> = self
            .0
            .rules
            .iter()
            .filter(|r| r.active && under(&local_key(&r.local_rel), &local_key(dir)))
            .map(|r| r.local_rel.clone())
            .collect();
        Ok(if paths.is_empty() {
            DirTraversal::Skip
        } else {
            DirTraversal::JumpTargets(paths)
        })
    }
    pub fn query_rules(&self) -> impl Iterator<Item = &MappingRuleSummary> {
        self.0.rules.iter().filter(|r| {
            r.active
                && !self.0.rules.iter().any(|p| {
                    p.active
                        && p.recursive
                        && (p.local_rel.len() < r.local_rel.len() || p.order < r.order)
                        && p.covers(&r.local_rel, r.recursive)
                })
        })
    }

    pub(crate) fn discover(c: &P4Client, root: &Path, source: &str) -> Result<Self> {
        let client = format!("//{}/{}", c.client_name, escape_p4_wildcards(source));
        let scope = client.trim_end_matches('/');
        let mut overlays = vec![];
        for line in &c.view {
            let (lhs, rhs) =
                split_view_line(line).ok_or_else(|| unsupported(scope, "invalid View"))?;
            let mut prefix = base(&rhs);
            for pattern in ["*", "%%", "..."] {
                if let Some((p, _)) = prefix.split_once(pattern) {
                    prefix = p
                }
            }
            let prefix = local_key(unescape_p4_depot(prefix).trim_start_matches('/'));
            let key = local_key(unescape_p4_depot(scope).trim_start_matches('/'));
            if !(prefix == key
                || under(&prefix, &key)
                || rhs.ends_with("/...") && under(&key, &prefix)
                || wildcard(base(&rhs)) && key.starts_with(&prefix))
            {
                continue;
            }
            if lhs.starts_with('&')
                || wildcard(base(&lhs))
                || wildcard(base(&rhs))
                || lhs.ends_with("/...") != rhs.ends_with("/...")
            {
                return Err(unsupported(scope, "unsupported View"));
            }
            if let Some(l) = lhs.strip_prefix('+') {
                overlays.push((l.to_string(), rhs))
            }
        }
        let out = c.where_scope(&filespec(root, "", true))?;
        Self::build(root, scope, out, &overlays).map_err(|e| {
            if e.is::<P4Error>() {
                e
            } else {
                P4Error::new(
                    P4ErrorKind::Indeterminate,
                    "where",
                    "invalid mapping record",
                )
                .into()
            }
        })
    }

    pub(crate) fn build(
        root: &Path,
        scope: &str,
        out: WhereScopeOutput,
        overlays: &[(String, String)],
    ) -> Result<Self> {
        let mut rules: Vec<MappingRuleSummary> = vec![];
        let root_key = local_key(&root.to_string_lossy());
        let prefix = root_key.trim_end_matches('/');
        for (order, row) in out.rows.iter().enumerate() {
            let raw = field(row, "depotFile")?;
            let depot = raw.trim_start_matches(['-', '+']);
            let path = slash(field(row, "path")?);
            let recursive = path.ends_with("/...");
            let key = local_key(base(&path));
            if raw.starts_with('&')
                || row.get("andmap").is_some()
                || wildcard(base(depot))
                || recursive != depot.ends_with("/...")
                || !(key == prefix || under(&key, prefix))
            {
                return Err(unsupported(&path, "unsupported mapping"));
            }
            let rel = base(&path)[prefix.len()..].trim_start_matches('/');
            if rel.contains("...")
                || Path::new(rel)
                    .components()
                    .any(|c| !matches!(c, std::path::Component::Normal(_)))
                || rel.split('/').any(|c| matches!(c, "." | ".."))
            {
                return Err(unsupported(&path, "invalid path"));
            }
            let mut fallback = scope.to_owned();
            if !rel.is_empty() {
                fallback.push('/');
                fallback.push_str(&escape_p4_wildcards(rel));
            }
            if recursive {
                fallback.push_str("/...");
            }
            let client = row["clientFile"].as_str().unwrap_or(&fallback);
            let overlay = overlays.iter().any(|(l, r)| {
                if l.ends_with("/...") {
                    depot.strip_prefix(base(l)).is_some_and(|sub| {
                        sub.starts_with('/')
                            && local_key(client) == local_key(&format!("{}{sub}", base(r)))
                    })
                } else {
                    l == depot && local_key(r) == local_key(client)
                }
            });
            let kind = if raw.starts_with('-') || row.get("unmap").is_some() {
                RuleKind::Exclude
            } else if raw.starts_with('+') || row.get("overlay").is_some() || overlay {
                RuleKind::Overlay
            } else {
                RuleKind::Include
            };
            let rule = MappingRuleSummary {
                order,
                kind,
                local_rel: rel.into(),
                recursive,
                depot: depot.into(),
                active: kind != RuleKind::Exclude,
            };
            if kind == RuleKind::Overlay {
                for point in rules.iter().chain([&rule]) {
                    let p = &point.local_rel;
                    if rule.covers(p, point.recursive)
                        && evaluate(&rules, p, point.recursive)
                            .is_some_and(|old| old != rule.map(p))
                    {
                        return Err(unsupported(p, "ambiguous P4 overlay"));
                    }
                }
            } else {
                for prior in &mut rules {
                    if rule.covers(&prior.local_rel, prior.recursive) {
                        prior.active = false
                    }
                }
            }
            rules.push(rule);
        }
        let status = if rules.is_empty() && !out.had_not_in_view {
            MappingStatus::Indeterminate
        } else if rules.iter().any(|r| r.active) {
            MappingStatus::Mapped
        } else {
            MappingStatus::Unmapped
        };
        let mut mapping = Self(ScopeMappingSummary {
            status,
            direct_root_mapped: evaluate(&rules, "", true).is_some(),
            rules,
            query_scopes: vec![],
        });
        mapping.0.query_scopes = mapping
            .query_rules()
            .map(|r| filespec(root, &r.local_rel, r.recursive))
            .collect();
        Ok(mapping)
    }
}

// Normalized local key -> (original slash path, depot).
type WhereEntries = BTreeMap<String, (String, String)>;

/// Apply rules in server order. Excluded paths are seen but no longer active.
fn apply_where_rows(rows: &[Value]) -> Result<(WhereEntries, BTreeSet<String>)> {
    let mut mapped = WhereEntries::new();
    let mut seen = BTreeSet::new();
    for row in rows {
        let raw = command_field("where", row, "depotFile")?;
        let path = slash(command_field("where", row, "path")?);
        if raw.starts_with('&') || row.get("andmap").is_some() || wildcard(raw) {
            return Err(unsupported(&path, "unsupported file mapping"));
        }
        let depot = raw.trim_start_matches(['-', '+']);
        let key = local_key(&path);
        seen.insert(key.clone());
        seen.insert(depot.to_owned());
        if let Some(client) = row["clientFile"].as_str() {
            seen.insert(client.to_owned());
        }
        if raw.starts_with('-') || row.get("unmap").is_some() {
            mapped.remove(&key);
            continue;
        }
        if (raw.starts_with('+') || row.get("overlay").is_some())
            && mapped.get(&key).is_some_and(|(_, old)| old != depot)
        {
            return Err(unsupported(&path, "ambiguous P4 overlay"));
        }
        mapped.insert(key, (path, depot.to_owned()));
    }
    Ok((mapped, seen))
}

fn resolve_where_entries(requested: &[String], rows: &[Value]) -> Result<WhereEntries> {
    let (mapped, seen) = apply_where_rows(rows)?;
    for req in requested {
        if !seen.contains(req) && !seen.contains(&local_key(&unescape_p4_depot(req))) {
            return Err(P4Error {
                path: Some(req.clone()),
                ..P4Error::new(P4ErrorKind::Unmapped, "where", "missing p4 where mapping")
            }
            .into());
        }
    }
    Ok(mapped)
}

pub fn resolve_where(paths: &[String], rows: &[Value]) -> Result<BTreeMap<String, String>> {
    Ok(resolve_where_entries(paths, rows)?
        .into_iter()
        .map(|(key, (_, depot))| (key, depot))
        .collect())
}

pub fn resolve_where_by_depot(
    requested: &[String],
    rows: &[Value],
) -> Result<BTreeMap<String, Vec<String>>> {
    let mut by_depot = BTreeMap::<String, Vec<String>>::new();
    for (path, depot) in resolve_where_entries(requested, rows)?.into_values() {
        by_depot.entry(depot).or_default().push(path);
    }
    Ok(by_depot)
}

// P4 -G emits a stream of marshal dictionaries. Only metadata is UTF-8.
fn take<'a>(input: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
    let (part, rest) = input
        .split_at_checked(n)
        .context("truncated P4 marshal record")?;
    *input = rest;
    Ok(part)
}
fn int(input: &mut &[u8]) -> Result<i32> {
    Ok(i32::from_le_bytes(take(input, 4)?.try_into()?))
}
fn scalar(input: &mut &[u8]) -> Result<Vec<u8>> {
    let tag = take(input, 1)?[0];
    let n = match tag {
        b's' | b't' | b'u' => usize::try_from(int(input)?)?,
        b'z' => usize::from(take(input, 1)?[0]),
        b'i' => return Ok(int(input)?.to_string().into_bytes()),
        b'l' => {
            let n = int(input)?;
            let mut value = 0i128;
            for d in take(input, n.unsigned_abs() as usize * 2)?.rchunks_exact(2) {
                let digit = u16::from_le_bytes(d.try_into()?);
                ensure!(digit < 32768, "invalid marshal digit");
                value =
                    value.checked_mul(32768).context("marshal long overflow")? + i128::from(digit);
            }
            return Ok((value * i128::from(n.signum())).to_string().into_bytes());
        }
        b'N' => return Ok(Vec::new()),
        b'T' | b'F' => return Ok(vec![if tag == b'T' { b'1' } else { b'0' }]),
        _ => bail!("unsupported P4 marshal tag {tag}"),
    };
    Ok(take(input, n)?.to_vec())
}

fn parse_print(mut input: &[u8], paths: &[String], line_end: &str) -> Result<Vec<PrintedFile>> {
    let mut pending: BTreeSet<_> = paths.iter().collect();
    ensure!(pending.len() == paths.len(), "duplicate print request");
    let mut files: Vec<PrintedFile> = vec![];
    while !input.is_empty() {
        ensure!(
            take(&mut input, 1)? == b"{",
            "expected P4 marshal dictionary"
        );
        let mut record = BTreeMap::new();
        while input.first() != Some(&b'0') {
            record.insert(String::from_utf8(scalar(&mut input)?)?, scalar(&mut input)?);
        }
        take(&mut input, 1)?;
        let get = |key: &str| -> Result<&str> {
            Ok(std::str::from_utf8(
                record
                    .get(key)
                    .with_context(|| format!("missing print {key}"))?,
            )?)
        };
        match get("code")? {
            "stat" => {
                let depot_file = get("depotFile")?.to_owned();
                let rev = get("rev")?.parse()?;
                ensure!(
                    pending.remove(&format!("{depot_file}#{rev}")),
                    "unexpected print {depot_file}#{rev}"
                );
                files.push(PrintedFile {
                    depot_file,
                    rev,
                    file_type: get("type")?.to_owned(),
                    data: vec![],
                });
            }
            "text" | "binary" => files
                .last_mut()
                .context("print data before stat")?
                .data
                .extend(record.remove("data").context("missing print data")?),
            "error" => bail!("P4 print error"),
            _ => bail!("unexpected P4 print record"),
        }
    }
    if let Some(path) = pending.first() {
        bail!("missing print {path}");
    }
    for f in &mut files {
        if matches!(
            f.file_type.split('+').next(),
            Some("text" | "unicode" | "utf8")
        ) {
            match line_end {
                "win" | "local" if line_end == "win" || cfg!(windows) => {
                    let mut bytes = Vec::with_capacity(f.data.len());
                    for b in &f.data {
                        if *b == b'\n' {
                            bytes.push(b'\r');
                        }
                        bytes.push(*b);
                    }
                    f.data = bytes;
                }
                "mac" => f
                    .data
                    .iter_mut()
                    .filter(|b| **b == b'\n')
                    .for_each(|b| *b = b'\r'),
                "local" | "unix" | "share" => {}
                _ => bail!("unsupported P4 LineEnd {line_end}"),
            }
        }
    }
    Ok(files)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    pub(crate) fn record(fields: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = vec![b'{'];
        for (key, data) in fields {
            for bytes in [key.as_bytes(), *data] {
                out.push(b's');
                out.extend((bytes.len() as u32).to_le_bytes());
                out.extend(bytes);
            }
        }
        out.push(b'0');
        out
    }

    pub(crate) fn printed(depot: &str, rev: &str, ty: &str, data: &[u8]) -> Vec<u8> {
        [
            record(&[
                ("code", b"stat"),
                ("depotFile", depot.as_bytes()),
                ("rev", rev.as_bytes()),
                ("type", ty.as_bytes()),
            ]),
            record(&[
                ("code", if ty == "binary" { b"binary" } else { b"text" }),
                ("data", data),
            ]),
        ]
        .concat()
    }

    #[test]
    fn marshal_batches_are_lossless_and_complete() {
        let bytes: Vec<u8> = (0..=255).collect();
        let first = printed("//d/a", "2", "binary", &bytes);
        let second = printed("//d/b", "1", "text+x", b"a\n\xff");
        let stream = [
            first.clone(),
            second.clone(),
            record(&[("code", b"text"), ("data", b"end\n")]),
        ]
        .concat();
        let paths = ["//d/b#1".into(), "//d/a#2".into()];
        let files = parse_print(&stream, &paths, "win").unwrap();
        assert_eq!(files[0].data, bytes);
        assert_eq!(files[1].data, b"a\r\n\xffend\r\n");
        for (mode, newline) in [
            ("mac", "\r"),
            ("unix", "\n"),
            ("share", "\n"),
            ("local", if cfg!(windows) { "\r\n" } else { "\n" }),
        ] {
            assert!(
                parse_print(&stream, &paths, mode).unwrap()[1]
                    .data
                    .ends_with(newline.as_bytes())
            );
        }
        for bad in [
            first.clone(),
            [first.clone(), first].concat(),
            [stream.clone(), record(&[("code", b"error")])].concat(),
            stream[..stream.len() - 1].to_vec(),
        ] {
            assert!(parse_print(&bad, &paths, "unix").is_err());
        }
        let mut input = &b"i\x09\0\0\0l\x01\0\0\0\x02\0t\x01\0\0\0xu\x01\0\0\0yz\x01zNTF"[..];
        for expected in ["9", "2", "x", "y", "z", "", "1", "0"] {
            assert_eq!(scalar(&mut input).unwrap(), expected.as_bytes());
        }
    }

    fn classify(cmd: P4ReadCmd, r: Value) -> Result<WhereScopeOutput> {
        classify_mj_records(&cmd, r.to_string().as_bytes(), |k, d| {
            P4Error::new(k, "test", d)
        })
    }

    #[test]
    fn output_info_keeps_only_file_and_unclassified_rows() -> Result<()> {
        let rows = br#"{"level":1,"data":"//d/a - must sync/resolve #2 before submitting"}
            {"severity":1,"clientFile":"/ws/a","action":"edit"}
            {"level":1,"data":"//d/a - also opened by other@ws"}
            {"level":34,"data":"/ws/no permission.txt - empty, assuming text.\r\n"}
            {"level":34,"data":"/ws/a - unreadable, assuming text."}
            {"level":"1","data":"server message"}
            {"code":"info","data":"welcome"}
            {"code":"info","path":"/ws/b"}
            {"level":1,"data":"file","workRev":1}
            {"data":"unexpected"}"#;
        let out = classify_mj_records(&P4ReadCmd::ReconcilePreview(vec![]), rows, |k, d| {
            P4Error::new(k, "reconcile", d)
        })?;
        assert_eq!(
            out.rows,
            [
                json!({"action":"edit","clientFile":"/ws/a","severity":1}),
                json!({"code":"info","path":"/ws/b"}),
                json!({"level":1,"data":"file","workRev":1}),
                json!({"data":"unexpected"}),
            ]
        );
        Ok(())
    }

    #[test]
    fn output_info_and_diagnostics_preserve_real_errors() {
        use P4ErrorKind::*;
        use P4ReadCmd::*;
        let empty = "no file(s) to reconcile";
        for (r, expected) in [
            (
                json!({"level":1,"data":"Client 'ws' unknown - use 'client'..."}),
                ConnectionOrAuth,
            ),
            (
                json!({"code":"info","data":"//d/a - permission denied - contact administrator"}),
                Permission,
            ),
            (json!({"level":1,"generic":6,"data":"welcome"}), Permission),
            (json!({"code":"text","generic":6}), Indeterminate),
            (json!({"code":null}), Indeterminate),
            (json!({"code":"info","data":42}), Indeterminate),
            (json!({"code":"stat","severity":1}), Indeterminate),
            (
                json!({"code":"info","severity":2,"data":empty}),
                Indeterminate,
            ),
            (
                json!({"severity":2,"generic":4,"data":empty}),
                Indeterminate,
            ),
            (
                json!({"severity":2,"generic":0,"data":"exclusive lock"}),
                Indeterminate,
            ),
            (
                json!({"severity":2,"generic":17,"action":"edit","data":empty}),
                Indeterminate,
            ),
        ] {
            let e = classify(ReconcilePreview(vec![]), r).unwrap_err();
            assert_eq!(e.downcast_ref::<P4Error>().unwrap().kind, expected);
        }
        for r in [
            json!({"level":1,"data":"not in client view"}),
            json!({"code":"info","severity":1,"data":"not in client view"}),
            json!({"severity":0,"data":"not in client view"}),
        ] {
            for cmd in [Have(vec![]), Opened(vec![]), ReconcilePreview(vec![])] {
                let e = classify(cmd, r.clone()).unwrap_err();
                assert_eq!(e.downcast_ref::<P4Error>().unwrap().kind, Indeterminate);
            }
            assert!(classify(WhereScope(vec![]), r).unwrap().had_not_in_view);
        }
    }

    #[test]
    fn warnings_are_command_specific_and_diagnostics_do_not_echo_data() {
        use P4ErrorKind::*;
        use P4ReadCmd::*;
        for (generic, text, kind) in [
            (17, "no permission", Permission),
            (6, "", Permission),
            (36, "", ConnectionOrAuth),
            (38, "", ConnectionOrAuth),
            (17, "unknown", Indeterminate),
        ] {
            let row = json!({"severity":"2","generic":generic,"data":format!("private {text}")});
            let err = classify(Have(vec![]), row)
                .unwrap_err()
                .downcast::<P4Error>()
                .unwrap();
            assert_eq!(err.kind, kind);
            assert!(!err.to_string().contains("private"));
        }
        for (cmd, text) in [
            (Have(vec![]), "file(s) not on client"),
            (Opened(vec![]), "file(s) not opened on this client"),
            (ReconcilePreview(vec![]), "no file(s) to reconcile"),
            (ShelvedChanges("ws".into()), "no such file(s)"),
        ] {
            let r = json!({"code":"error","severity":2,"generic":17,"data":text});
            assert!(classify(cmd, r.clone()).unwrap().rows.is_empty());
            assert!(classify(Info, r).is_err());
        }
    }
    fn mapping(rows: Vec<Value>) -> Result<ScopeMapping> {
        ScopeMapping::build(
            Path::new("/w"),
            "//ws",
            WhereScopeOutput {
                rows,
                ..Default::default()
            },
            &[],
        )
    }
    fn row(d: &str, p: &str) -> Value {
        json!({"depotFile":d,"path":format!("/w/{p}")})
    }

    #[test]
    fn where_batch_attributes_only_inactive_requests_after_validation() {
        use P4ErrorKind::*;
        let cmd = P4ReadCmd::WhereFiles(vec!["//d/A".into(), "//d/B".into(), "//d/C".into()]);
        let fail = |rows: &[Value]| {
            let data = rows
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n");
            classify_mj_records(&cmd, data.as_bytes(), |k, d| P4Error::new(k, "where", d))
                .unwrap_err()
                .downcast::<P4Error>()
                .unwrap()
        };
        let mut rows = vec![
            row("//d/A", "A"),
            row("//d/B", "B"),
            row("-//d/B", "B"),
            json!({"severity":3,"data":"not in client view"}),
        ];
        let e = fail(&rows);
        assert_eq!(e.kind, Unmapped);
        assert_eq!(e.path.as_deref(), Some("//d/B"));
        assert_eq!(e.detail, "not in client view");
        rows.extend([row("//d/C", "C"), row("+//other/C", "C")]);
        assert_eq!(fail(&rows).kind, UnsupportedView);
        rows.push(json!({"level":1,"data":"not logged in"}));
        assert_eq!(fail(&rows).kind, ConnectionOrAuth);
        rows.push(json!({"generic":6}));
        assert_eq!(fail(&rows).kind, Permission);
    }

    #[test]
    fn where_by_depot_preserves_active_paths_and_reports_missing_requests() -> Result<()> {
        let requested = ["//d/A".into(), "//d/B".into(), "//d/C".into()];
        let rows = [
            row("//d/A", "A"),
            row("-//d/A", "A"),
            json!({"depotFile":"//d/B","path":r"C:\Ws\Sub Dir\File.CC"}),
            row("//d/C", "One"),
            row("//d/C", "Two"),
        ];
        let paths = resolve_where_by_depot(&requested, &rows)?;
        assert!(!paths.contains_key("//d/A"));
        assert_eq!(paths["//d/B"], ["C:/Ws/Sub Dir/File.CC"]);
        assert_eq!(paths["//d/C"], ["/w/One", "/w/Two"]);
        let e = resolve_where_by_depot(&requested, &rows[..2])
            .unwrap_err()
            .downcast::<P4Error>()
            .unwrap();
        assert_eq!(e.kind, P4ErrorKind::Unmapped);
        assert_eq!(e.command, "where");
        assert_eq!(e.path.as_deref(), Some("//d/B"));
        assert_eq!(e.detail, "missing p4 where mapping");
        Ok(())
    }

    #[test]
    fn where_info_matches_escaped_local_requests() {
        let cmd = P4ReadCmd::WhereFiles(vec!["c:/ws/dir A/%2540".into(), "//d/B".into()]);
        let rows = br#"{"level":1,"data":"not in client view"}
            {"path":"C:/Ws/Dir A/%40","depotFile":"//d/A"}"#;
        let e = classify_mj_records(&cmd, rows, |k, d| P4Error::new(k, "where", d))
            .unwrap_err()
            .downcast::<P4Error>()
            .unwrap();
        assert_eq!(e.kind, P4ErrorKind::Unmapped);
        assert_eq!(e.path.as_deref(), Some("//d/B"));
    }

    #[test]
    fn scope_status_and_strict_coverage() -> Result<()> {
        use MappingStatus::*;
        let r = json!({"severity":3,"data":"not in client view"});
        assert!(classify(P4ReadCmd::WhereFiles(vec![]), r.clone()).is_err());
        let out = classify(P4ReadCmd::WhereScope(vec![]), r)?;
        assert_eq!(
            ScopeMapping::build(Path::new("/w"), "//ws", out, &[])?.status(),
            Unmapped
        );
        assert_eq!(mapping(vec![])?.status(), Indeterminate);
        let a = row("//d/a", "a");
        assert_eq!(
            mapping(vec![a.clone(), row("-//d/a", "a")])?.status(),
            Unmapped
        );
        let m = mapping(vec![a, row("-//d/a/...", "a/...")])?;
        assert_eq!(m.status(), Mapped);
        assert_eq!(m.eval_file("a")?.as_deref(), Some("//d/a"));
        assert_eq!(m.eval_file("a/b")?, None);
        assert_eq!(
            filespec(Path::new("/w@#"), "a%*", true),
            "/w%40%23/a%25%2A/..."
        );
        Ok(())
    }

    #[test]
    fn exclusions_and_overlay_intersections() -> Result<()> {
        let a = row("//d/a/...", "a/...");
        let probe = row("-//d/a/__probe__", "a/__probe__");
        let m = mapping(vec![
            a.clone(),
            probe.clone(),
            row("-//d/a/gen/...", "a/gen/..."),
            row("+//x/keep.h", "a/gen/keep.h"),
        ])?;
        assert_eq!(m.dir_traversal("a")?, DirTraversal::DirectScan);
        assert_eq!(
            m.dir_traversal("a/gen")?,
            DirTraversal::JumpTargets(vec!["a/gen/keep.h".into()])
        );
        assert_eq!(m.dir_traversal("a2")?, DirTraversal::Skip);
        assert_eq!(m.0.query_scopes, ["/w/a/..."]);
        assert_eq!(
            m.eval_file("a/@#%*")?.as_deref(),
            Some("//d/a/%40%23%25%2A")
        );
        assert!(mapping(vec![a.clone(), probe, row("+//other/a/...", "a/...")]).is_err());
        assert!(mapping(vec![a, row("+//other/...", "...")]).is_err());
        assert!(mapping(vec![row("//x/a", "a"), row("+//d/...", "...")]).is_err());
        Ok(())
    }
    #[test]
    fn unsupported_views_are_rejected_before_where() {
        for line in [
            "&//d/... //ws/sub/...",
            "//d/*.c //ws/sub/*.c",
            "//d/.../x //ws/.../x",
            "//d/%%1 //ws/sub/%%1",
        ] {
            let c = P4Client {
                client_name: "ws".into(),
                view: vec![line.into()],
                ..Default::default()
            };
            let e = ScopeMapping::discover(&c, Path::new("/w"), "sub").unwrap_err();
            assert_eq!(
                e.downcast_ref::<P4Error>().unwrap().kind,
                P4ErrorKind::UnsupportedView
            );
        }
    }

    #[test]
    fn quoted_view_and_clipped_overlay() -> Result<()> {
        assert_eq!(
            split_view_line(r#""//depot/a b/..." "//ws/a b/...""#),
            Some(("//depot/a b/...".into(), "//ws/a b/...".into()))
        );
        assert!(split_view_line("a b c").is_none());
        assert!(split_view_line("a \"b").is_none());
        let build = |client: &str| {
            let rows = vec![json!({"depotFile":"//d/sub/...","clientFile":client,"path":"/w/..."})];
            ScopeMapping::build(
                Path::new("/w"),
                "//ws/sub",
                WhereScopeOutput {
                    rows,
                    ..Default::default()
                },
                &[("//d/...".into(), "//ws/...".into())],
            )
        };
        assert_eq!(build("//ws/sub/...")?.0.rules[0].kind, RuleKind::Overlay);
        assert_eq!(build("//ws/other/...")?.0.rules[0].kind, RuleKind::Include);
        Ok(())
    }
    #[test]
    fn tagged_errors_and_paths() {
        for data in [
            r#"{"severity":3}"#,
            r#"{"severity":"4"}"#,
            r#"{"code":"error"}"#,
        ] {
            assert!(parse_json(data.as_bytes()).is_err());
        }
        assert!(parse_json(br#"{"severity":2}"#).unwrap().is_empty());
        let raw = "//d/@#%*%40";
        assert_eq!(escape_p4_wildcards(raw), "//d/%40%23%25%2A%2540");
        assert_eq!(unescape_p4_depot(&escape_p4_wildcards(raw)), raw);
        assert_eq!(unescape_p4_depot("some dir/%2540"), "some dir/%40");
        let spec = json!({"Root":"/Src","AltRoots0":"D:/Alt","AltRoots1":"//Host/share"});
        assert!(active_root(&spec, Path::new("/src")).is_err());
        let e = active_root(&spec, Path::new("/Src2"))
            .unwrap_err()
            .downcast::<P4Error>()
            .unwrap();
        assert_eq!(e.kind, P4ErrorKind::Unmapped);
        assert_eq!(e.command, "client");
        assert_eq!(e.detail, "analysis root outside P4 Root and AltRoots");
        assert_eq!(
            active_root(&spec, Path::new(r"d:\ALT\product")).unwrap(),
            Path::new("D:/Alt")
        );
        assert!(active_root(&spec, Path::new(r"\\host\Share\p")).is_ok());
    }
    #[test]
    fn missing_connection_fields_name_the_command() {
        for (command, key) in [("info", "serverAddress"), ("client", "Root")] {
            let e = command_field(command, &json!({}), key)
                .unwrap_err()
                .downcast::<P4Error>()
                .unwrap();
            assert_eq!(e.kind, P4ErrorKind::Indeterminate);
            assert_eq!(e.command, command);
            assert_eq!(e.detail, format!("missing P4 {key}"));
        }
    }
    #[test]
    fn exclusion_and_overlay_are_ordered() {
        let paths = ["/w/a".into()];
        let row = |d: &str| json!({"depotFile":d,"path":"/w/a"});
        let mut rows = vec![row("//d/a"), row("-//d/a")];
        assert!(resolve_where(&paths, &rows).unwrap().is_empty());
        rows.push(row("+//d/b"));
        assert_eq!(resolve_where(&paths, &rows).unwrap()["/w/a"], "//d/b");
        rows.push(row("+//d/c"));
        assert!(resolve_where(&paths, &rows).is_err());
        assert!(resolve_where(&paths, &[]).is_err());
    }
}
