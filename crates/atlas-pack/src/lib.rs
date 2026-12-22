//! One offline HTML file: viewer template + engine script + WebAssembly engine + screen script +
//! atlas data + fonts. The engine files come from viewer/dist/ (scripts/build-viewer.sh).
//! `repo-atlas pack` and the desktop app (desktop/) both make their pages here.

use anyhow::{Context, bail};
use atlas_model::packed::CODE_CHUNK;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;
use std::borrow::Cow;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

mod gzip;

pub use gzip::Level;
use gzip::{gzip, gzip_writer};

#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "clap", derive(clap::ValueEnum))]
pub enum Encoding {
    /// the packed form (atlas_model::packed): the structure gzip + base64, the code bodies in
    /// chunks, each gzip + base64 and unpacked only when a body in it is shown
    Packed,
    /// plain JSON, for debugging
    Json,
}

impl Encoding {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Packed => "packed",
            Self::Json => "json",
        }
    }
}

mod assets {
    pub const TEMPLATE: &str = include_str!("../../../viewer/template.html");
    pub const ENGINE: &str = include_str!("../../../viewer/dist/engine.js");
    pub const APP: &str = include_str!("../../../viewer/dist/app.js");
    /// viewer/dist/atlas.wasm, gzip'd by build.rs
    pub const WASM_GZ: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/atlas.wasm.gz"));
    pub const MONO: &[u8] = include_bytes!("../../../vendor/fonts/JetBrainsMono-latin.woff2");
}

/// The viewer sources: the copy built into the binary, or a template under development.
pub struct Viewer {
    template: Cow<'static, str>,
    engine: Cow<'static, str>,
    app: Cow<'static, str>,
    wasm: Engine,
}

/// The WebAssembly engine.
enum Engine {
    /// gzip'd when the binary was built
    Packed(&'static [u8]),
    /// as read from a file
    Raw(Vec<u8>),
}

impl Viewer {
    pub fn embedded() -> Self {
        Self {
            template: Cow::Borrowed(assets::TEMPLATE),
            engine: Cow::Borrowed(assets::ENGINE),
            app: Cow::Borrowed(assets::APP),
            wasm: Engine::Packed(assets::WASM_GZ),
        }
    }

