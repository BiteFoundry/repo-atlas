//! One offline HTML file: viewer template + engine script + WebAssembly engine + screen script +
//! atlas data + fonts. The engine files come from viewer/dist/ (scripts/build-viewer.sh).
//! `repo-atlas pack` and the desktop app (desktop/) both make their pages here.

use anyhow::{Context, bail};
use atlas_model::Atlas;
use atlas_model::packed::CODE_CHUNK;
use atlas_model::schema::Function;
use base64::Engine as _;
use base64::engine::general_purpose;
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;
use std::borrow::Cow;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::ops::Range;
use std::path::Path;
use std::sync::Mutex;

mod gzip;

pub use gzip::Level;
use gzip::{Packer, gzip};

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
    /// with `\n` line ends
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
    fn new(
        template: Cow<'static, str>,
        engine: Cow<'static, str>,
        app: Cow<'static, str>,
        wasm: Engine,
    ) -> Self {
        let template = if template.contains("\r\n") {
            Cow::Owned(template.replace("\r\n", "\n"))
        } else {
            template
        };
        Self {
            template,
            engine,
            app,
            wasm,
        }
    }

    pub fn embedded() -> Self {
        Self::new(
            Cow::Borrowed(assets::TEMPLATE),
            Cow::Borrowed(assets::ENGINE),
            Cow::Borrowed(assets::APP),
            Engine::Packed(assets::WASM_GZ),
        )
    }

    /// Reads a template and the dist/ next to it (engine.js, app.js, atlas.wasm).
    pub fn from_file(template: &Path) -> anyhow::Result<Self> {
        let dist = template.parent().unwrap_or(Path::new(".")).join("dist");
        let read =
            |p: &Path| std::fs::read(p).with_context(|| format!("{} 읽기 실패", p.display()));
        let text = |p: &Path| -> anyhow::Result<String> {
            String::from_utf8(read(p)?).with_context(|| format!("{} UTF-8 아님", p.display()))
        };
        Ok(Self::new(
            Cow::Owned(text(template)?),
            Cow::Owned(text(&dist.join("engine.js"))?),
            Cow::Owned(text(&dist.join("app.js"))?),
            Engine::Raw(read(&dist.join("atlas.wasm"))?),
        ))
    }
}

pub struct Packed<'v> {
    pub page: Page<'v>,
    /// the data as minified JSON
    pub raw_len: usize,
    /// what went into the page before base64 (all of it for json)
    pub gzip_len: usize,
}

impl Packed<'_> {
    /// `464 KB  (데이터 원본 62 KB, 넣은 크기 16 KB, 넣은 방식 packed)`
    pub fn summary(&self, encoding: Encoding) -> String {
        let kb = |n: usize| format!("{} KB", (n as f64 / 1024.0).round());
        format!(
            "{}  (데이터 원본 {}, 넣은 크기 {}, 넣은 방식 {})",
            kb(self.page.len()),
            kb(self.raw_len),
            kb(self.gzip_len),
            encoding.as_str()
        )
    }
}

const FONT_FACE: &str = "@font-face{font-family:'JetBrains Mono';font-style:normal;font-weight:400 600;font-display:swap;src:url(data:font/woff2;base64,";
const LATIN: &str = "U+0000-00FF, U+0131, U+0152-0153, U+02BB-02BC, U+02C6, U+02DA, U+02DC, U+0304, U+0308, U+0329, U+2000-206F, U+20AC, U+2122, U+2191, U+2193, U+2212, U+2215, U+FEFF, U+FFFD";
/// What `<` becomes inside the plain JSON data tag, so the data cannot close the script element.
const LT_ESCAPE: &str = concat!("\\", "u003c");

/// What goes into the page's data script elements.
enum DataTag {
    Packed {
        structure: Vec<u8>,
        /// each code chunk (atlas_model::packed::code_chunks) gzip'd, in record order
        code: Vec<u8>,
        /// where each is in `code`
        chunks: Vec<Range<usize>>,
    },
    /// minified
    Json(String),
}

impl DataTag {
    /// What went into the page before base64.
    fn embedded_len(&self) -> usize {
        match self {
            Self::Packed {
                structure, chunks, ..
            } => structure.len() + chunks.iter().map(Range::len).sum::<usize>(),
            Self::Json(minified) => minified.len(),
        }
    }

