//! One offline HTML file: viewer template + engine script + WebAssembly engine + screen script +
//! atlas data + fonts. The engine files come from viewer/dist/ (scripts/build-viewer.sh).
//! `repo-atlas pack` and the desktop app (desktop/) both make their pages here.

use anyhow::{Context, bail};
use atlas_model::packed::CODE_CHUNK;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use flate2::{Compression, GzBuilder};
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;
use std::borrow::Cow;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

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
    pub const WASM: &[u8] = include_bytes!("../../../viewer/dist/atlas.wasm");
    pub const MONO: &[u8] = include_bytes!("../../../vendor/fonts/JetBrainsMono-latin.woff2");
}

/// The viewer sources: the copy built into the binary, or a template under development.
pub struct Viewer {
    template: Cow<'static, str>,
    engine: Cow<'static, str>,
    app: Cow<'static, str>,
    wasm: Cow<'static, [u8]>,
}

impl Viewer {
    pub fn embedded() -> Self {
        Self {
            template: Cow::Borrowed(assets::TEMPLATE),
            engine: Cow::Borrowed(assets::ENGINE),
            app: Cow::Borrowed(assets::APP),
            wasm: Cow::Borrowed(assets::WASM),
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
            wasm: Cow::Owned(read(&dist.join("atlas.wasm"))?),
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

/// How hard gzip works. `repo-atlas pack` makes a file to keep and send, so it takes the
/// smallest; the desktop app packs each time it opens a file, so it takes the quickest.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    Smallest,
    Quickest,
}

/// gzip with a fixed header (no file name, mtime 0) so the same data always packs to the same bytes.
fn gzip(bytes: &[u8], level: Level) -> Vec<u8> {
    let mut enc = gzip_writer(level);
    enc.write_all(bytes).expect("writing to memory");
    enc.finish().expect("writing to memory")
}

/// The encoder [`gzip`] writes into, for input that comes in parts.
fn gzip_writer(level: Level) -> flate2::write::GzEncoder<Vec<u8>> {
    let level = match level {
        Level::Smallest => Compression::best(),
        Level::Quickest => Compression::fast(),
    };
    GzBuilder::new()
        .mtime(0)
        .operating_system(3)
        .write(Vec::new(), level)
}

fn swap(src: &mut String, from: &str, to: &str, what: &str) -> anyhow::Result<()> {
    if !src.contains(from) {
        bail!("template: {what} 자리를 찾지 못함");
    }
    *src = src.replacen(from, to, 1);
    Ok(())
}

/// Each code chunk (atlas_model::packed::code_chunks: [`CODE_CHUNK`] functions in record order)
/// gzip'd and in base64, on the machine's threads: each chunk is packed by itself, so the result
/// is the same as packing them one after another.
fn code_chunks_gz(atlas: &atlas_model::Atlas, level: Level) -> Vec<(usize, String)> {
    let functions: Vec<&atlas_model::schema::Function> =
        atlas_model::packed::functions_in_order(atlas).collect();
    let chunks: Vec<&[&atlas_model::schema::Function]> = functions.chunks(CODE_CHUNK).collect();
    let one = |c: &[&atlas_model::schema::Function]| {
        let mut code = Vec::with_capacity(c.iter().map(|f| f.code.len()).sum());
        for f in c {
            code.extend_from_slice(f.code.as_bytes());
        }
        let gz = gzip(&code, level);
        (gz.len(), BASE64.encode(&gz))
    };
    // Each worker needs its own gzip state and scratch space. Give it several
    // chunks to amortize that cost. The structure compresses serially alongside
    // these chunks, so a smaller pool can still finish before the structure.
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .clamp(1, chunks.len().div_ceil(8).max(1));
    if threads == 1 {
        return chunks.into_iter().map(one).collect();
    }
    let next = AtomicUsize::new(0);
    let mut done: Vec<(usize, (usize, String))> = std::thread::scope(|s| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                s.spawn(|| {
                    let mut mine = Vec::new();
                    loop {
                        let k = next.fetch_add(1, Ordering::Relaxed);
                        let Some(c) = chunks.get(k) else { break mine };
                        mine.push((k, one(c)));
                    }
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().expect("a gzip thread"))
            .collect()
    });
    done.sort_unstable_by_key(|(k, _)| *k);
    done.into_iter().map(|(_, c)| c).collect()
}

/// The two script elements and how many bytes went into them. Compress the columns
/// alongside the code chunks. If preparation didn't already serialize the metadata,
/// do that on a worker while the string table goes into gzip.
fn packed_tag(
    atlas: &atlas_model::Atlas,
    level: Level,
    metadata: Option<Vec<u8>>,
) -> anyhow::Result<(String, usize)> {
    let (s, chunks) = std::thread::scope(|sc| {
        let chunks = sc.spawn(|| code_chunks_gz(atlas, level));
        let rest = metadata.ok_or_else(|| sc.spawn(|| atlas_model::packed::rest(atlas)));
        let mut enc = gzip_writer(level);
        atlas_model::packed::structure_into(
            atlas,
            || rest.unwrap_or_else(|worker| worker.join().expect("the JSON part")),
            &mut enc,
        )
        .expect("writing to memory");
        let s = enc.finish().expect("writing to memory");
        (s, chunks.join().expect("the code chunks"))
    });
    let tag = format!(
        "{}\n{}",
        format_args!(
            r#"<script id="atlas-data" type="application/octet-stream" data-encoding="packed+gzip+base64">{}</script>"#,
            BASE64.encode(&s)
        ),
        format_args!(
            r#"<script id="atlas-code" type="application/octet-stream" data-encoding="chunks+gzip+base64">{}</script>"#,
            chunks
                .iter()
                .map(|(_, b)| b.as_str())
                .collect::<Vec<_>>()
                .join(".")
        ),
    );
    let c: usize = chunks.iter().map(|(n, _)| n).sum();
    Ok((tag, s.len() + c))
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
        let (tag, embedded) = match data {
            PreparedData::Packed(atlas, metadata) => packed_tag(&atlas, Level::Smallest, metadata)?,
            PreparedData::Json(minified) => (
                format!(
                    r#"<script id="atlas-data" type="application/json">{}</script>"#,
                    minified.replace('<', LT_ESCAPE)
                ),
                minified.len(),
            ),
        };
        Ok::<_, E>((raw_len, tag, embedded))
    });
    let (raw_len, tag, embedded) = made?;
    Ok(Packed {
        html: page(viewer, &tag, &wasm)?,
        raw_len,
        gzip_len: embedded,
    })
}

