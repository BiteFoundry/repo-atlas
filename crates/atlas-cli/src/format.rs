use super::{Format, chart, diff};
use crate::output_guard::{StagedSet, preflight};
use anyhow::Context;
use atlas_common::par;
use atlas_model::binary::{self, BinaryAtlas, ReadSections, Source};
use atlas_model::validate::{read_validated, validate_atlas};
use atlas_model::{Atlas, CallGraph, Report, json, validate};
use atlas_pack as pack;
use serde_json::Value;
use std::fs::File;
use std::io::{BufWriter, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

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
#[cfg(test)]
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

/// Reads up to `buf.len()` bytes from `file`, retrying `Interrupted`.
fn read_prefix(file: &mut File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match file.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

/// Reads the remainder of `file` after `prefix` as UTF-8 text.
fn read_rest_utf8(path: &Path, file: &mut File, prefix: &[u8]) -> anyhow::Result<String> {
    let unread = || format!("{} 읽기 실패", path.display());
    let mut bytes = prefix.to_vec();
    file.read_to_end(&mut bytes).with_context(unread)?;
    String::from_utf8(bytes)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
        .with_context(unread)
}

/// A file-to-file graph diff compares hashes and never consults the test index, so the bodies
/// and the tests are only checked. What this reader refuses goes through [`parse_atlas`], which
/// takes duplicate fields and says what is wrong with the rest. Opens `path` once so single-read
/// pipes (including Windows named pipes) are never reopened; explicit `.abin` inputs are validated
/// via [`read_checked`].
pub(crate) fn read_graph_base(path: &Path) -> Result<Atlas, Failure> {
    let unread = || format!("{} 읽기 실패", path.display());
    let mut file = File::open(path).with_context(unread)?;
    let mut head = [0u8; 6];
    let n = read_prefix(&mut file, &mut head).with_context(unread)?;
    if n == head.len() && &head == binary::MAGIC {
        drop(file);
        return read_checked(path);
    }
    let text = read_rest_utf8(path, &mut file, &head[..n])?;
    let atlas = Atlas::graph_from_json(&text).or_else(|_| parse_atlas(path, &text))?;
    Ok(atlas)
}

/// The graph in `path`. Opens `path` once so pipes (including Windows named pipes) are never
/// reopened. Seekable regular files reuse a validated `ABIN` cache when present, else stream via
/// [`CallGraph::read`]; explicit `ABIN` files are validated as any other record file.
pub(crate) fn read_graph(path: &Path) -> anyhow::Result<CallGraph> {
    let unread = || format!("{} 읽기 실패", path.display());
    let mut file = File::open(path).with_context(unread)?;
    let mut head = [0u8; 6];
    let n = read_prefix(&mut file, &mut head).with_context(unread)?;
    if n == head.len() && &head == binary::MAGIC {
        drop(file);
        let atlas = load_validated_result(path, ReadSections::GRAPH, false)?;
        let atlas = atlas.map_err(|r| data_error(&r).context(path.display().to_string()))?;
        return Ok(CallGraph::of(&atlas));
    }
    if file.rewind().is_ok() {
        if let Some(kept) = binary::cache_path(path)
            && kept.is_file()
            && let Ok(source) = Source::of(&mut file, env!("CARGO_PKG_VERSION"))
            && let Some(atlas) = binary::read_cached(&kept, &source, ReadSections::GRAPH)
        {
            return Ok(CallGraph::of(&atlas));
        }
        if let Some(len) = file_len(path)
            && let Some(graph) = CallGraph::read(&mut file, len)
        {
            return Ok(graph);
        }
        file.rewind().with_context(unread)?;
        let text = read_rest_utf8(path, &mut file, &[])?;
        let atlas = Atlas::graph_from_json(&text).or_else(|_| parse_atlas(path, &text))?;
        return Ok(CallGraph::of(&atlas));
    }
    let text = read_rest_utf8(path, &mut file, &head[..n])?;
    let atlas = Atlas::graph_from_json(&text).or_else(|_| parse_atlas(path, &text))?;
    Ok(CallGraph::of(&atlas))
}

/// The size of a regular file.
fn file_len(path: &Path) -> Option<usize> {
    let meta = path.metadata().ok().filter(|meta| meta.is_file())?;
    usize::try_from(meta.len()).ok()
}

/// Read the base and the head side by side. Keep small inputs and streams sequential, and
/// report base errors first even if the head fails.
pub(super) fn read_graph_pair(base: &Path, head: &Path) -> anyhow::Result<(CallGraph, CallGraph)> {
    let small = file_len(base).is_none_or(|len| len < 256 * 1024);
    if small || file_len(head).is_none() {
        return Ok((read_graph(base)?, read_graph(head)?));
    }
    let (first, second) = par::both(|| read_graph(base), || read_graph(head));
    Ok((first?, second?))
}

/// The pages one run of `tui` opens in the browser, in a folder of its own only the user can read.
/// The browser may still be reading them when `tui` ends, so a folder it was sent to stays until a
/// later run removes it ([`sweep`]).
struct BrowserPages {
    dir: PathBuf,
    opened: u32,
    handed_off: bool,
}

impl Drop for BrowserPages {
    fn drop(&mut self) {
        if !self.handed_off {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

impl BrowserPages {
    /// Packs `file` with the embedded viewer into the folder `new_dir` makes.
    fn pack(
        file: &Path,
        new_dir: impl FnOnce() -> anyhow::Result<PathBuf>,
    ) -> anyhow::Result<Self> {
        let data = read_json(file)?;
        let viewer = pack::Viewer::embedded();
        let built = pack::pack(&viewer, &data, pack::Encoding::Packed)?;
        let pages = Self {
            dir: new_dir()?,
            opened: 0,
            handed_off: false,
        };
        pages.write("page.html", |w| built.page.write_to(w))?;
        Ok(pages)
    }

    fn write(
        &self,
        name: &str,
        write: impl FnOnce(&mut BufWriter<File>) -> std::io::Result<()>,
    ) -> anyhow::Result<PathBuf> {
        let path = self.dir.join(name);
        let mut options = File::options();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let file = options
            .open(&path)
            .with_context(|| format!("{} 쓰기 실패", path.display()))?;
        let mut w = BufWriter::with_capacity(64 * 1024, file);
        let written = write(&mut w).and_then(|()| w.flush());
        drop(w);
        if let Err(err) = written {
            let _ = std::fs::remove_file(&path);
            return Err(err).with_context(|| format!("{} 쓰기 실패", path.display()));
        }
        Ok(path)
    }

    /// Opens the page at `#hash` in the browser. Some systems drop the part after `#` of a file
    /// address they hand to the browser, so the browser gets a small page beside it that moves on
    /// to the address with the hash; each open gets its own, so a browser slow to read one still
    /// finds the state it was sent. `browser` is `BROWSER`'s value.
    fn open(&mut self, hash: &str, browser: Option<&str>) -> anyhow::Result<PathBuf> {
        self.opened += 1;
        let target = serde_json::to_string(&format!("page.html#{hash}")).context("주소")?;
        let html = format!(
            "<!doctype html><meta charset=\"utf-8\"><title>Repo Atlas</title><script>location.replace({target})</script>\n"
        );
        let name = format!("open-{}.html", self.opened);
        let link = self.write(&name, |w| w.write_all(html.as_bytes()))?;
        if let Err(e) = browser_command(browser, &link).spawn() {
            let _ = std::fs::remove_file(&link);
            return Err(e).context("브라우저 실행");
        }
        self.handed_off = true;
        Ok(link)
    }
}

/// Opens `link` with the browser `BROWSER` picks, otherwise the system's opener. No shell reads
/// the path.
fn browser_command(browser: Option<&str>, link: &Path) -> Command {
    let browser = browser.and_then(|b| b.split(':').next());
    let words: Vec<&str> = browser.unwrap_or_default().split_whitespace().collect();
    let mut cmd = match words.as_slice() {
        [prog, args @ ..] => {
            let mut c = Command::new(prog);
            c.args(args);
            c
        }
        _ if cfg!(target_os = "macos") => Command::new("open"),
        _ if cfg!(windows) => Command::new("explorer.exe"),
        _ => Command::new("xdg-open"),
    };
    cmd.arg(link)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd
}

const SESSION_PREFIX: &str = "repo-atlas-tui-";

/// A new folder in the user's cache, else in the temporary folder.
fn session_dir() -> anyhow::Result<PathBuf> {
    let var = |name| std::env::var_os(name).map(PathBuf::from);
    let caches = [
        var("XDG_CACHE_HOME"),
        var("HOME").map(|home| home.join(".cache")),
        var("LOCALAPPDATA").filter(|_| cfg!(windows)),
    ];
    for cache in caches.into_iter().flatten().filter(|p| p.is_absolute()) {
        let app = cache.join("repo-atlas");
        let parent = app.join("tui-open");
        if symlink_or_non_dir(&app) || symlink_or_non_dir(&parent) {
            continue;
        }
        if let Ok(dir) = private_dir(&parent, SESSION_PREFIX) {
            sweep(&parent, &dir, STALE);
            return Ok(dir);
        }
    }
    let temp = std::env::temp_dir();
    let dir = private_dir(&temp, SESSION_PREFIX)
        .with_context(|| format!("{} 쓰기 실패", temp.display()))?;
    sweep(&temp, &dir, STALE);
    Ok(dir)
}

fn symlink_or_non_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink() || !m.is_dir())
}

/// Makes a folder in `parent` that was not there before, not even as a link, for this user alone.
fn private_dir(parent: &Path, prefix: &str) -> std::io::Result<PathBuf> {
    // explorer.exe takes only `\` separators, which `absolute` writes
    let parent = std::path::absolute(parent)?;
    if symlink_or_non_dir(&parent) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not a directory",
        ));
    }
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.recursive(true).create(&parent)?;
    if symlink_or_non_dir(&parent) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not a directory",
        ));
    }
    builder.recursive(false);
    let mut n = 0;
    loop {
        let dir = parent.join(format!("{prefix}{}-{n}", std::process::id()));
        match builder.create(&dir) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
            made => return made.map(|()| dir),
        }
    }
}

