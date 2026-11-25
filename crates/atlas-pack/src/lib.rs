//! One offline HTML file: viewer template + engine script + WebAssembly engine + screen script +
//! atlas data + fonts. The engine files come from viewer/dist/ (scripts/build-viewer.sh).
//! `repo-atlas pack` and the desktop app (desktop/) both make their pages here.

use anyhow::{Context, bail};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use flate2::{Compression, GzBuilder};
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;
use std::borrow::Cow;
use std::io::Write;
use std::path::Path;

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
    pub const GROTESK: &[u8] = include_bytes!("../../../vendor/fonts/SpaceGrotesk-latin.woff2");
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
    [("JetBrains Mono", "400 500", assets::MONO), ("Space Grotesk", "500 600", assets::GROTESK)]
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
    let level = match level {
        Level::Smallest => Compression::best(),
        Level::Quickest => Compression::fast(),
    };
    let mut enc = GzBuilder::new()
        .mtime(0)
        .operating_system(3)
        .write(Vec::new(), level);
    enc.write_all(bytes).expect("writing to memory");
    enc.finish().expect("writing to memory")
}

fn swap(src: &mut String, from: &str, to: &str, what: &str) -> anyhow::Result<()> {
    if !src.contains(from) {
        bail!("template: {what} 자리를 찾지 못함");
    }
    *src = src.replacen(from, to, 1);
    Ok(())
}

/// The data in the packed form: the two script elements and how many bytes went into them.
fn packed_tag(atlas: &atlas_model::Atlas, level: Level) -> anyhow::Result<(String, usize)> {
    let (structure, code) = atlas_model::packed::encode(atlas);
    let (_, lens) = atlas_model::packed::decode(&structure).context("묶은 데이터 확인 실패")?;
    let chunks: Vec<Vec<u8>> = atlas_model::packed::code_chunks(&lens, &code)
        .context("묶은 데이터 확인 실패")?
        .into_iter()
        .map(|c| gzip(c, level))
        .collect();
    let s = gzip(&structure, level);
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
                .map(|c| BASE64.encode(c))
                .collect::<Vec<_>>()
                .join(".")
        ),
    );
    let c: usize = chunks.iter().map(Vec::len).sum();
    Ok((tag, s.len() + c))
}

/// The page `repo-atlas pack` writes.
pub fn pack(viewer: &Viewer, data: &Value, encoding: Encoding) -> anyhow::Result<Packed> {
    let minified = serde_json::to_string(data).context("데이터 직렬화 실패")?;
    let (tag, embedded) = match encoding {
        Encoding::Packed => {
            let atlas = atlas_model::Atlas::deserialize(data).context("데이터 읽기 실패")?;
            packed_tag(&atlas, Level::Smallest)?
        }
        Encoding::Json => (
            format!(
                r#"<script id="atlas-data" type="application/json">{}</script>"#,
                minified.replace('<', LT_ESCAPE)
            ),
            minified.len(),
        ),
    };
    Ok(Packed {
        html: page(viewer, &tag, Level::Smallest)?,
        raw_len: minified.len(),
        gzip_len: embedded,
    })
}

/// A page for data already read, in the packed form.
pub fn pack_atlas(
    viewer: &Viewer,
    atlas: &atlas_model::Atlas,
    level: Level,
) -> anyhow::Result<String> {
    let (tag, _) = packed_tag(atlas, level)?;
    page(viewer, &tag, level)
}

/// The page with `tag` (the data script elements) in the data's place.
fn page(viewer: &Viewer, tag: &str, level: Level) -> anyhow::Result<String> {
    let mut src = viewer
        .template
        .strip_prefix("<meta charset=\"utf-8\">\n")
        .unwrap_or(&viewer.template)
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
            BASE64.encode(gzip(&viewer.wasm, level))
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
