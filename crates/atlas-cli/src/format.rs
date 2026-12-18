use super::{Format, chart, diff};
use anyhow::Context;
use atlas_model::validate::validate_atlas;
use atlas_model::{Report, validate};
use atlas_pack as pack;
use serde_json::Value;
use std::io::Write;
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

pub(crate) fn read_json(path: &Path) -> anyhow::Result<Value> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("{} 읽기 실패", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("{} JSON 형식 오류", path.display()))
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
    let mut ser = serde_json::Serializer::with_formatter(
        &mut buf,
        serde_json::ser::PrettyFormatter::with_indent(b" "),
    );
    v.serialize(&mut ser)?;
    Ok(buf)
}

pub(super) fn json_pretty(r: &Report) -> String {
    let buf = pretty_bytes(r).expect("serializing to memory");
    String::from_utf8(buf).expect("serde_json writes UTF-8")
}

pub(super) fn json_value_pretty(v: &Value) -> String {
    atlas_engine::golden::to_text(v).trim_end().to_string()
}

/// Pretty JSON with one-space indentation up to depth 4 (root -> base -> functions/edges ->
/// record fields), keeping deeper nested structures (`sites`, `meta`, `ctx`) compact on one line
/// so large C++ atlases do not bloat with per-site whitespace.
struct DepthFormatter {
    depth: usize,
    has_value: bool,
}

impl DepthFormatter {
    const MAX_PRETTY_DEPTH: usize = 4;
    fn new() -> Self {
        Self {
            depth: 0,
            has_value: false,
        }
    }
    fn indent<W: Write + ?Sized>(&self, w: &mut W) -> std::io::Result<()> {
        const SPACES: &[u8] = b"    ";
        w.write_all(b"\n")?;
        w.write_all(&SPACES[..self.depth.min(SPACES.len())])
    }
}

impl serde_json::ser::Formatter for DepthFormatter {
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

pub(super) fn write_json_value<T: serde::Serialize + ?Sized>(
    mut writer: impl Write,
    value: &T,
) -> std::io::Result<()> {
    serde::Serialize::serialize(
        value,
        &mut serde_json::Serializer::with_formatter(&mut writer, DepthFormatter::new()),
    )?;
    writer.write_all(b"\n")?;
    writer.flush()
}

pub(super) fn write_json_file<T: serde::Serialize + ?Sized>(
    out: &Path,
    data: &T,
) -> anyhow::Result<()> {
    std::fs::File::create(out)
        .and_then(|file| {
            write_json_value(std::io::BufWriter::with_capacity(256 * 1024, file), data)
        })
        .with_context(|| format!("{} 쓰기 실패", out.display()))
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
    std::fs::write(out, text).with_context(|| format!("{} 쓰기 실패", out.display()))?;
    if let Some(path) = report {
        let r = serde_json::to_string_pretty(&serde_json::json!({ "statechart": chart_report }))
            .context("보고서 직렬화")?;
        std::fs::write(path, r + "\n").with_context(|| format!("{} 쓰기 실패", path.display()))?;
    }
    let shown = std::path::absolute(out).unwrap_or_else(|_| out.to_path_buf());
    let mut s = format!("{}\n{}", shown.display(), chart::text(&chart_report));
    s.push_str(&text_report(&checked));
    stdout.write_all(s.as_bytes()).context("출력 실패")?;
    if checked.ok() {
        Ok(())
    } else {
        Err(Failure::Data)
    }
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

/// `repo-atlas pack`: the checked data with the viewer in one HTML file.
pub(super) fn run_pack(
    file: &Path,
    out: PathBuf,
    encoding: pack::Encoding,
    template: Option<&Path>,
    stdout: &mut impl Write,
) -> Result<(), Failure> {
    let data = read_json(file)?;
    // the records are read while the data is validated; only valid data is packed, and the JSON
    // goes before packing
    let (report, prepared) = std::thread::scope(|s| {
        let prepared = s.spawn(|| pack::prepare(&data, encoding));
        let report = validate(&data);
        (report, prepared.join().expect("reading the data"))
    });
    drop(data);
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
    let viewer = match template {
        Some(t) => pack::Viewer::from_file(t)?,
        None => pack::Viewer::embedded(),
    };
    let built = pack::pack_prepared(&viewer, prepared?)?;
    std::fs::write(&out, &built.html).with_context(|| format!("{} 쓰기 실패", out.display()))?;
    let shown = std::path::absolute(&out).unwrap_or(out);
    writeln!(stdout, "{}  {}", shown.display(), built.summary(encoding)).context("출력 실패")?;
    Ok(())
}