/// How long after its last open a folder is kept: another `tui` or a browser may still use it.
const STALE: Duration = Duration::from_secs(24 * 60 * 60);

fn is_session_name(name: &std::ffi::OsStr) -> bool {
    let Some(rest) = name.to_str().and_then(|s| s.strip_prefix(SESSION_PREFIX)) else {
        return false;
    };
    let Some((pid, seq)) = rest.split_once('-') else {
        return false;
    };
    !pid.is_empty()
        && !seq.is_empty()
        && pid.bytes().all(|b| b.is_ascii_digit())
        && seq.bytes().all(|b| b.is_ascii_digit())
}

/// Removes the folders of earlier runs from `parent`, except `current`.
fn sweep(parent: &Path, current: &Path, age: Duration) {
    if symlink_or_non_dir(parent) {
        return;
    }
    #[cfg(unix)]
    let owner = {
        use std::os::unix::fs::MetadataExt;
        let Ok(meta) = std::fs::symlink_metadata(current) else {
            return;
        };
        meta.uid()
    };
    for entry in std::fs::read_dir(parent).into_iter().flatten().flatten() {
        if !is_session_name(&entry.file_name()) {
            continue;
        }
        let path = entry.path();
        if path == current {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_symlink() || !meta.is_dir() {
            continue;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.uid() != owner {
                continue;
            }
        }
        if meta
            .modified()
            .ok()
            .and_then(|m| m.elapsed().ok())
            .is_some_and(|t| t >= age)
        {
            let _ = std::fs::remove_dir_all(path);
        }
    }
}

/// The records in `path` and their report, checked while neither the text nor a `Value` of it is
/// in memory. `None` for a pipe, which can be read only once, and for what [`read_validated`]
/// leaves to [`validate`].
fn read_typed(path: &Path) -> Option<(Atlas, Report)> {
    let len = file_len(path)?;
    read_validated(&mut std::fs::File::open(path).ok()?, len)
}

/// Fails when `report` has errors, which go to stderr.
fn passed(report: &Report) -> Result<(), Failure> {
    if report.ok() {
        return Ok(());
    }
    for e in &report.errors {
        eprintln!("ERROR {}  {}", e.code, e.message);
    }
    eprintln!(
        "데이터 오류 {}건. repo-atlas validate로 확인하세요.",
        report.errors.len()
    );
    Err(Failure::Data)
}

/// The data in `path` when it passes validation, else the report. It has at least `sections`: only
/// what the cache gives has no more.
///
/// With `use_bin_cache`, data that was read and checked before comes from its binary form in the
/// user's cache, when the file still has the same content; what is read here is kept there. The
/// cache only saves time, so a failure to write it is no error.
pub(crate) fn load_validated_result(
    path: &Path,
    sections: ReadSections,
    use_bin_cache: bool,
) -> anyhow::Result<Result<Atlas, Report>> {
    let unread = || format!("{} 읽기 실패", path.display());
    let regular = file_len(path).is_some();
    if regular && binary::is_abin(path) {
        let atlas = BinaryAtlas::open(path).and_then(|mut f| f.read_atlas(ReadSections::ALL));
        let atlas = atlas.with_context(unread)?;
        let report = validate_atlas(&atlas);
        return Ok(if report.ok() { Ok(atlas) } else { Err(report) });
    }
    let mut file = File::open(path).with_context(unread)?;
    let source = |file: &mut File| Source::of(file, env!("CARGO_PKG_VERSION"));
    let cache = if regular && use_bin_cache {
        match binary::cache_path(path) {
            Some(kept) => Some((kept, source(&mut file).with_context(unread)?)),
            None => None,
        }
    } else {
        None
    };
    if regular {
        if let Some((kept, made_from)) = &cache
            && let Some(atlas) = binary::read_cached(kept, made_from, sections)
        {
            return Ok(Ok(atlas));
        }
        let len = file.metadata().with_context(unread)?.len();
        if let Some((mut atlas, report)) = read_validated(&mut file, usize::try_from(len)?) {
            if !report.ok() {
                return Ok(Err(report));
            }
            // the file may have been written to since its hash was taken
            if let Some((kept, made_from)) = &cache
                && source(&mut file).is_ok_and(|now| now == *made_from)
            {
                let _ = binary::publish(kept, &mut atlas, made_from);
            }
            return Ok(Ok(atlas));
        }
        file.rewind().with_context(unread)?;
    }
    let mut text = String::new();
    file.read_to_string(&mut text).with_context(unread)?;
    let data = parse_json(path, &text)?;
    drop(text);
    let report = validate(&data);
    if !report.ok() {
        return Ok(Err(report));
    }
    let mut atlas = Atlas::from_value(data).context("데이터 읽기")?;
    if let Some((kept, made_from)) = &cache
        && source(&mut file).is_ok_and(|now| now == *made_from)
    {
        let _ = binary::publish(kept, &mut atlas, made_from);
    }
    Ok(Ok(atlas))
}

/// The errors of `report` in one line.
pub(crate) fn data_error(report: &Report) -> anyhow::Error {
    let first = report.errors.first();
    let first = first.map(|e| format!("{}: {}", e.code, e.message));
    anyhow::anyhow!(
        "데이터 오류 {}건 ({})",
        report.errors.len(),
        first.unwrap_or_default()
    )
}

/// The data in `path` when it passes validation; errors go to stderr.
pub(super) fn read_checked(path: &Path) -> Result<Atlas, Failure> {
    read_checked_with_cache(path, true)
}

/// [`read_checked`] with explicit control over binary cache (`ABIN`) use.
pub(super) fn read_checked_with_cache(path: &Path, use_bin_cache: bool) -> Result<Atlas, Failure> {
    load_validated_result(path, ReadSections::ALL, use_bin_cache)?.or_else(|report| {
        passed(&report)?;
        unreachable!("a report without errors comes with the data")
    })
}

/// Publishes the validated `atlas` written to `out` into the user's `ABIN` cache (`--bin-cache`),
/// only if `out` still matches the `expected` source digest produced while staging `atlas`.
/// Best-effort: failure to populate the cache never fails the build.
pub(super) fn publish_bin_cache(out: &Path, atlas: &mut Atlas, expected: &Source) {
    let Some(kept) = binary::cache_path(out) else {
        return;
    };
    let Ok(mut file) = File::open(out) else {
        return;
    };
    let Ok(actual) = Source::of(&mut file, &expected.tool_version) else {
        return;
    };
    if actual != *expected {
        return;
    }
    let _ = binary::publish(&kept, atlas, expected);
}

/// [`read_checked`] for a command that needs only `sections`.
pub(crate) fn read_checked_sections(path: &Path, sections: ReadSections) -> Result<Atlas, Failure> {
    load_validated_result(path, sections, true)?.or_else(|report| {
        passed(&report)?;
        unreachable!("a report without errors comes with the data")
    })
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
fn pretty_bytes<T: serde::Serialize + ?Sized>(v: &T) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    json::write(&mut buf, v, usize::MAX)?;
    Ok(buf)
}

/// A graph diff can be as large as the input, so it is written while it is formatted.
pub(super) fn write_pretty_line(
    mut writer: impl Write,
    value: &impl serde::Serialize,
) -> std::io::Result<()> {
    json::write(&mut writer, value, usize::MAX)?;
    writer.write_all(b"\n")?;
    writer.flush()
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
///
/// Returns the number of formatting bytes, including the trailing newline.
/// Whitespace within strings is part of the data and never counted here.
pub(super) fn write_json_value<T: serde::Serialize + ?Sized>(
    mut writer: impl Write,
    value: &T,
) -> std::io::Result<usize> {
    let whitespace = json::write(&mut writer, value, 4)?;
    writer.write_all(b"\n")?;
    writer.flush()?;
    Ok(whitespace + 1)
}

impl StagedSet {
    pub(super) fn atlas(&mut self, out: &Path, atlas: &Atlas) -> anyhow::Result<Source> {
        let mut source = None;
        self.write(out, |w| {
            let mut hw = binary::HashingWriter::new(w);
            write_json_value(&mut hw, atlas)?;
            let (_, s) = hw.into_source(env!("CARGO_PKG_VERSION"));
            source = Some(s);
            Ok(())
        })?;
        Ok(source.expect("written above"))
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
    use_bin_cache: bool,
    bin_cache: bool,
    stdout: &mut impl Write,
) -> Result<(), Failure> {
    let mut atlas = read_checked_with_cache(data, use_bin_cache)?;
    chart::attach(&mut atlas, dir)?;
    let chart_report = chart::report(&atlas)?.context("상태 차트")?;
    let mut text = pretty_bytes(&atlas).context("데이터 직렬화")?;
    text.push(b'\n');
    let checked = validate_atlas(&atlas);
    let out = out.unwrap_or(data);
    let mut staged = StagedSet::default();
    let mut written_source = None;
    staged.write(out, |w| {
        let mut hw = binary::HashingWriter::new(w);
        hw.write_all(&text)?;
        let (_, s) = hw.into_source(env!("CARGO_PKG_VERSION"));
        written_source = Some(s);
        Ok(())
    })?;
    if let Some(path) = report {
        let r = serde_json::to_string_pretty(&serde_json::json!({ "statechart": chart_report }))
            .context("보고서 직렬화")?;
        staged.bytes(path, (r + "\n").as_bytes())?;
    }
    let shown = std::path::absolute(out).unwrap_or_else(|_| out.to_path_buf());
    let s = format!("{}\n{}", shown.display(), chart::text(&chart_report));
    staged.finish(&checked, s, stdout)?;
    if bin_cache && let Some(src) = &written_source {
        publish_bin_cache(out, &mut atlas, src);
    }
    Ok(())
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
    let report = match read_typed(file) {
        Some((_, report)) => report,
        None => validate(&read_json(file)?),
    };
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
    let browser = std::env::var("BROWSER").ok();
    let mut pages: Option<BrowserPages> = None;
    let mut open = |hash: &str| -> Result<String, String> {
        // a run idle for longer than `STALE` may have lost its folder to another one's sweep
        if !(pages.as_ref()).is_some_and(|p| p.dir.join("page.html").exists()) {
            pages = Some(BrowserPages::pack(file, session_dir).map_err(|e| format!("{e:#}"))?);
        }
        let pages = pages.as_mut().expect("packed above");
        let link = (pages.open(hash, browser.as_deref())).map_err(|e| format!("{e:#}"))?;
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
    let whitespace = write_json_value(&mut input, atlas).ok()?;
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
    passed(&report)?;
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
    let viewer;
    let built = if let Some(path) = template {
        // Preserve error precedence: validate the input before reading a custom template.
        let prepared = checked_pack(file, text, encoding, stdout)?;
        viewer = pack::Viewer::from_file(path)?;
        pack::pack_prepared(&viewer, prepared?)?
    } else {
        viewer = pack::Viewer::embedded();
        pack::pack_with(&viewer, || {
            Ok::<_, Failure>(checked_pack(file, text, encoding, stdout)??)
        })?
    };
    let mut staged = StagedSet::default();
    staged.write(&out, |w| built.page.write_to(w))?;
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

#[cfg(test)]
mod load_tests {
    use super::*;

    /// Cold, from the cache, after a replacement of the same size and time, as an `ABIN` file, and
    /// with errors.
    #[test]
    fn data_comes_from_the_cache_only_while_the_file_is_the_same() {
        let dir = std::env::temp_dir().join(format!("atlas-load-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.json");
        let mut atlas =
            Atlas::from_json(include_str!("../../../fixtures/strata/atlas-data.json")).unwrap();
        let save = |atlas: &Atlas| write_json_value(File::create(&path).unwrap(), atlas).unwrap();
        let load = |sections, cache| match load_validated_result(&path, sections, cache).unwrap() {
            Ok(atlas) => atlas,
            Err(report) => panic!("{}", data_error(&report)),
        };
        save(&atlas);
        let kept = binary::cache_path(&path).expect("a cache folder");
        assert!(load(ReadSections::ALL, false) == atlas && !kept.exists());
        assert!(load(ReadSections::GRAPH, true) == atlas && kept.exists());
        assert!(load(ReadSections::ALL, true) == atlas);
        let graph = load(ReadSections::GRAPH, true);
        assert!(graph.base.functions.iter().all(|f| f.code.is_empty()));
        assert!(graph.base.edges == atlas.base.edges);

        let modified = path.metadata().unwrap().modified().unwrap();
        atlas.repo.name = atlas.repo.name.chars().rev().collect();
        save(&atlas);
        let file = File::options().write(true).open(&path).unwrap();
        file.set_modified(modified).unwrap();
        drop(file);
        assert!(load(ReadSections::ALL, true) == atlas);

        // a given ABIN file is checked whatever it says of itself
        let source = Source::of(&mut File::open(&path).unwrap(), "x").unwrap();
        let abin = |atlas: &mut Atlas| {
            let mut out = Vec::new();
            binary::write(&mut out, atlas, &source, true).unwrap();
            std::fs::write(&path, out).unwrap();
        };
        abin(&mut atlas);
        assert!(load(ReadSections::GRAPH, true) == atlas);
        assert_eq!(
            read_graph(&path).unwrap().functions.len(),
            CallGraph::of(&atlas).functions.len()
        );
        atlas.base.edges[0].to = "no such function".into();
        abin(&mut atlas);
        assert!(
            load_validated_result(&path, ReadSections::GRAPH, true)
                .unwrap()
                .is_err()
        );
        assert!(read_graph(&path).is_err());
        save(&atlas);
        assert!(
            load_validated_result(&path, ReadSections::ALL, true)
                .unwrap()
                .is_err()
        );
        std::fs::remove_file(&kept).unwrap();

        // non-canonical formatting (2-space pretty JSON) takes the Value fallback and still caches
        let atlas =
            Atlas::from_json(include_str!("../../../fixtures/strata/atlas-data.json")).unwrap();
        let pretty = serde_json::to_string_pretty(&atlas).unwrap();
        std::fs::write(&path, pretty).unwrap();
        assert!(!kept.exists());
        assert!(load(ReadSections::ALL, true) == atlas && kept.exists());
        let graph = load(ReadSections::GRAPH, true);
        assert!(graph.base.functions.iter().all(|f| f.code.is_empty()));
        assert!(graph.base.edges == atlas.base.edges);

        std::fs::remove_file(kept).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod browser_tests {
    use super::*;
    use std::fs;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("atlas-tui-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn pages(parent: &Path) -> BrowserPages {
        BrowserPages {
            dir: private_dir(parent, SESSION_PREFIX).unwrap(),
            opened: 0,
            handed_off: false,
        }
    }

    #[test]
    fn page_names_do_not_come_from_the_data_file() {
        let root = scratch("names");
        let data = root.join("x&calc&.json");
        fs::copy(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../fixtures/strata/atlas-data.json"
            ),
            &data,
        )
        .unwrap();
        let pages = BrowserPages::pack(&data, || Ok(private_dir(&root, "")?)).unwrap();
        let names: Vec<_> = (fs::read_dir(&pages.dir).unwrap())
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["page.html"]);
        assert!(!pages.dir.to_string_lossy().contains("calc"));
        let dir = pages.dir.clone();
        drop(pages);
        assert!(!dir.exists(), "never sent to a browser");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn opener_gets_the_whole_path_as_one_argument_without_a_shell() {
        let link = Path::new("some dir")
            .join("한글 #1 & calc")
            .join("open-1.html");
        for browser in [None, Some(""), Some("firefox --new-window:other")] {
            let cmd = browser_command(browser, &link);
            let program = cmd.get_program().to_str().unwrap();
            let args: Vec<_> = cmd.get_args().collect();
            assert_eq!(*args.last().unwrap(), link.as_os_str());
            assert!(!program.contains("cmd"), "{program}");
            if browser.is_some_and(|b| !b.is_empty()) {
                assert_eq!(
                    (program, args[0].to_str()),
                    ("firefox", Some("--new-window"))
                );
            } else {
                assert_eq!(args.len(), 1);
                assert!(!cfg!(windows) || program == "explorer.exe", "{program}");
            }
        }
    }

    #[test]
    fn only_pages_a_browser_was_sent_outlive_the_run() {
        let root = scratch("lifetime 한글 #1");
        // a program that starts and ends without reading the page
        let runs = format!("{} --list", std::env::current_exe().unwrap().display());
        let runs = if cfg!(windows) { "where.exe" } else { &runs };
        let mut sent = pages(&root);
        let link = sent.open("f=a", Some(runs)).unwrap();
        assert_eq!(link, sent.dir.join("open-1.html"));
        assert!(fs::read_to_string(&link).unwrap().contains("page.html#f=a"));
        // a failed open takes back only its own page
        assert!(sent.open("f=b", Some("atlas-no-such-browser")).is_err());
        assert!(!sent.dir.join("open-2.html").exists());
        drop(sent);
        assert!(link.exists());

        let mut failed = pages(&root);
        assert!(failed.open("f=a", Some("atlas-no-such-browser")).is_err());
        let dir = failed.dir.clone();
        drop(failed);
        assert!(!dir.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn sweep_removes_only_stale_folders_of_other_runs() {
        let root = scratch("sweep");
        let old = root.join("repo-atlas-tui-1-0");
        let foreign = root.join("other-dir");
        let current = root.join("repo-atlas-tui-2-0");
        for d in [&old, &foreign, &current] {
            fs::create_dir(d).unwrap();
        }
        fs::write(old.join("page.html"), "").unwrap();
        fs::write(foreign.join("keep.txt"), "keep").unwrap();
        sweep(&root, &current, STALE);
        assert!(old.exists() && foreign.exists());
        sweep(&root, &current, Duration::ZERO);
        assert!(!old.exists() && foreign.exists() && current.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pages_never_replace_an_existing_file() {
        let root = scratch("exclusive");
        let pages = pages(&root);
        fs::write(pages.dir.join("page.html"), "theirs").unwrap();
        assert!(pages.write("page.html", |w| w.write_all(b"ours")).is_err());
        let kept = fs::read_to_string(pages.dir.join("page.html")).unwrap();
        assert_eq!(kept, "theirs");
        // Write failure after creating a new file removes the partial file even if handed_off.
        let mut p2 = pages;
        p2.handed_off = true;
        assert!(
            p2.write("open-1.html", |w| {
                w.write_all(b"partial")?;
                Err(std::io::Error::other("disk full"))
            })
            .is_err()
        );
        assert!(!p2.dir.join("open-1.html").exists());
        assert!(p2.dir.join("page.html").exists());
        p2.handed_off = false;
        drop(p2);
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn pages_are_private_and_never_written_through_a_link() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let mode = |p: &Path| fs::symlink_metadata(p).unwrap().permissions().mode() & 0o777;
        let root = scratch("private");
        let victim = root.join("victim");
        fs::write(&victim, "theirs").unwrap();
        // a link where the first folder would go
        let parent = root.join("parent");
        fs::create_dir(&parent).unwrap();
        let planted = parent.join(format!("{SESSION_PREFIX}{}-0", std::process::id()));
        symlink(&root, &planted).unwrap();
        let pages = pages(&parent);
        assert_ne!(pages.dir, planted);
        assert_eq!(mode(&pages.dir), 0o700);
        let page = pages.write("page.html", |w| w.write_all(b"ours")).unwrap();
        assert_eq!(mode(&page), 0o600);
        symlink(&victim, pages.dir.join("open-1.html")).unwrap();
        assert!(
            pages
                .write("open-1.html", |w| w.write_all(b"ours"))
                .is_err()
        );
        assert_eq!(fs::read_to_string(&victim).unwrap(), "theirs");
        drop(pages);
        fs::remove_dir_all(root).unwrap();
    }
}
