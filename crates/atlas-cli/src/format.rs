use super::{Format, chart, diff};
use crate::output_guard::{StagedSet, preflight};
use anyhow::Context;
use atlas_common::par;
use atlas_model::validate::validate_atlas;
use atlas_model::{Atlas, Report, validate};
use atlas_pack as pack;
use serde_json::Value;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

/// Exit codes: 0 ok, 1 the data has errors, 2 usage or I/O problem.
pub(crate) enum Failure {
    Data,
    Other(anyhow::Error),
}

impl From<anyhow::Error> for Failure {
    fn from(e: anyhow::Error) -> Self {
        Self::Other(e)
    }
}

fn read_json_text(path: &Path) -> anyhow::Result<String> {
    std::fs::read_to_string(path).with_context(|| format!("{} 읽기 실패", path.display()))
}

fn parse_json(path: &Path, text: &str) -> anyhow::Result<Value> {
    serde_json::from_str(text).with_context(|| format!("{} JSON 형식 오류", path.display()))
}

pub(crate) fn read_json(path: &Path) -> anyhow::Result<Value> {
    parse_json(path, &read_json_text(path)?)
}

/// Diff needs only the records. Fall back to the value reader for duplicate fields (last
/// value wins) and to keep syntax errors distinct from schema errors.
pub(crate) fn read_atlas(path: &Path) -> anyhow::Result<Atlas> {
    parse_atlas(path, &read_json_text(path)?)
}

fn parse_atlas(path: &Path, text: &str) -> anyhow::Result<Atlas> {
    if let Ok(atlas) = Atlas::from_json(text) {
        return Ok(atlas);
    }
    Atlas::from_value(parse_json(path, text)?)
        .with_context(|| format!("{} 데이터 읽기 실패", path.display()))
}

/// A file-to-file graph diff compares hashes and never consults the test index, so the bodies
/// and the tests are only checked. What this reader refuses goes through [`parse_atlas`], which
/// takes duplicate fields and says what is wrong with the rest.
fn parse_graph(path: &Path, text: &str) -> anyhow::Result<Atlas> {
    Atlas::graph_from_json(text).or_else(|_| parse_atlas(path, text))
}

/// Overlap decoding the base with reading and decoding the head. Keep small inputs
/// and streams sequential, and report base errors first even if the head fails.
pub(super) fn read_graph_pair(base: &Path, head: &Path) -> anyhow::Result<(Atlas, Atlas)> {
    let text = read_json_text(base)?;
    let small = text.len() < 256 * 1024;
    let decode = move || parse_graph(base, &text);
    let read_head = || parse_graph(head, &read_json_text(head)?);
    if small || !head.is_file() {
        return Ok((decode()?, read_head()?));
    }
    let (first, second) = par::both(decode, read_head);
    Ok((first?, second?))
}

/// Packs `file` with the embedded viewer into the temporary folder, once per run of `tui`.
fn pack_for_browser(file: &Path) -> anyhow::Result<PathBuf> {
    let data = read_json(file)?;
    let built = pack::pack(&pack::Viewer::embedded(), &data, pack::Encoding::Packed)?;
    let stem = file.file_stem().and_then(|s| s.to_str()).unwrap_or("atlas");
    let out = std::env::temp_dir().join(format!("repo-atlas-{stem}-{}.html", std::process::id()));
    std::fs::write(&out, &built.html).with_context(|| format!("{} 쓰기 실패", out.display()))?;
    Ok(out)
}

/// Opens `page` at `#hash` in the browser. Some systems drop the part after `#` of a file
/// address they hand to the browser, so the browser gets a small page beside it that moves on to
/// the address with the hash; each open gets its own (`n`), so a browser slow to read one still
/// finds the state it was sent. `BROWSER` picks the browser; otherwise the system's opener.
fn open_page(page: &Path, hash: &str, n: u32) -> anyhow::Result<PathBuf> {
    let name = page
        .file_name()
        .and_then(|s| s.to_str())
        .context("파일 이름")?;
    let link = page.with_extension(format!("open{n}.html"));
    let target = serde_json::to_string(&format!("{name}#{hash}")).context("주소")?;
    let html = format!(
        "<!doctype html><meta charset=\"utf-8\"><title>Repo Atlas</title><script>location.replace({target})</script>\n"
    );
    std::fs::write(&link, html).with_context(|| format!("{} 쓰기 실패", link.display()))?;
    let browser = std::env::var("BROWSER").ok().and_then(|b| {
        b.split(':')
            .next()
            .map(|s| s.split_whitespace().map(String::from).collect::<Vec<_>>())
    });
    let mut cmd = match browser.as_deref() {
        Some([prog, args @ ..]) => {
            let mut c = std::process::Command::new(prog);
            c.args(args);
            c
        }
        _ if cfg!(target_os = "macos") => std::process::Command::new("open"),
        _ if cfg!(windows) => {
            let mut c = std::process::Command::new("cmd");
            c.args(["/C", "start", ""]);
            c
        }
        _ => std::process::Command::new("xdg-open"),
    };
    cmd.arg(&link)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .context("브라우저 실행")?;
    Ok(link)
}

