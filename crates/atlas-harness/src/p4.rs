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
    Where(Vec<String>),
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
    Records(Vec<serde_json::Value>),
    Raw(Vec<PrintedFile>),
}

impl P4Client {
    pub fn connect(orig_analysis_root: &Path) -> Result<Self> {
        let mut c = Self {
            orig_analysis_root: std::path::absolute(orig_analysis_root)?,
            ..Self::default()
        };
        let info = c.one(P4ReadCmd::Info)?;
        c.server_address = field(&info, "serverAddress")?.into();
        c.user_name = field(&info, "userName")?.into();
        c.client_name = field(&info, "clientName")?.into();
        let spec = c.one(P4ReadCmd::ClientOut)?;
        c.active_root = active_root(&spec, &c.orig_analysis_root)?;
        c.view = indexed(&spec, "View");
        c.line_end = field(&spec, "LineEnd")?.into();
        c.options = field(&spec, "Options")?.into();
        Ok(c)
    }

    pub(crate) fn one(&self, cmd: P4ReadCmd) -> Result<Value> {
        let mut rows = self.records(cmd)?;
        ensure!(rows.len() == 1, "expected one P4 record");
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
            Where(p) => (&["where"], Some(p)),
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
        let mut child = p
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("start p4 {}", args[0]))?;
        let stdin = child.stdin.take();
        let output = std::thread::scope(|scope| -> Result<_> {
            let write = scope.spawn(move || -> std::io::Result<()> {
                if let (Some(mut pipe), Some(paths)) = (stdin, paths) {
                    for path in paths {
                        writeln!(pipe, "{path}")?;
                    }
                }
                Ok(())
            });
            let output = child.wait_with_output()?;
            write.join().unwrap()?;
            Ok(output)
        })?;
        // Server diagnostics can contain credentials. Keep only command and status.
        ensure!(
            output.status.success() && output.stderr.is_empty(),
            "p4 {} failed or wrote stderr ({})",
            args[0],
            output.status
        );
        if let PrintBatchRaw(paths) = &cmd {
            return Ok(P4Response::Raw(parse_print(
                &output.stdout,
                paths,
                &self.line_end,
            )?));
        }
        let rows = parse_json(&output.stdout).with_context(|| match paths {
            Some(batch) => format!(
                "p4 {} ({} paths, starting at {})",
                args[0],
                batch.len(),
                batch[0]
            ),
            None => format!("p4 {} in {}", args[0], self.orig_analysis_root.display()),
        })?;
        match &cmd {
            Where(paths) => {
                resolve_where(paths, &rows)?;
            }
            FilesAtRevs(paths) | FstatAtRevs(paths) => {
                let mut pending: BTreeSet<_> = paths.iter().collect();
                ensure!(pending.len() == paths.len(), "duplicate revision requests");
                for row in &rows {
                    let depot = field(row, "depotFile")?;
                    let rev = number(
                        row,
                        if matches!(cmd, FilesAtRevs(_)) {
                            "rev"
                        } else {
                            "haveRev"
                        },
                    )?;
                    ensure!(
                        pending.remove(&format!("{depot}#{rev}")),
                        "unexpected {} response for {depot}#{rev}",
                        args[0]
                    );
                }
                if let Some(path) = pending.first() {
                    bail!("missing p4 {} response for {path}", args[0]);
                }
            }
            _ => {}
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
pub(crate) fn number(r: &Value, key: &str) -> Result<u32> {
    r[key]
        .as_u64()
        .and_then(|n| n.try_into().ok())
        .or_else(|| r[key].as_str()?.parse().ok())
        .with_context(|| format!("invalid P4 {key}"))
}

fn parse_json(data: &[u8]) -> Result<Vec<Value>> {
    let mut rows = vec![];
    for row in serde_json::Deserializer::from_slice(data).into_iter::<Value>() {
        let mut r = row.map_err(|_| anyhow::anyhow!("invalid P4 JSON"))?;
        if r.get("severity").is_some() {
            let severity = number(&r, "severity")?;
            ensure!(
                severity < 3,
                "P4 error record (severity {severity}, generic {})",
                number(&r, "generic").map_or_else(|_| "unknown".into(), |n| n.to_string())
            );
        }
        ensure!(r.is_object() && r["code"] != "error", "P4 error record");
        if r.get("severity").is_none() || r.get("depotFile").is_some() {
            r.sort_all_objects();
            rows.push(r);
        }
    }
    Ok(rows)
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
    if s.as_bytes().get(1) == Some(&b':') || s.starts_with("//") {
        s.make_ascii_lowercase();
    }
    s
}

pub(crate) fn active_root(spec: &Value, path: &Path) -> Result<PathBuf> {
    let path = local_key(&path.to_string_lossy());
    std::iter::once(field(spec, "Root")?.to_owned())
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
        .context("analysis root outside P4 Root and AltRoots")
}

/// Process the view in server order, retaining the final mapping for each local path.
pub fn resolve_where(paths: &[String], rows: &[Value]) -> Result<BTreeMap<String, String>> {
    let mut mapped = BTreeMap::new();
    let mut overlays = BTreeSet::new();
    let mut seen = BTreeSet::new();
    for row in rows {
        let raw = field(row, "depotFile")?;
        let depot = raw.trim_start_matches(['-', '+']);
        let path = local_key(field(row, "path")?);
        seen.insert(path.clone());
        seen.insert(depot.to_owned());
        if let Some(client) = row["clientFile"].as_str() {
            seen.insert(client.to_owned());
        }
        if raw.starts_with('-') || row.get("unmap").is_some() {
            mapped.remove(&path);
            overlays.remove(&path);
            continue;
        }
        if raw.starts_with('+') || row.get("overlay").is_some() {
            overlays.insert(path.clone());
        }
        if overlays.contains(&path) && mapped.get(&path).is_some_and(|old| old != depot) {
            bail!("ambiguous P4 overlay at {path}");
        }
        mapped.insert(path, depot.to_owned());
    }
    for path in paths {
        ensure!(
            seen.contains(path) || seen.contains(&local_key(&unescape_p4_depot(path))),
            "missing p4 where mapping for {path}"
        );
    }
    Ok(mapped)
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
        let spec = json!({"Root":"/Src","AltRoots0":"D:/Alt","AltRoots1":"//Host/share"});
        assert!(active_root(&spec, Path::new("/src")).is_err());
        assert!(active_root(&spec, Path::new("/Src2")).is_err());
        assert_eq!(
            active_root(&spec, Path::new(r"d:\ALT\product")).unwrap(),
            Path::new("D:/Alt")
        );
        assert!(active_root(&spec, Path::new(r"\\host\Share\p")).is_ok());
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