    /// Reads a template and the dist/ next to it (engine.js, app.js, atlas.wasm).
    pub fn from_file(template: &Path) -> anyhow::Result<Self> {
        let dist = template.parent().unwrap_or(Path::new(".")).join("dist");
        let read =
            |p: &Path| std::fs::read(p).with_context(|| format!("{} 읽기 실패", p.display()));
        let text = |p: &Path| -> anyhow::Result<String> {
            String::from_utf8(read(p)?).with_context(|| format!("{} UTF-8 아님", p.display()))
        };
        Ok(Self {
            template: Cow::Owned(text(template)?),
            engine: Cow::Owned(text(&dist.join("engine.js"))?),
            app: Cow::Owned(text(&dist.join("app.js"))?),
            wasm: Engine::Raw(read(&dist.join("atlas.wasm"))?),
        })
    }
}

pub struct Packed {
    pub html: String,
    /// the data as minified JSON
    pub raw_len: usize,
    /// what went into the page before base64 (all of it for json)
    pub gzip_len: usize,
}

impl Packed {
    /// `464 KB  (데이터 원본 62 KB, 넣은 크기 16 KB, 넣은 방식 packed)`
    pub fn summary(&self, encoding: Encoding) -> String {
        let kb = |n: usize| format!("{} KB", (n as f64 / 1024.0).round());
        format!(
            "{}  (데이터 원본 {}, 넣은 크기 {}, 넣은 방식 {})",
            kb(self.html.len()),
            kb(self.raw_len),
            kb(self.gzip_len),
            encoding.as_str()
        )
    }
}

const LATIN: &str = "U+0000-00FF, U+0131, U+0152-0153, U+02BB-02BC, U+02C6, U+02DA, U+02DC, U+0304, U+0308, U+0329, U+2000-206F, U+20AC, U+2122, U+2191, U+2193, U+2212, U+2215, U+FEFF, U+FFFD";
/// What `<` becomes inside the plain JSON data tag, so the data cannot close the script element.
const LT_ESCAPE: &str = concat!("\\", "u003c");

fn font_faces() -> String {
    [("JetBrains Mono", "400 600", assets::MONO)]
        .iter()
        .map(|(family, weight, bytes)| {
            format!(
                "@font-face{{font-family:'{family}';font-style:normal;font-weight:{weight};font-display:swap;src:url(data:font/woff2;base64,{}) format('woff2');unicode-range:{LATIN}}}",
                BASE64.encode(bytes)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn swap(src: &mut String, from: &str, to: &str, what: &str) -> anyhow::Result<()> {
    if !src.contains(from) {
        bail!("template: {what} 자리를 찾지 못함");
    }
    *src = src.replacen(from, to, 1);
    Ok(())
}

/// What goes into the page's data script elements.
enum DataTag {
    Packed {
        structure: Vec<u8>,
        /// each code chunk (atlas_model::packed::code_chunks) gzip'd, in record order
        chunks: Vec<Vec<u8>>,
    },
    /// minified
    Json(String),
}

impl DataTag {
    /// What went into the page before base64.
    fn embedded_len(&self) -> usize {
        match self {
            Self::Packed { structure, chunks } => {
                structure.len() + chunks.iter().map(Vec::len).sum::<usize>()
            }
            Self::Json(minified) => minified.len(),
        }
    }

    /// At least the bytes [`Self::push_to`] adds.
    fn room(&self) -> usize {
        256 + match self {
            Self::Packed { structure, chunks } => {
                base64_len(structure) + chunks.iter().map(|c| base64_len(c) + 1).sum::<usize>()
            }
            Self::Json(minified) => {
                minified.len() + minified.matches('<').count() * LT_ESCAPE.len()
            }
        }
    }

    fn push_to(&self, html: &mut String) {
        match self {
            Self::Packed { structure, chunks } => {
                html.push_str(r#"<script id="atlas-data" type="application/octet-stream" data-encoding="packed+gzip+base64">"#);
                BASE64.encode_string(structure, html);
                html.push_str("</script>\n");
                html.push_str(r#"<script id="atlas-code" type="application/octet-stream" data-encoding="chunks+gzip+base64">"#);
                for (k, chunk) in chunks.iter().enumerate() {
                    if k > 0 {
                        html.push('.');
                    }
                    BASE64.encode_string(chunk, html);
                }
            }
            Self::Json(minified) => {
                html.push_str(r#"<script id="atlas-data" type="application/json">"#);
                for (i, part) in minified.split('<').enumerate() {
                    if i > 0 {
                        html.push_str(LT_ESCAPE);
                    }
                    html.push_str(part);
                }
            }
        }
        html.push_str("</script>");
    }
}

fn base64_len(bytes: &[u8]) -> usize {
    bytes.len().div_ceil(3) * 4
}

/// The atlas compressed: the code chunks on worker threads, and the structure on this one. Each
/// chunk ([`CODE_CHUNK`] functions) is packed by itself, so the result is the same as packing them
/// one after another. If preparation didn't already serialize the metadata, do that on a worker
/// while the string table goes into gzip.
fn packed_data(atlas: &atlas_model::Atlas, level: Level, metadata: Option<Vec<u8>>) -> DataTag {
    let functions: Vec<&atlas_model::schema::Function> =
        atlas_model::packed::functions_in_order(atlas).collect();
    let chunks: Vec<&[&atlas_model::schema::Function]> = functions.chunks(CODE_CHUNK).collect();
    let next = AtomicUsize::new(0);
    let work = || {
        let mut code = Vec::new();
        let mut mine = Vec::new();
        loop {
            let k = next.fetch_add(1, Ordering::Relaxed);
            let Some(chunk) = chunks.get(k) else {
                break mine;
            };
            code.clear();
            code.reserve(chunk.iter().map(|f| f.code.len()).sum());
            for f in *chunk {
                code.extend_from_slice(f.code.as_bytes());
            }
            mine.push((k, gzip(&code, level)));
        }
    };
    // Each worker needs its own gzip state and scratch space. Give it several
    // chunks to amortize that cost. The structure compresses serially alongside
    // these chunks, so a smaller pool can still finish before the structure.
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(chunks.len().div_ceil(8));
    let (structure, mut done) = std::thread::scope(|s| {
        let workers: Vec<_> = (0..threads).map(|_| s.spawn(work)).collect();
        let rest = metadata.ok_or_else(|| s.spawn(|| atlas_model::packed::rest(atlas)));
        let mut enc = gzip_writer(level);
        atlas_model::packed::structure_into(
            atlas,
            || rest.unwrap_or_else(|worker| worker.join().expect("the JSON part")),
            &mut enc,
        )
        .expect("writing to memory");
        let structure = enc.finish().expect("writing to memory");
        let done: Vec<(usize, Vec<u8>)> = workers
            .into_iter()
            .flat_map(|w| w.join().expect("a gzip thread"))
            .collect();
        (structure, done)
    });
    done.sort_unstable_by_key(|(k, _)| *k);
    DataTag::Packed {
        structure,
        chunks: done.into_iter().map(|(_, gz)| gz).collect(),
    }
}

/// The page `repo-atlas pack` writes.
pub fn pack(viewer: &Viewer, data: &Value, encoding: Encoding) -> anyhow::Result<Packed> {
    pack_prepared(viewer, prepare(data, encoding)?)
}

/// The data read for [`pack_prepared`]: the records (packed) or the minified JSON (json), and the
/// minified JSON's length. Made apart so that `repo-atlas pack` can read the data while it is
/// being validated, and let the JSON go before packing.
pub struct Prepared {
    raw_len: usize,
    data: PreparedData,
}

enum PreparedData {
    Packed(Box<atlas_model::Atlas>, Option<Vec<u8>>),
    Json(String),
}

impl Prepared {
    /// Use the minified length already measured while checking the input against
    /// the serialized records. This avoids another pass over all the code bodies.
    pub fn packed(atlas: atlas_model::Atlas, raw_len: usize) -> Self {
        Self {
            raw_len,
            data: PreparedData::Packed(Box::new(atlas), None),
        }
    }

    /// Once the original JSON has been validated, reuse its allocation for the
    /// non-column metadata instead of growing a second JSON buffer during gzip.
    pub fn packed_from_json(atlas: atlas_model::Atlas, raw_len: usize, text: String) -> Self {
        let metadata = atlas_model::packed::rest_in(&atlas, text.into_bytes());
        Self {
            raw_len,
            data: PreparedData::Packed(Box::new(atlas), Some(metadata)),
        }
    }
}

/// Counts what is written.
struct Count(usize);

impl Write for Count {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn minified_len(data: &impl serde::Serialize) -> anyhow::Result<usize> {
    let mut n = Count(0);
    serde_json::to_writer(&mut n, data).context("데이터 직렬화 실패")?;
    Ok(n.0)
}

/// Prepare records directly when the input is known to be their serialized JSON.
pub fn prepare_atlas(atlas: atlas_model::Atlas) -> anyhow::Result<Prepared> {
    let raw_len = minified_len(&atlas)?;
    Ok(Prepared::packed(atlas, raw_len))
}

/// [`Prepared`] from the data. For the packed form the minified JSON is only counted, beside
/// reading the records.
pub fn prepare(data: &Value, encoding: Encoding) -> anyhow::Result<Prepared> {
    match encoding {
        Encoding::Packed => {
            let (raw_len, atlas) = std::thread::scope(|s| {
                // Count the original value: deserialization can omit explicit nulls.
                let counted = s.spawn(|| minified_len(data));
                let atlas = atlas_model::Atlas::deserialize(data);
                (counted.join().expect("counting the JSON"), atlas)
            });
            let raw_len = raw_len?;
            let atlas = atlas.context("데이터 읽기 실패")?;
            Ok(Prepared::packed(atlas, raw_len))
        }
        Encoding::Json => {
            let minified = serde_json::to_string(data).context("데이터 직렬화 실패")?;
            Ok(Prepared {
                raw_len: minified.len(),
                data: PreparedData::Json(minified),
            })
        }
    }
}

/// The page `repo-atlas pack` writes, from data read by [`prepare`].
pub fn pack_prepared(viewer: &Viewer, prepared: Prepared) -> anyhow::Result<Packed> {
    pack_with(viewer, || Ok(prepared))
}

/// Compress the viewer while the caller loads and checks the data. The preparation
/// callback stays on the calling thread so it can report diagnostics as usual.
pub fn pack_with<E: From<anyhow::Error>>(
    viewer: &Viewer,
    prepare: impl FnOnce() -> Result<Prepared, E>,
) -> Result<Packed, E> {
    let (wasm, made) = beside(viewer, Level::Smallest, || {
        let Prepared { raw_len, data } = prepare()?;
        let tag = match data {
            PreparedData::Packed(atlas, metadata) => packed_data(&atlas, Level::Smallest, metadata),
            PreparedData::Json(minified) => DataTag::Json(minified),
        };
        Ok::<_, E>((raw_len, tag))
    });
    let (raw_len, tag) = made?;
    Ok(Packed {
        html: page(viewer, &tag, &wasm)?,
        raw_len,
        gzip_len: tag.embedded_len(),
    })
}

/// `f`, and the engine gzip'd: on another thread meanwhile, unless the build did it already.
fn beside<T>(viewer: &Viewer, level: Level, f: impl FnOnce() -> T) -> (Cow<'static, [u8]>, T) {
    let raw = match &viewer.wasm {
        Engine::Packed(gz) => return (Cow::Borrowed(gz), f()),
        Engine::Raw(raw) => raw,
    };
    std::thread::scope(|s| {
        let wasm = s.spawn(|| gzip(raw, level));
        let t = f();
        (Cow::Owned(wasm.join().expect("the engine gzip")), t)
    })
}

/// A page for data already read, in the packed form.
pub fn pack_atlas(
    viewer: &Viewer,
    atlas: &atlas_model::Atlas,
    level: Level,
) -> anyhow::Result<String> {
    let (wasm, tag) = beside(viewer, level, || packed_data(atlas, level, None));
    page(viewer, &tag, &wasm)
}

const WASM_SLOT: &str = r#"<script id="atlas-wasm" type="application/octet-stream"></script>"#;
const DATA_SLOT: &str =
    r#"<script id="atlas-data" type="application/json">__ATLAS_DATA__</script>"#;
const WASM_OPEN: &str =
    r#"<script id="atlas-wasm" type="application/octet-stream" data-encoding="gzip+base64">"#;

/// The page with `tag` in the data's place and `wasm` (the engine, gzip'd) in the engine's. The
/// two are most of the page, so they are written once, straight into the finished page.
fn page(viewer: &Viewer, tag: &DataTag, wasm: &[u8]) -> anyhow::Result<String> {
    let body = page_body(viewer)?;
    let slot = |slot: &str, what: &str| {
        body.find(slot)
            .with_context(|| format!("template: {what} 자리를 찾지 못함"))
    };
    let wasm_at = slot(WASM_SLOT, "atlas-wasm")?;
    let data_at = slot(DATA_SLOT, "atlas-data")?;

    let head = "<!doctype html>\n<html lang=\"ko\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1, viewport-fit=cover\">\n<style>body{margin:0}[hidden]{display:none!important}</style>\n";
    let tail = "\n</body>\n</html>\n";
    let mut html = String::with_capacity(
        head.len() + body.len() + WASM_OPEN.len() + base64_len(wasm) + tag.room() + tail.len(),
    );
    html.push_str(head);
    let mut at = 0;
    for start in [wasm_at.min(data_at), wasm_at.max(data_at)] {
        html.push_str(&body[at..start]);
        if start == wasm_at {
            html.push_str(WASM_OPEN);
            BASE64.encode_string(wasm, &mut html);
            html.push_str("</script>");
            at = start + WASM_SLOT.len();
        } else {
            tag.push_to(&mut html);
            at = start + DATA_SLOT.len();
        }
    }
    html.push_str(&body[at..]);
    html.push_str(tail);
    Ok(html)
}

/// The template with the scripts and the font in, and the engine's and the data's places still
/// empty. What goes there has no `<` of its own but in its script tags, so the checks for files
/// left outside the page need not read it.
fn page_body(viewer: &Viewer) -> anyhow::Result<String> {
    let normalized = viewer.template.replace("\r\n", "\n");
    let mut src = normalized
        .strip_prefix("<meta charset=\"utf-8\">\n")
        .unwrap_or(&normalized)
        .to_string();
    let preconnect = Regex::new(r#"<link rel="preconnect"[^>]*>\n"#).expect("static pattern");
    src = preconnect.replace_all(&src, "").into_owned();
    let fonts_css =
        Regex::new(r#"<link rel="stylesheet" href="https://fonts\.googleapis\.com[^>]*>\n"#)
            .expect("static pattern");
    src = fonts_css.replace(&src, "").into_owned();
    swap(
        &mut src,
        "<style>\n",
        &format!("<style>\n{}\n", font_faces()),
        "style",
    )?;
    swap(
        &mut src,
        r#"<script src="dist/engine.js"></script>"#,
        &format!(
            "<script>/* viewer/dist/engine.js */\n{}\n</script>",
            viewer.engine
        ),
        "engine.js",
    )?;
    swap(
        &mut src,
        r#"<script src="dist/app.js"></script>"#,
        &format!(
            "<script>/* viewer/dist/app.js */\n{}\n</script>",
            viewer.app
        ),
        "app.js",
    )?;

    let external = Regex::new(r#"<(?:script|link|img)[^>]+(?:src|href)="https?:[^"]+""#)
        .expect("static pattern");
    let found: Vec<&str> = external.find_iter(&src).map(|m| m.as_str()).collect();
    if !found.is_empty() {
        bail!("external resource left in the page: {}", found.join(", "));
    }
    let leftover = Regex::new(r#"<script[^>]+src="[^"]+""#).expect("static pattern");
    let found: Vec<&str> = leftover.find_iter(&src).map(|m| m.as_str()).collect();
    if !found.is_empty() {
        bail!("script file not inlined: {}", found.join(", "));
    }

    Ok(src.replacen(
        r#"<header class="top">"#,
        "</head>\n<body>\n<header class=\"top\">",
        1,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_length_includes_explicit_nulls_in_the_input() {
        let mut data: Value =
            serde_json::from_str(include_str!("../../../fixtures/strata/atlas-data.json")).unwrap();
        data["noCode"] = Value::Null;
        let prepared = prepare(&data, Encoding::Packed).unwrap();
        assert_eq!(prepared.raw_len, serde_json::to_vec(&data).unwrap().len());
    }

    #[test]
    fn reusing_the_json_buffer_preserves_both_packed_scripts() {
        let text = include_str!("../../../fixtures/strata/atlas-data.json");
        let atlas = atlas_model::Atlas::from_json(text).unwrap();
        let tag = |atlas: &atlas_model::Atlas, metadata| {
            let mut html = String::new();
            packed_data(atlas, Level::Smallest, metadata).push_to(&mut html);
            html
        };
        let expected = tag(&atlas, None);
        let prepared = Prepared::packed_from_json(atlas, 0, text.to_owned());
        let PreparedData::Packed(atlas, metadata) = prepared.data else {
            panic!("expected packed records");
        };
        assert!(metadata.is_some());
        assert_eq!(tag(&atlas, metadata), expected);
    }

    #[test]
    fn crlf_template_packs_the_same_bytes_as_lf() {
        let data: Value = serde_json::from_str(
            &std::fs::read_to_string(
                Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/strata/atlas-data.json"),
            )
            .expect("strata fixture"),
        )
        .expect("json");
        let lf_tpl = assets::TEMPLATE.replace("\r\n", "\n");
        let crlf_tpl = lf_tpl.replace('\n', "\r\n");
        let make = |tpl: String| Viewer {
            template: Cow::Owned(tpl),
            engine: Cow::Borrowed(assets::ENGINE),
            app: Cow::Borrowed(assets::APP),
            wasm: Engine::Packed(assets::WASM_GZ),
        };
        let lf_viewer = make(lf_tpl);
        let crlf_viewer = make(crlf_tpl);
        for enc in [Encoding::Packed, Encoding::Json] {
            let a = pack(&lf_viewer, &data, enc).expect("lf pack");
            let b = pack(&crlf_viewer, &data, enc).expect("crlf pack");
            assert_eq!(a.html.as_bytes(), b.html.as_bytes(), "{}", enc.as_str());
        }
    }
}