/// The data in `path` when it passes validation; errors go to stderr.
pub(super) fn read_checked(path: &Path) -> Result<atlas_model::Atlas, Failure> {
    let data = read_json(path)?;
    let report = validate(&data);
    if !report.ok() {
        for e in &report.errors {
            eprintln!("ERROR {}  {}", e.code, e.message);
        }
        eprintln!(
            "데이터 오류 {}건. repo-atlas validate로 확인하세요.",
            report.errors.len()
        );
        return Err(Failure::Data);
    }
    Ok(atlas_model::Atlas::from_value(data).context("데이터 읽기")?)
}

/// The text report, line for line what the Node validator printed before it was retired.
pub(super) fn text_report(r: &Report) -> String {
    let mut s = r
        .stats
        .iter()
        .map(|(k, v)| format!("{k} {v}"))
        .collect::<Vec<_>>()
        .join(", ");
    s.push('\n');
    for w in &r.warnings {
        s.push_str(&format!("WARN  {}  {}\n", w.code, w.message));
    }
    for i in &r.infos {
        s.push_str(&format!("INFO  {}  {}\n", i.code, i.message));
    }
    for e in &r.errors {
        s.push_str(&format!("ERROR {}  {}\n", e.code, e.message));
    }
    if r.errors.is_empty() {
        s.push_str(&format!("PASS (경고 {})\n", r.warnings.len()));
    } else {
        s.push_str(&format!(
            "FAIL (오류 {}, 경고 {})\n",
            r.errors.len(),
            r.warnings.len()
        ));
    }
    s
}

/// JSON with one-space indentation, like `JSON.stringify(v, null, 1)`.
fn pretty_bytes<T: serde::Serialize + ?Sized>(v: &T) -> serde_json::Result<Vec<u8>> {
    let mut buf = Vec::new();
    write_pretty(&mut buf, v)?;
    Ok(buf)
}

fn write_pretty(
    writer: impl Write,
    value: &(impl serde::Serialize + ?Sized),
) -> serde_json::Result<()> {
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b" ");
    value.serialize(&mut serde_json::Serializer::with_formatter(
        writer, formatter,
    ))
}

/// A graph diff can be as large as the input. Keep only a buffer of its formatted bytes.
pub(super) fn write_pretty_line(
    writer: impl Write,
    value: &impl serde::Serialize,
) -> std::io::Result<()> {
    let mut out = BufWriter::with_capacity(128 * 1024, writer);
    write_pretty(&mut out, value)?;
    out.write_all(b"\n")?;
    out.flush()
}

pub(super) fn json_pretty(r: &Report) -> String {
    let buf = pretty_bytes(r).expect("serializing to memory");
    String::from_utf8(buf).expect("serde_json writes UTF-8")
}

pub(super) fn json_value_pretty(v: &Value) -> String {
    let mut text = atlas_engine::golden::to_text(v);
    text.truncate(text.trim_end().len());
    text
}

/// Pretty JSON with one-space indentation up to depth 4 (root -> base -> functions/edges ->
/// record fields), keeping deeper nested structures (`sites`, `meta`, `ctx`) compact on one line
/// so large C++ atlases do not bloat with per-site whitespace.
struct DepthFormatter<'a> {
    whitespace: &'a mut usize,
    depth: usize,
    has_value: bool,
}

impl<'a> DepthFormatter<'a> {
    const MAX_PRETTY_DEPTH: usize = 4;
    fn new(whitespace: &'a mut usize) -> Self {
        Self {
            whitespace,
            depth: 0,
            has_value: false,
        }
    }
    fn indent<W: Write + ?Sized>(&mut self, w: &mut W) -> std::io::Result<()> {
        let indent = &b"\n    "[..=self.depth];
        *self.whitespace += indent.len();
        w.write_all(indent)
    }
}