    /// How many bytes [`Self::write_to`] writes.
    fn len(&self) -> usize {
        match self {
            Self::Packed {
                structure, chunks, ..
            } => {
                let chunks_len: usize = chunks.iter().map(|c| base64_len(c.len())).sum();
                STRUCTURE_OPEN.len()
                    + base64_len(structure.len())
                    + CODE_OPEN.len()
                    + chunks_len
                    + chunks.len().saturating_sub(1)
                    + SCRIPT_END.len()
            }
            Self::Json(minified) => {
                let escaped = minified.matches('<').count();
                JSON_OPEN.len()
                    + minified.len()
                    + escaped * (LT_ESCAPE.len() - 1)
                    + SCRIPT_END.len()
            }
        }
    }

    fn write_to(&self, out: &mut impl Write) -> std::io::Result<()> {
        match self {
            Self::Packed {
                structure,
                code,
                chunks,
            } => {
                out.write_all(STRUCTURE_OPEN.as_bytes())?;
                write_base64(structure, out)?;
                out.write_all(CODE_OPEN.as_bytes())?;
                for (k, chunk) in chunks.iter().enumerate() {
                    if k > 0 {
                        out.write_all(b".")?;
                    }
                    write_base64(&code[chunk.clone()], out)?;
                }
            }
            Self::Json(minified) => {
                out.write_all(JSON_OPEN.as_bytes())?;
                for (i, part) in minified.split('<').enumerate() {
                    if i > 0 {
                        out.write_all(LT_ESCAPE.as_bytes())?;
                    }
                    out.write_all(part.as_bytes())?;
                }
            }
        }
        out.write_all(SCRIPT_END.as_bytes())
    }
}

const JSON_OPEN: &str = r#"<script id="atlas-data" type="application/json">"#;
const STRUCTURE_OPEN: &str = r#"<script id="atlas-data" type="application/octet-stream" data-encoding="packed+gzip+base64">"#;
const CODE_OPEN: &str = concat!(
    "</script>\n",
    r#"<script id="atlas-code" type="application/octet-stream" data-encoding="chunks+gzip+base64">"#
);
const SCRIPT_END: &str = "</script>";

fn base64_len(len: usize) -> usize {
    len.div_ceil(3) * 4
}

/// The standard alphabet, by the processor's vector instructions where it has them.
fn base64() -> impl base64::Engine {
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    return base64::engine::Simd::standard(general_purpose::PAD);
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    general_purpose::STANDARD
}

fn write_base64(bytes: &[u8], out: &mut impl Write) -> std::io::Result<()> {
    let base64 = base64();
    let mut text = [0; 16 * 1024];
    // Whole groups of three bytes, so that only the last piece is padded.
    for piece in bytes.chunks(text.len() / 4 * 3) {
        let n = base64
            .encode_slice(piece, &mut text)
            .expect("four characters for three bytes");
        out.write_all(&text[..n])?;
    }
    Ok(())
}

/// One code chunk to pack.
struct Task<'a> {
    functions: &'a [&'a Function],
    out: &'a mut [u8],
    /// how much of `out` the packed chunk takes
    len: &'a mut usize,
}