/// `f` with the engine gzip'd on another thread meanwhile.
fn beside<T>(viewer: &Viewer, level: Level, f: impl FnOnce() -> T) -> (Vec<u8>, T) {
    std::thread::scope(|s| {
        let wasm = s.spawn(|| gzip(&viewer.wasm, level));
        let t = f();
        (wasm.join().expect("the engine gzip"), t)
    })
}

/// A page for data already read, in the packed form.
pub fn pack_atlas(
    viewer: &Viewer,
    atlas: &atlas_model::Atlas,
    level: Level,
) -> anyhow::Result<String> {
    let (wasm, made) = beside(viewer, level, || packed_tag(atlas, level, None));
    let (tag, _) = made?;
    page(viewer, &tag, &wasm)
}

/// The page with `tag` (the data script elements) in the data's place and `wasm` (the engine,
/// gzip'd) in the engine's.
fn page(viewer: &Viewer, tag: &str, wasm: &[u8]) -> anyhow::Result<String> {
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
    swap(
        &mut src,
        r#"<script id="atlas-wasm" type="application/octet-stream"></script>"#,
        &format!(
            r#"<script id="atlas-wasm" type="application/octet-stream" data-encoding="gzip+base64">{}</script>"#,
            BASE64.encode(wasm)
        ),
        "atlas-wasm",
    )?;

    swap(
        &mut src,
        r#"<script id="atlas-data" type="application/json">__ATLAS_DATA__</script>"#,
        tag,
        "atlas-data",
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

    let body = src.replacen(
        r#"<header class="top">"#,
        "</head>\n<body>\n<header class=\"top\">",
        1,
    );
    let html = format!(
        "<!doctype html>\n<html lang=\"ko\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1, viewport-fit=cover\">\n<style>body{{margin:0}}[hidden]{{display:none!important}}</style>\n{body}\n</body>\n</html>\n"
    );
    Ok(html)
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
        let expected = packed_tag(&atlas, Level::Smallest, None).unwrap();
        let prepared = Prepared::packed_from_json(atlas, 0, text.to_owned());
        let PreparedData::Packed(atlas, metadata) = prepared.data else {
            panic!("expected packed records");
        };
        assert!(metadata.is_some());
        assert_eq!(
            packed_tag(&atlas, Level::Smallest, metadata).unwrap(),
            expected
        );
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
            wasm: Cow::Borrowed(assets::WASM),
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