impl serde_json::ser::Formatter for DepthFormatter<'_> {
    fn begin_array<W: Write + ?Sized>(&mut self, w: &mut W) -> std::io::Result<()> {
        self.depth += 1;
        self.has_value = false;
        w.write_all(b"[")
    }
    fn end_array<W: Write + ?Sized>(&mut self, w: &mut W) -> std::io::Result<()> {
        let was_pretty = self.depth <= Self::MAX_PRETTY_DEPTH;
        self.depth -= 1;
        if was_pretty && self.has_value {
            self.indent(w)?;
        }
        w.write_all(b"]")
    }
    fn begin_array_value<W: Write + ?Sized>(
        &mut self,
        w: &mut W,
        first: bool,
    ) -> std::io::Result<()> {
        if !first {
            w.write_all(b",")?;
        }
        if self.depth <= Self::MAX_PRETTY_DEPTH {
            self.indent(w)?;
        }
        Ok(())
    }
    fn end_array_value<W: Write + ?Sized>(&mut self, _w: &mut W) -> std::io::Result<()> {
        self.has_value = true;
        Ok(())
    }
    fn begin_object<W: Write + ?Sized>(&mut self, w: &mut W) -> std::io::Result<()> {
        self.depth += 1;
        self.has_value = false;
        w.write_all(b"{")
    }
    fn end_object<W: Write + ?Sized>(&mut self, w: &mut W) -> std::io::Result<()> {
        let was_pretty = self.depth <= Self::MAX_PRETTY_DEPTH;
        self.depth -= 1;
        if was_pretty && self.has_value {
            self.indent(w)?;
        }
        w.write_all(b"}")
    }
    fn begin_object_key<W: Write + ?Sized>(
        &mut self,
        w: &mut W,
        first: bool,
    ) -> std::io::Result<()> {
        if !first {
            w.write_all(b",")?;
        }
        if self.depth <= Self::MAX_PRETTY_DEPTH {
            self.indent(w)?;
        }
        Ok(())
    }
    fn begin_object_value<W: Write + ?Sized>(&mut self, w: &mut W) -> std::io::Result<()> {
        w.write_all(if self.depth <= Self::MAX_PRETTY_DEPTH {
            *self.whitespace += 1;
            b": "
        } else {
            b":"
        })
    }
    fn end_object_value<W: Write + ?Sized>(&mut self, _w: &mut W) -> std::io::Result<()> {
        self.has_value = true;
        Ok(())
    }
}

/// Returns the number of formatting bytes, including the trailing newline.
/// Whitespace within strings is part of the data and never counted here.
pub(super) fn write_json_value<T: serde::Serialize + ?Sized>(
    mut writer: impl Write,
    value: &T,
) -> std::io::Result<usize> {
    let mut whitespace = 1;
    serde::Serialize::serialize(
        value,
        &mut serde_json::Serializer::with_formatter(
            &mut writer,
            DepthFormatter::new(&mut whitespace),
        ),
    )?;
    writer.write_all(b"\n")?;
    writer.flush()?;
    Ok(whitespace)
}

impl StagedSet {
    pub(super) fn atlas(&mut self, out: &Path, atlas: &Atlas) -> anyhow::Result<()> {
        self.write(out, |w| write_json_value(w, atlas).map(|_| ()))
    }

    pub(super) fn finish(
        self,
        checked: &Report,
        mut summary: String,
        stdout: &mut impl Write,
    ) -> Result<(), Failure> {
        summary.push_str(&text_report(checked));
        if checked.ok() {
            self.commit()?;
        }
        stdout.write_all(summary.as_bytes()).context("출력 실패")?;
        if checked.ok() {
            Ok(())
        } else {
            Err(Failure::Data)
        }
    }
}

/// `build --data <파일> --statechart <폴더>`: the chart put into data made before, without indexing.
/// The data must pass validation first; the result is checked again and written to `out` (the
/// same file by default).
pub(super) fn chart_onto(
    data: &Path,
    dir: &Path,
    out: Option<&Path>,
    report: Option<&Path>,
    stdout: &mut impl Write,
) -> Result<(), Failure> {
    let mut atlas = read_checked(data)?;
    chart::attach(&mut atlas, dir)?;
    let chart_report = chart::report(&atlas)?.context("상태 차트")?;
    let mut text = pretty_bytes(&atlas).context("데이터 직렬화")?;
    text.push(b'\n');
    let checked = validate_atlas(&atlas);
    let out = out.unwrap_or(data);
    let mut staged = StagedSet::default();
    staged.bytes(out, &text)?;
    if let Some(path) = report {
        let r = serde_json::to_string_pretty(&serde_json::json!({ "statechart": chart_report }))
            .context("보고서 직렬화")?;
        staged.bytes(path, (r + "\n").as_bytes())?;
    }
    let shown = std::path::absolute(out).unwrap_or_else(|_| out.to_path_buf());
    let s = format!("{}\n{}", shown.display(), chart::text(&chart_report));
    staged.finish(&checked, s, stdout)
}