/// The atlas compressed: the code chunks on worker threads, and the structure on this one. Each
/// chunk ([`CODE_CHUNK`] functions) is packed by itself, so the result is the same as packing them
/// one after another. If preparation didn't already serialize the metadata, do that on a worker
/// while the string table goes into gzip.
///
/// The workers don't allocate. A new thread's allocations take fresh pages from the system,
/// however much this thread has let go of by now, so it makes the compressors. They and the
/// workers use the room after the metadata: its buffer once held the whole JSON file.
fn packed_data(atlas: &Atlas, level: Level, metadata: Option<Vec<u8>>) -> DataTag {
    let functions: Vec<&Function> = atlas_model::packed::functions_in_order(atlas).collect();
    let chunks: Vec<&[&Function]> = functions.chunks(CODE_CHUNK).collect();
    let code_lens = chunks.iter().map(|c| c.iter().map(|f| f.code.len()).sum());
    let code_lens: Vec<usize> = code_lens.collect();
    let rooms: Vec<usize> = code_lens.iter().map(|n| Packer::bound(*n)).collect();
    let mut lens = vec![0; chunks.len()];
    // Each worker needs its own gzip state and scratch space. Give it several chunks to amortize
    // that cost. The structure compresses serially alongside these chunks, so a smaller pool can
    // still finish before the structure.
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(chunks.len().div_ceil(8));
    let scratch_len = code_lens.iter().max().map_or(0, |n| *n);

    // The metadata, then room for each packed chunk, then for the structure's compressor, and for
    // each worker's compressor and its scratch space.
    let made = metadata.is_some();
    let mut buffer = metadata.unwrap_or_default();
    let json_len = buffer.len();
    let room_len: usize = rooms.iter().sum();
    let memory_len = Packer::memory(level);
    let work_len = memory_len + threads * (memory_len + scratch_len);
    buffer.resize(json_len + room_len + work_len, 0);
    let (json, mut free) = buffer.split_at_mut(json_len);
    let json = &*json;
    let mut tasks = Vec::with_capacity(chunks.len());
    for ((functions, room), len) in chunks.iter().zip(&rooms).zip(&mut lens) {
        let (out, rest) = free.split_at_mut(*room);
        free = rest;
        tasks.push(Task {
            functions,
            out,
            len,
        });
    }
    let tasks = Mutex::new(tasks.into_iter());
    let mut packer = |room| {
        let memory;
        (memory, free) = std::mem::take(&mut free).split_at_mut(memory_len);
        Packer::new(level, memory, room)
    };
    // Most of the structure is JSON, which packs to well under a quarter, and code to under half.
    let mut structure_packer = packer(json_len / 4);
    let packers: Vec<Packer> = (0..threads).map(|_| packer(scratch_len / 2)).collect();
    let structure = std::thread::scope(|s| {
        for mut packer in packers {
            let scratch;
            (scratch, free) = free.split_at_mut(scratch_len);
            let tasks = &tasks;
            s.spawn(move || {
                let next = || tasks.lock().expect("a gzip thread").next();
                while let Some(t) = next() {
                    let mut end = 0;
                    for f in t.functions {
                        let start = end;
                        end += f.code.len();
                        scratch[start..end].copy_from_slice(f.code.as_bytes());
                    }
                    let packed = packer.pack(&scratch[..end]);
                    t.out[..packed.len()].copy_from_slice(packed);
                    *t.len = packed.len();
                }
            });
        }
        let rest = (!made).then(|| s.spawn(|| atlas_model::packed::rest(atlas)));
        atlas_model::packed::structure_into(
            atlas,
            || match rest {
                Some(worker) => Cow::Owned(worker.join().expect("the JSON part")),
                None => Cow::Borrowed(json),
            },
            &mut structure_packer,
        )
        .expect("writing to memory");
        structure_packer.finish()
    });
    drop(tasks);

    let mut at = json_len;
    let chunks = lens.iter().zip(&rooms).map(|(len, room)| {
        let start = at;
        at += room;
        start..start + len
    });
    DataTag::Packed {
        structure,
        chunks: chunks.collect(),
        code: buffer,
    }
}

/// The page `repo-atlas pack` writes.
pub fn pack<'v>(
    viewer: &'v Viewer,
    data: &Value,
    encoding: Encoding,
) -> anyhow::Result<Packed<'v>> {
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
    pub fn packed_from_json(mut atlas: atlas_model::Atlas, raw_len: usize, text: String) -> Self {
        let metadata = atlas_model::packed::rest_in(&mut atlas, text.into_bytes());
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
pub fn pack_prepared(viewer: &Viewer, prepared: Prepared) -> anyhow::Result<Packed<'_>> {
    pack_with(viewer, || Ok(prepared))
}

/// Compress the viewer while the caller loads and checks the data. The preparation
/// callback stays on the calling thread so it can report diagnostics as usual.
pub fn pack_with<E: From<anyhow::Error>>(
    viewer: &Viewer,
    prepare: impl FnOnce() -> Result<Prepared, E>,
) -> Result<Packed<'_>, E> {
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
        raw_len,
        gzip_len: tag.embedded_len(),
        page: Page::new(viewer, wasm, tag)?,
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
    Ok(Page::new(viewer, wasm, tag)?.html())
}

const WASM_SLOT: &str = r#"<script id="atlas-wasm" type="application/octet-stream"></script>"#;
const DATA_SLOT: &str =
    r#"<script id="atlas-data" type="application/json">__ATLAS_DATA__</script>"#;
const WASM_OPEN: &str =
    r#"<script id="atlas-wasm" type="application/octet-stream" data-encoding="gzip+base64">"#;

const HEAD: &str = "<!doctype html>\n<html lang=\"ko\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1, viewport-fit=cover\">\n<style>body{margin:0}[hidden]{display:none!important}</style>\n";
const TAIL: &str = "\n</body>\n</html>\n";