/// Writes the summary JSON an `ingest-*` command returns.
pub(super) fn print_summary(summary: String, stdout: &mut impl Write) -> Result<(), Failure> {
    writeln!(stdout, "{summary}").context("출력 실패")?;
    Ok(())
}

/// `repo-atlas validate`: check a data file; exit 1 when it has errors.
pub(super) fn run_validate(
    file: &Path,
    format: Format,
    stdout: &mut impl Write,
) -> Result<(), Failure> {
    let data = read_json(file)?;
    let report = validate(&data);
    let text = match format {
        Format::Text => text_report(&report),
        Format::Json => json_pretty(&report) + "\n",
    };
    stdout.write_all(text.as_bytes()).context("출력 실패")?;
    if report.ok() {
        Ok(())
    } else {
        Err(Failure::Data)
    }
}

/// `repo-atlas diff`: what changed between two commits of the data.
pub(super) fn run_diff(
    file: &Path,
    base: Option<&str>,
    head: Option<&str>,
    format: Format,
    stdout: &mut impl Write,
) -> Result<(), Failure> {
    let atlas = read_checked(file)?;
    let engine = atlas_engine::Engine::new(&atlas).context("policy 정규식")?;
    let (d, b, h) = diff::run(&engine, base, head)?;
    let text = match format {
        Format::Text => diff::text(&engine, &d, &b, &h),
        Format::Json => json_value_pretty(&diff::json(&d, atlas.repo.lang())) + "\n",
    };
    stdout.write_all(text.as_bytes()).context("출력 실패")?;
    Ok(())
}

/// `repo-atlas tui`: the terminal viewer; links open the packed page in the browser.
pub(super) fn run_tui(file: &Path) -> Result<(), Failure> {
    let atlas = read_checked(file)?;
    let mut page: Option<PathBuf> = None;
    let mut opened = 0;
    let mut open = |hash: &str| -> Result<String, String> {
        let p = match &page {
            Some(p) => p.clone(),
            None => {
                let p = pack_for_browser(file).map_err(|e| format!("{e:#}"))?;
                page = Some(p.clone());
                p
            }
        };
        opened += 1;
        let link = open_page(&p, hash, opened).map_err(|e| format!("{e:#}"))?;
        Ok(format!("브라우저로 엶: {}", link.display()))
    };
    atlas_tui::run(&atlas, &mut open).context("터미널")?;
    Ok(())
}

/// Compare the build writer's output to the input without buffering another copy of the file.
/// Stop at the first difference so other JSON layouts can go straight to raw validation.
struct MatchInput<'a>(&'a [u8]);

impl Write for MatchInput<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 = self
            .0
            .strip_prefix(bytes)
            .ok_or(std::io::ErrorKind::InvalidData)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn matched_minified_len(text: &str, atlas: &Atlas) -> Option<usize> {
    let mut input = MatchInput(text.as_bytes());
    let whitespace = write_json_value(std::io::BufWriter::new(&mut input), atlas).ok()?;
    input.0.is_empty().then(|| text.len() - whitespace)
}

/// On large build outputs the comparison is itself a full serialization pass.
/// Run it beside validation, accepting the report only after every byte matches.
fn check_build_output(text: &str, atlas: &Atlas) -> Option<(usize, Report)> {
    if text.len() < 256 * 1024 {
        return Some((matched_minified_len(text, atlas)?, validate_atlas(atlas)));
    }
    let (len, report) = par::both(
        || matched_minified_len(text, atlas),
        || validate_atlas(atlas),
    );
    Some((len?, report))
}

/// The typed validator checks the JSON an atlas serializes to. Only use it when that is
/// exactly the input: deserialization can otherwise hide explicit nulls or default fields.
fn prepare_pack(
    file: &Path,
    text: String,
    encoding: pack::Encoding,
) -> anyhow::Result<(Report, anyhow::Result<pack::Prepared>)> {
    if encoding == pack::Encoding::Packed
        && text.starts_with("{\n \"schema\": ")
        && let Ok(atlas) = Atlas::from_json(&text)
        && let Some((raw_len, report)) = check_build_output(&text, &atlas)
    {
        return Ok((
            report,
            Ok(pack::Prepared::packed_from_json(atlas, raw_len, text)),
        ));
    }

    let data = parse_json(file, &text)?;
    drop(text);
    let (prepared, report) = par::both(|| pack::prepare(&data, encoding), || validate(&data));
    Ok((report, prepared))
}

fn checked_pack(
    file: &Path,
    text: String,
    encoding: pack::Encoding,
    stdout: &mut impl Write,
) -> Result<anyhow::Result<pack::Prepared>, Failure> {
    let (report, prepared) = prepare_pack(file, text, encoding)?;
    for w in &report.warnings {
        writeln!(stdout, "WARN  {}  {}", w.code, w.message).context("출력 실패")?;
    }
    if !report.ok() {
        for e in &report.errors {
            eprintln!("ERROR {}  {}", e.code, e.message);
        }
        eprintln!(
            "데이터 오류 {}건. repo-atlas validate로 확인하세요.",
            report.errors.len()
        );
        return Err(Failure::Data);
    }
    Ok(prepared)
}

/// `repo-atlas pack`: the checked data with the viewer in one HTML file.
pub(super) fn run_pack(
    file: &Path,
    out: PathBuf,
    encoding: pack::Encoding,
    template: Option<&Path>,
    overwrite: bool,
    stdout: &mut impl Write,
) -> Result<(), Failure> {
    let mut inputs = vec![file.to_owned()];
    if let Some(path) = template {
        inputs.push(path.to_owned());
        let dist = path.with_file_name("dist");
        inputs.extend(["engine.js", "app.js", "atlas.wasm"].map(|name| dist.join(name)));
    }
    preflight(Some(&out), None, None, &inputs, overwrite)?;
    let text = read_json_text(file)?;
    let built = if let Some(path) = template {
        // Preserve error precedence: validate the input before reading a custom template.
        let prepared = checked_pack(file, text, encoding, stdout)?;
        pack::pack_prepared(&pack::Viewer::from_file(path)?, prepared?)?
    } else {
        pack::pack_with(&pack::Viewer::embedded(), || {
            Ok::<_, Failure>(checked_pack(file, text, encoding, stdout)??)
        })?
    };
    let mut staged = StagedSet::default();
    staged.bytes(&out, built.html.as_bytes())?;
    staged.commit()?;
    let shown = std::path::absolute(&out).unwrap_or(out);
    writeln!(stdout, "{}  {}", shown.display(), built.summary(encoding)).context("출력 실패")?;
    Ok(())
}

#[test]
fn typed_validation_requires_the_exact_build_output() {
    let atlas = Atlas::from_json(include_str!("../../../fixtures/strata/atlas-data.json")).unwrap();
    let mut bytes = Vec::new();
    write_json_value(&mut bytes, &atlas).unwrap();
    let text = String::from_utf8(bytes).unwrap();
    assert_eq!(
        matched_minified_len(&text, &atlas),
        Some(serde_json::to_vec(&atlas).unwrap().len())
    );
    assert!(matched_minified_len(text.trim_end(), &atlas).is_none());
    assert!(matched_minified_len(&format!("{text} "), &atlas).is_none());

    // The same typed records can come from a document with an explicit null.
    let with_null = text.replacen('{', r#"{"noCode":null,"#, 1);
    assert_eq!(Atlas::from_json(&with_null).unwrap(), atlas);
    assert!(matched_minified_len(&with_null, &atlas).is_none());
}

#[test]
fn large_build_output_requires_a_full_match_before_using_typed_validation() {
    let mut atlas =
        Atlas::from_json(include_str!("../../../fixtures/strata/atlas-data.json")).unwrap();
    atlas.base.functions[0].code = "  \n".repeat(100_000);
    let mut bytes = Vec::new();
    write_json_value(&mut bytes, &atlas).unwrap();
    let text = String::from_utf8(bytes).unwrap();
    let (len, report) = check_build_output(&text, &atlas).unwrap();
    assert_eq!(len, serde_json::to_vec(&atlas).unwrap().len());
    assert_eq!(report, validate_atlas(&atlas));
    assert!(check_build_output(text.trim_end(), &atlas).is_none());
}