/// What a page is put together from, in order.
enum Part<'v> {
    Text(&'v str),
    Base64(&'v [u8]),
    /// the engine, gzip'd, as base64
    Wasm,
    /// the data's script elements
    Data,
}

/// The finished page. None of it is copied together: the viewer's files stay where they are, the
/// engine and the data as they were packed, and the text of the page is made while it is written.
pub struct Page<'v> {
    parts: Vec<Part<'v>>,
    wasm: Cow<'static, [u8]>,
    tag: DataTag,
}

impl<'v> Page<'v> {
    /// The template with the font, the scripts, `wasm` (the engine, gzip'd) and `tag` in.
    fn new(viewer: &'v Viewer, wasm: Cow<'static, [u8]>, tag: DataTag) -> anyhow::Result<Self> {
        use Part::{Base64, Data, Text, Wasm};

        let template: &str = &viewer.template;
        let template = template
            .strip_prefix("<meta charset=\"utf-8\">\n")
            .unwrap_or(template);
        let mut page = Self {
            parts: vec![Text(template)],
            wasm,
            tag,
        };
        while page.replace(|text| link_line(text, PRECONNECT), []) {}
        page.replace(|text| link_line(text, WEB_FONTS), []);
        page.swap(
            "<style>\n",
            [
                Text("<style>\n"),
                Text(FONT_FACE),
                Base64(assets::MONO),
                Text(") format('woff2');unicode-range:"),
                Text(LATIN),
                Text("}\n"),
            ],
            "style",
        )?;
        page.swap(
            r#"<script src="dist/engine.js"></script>"#,
            [
                Text("<script>/* viewer/dist/engine.js */\n"),
                Text(&viewer.engine),
                Text("\n</script>"),
            ],
            "engine.js",
        )?;
        page.swap(
            r#"<script src="dist/app.js"></script>"#,
            [
                Text("<script>/* viewer/dist/app.js */\n"),
                Text(&viewer.app),
                Text("\n</script>"),
            ],
            "app.js",
        )?;
        // The files built into the binary don't change: a test checks them.
        if !matches!(viewer.template, Cow::Borrowed(_)) {
            page.check_offline()?;
        }
        let header = r#"<header class="top">"#;
        page.replace(find(header), [Text("</head>\n<body>\n"), Text(header)]);
        page.swap(
            WASM_SLOT,
            [Text(WASM_OPEN), Wasm, Text(SCRIPT_END)],
            "atlas-wasm",
        )?;
        page.swap(DATA_SLOT, [Data], "atlas-data")?;
        page.parts.insert(0, Text(HEAD));
        page.parts.push(Text(TAIL));
        Ok(page)
    }

    /// Puts `with` in the place of the first text `find` finds; false when there is none.
    fn replace<const N: usize>(
        &mut self,
        find: impl Fn(&str) -> Option<Range<usize>>,
        with: [Part<'v>; N],
    ) -> bool {
        let found = self.parts.iter().enumerate().find_map(|(k, part)| {
            let Part::Text(text) = *part else {
                return None;
            };
            find(text).map(|at| (k, text, at))
        });
        let Some((k, text, at)) = found else {
            return false;
        };
        let before = std::iter::once(Part::Text(&text[..at.start]));
        let after = std::iter::once(Part::Text(&text[at.end..]));
        self.parts.splice(k..=k, before.chain(with).chain(after));
        true
    }

    fn swap<const N: usize>(
        &mut self,
        from: &str,
        to: [Part<'v>; N],
        what: &str,
    ) -> anyhow::Result<()> {
        if !self.replace(find(from), to) {
            bail!("template: {what} 자리를 찾지 못함");
        }
        Ok(())
    }

    /// The page works without a network and without files beside it. (No tag goes across parts:
    /// what is put in is a script or a style of its own.)
    fn check_offline(&self) -> anyhow::Result<()> {
        let found = |pattern: &str| {
            let pattern = Regex::new(pattern).expect("static pattern");
            let texts = self.parts.iter().filter_map(|part| match part {
                Part::Text(text) => Some(*text),
                _ => None,
            });
            texts
                .flat_map(|text| pattern.find_iter(text).map(|m| m.as_str()))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let external = found(r#"<(?:script|link|img)[^>]+(?:src|href)="https?:[^"]+""#);
        if !external.is_empty() {
            bail!("external resource left in the page: {external}");
        }
        let leftover = found(r#"<script[^>]+src="[^"]+""#);
        if !leftover.is_empty() {
            bail!("script file not inlined: {leftover}");
        }
        Ok(())
    }

    /// How many bytes [`Self::write_to`] writes.
    #[allow(clippy::len_without_is_empty, reason = "a page is never empty")]
    pub fn len(&self) -> usize {
        let len = |part: &Part| match part {
            Part::Text(text) => text.len(),
            Part::Base64(bytes) => base64_len(bytes.len()),
            Part::Wasm => base64_len(self.wasm.len()),
            Part::Data => self.tag.len(),
        };
        self.parts.iter().map(len).sum()
    }

    pub fn write_to(&self, out: &mut impl Write) -> std::io::Result<()> {
        for part in &self.parts {
            match part {
                Part::Text(text) => out.write_all(text.as_bytes())?,
                Part::Base64(bytes) => write_base64(bytes, out)?,
                Part::Wasm => write_base64(&self.wasm, out)?,
                Part::Data => self.tag.write_to(out)?,
            }
        }
        Ok(())
    }

    pub fn write_file(&self, path: &Path) -> std::io::Result<()> {
        let mut file = BufWriter::with_capacity(64 * 1024, File::create(path)?);
        self.write_to(&mut file)?;
        file.flush()
    }

    pub fn html(&self) -> String {
        let mut html = Vec::with_capacity(self.len());
        self.write_to(&mut html).expect("writing to memory");
        String::from_utf8(html).expect("every part is text")
    }
}

fn find(slot: &str) -> impl Fn(&str) -> Option<Range<usize>> {
    move |text| text.find(slot).map(|at| at..at + slot.len())
}

const PRECONNECT: &str = r#"<link rel="preconnect""#;
const WEB_FONTS: &str = r#"<link rel="stylesheet" href="https://fonts.googleapis.com"#;

/// The first tag in `text` that begins with `open` and ends its line, with the line end.
fn link_line(text: &str, open: &str) -> Option<Range<usize>> {
    text.match_indices(open).find_map(|(start, _)| {
        let end = start + text[start..].find('>')? + 1;
        text[end..].starts_with('\n').then_some(start..end + 1)
    })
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
            let tag = packed_data(atlas, Level::Smallest, metadata);
            let mut html = Vec::new();
            tag.write_to(&mut html).unwrap();
            assert_eq!(html.len(), tag.len());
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
    fn a_packer_used_again_makes_the_bytes_of_gzip() {
        let mut state = 1u32;
        let noise: Vec<u8> = std::iter::repeat_with(|| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u8
        })
        .take(300_000)
        .collect();
        // long enough for the steps of the encoder to show in the bytes
        let data = include_str!("../../../fixtures/strata/atlas-data.json");
        let text = [assets::APP, data, assets::TEMPLATE, assets::ENGINE, data].concat();
        let text = text.as_bytes();
        for level in [Level::Smallest, Level::Quickest] {
            let mut memory = vec![0xaa; Packer::memory(level)];
            let mut packer = Packer::new(level, &mut memory, 0);
            // and in pieces, for blocks of many shapes
            let inputs = [text, &[], &noise, b"a", &text[..100]];
            for input in inputs.into_iter().chain(text.chunks(1500)) {
                let packed = packer.pack(input);
                assert_eq!(packed, gzip(input, level), "{} bytes", input.len());
                assert!(packed.len() <= Packer::bound(input.len()));
            }
        }
    }

    #[test]
    fn the_smallest_level_makes_the_bytes_of_zlib_from_any_parts() {
        let mut state = 7u32;
        let mut random = |below: usize| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            // the high bits: the low ones soon repeat
            ((state as usize >> 12) * below) >> 20
        };
        // one distance only, and more places to look at than a search does
        let mut inputs = vec![b"ab".repeat(20_000)];
        inputs.push((0..60_000).map(|_| random(2) as u8).collect());
        // the only match is as far back as there can be, where the window moves on
        for at in [65_273, 65_274] {
            let mut input = vec![0; at];
            input.extend(1..17);
            input.copy_within(at.., at - 32_506);
            inputs.push(input);
        }
        for len in [3, 4, 261, 262, 263, 65_536, 65_537, 150_000] {
            let mut input = Vec::new();
            while input.len() < len {
                let n = random(400) + 1;
                let far = [random(300) + 1, 32_503 + random(6)][random(2)];
                match input.len().checked_sub(far) {
                    Some(at) if random(3) > 0 => (at..at + n).for_each(|i| input.push(input[i])),
                    _ if random(2) > 0 => input.extend((0..n).map(|_| random(256) as u8)),
                    _ => input.resize(input.len() + n, random(256) as u8),
                }
            }
            input.truncate(len);
            inputs.push(input);
        }
        for (i, input) in inputs.iter().enumerate() {
            let mut memory = vec![0xaa; Packer::memory(Level::Smallest)];
            let mut packer = Packer::new(Level::Smallest, &mut memory, 0);
            let mut rest = &input[..];
            while !rest.is_empty() {
                let (part, after) = rest.split_at(rest.len().min(random(9000) + 1));
                packer.write_all(part).unwrap();
                rest = after;
            }
            assert_eq!(packer.finish(), gzip(input, Level::Smallest), "input {i}");
        }
    }

    fn small_viewer(template: &str) -> Viewer {
        Viewer::new(
            Cow::Owned(template.to_owned()),
            Cow::Borrowed("engine()"),
            Cow::Borrowed("app()"),
            Engine::Raw(b"wasm".to_vec()),
        )
    }

    const SMALL_TEMPLATE: &str = r#"<meta charset="utf-8">
<link rel="preconnect" href="https://a">
<link rel="preconnect" href="b"><i>
<link rel="preconnect" href="https://c">
<link rel="stylesheet" href="https://fonts.googleapis.com/css2">
<style>
p{}</style>
<header class="top"></header>
<script id="atlas-data" type="application/json">__ATLAS_DATA__</script>
<script id="atlas-wasm" type="application/octet-stream"></script>
<script src="dist/engine.js"></script>
<script src="dist/app.js"></script>
"#;

    #[test]
    fn a_page_has_the_files_and_the_data_in_their_places() {
        let viewer = small_viewer(SMALL_TEMPLATE);
        let tag = DataTag::Json(r#"["</script>"]"#.to_owned());
        let page = Page::new(&viewer, Cow::Borrowed(b"gzip"), tag).unwrap();
        let html = page.html();
        assert_eq!(html.len(), page.len());
        let font = base64::Engine::encode(&general_purpose::STANDARD, assets::MONO);
        let expected = format!(
            r#"{HEAD}<link rel="preconnect" href="b"><i>
<style>
{FONT_FACE}{font}) format('woff2');unicode-range:{LATIN}}}
p{{}}</style>
</head>
<body>
<header class="top"></header>
<script id="atlas-data" type="application/json">["{LT_ESCAPE}/script>"]</script>
<script id="atlas-wasm" type="application/octet-stream" data-encoding="gzip+base64">Z3ppcA==</script>
<script>/* viewer/dist/engine.js */
engine()
</script>
<script>/* viewer/dist/app.js */
app()
</script>
{TAIL}"#
        );
        assert_eq!(html, expected);
    }

    #[test]
    fn a_template_that_needs_other_files_is_refused() {
        let error = |template: &str| {
            let viewer = small_viewer(template);
            let page = Page::new(&viewer, Cow::Borrowed(b""), DataTag::Json(String::new()));
            page.err().expect("an error").to_string()
        };
        let with = |extra: &str| SMALL_TEMPLATE.to_owned() + extra;
        assert_eq!(
            error(&with(r#"<img src="https://a/b.png">"#)),
            r#"external resource left in the page: <img src="https://a/b.png""#
        );
        assert_eq!(
            error(&with(r#"<script src="dist/more.js"></script>"#)),
            r#"script file not inlined: <script src="dist/more.js""#
        );
        assert_eq!(
            error(&SMALL_TEMPLATE.replace("dist/app.js", "app.js")),
            "template: app.js 자리를 찾지 못함"
        );
        assert_eq!(
            error(&SMALL_TEMPLATE.replace("__ATLAS_DATA__", "")),
            "template: atlas-data 자리를 찾지 못함"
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
        let make = |tpl: String| {
            Viewer::new(
                Cow::Owned(tpl),
                Cow::Borrowed(assets::ENGINE),
                Cow::Borrowed(assets::APP),
                Engine::Packed(assets::WASM_GZ),
            )
        };
        let lf_viewer = make(lf_tpl);
        let crlf_viewer = make(crlf_tpl);
        for enc in [Encoding::Packed, Encoding::Json] {
            let a = pack(&lf_viewer, &data, enc).expect("lf pack");
            let b = pack(&crlf_viewer, &data, enc).expect("crlf pack");
            assert_eq!(a.page.html(), b.page.html(), "{}", enc.as_str());
        }
    }
}
