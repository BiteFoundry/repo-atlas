//! Parse cache (C3-1): the result of parsing one translation unit ([`Tu`]) kept on disk, so a
//! file whose compile command and read files did not change is not parsed again, in the next
//! commit of a history or in the next run.
//!
//! - key: the cache format, [`EXTRACT_VERSION`] and libclang's version, the scope's public and
//!   generated paths, the unit's path in the repository, its compile command
//!   and the content of its source file. Paths in the checkout and in the CMake build folder are
//!   written as placeholders, so another checkout of the same commit (a history worktree) hits
//! - an entry is `<first two digits of the key>/<salt16>-<key>.r28`: `salt16` tells the entries of
//!   one format, extraction and libclang from the others' without reading them, so that
//!   [`prune_cache`] can remove those no program reads any more
//! - an entry holds up to [`VARIANTS`] results of the key, each with the files the parse read
//!   (`Tu::includes`, system headers too) and their content hashes. A result is used only when
//!   those hashes and the exclusion status of its checkout dependencies still match, and no file
//!   was added where an `#include` would find it first
//! - an entry is `b"AC28"`, then LZ4 frames (`[u32 raw_len][u32 lz4_len][lz4]`, little-endian): the
//!   variants' read files, ids and heads (`VariantMeta`, postcard) first, then each variant's
//!   `Tu` in the same order: its distinct strings, then the rest with their places among them
//!   (postcard, `worker::encode`). A lookup that misses reads only the first frame, a hit
//!   seeks to its own past the lengths the list gives, a shard (`--shard`) reads none
//! - a unit with an `#include` clang did not find is not stored: a file of that name added later
//!   would change it. With `--cache-errors` it is stored, as is one libclang could not parse, and
//!   only builds with `--cache-errors` read such a result
//!
//! The same inputs give the same `Tu` with or without the cache, so the data does not depend on
//! it (`tests/history.rs` builds every commit both ways).
use crate::parse::{DiagRecord, Scope, Tu, Unit};
use crate::worker::ReplyHead;
use anyhow::{Context, bail};
use atlas_model::fx::{FxBuild, FxHashMap};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::hash::BuildHasher;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

/// What the extraction gives for the same input. The cache outlives a release of the program, so
/// this must be bumped by hand:
/// - `EXTRACT_VERSION`: a unit's result ([`RawTu`]) has other content or another meaning
/// - [`FORMAT`] (with [`FORMAT_NUMBER`] and [`MAGIC`]): the layout of an `.r28` entry or the
///   meaning of a key changes
/// - `shard_gather::FORMAT_VERSION`: the layout of an `SG01` file changes
pub const EXTRACT_VERSION: u32 = 1;
/// The entry layout: see [`EXTRACT_VERSION`] for when to bump it.
const FORMAT: &str = "repo-atlas-cpp-cache/28";
/// The number in [`FORMAT`] and in the entries' extension.
const FORMAT_NUMBER: u32 = 28;
/// What an entry starts with.
const MAGIC: &[u8; 4] = b"AC28";
/// Results kept per key (one source file with the headers of several commits).
pub const VARIANTS: usize = 16;
/// Placeholders for the checkout and the build folder in keys and stored results. A control
/// character no path has.
const ROOT: &str = "\u{1}R";
const BUILD: &str = "\u{1}B";
/// What a worker process keeps of a reply's buffer larger than [`BUF_MAX`] between two results.
const BUF_KEPT: usize = 4 * 1024 * 1024;
const BUF_MAX: usize = 16 * 1024 * 1024;
/// How large a [`Session`]'s buffers may stay between two results, and what is kept of a larger
/// one: a frame or a list, and a result. Sized so ordinary TUs reuse their buffers without
/// per-unit mmap/munmap churn; `drop_bufs` releases all of them before assembly.
const FRAME_BUF: (usize, usize) = (2 * 1024 * 1024, 512 * 1024);
const RESULT_BUF: (usize, usize) = (8 * 1024 * 1024, 4 * 1024 * 1024);

/// The first 16 bytes of the SHA-256 of a file's content (what `atlas_model::hash::file_hash`
/// writes in hex).
type Digest16 = [u8; 16];

/// Content hashes by path; none when the file cannot be read.
type PathHashes = FxHashMap<PathBuf, Option<Digest16>>;

/// [`crate::pch::SearchDirs::shadows_scan`] of files, with placeholders and whether a file uses a
/// computed `#include`, by the hash of the search folders.
type Shadows = FxHashMap<(u64, PathBuf), (Arc<[String]>, bool)>;

/// The same in shards: threads hashing other files do not wait on each other.
struct Hashes(Box<[RwLock<PathHashes>; 16]>);

impl Default for Hashes {
    fn default() -> Self {
        Self(Box::new(std::array::from_fn(|_| RwLock::default())))
    }
}

impl Hashes {
    /// The hash of `path`, from `read` the first time.
    fn get_or(&self, path: &Path, read: impl FnOnce() -> Option<Digest16>) -> Option<Digest16> {
        let shard = &self.0[FxBuild::default().hash_one(path) as usize % self.0.len()];
        if let Some(h) = shard
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(path)
        {
            return *h;
        }
        // read without the lock, so the other threads go on
        let h = read();
        let mut shard = shard.write().unwrap_or_else(PoisonError::into_inner);
        *shard.entry(path.to_path_buf()).or_insert(h)
    }
}

/// The hashes a thread looked up for the session [`Session::id`] names: a unit's headers are mostly
/// those of the units before it, found again without a lock. Another session (another checkout or
/// overlay) starts it over.
#[derive(Default)]
struct Seen {
    id: u64,
    paths: PathHashes,
    /// the same by the path as an entry lists it, so that a file already looked up is matched
    /// without writing its path in this checkout again
    listed: FxHashMap<Box<str>, Option<Digest16>>,
    /// whether there is a file at a path as an entry lists it
    exists: FxHashMap<Box<str>, bool>,
}

impl Seen {
    fn of(&mut self, session: u64) -> &mut Self {
        if self.id != session {
            self.id = session;
            self.paths.clear();
            self.listed.clear();
            self.exists.clear();
        }
        self
    }
}

/// The buffers an entry is read and written through.
#[derive(Default)]
struct Bufs {
    /// a frame as it is in the file
    packed: Vec<u8>,
    /// an entry's list: its variants borrow from it
    list: Vec<u8>,
    /// a result, packed to be written
    result: Vec<u8>,
    /// a result parsed here, as a worker process writes it ([`Session::store`])
    encoded: Vec<u8>,
}

thread_local! {
    static SEEN: RefCell<Seen> = RefCell::default();
}

/// The next [`Session::id`]: none is 0, what [`SEEN`] starts with.
static SESSIONS: AtomicU64 = AtomicU64::new(1);

/// Empties `buf` for its next use, keeping no more than 4 MiB of a large one.
pub(crate) fn trim(buf: &mut Vec<u8>) {
    buf.clear();
    cap(buf, (BUF_MAX, BUF_KEPT));
}

/// Empties `buf` and keeps `kept` bytes of it when it is larger than `max`.
fn cap(buf: &mut Vec<u8>, (max, kept): (usize, usize)) {
    if buf.capacity() > max {
        buf.clear();
        buf.shrink_to(kept);
    }
}

/// The first `len` bytes of `buf`, whatever they are, to be written over.
fn sized(buf: &mut Vec<u8>, len: usize) -> &mut [u8] {
    if buf.len() < len {
        buf.resize(len, 0);
    }
    &mut buf[..len]
}

/// A cache folder opened for one run of `repo-atlas`.
pub struct Cache {
    dir: PathBuf,
    /// what every key starts with: format, extraction, libclang
    salt: String,
    /// [`salt16`] of `salt`
    salt16: String,
    /// the run told of its obsolete entries: a history's builds share the cache and tell once
    noticed: AtomicBool,
    /// content hashes of files outside the checkout and the build folder (system headers),
    /// read once per run
    outside: Hashes,
    /// an entry is read, merged and written under the lock of its key's first byte, so results
    /// of one key are not lost to each other while other keys are written at once
    locks: Box<[Mutex<()>; 64]>,
}

/// What one build did with the cache, for the report.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    /// units whose result came from the cache
    pub hits: usize,
    /// units parsed
    pub parsed: usize,
    /// parsed units stored
    pub stored: usize,
    /// parsed units not stored: an `#include` was not found, or libclang failed
    pub not_stored: usize,
    /// entries in the cache no program reads any more, when the build told of them
    #[serde(default, skip_serializing_if = "crate::report::is_zero_usize")]
    pub obsolete_entries: usize,
}

/// A stored result, unpacked and not decoded: the gather of its unit's run reads it, borrowing the
/// strings it does not keep (`Gather::add_raw`).
pub(crate) struct RawTu {
    /// what `worker::encode` wrote, without its first byte
    pub(crate) bytes: Vec<u8>,
    /// what its placeholders stand for, when it has any
    pub(crate) places: Option<Arc<Placeholders>>,
    /// the unit failed, has errors or misses an `#include`
    pub(crate) bad: bool,
    /// the files its parse read, when the session collects coverage
    pub(crate) includes: Vec<PathBuf>,
}

impl RawTu {
    fn new(bytes: Vec<u8>, places: Option<&Arc<Placeholders>>, bad: bool) -> Self {
        Self {
            bytes,
            places: places.cloned(),
            bad,
            includes: Vec::new(),
        }
    }

    /// The whole result.
    pub(crate) fn decode(self) -> postcard::Result<Tu> {
        let mut tu: Tu = crate::worker::decode_table(&self.bytes, self.places.as_deref())?;
        tu.includes = self.includes;
        Ok(tu)
    }
}

/// A unit's result on its way to its gather: parsed now, or read from the cache.
pub(crate) enum GatheredTu {
    Tu(Box<Tu>),
    Raw(RawTu),
}

#[cfg(test)]
impl GatheredTu {
    pub(crate) fn into_tu(self) -> Tu {
        match self {
            Self::Tu(tu) => *tu,
            Self::Raw(raw) => raw.decode().expect("a stored result"),
        }
    }
}

/// Decodes a FORMAT 28 cached [`Tu`] payload without placeholder restoration (for integration tests).
#[doc(hidden)]
pub fn decode_cached_tu(bytes: &[u8]) -> Result<Tu, String> {
    crate::worker::decode_table(bytes, None).map_err(|e| e.to_string())
}

#[doc(hidden)]
pub use crate::shard_gather::probe as shard_probe;

/// The first frame of an entry lists these, one per stored result, in the order of the frames
/// after. Its paths are borrowed (`&str`) from the list when read.
#[derive(Serialize, Deserialize)]
struct VariantMeta<S = String> {
    /// SHA-256 of `(deps, excluded_deps, shadow_paths)` as postcard: the same read files give the same id
    id: [u8; 32],
    /// what a build counts of the result: a shard hands it on without reading the result
    head: CachedHead,
    /// (file with placeholders, content hash), sorted
    deps: Vec<(S, Digest16)>,
    excluded_deps: Vec<(S, bool)>,
    /// where a new file would be read instead of one of `deps`, with placeholders, sorted
    shadow_paths: Vec<S>,
    /// the lengths of the result's frame. Where it starts follows from the frames before it, so
    /// the frames kept are copied as they are when an entry is written again
    payload_lz4_len: u32,
    payload_raw_len: u32,
    /// a string of the result has a placeholder: the others' are not looked through
    has_placeholders: bool,
}

impl<S> VariantMeta<S> {
    /// The result's frame, lengths and all.
    fn frame_len(&self) -> u64 {
        8 + u64::from(self.payload_lz4_len)
    }
}

/// What a build counts of a stored result ([`ReplyHead`] but the files it read: the list has
/// them), paths written as placeholders.
#[derive(Serialize, Deserialize, Default)]
struct CachedHead {
    #[serde(skip)]
    includes: Vec<PathBuf>,
    file: String,
    error_count: usize,
    errors: Vec<String>,
    diagnostics: Vec<DiagRecord>,
    error_categories: crate::parse::ErrorCategories,
    missing_include: bool,
    failed: Option<String>,
}

impl CachedHead {
    /// The unit failed, has errors or misses an `#include`.
    fn bad(&self) -> bool {
        self.failed.is_some() || self.error_count > 0 || self.missing_include
    }

    fn of(head: &ReplyHead, places: &Placeholders) -> Self {
        Self {
            includes: Vec::new(),
            file: places.generic(&head.file).into_owned(),
            error_count: head.error_count,
            errors: head
                .errors
                .iter()
                .map(|e| places.generic(e).into())
                .collect(),
            diagnostics: diagnostics_with(&head.diagnostics, |s| places.generic(s).into()),
            error_categories: head.error_categories.clone(),
            missing_include: head.missing_include,
            failed: head.failed.as_deref().map(|f| places.generic(f).into()),
        }
    }

    /// The head in this checkout.
    fn reply(&self, places: &Placeholders) -> ReplyHead {
        ReplyHead {
            file: places.concrete(&self.file).into_owned(),
            includes: self.includes.clone(),
            failed: self.failed.as_deref().map(|f| places.concrete(f).into()),
            error_count: self.error_count,
            missing_include: self.missing_include,
            errors: self
                .errors
                .iter()
                .map(|e| places.concrete(e).into())
                .collect(),
            diagnostics: diagnostics_with(&self.diagnostics, |s| places.concrete(s).into()),
            error_categories: self.error_categories.clone(),
            parse_ms: 0,
            def_count: 0,
        }
    }
}

/// `records` with the texts that may hold a path rewritten by `path`.
fn diagnostics_with(records: &[DiagRecord], path: impl Fn(&str) -> String) -> Vec<DiagRecord> {
    let rewritten = records.iter().map(|d| DiagRecord {
        file: path(&d.file),
        message: path(&d.message),
        ..d.clone()
    });
    rewritten.collect()
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    let digit = |d: u8| char::from(b"0123456789abcdef"[usize::from(d)]);
    let mut text = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        text.extend([digit(b >> 4), digit(b & 15)]);
    }
    text
}

/// The content hash of a file, none when it cannot be read.
pub(crate) fn file_hash(path: &Path) -> Option<Digest16> {
    streamed_digest(path).ok()?[..16].try_into().ok()
}

/// The SHA-256 of a file, read in pieces: no buffer of its size is made.
fn streamed_digest(path: &Path) -> io::Result<[u8; 32]> {
    let mut file = File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        match file.read(&mut buf) {
            Ok(0) => return Ok(h.finalize().into()),
            Ok(n) => h.update(&buf[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

/// A file's hash as `atlas_model` writes it.
#[cfg(test)]
fn streamed_file_hash(path: &Path) -> io::Result<String> {
    Ok(atlas_model::hash::file_hash_digest(&streamed_digest(path)?))
}

/// Whether one of the eight bytes of `word` is 1.
#[inline]
fn has_byte_01(word: u64) -> bool {
    const ONES: u64 = u64::MAX / 0xff;
    // a byte that was 1 is 0 now, and the only one whose high bit the subtraction newly sets
    let x = word ^ ONES;
    x.wrapping_sub(ONES) & !x & (ONES << 7) != 0
}

/// Whether `text` has `part` in it. Most texts of a result (names, mangled symbols) are told apart
/// by the first byte of a path, without setting up a search.
fn holds(text: &str, part: &str) -> bool {
    text.len() >= part.len()
        && (text.starts_with(part)
            || (part.bytes().next()).is_none_or(|b| text.as_bytes().contains(&b))
                && text.contains(part))
}

/// The checkout and the build folder of a build, and the placeholders paths in them are written as
/// in keys, stored results and worker processes' results: the same for every checkout of a commit.
pub(crate) struct Placeholders {
    /// none when empty (`Scope::default`): every text holds the empty string
    root: Option<String>,
    build: Option<String>,
}

impl Placeholders {
    pub(crate) fn new(root: &Path, build: Option<&Path>) -> Self {
        let text = |p: &Path| Some(p.to_string_lossy().into_owned()).filter(|s| !s.is_empty());
        Self {
            root: text(root),
            build: build.and_then(text),
        }
    }

    /// Whether [`Self::generic`] changes `s`.
    pub(crate) fn has_path(&self, s: &str) -> bool {
        let root = self.root.as_deref().is_some_and(|r| holds(s, r));
        root || self.build.as_deref().is_some_and(|b| {
            // a build folder in the checkout is nowhere the checkout is not
            !(self.root.as_deref()).is_some_and(|r| b.starts_with(r)) && holds(s, b)
        })
    }

    /// Whether [`Self::concrete`] changes `s`.
    #[inline]
    pub(crate) fn has_placeholder(s: &str) -> bool {
        // every string of a result is looked through, and most are names of 20 to 100 bytes: whole
        // blocks take a few instructions each, where a search first sets up for a long text
        let any = |block: &[u8; 16]| block.iter().fold(false, |any, &b| any | (b == 1));
        let bytes = s.as_bytes();
        if let Some(last) = bytes.last_chunk() {
            return bytes.as_chunks().0.iter().any(any) || any(last);
        }
        // a shorter one is its first and its last bytes, which may overlap
        if let (Some(&a), Some(&b)) = (bytes.first_chunk(), bytes.last_chunk()) {
            return has_byte_01(u64::from_le_bytes(a)) || has_byte_01(u64::from_le_bytes(b));
        }
        if let (Some(&a), Some(&b)) = (bytes.first_chunk(), bytes.last_chunk()) {
            let (a, b) = (u32::from_le_bytes(a), u32::from_le_bytes(b));
            return has_byte_01(u64::from(a) << 32 | u64::from(b));
        }
        bytes.contains(&1)
    }

    /// Appends `s` with the build folder and the checkout written as placeholders (the build
    /// folder first, in case it is inside the checkout) to `out`.
    pub(crate) fn push_generic(&self, s: &str, out: &mut String) {
        let mut push = |part: &str| match &self.root {
            Some(r) => {
                for (i, part) in part.split(r.as_str()).enumerate() {
                    out.push_str(if i > 0 { ROOT } else { "" });
                    out.push_str(part);
                }
            }
            None => out.push_str(part),
        };
        match &self.build {
            Some(b) => {
                for (i, part) in s.split(b.as_str()).enumerate() {
                    // no path has the placeholder's control character: it is pushed as it is
                    push(if i > 0 { BUILD } else { "" });
                    push(part);
                }
            }
            None => push(s),
        }
    }

    /// Appends what [`Self::push_generic`] wrote, in this checkout, to `out`.
    pub(crate) fn push_concrete(&self, s: &str, out: &mut String) {
        let mut rest = s;
        while let Some(at) = rest.find('\u{1}') {
            let (before, from) = rest.split_at(at);
            out.push_str(before);
            rest = if let Some(after) = from.strip_prefix(ROOT) {
                out.push_str(self.root.as_deref().unwrap_or_default());
                after
            } else if let (Some(b), Some(after)) = (&self.build, from.strip_prefix(BUILD)) {
                out.push_str(b);
                after
            } else {
                out.push('\u{1}');
                &from[1..]
            };
        }
        out.push_str(rest);
    }

    /// [`Self::push_generic`], `s` itself when it has neither path.
    pub(crate) fn generic<'s>(&self, s: &'s str) -> Cow<'s, str> {
        if !self.has_path(s) {
            return Cow::Borrowed(s);
        }
        let mut out = String::with_capacity(s.len());
        self.push_generic(s, &mut out);
        Cow::Owned(out)
    }

    /// [`Self::push_concrete`], `s` itself when it has no placeholder.
    pub(crate) fn concrete<'s>(&self, s: &'s str) -> Cow<'s, str> {
        if !Self::has_placeholder(s) {
            return Cow::Borrowed(s);
        }
        let longest = [&self.root, &self.build].map(|p| p.as_ref().map_or(0, String::len));
        let mut out = String::with_capacity(s.len() + longest[0].max(longest[1]));
        self.push_concrete(s, &mut out);
        Cow::Owned(out)
    }
}

/// `[u32 raw_len][u32 lz4_len]`, a frame's lengths.
pub(crate) fn lens(b: [u8; 8]) -> (u32, u32) {
    let [r0, r1, r2, r3, l0, l1, l2, l3] = b;
    (
        u32::from_le_bytes([r0, r1, r2, r3]),
        u32::from_le_bytes([l0, l1, l2, l3]),
    )
}

pub(crate) fn frame_head(raw_len: u32, lz4_len: u32) -> [u8; 8] {
    let mut head = [0u8; 8];
    head[..4].copy_from_slice(&raw_len.to_le_bytes());
    head[4..].copy_from_slice(&lz4_len.to_le_bytes());
    head
}

/// The `lz4_len` bytes of a frame from `r` (the caller knows the file has them), unpacked into
/// `raw`: none when they are cut short or do not unpack to `raw_len` bytes.
fn unpack<'b>(
    r: &mut impl Read,
    (raw_len, lz4_len): (u32, u32),
    packed: &mut Vec<u8>,
    raw: &'b mut Vec<u8>,
) -> Option<&'b [u8]> {
    let packed = sized(packed, lz4_len as usize);
    r.read_exact(packed).ok()?;
    unpack_read(raw_len, packed, raw)
}

/// [`unpack`] of a frame's bytes that were read.
pub(crate) fn unpack_read<'b>(
    raw_len: u32,
    packed: &[u8],
    raw: &'b mut Vec<u8>,
) -> Option<&'b [u8]> {
    // LZ4 unpacks to at most 255 times its size: a longer length is no frame's
    if raw_len as usize > 255 * packed.len() + 16 {
        return None;
    }
    let raw = sized(raw, raw_len as usize);
    let n = lz4_flex::block::decompress_into(packed, raw).ok()?;
    (n == raw.len()).then_some(&*raw)
}

/// `bytes` as LZ4 in `packed`, with the frame's lengths: none when they are over a `u32`.
pub(crate) fn pack<'b>(bytes: &[u8], packed: &'b mut Vec<u8>) -> Option<((u32, u32), &'b [u8])> {
    let packed = sized(
        packed,
        lz4_flex::block::get_maximum_output_size(bytes.len()),
    );
    let n = lz4_flex::block::compress_into(bytes, packed).ok()?;
    let lens = (u32::try_from(bytes.len()).ok()?, u32::try_from(n).ok()?);
    Some((lens, &packed[..n]))
}

/// An entry being read: its variants, and the file at the first result's frame.
struct Entry<'b> {
    metas: Vec<VariantMeta<&'b str>>,
    file: File,
    /// where the first result's frame starts, and the file's length
    at: u64,
    len: u64,
}

/// Where a matched result is in its entry, as long as the entry has the same list: then it is read
/// without unpacking the list again.
#[derive(Debug, Clone)]
struct Place {
    /// a hash of the list as it is packed
    list: u64,
    /// the bytes of the results before it, and its own frame's lengths
    skip: u64,
    frame: (u32, u32),
    /// [`VariantMeta::has_placeholders`]
    has_placeholders: bool,
    /// [`CachedHead::bad`]
    bad: bool,
    /// the files the parse read, when the session collects coverage and reads results
    includes: Vec<PathBuf>,
}

/// An entry's file after its list, the list as it is packed, its unpacked length and the file's
/// length.
type OpenList<'p> = (File, &'p [u8], u32, u64);

/// The file of the entry at `path` after its list, which is read into `packed` as it is.
fn open_list<'p>(path: &Path, packed: &'p mut Vec<u8>) -> Option<OpenList<'p>> {
    open_list_result(path, packed).ok().flatten()
}

/// [`open_list`]: none when the file is no entry of this format, an error when it cannot be read.
fn open_list_result<'p>(path: &Path, packed: &'p mut Vec<u8>) -> io::Result<Option<OpenList<'p>>> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    if len < 12 {
        return Ok(None);
    }
    let (mut magic, mut frame) = ([0u8; 4], [0u8; 8]);
    file.read_exact(&mut magic)?;
    file.read_exact(&mut frame)?;
    let (raw_len, lz4_len) = lens(frame);
    if magic != *MAGIC || 12 + u64::from(lz4_len) > len {
        return Ok(None);
    }
    let packed = sized(packed, lz4_len as usize);
    file.read_exact(packed)?;
    Ok(Some((file, packed, raw_len, len)))
}

/// The entry at `path`, its list unpacked into `list`: none when it is missing, of another format
/// or its list cannot be read.
fn open_entry<'b>(path: &Path, packed: &mut Vec<u8>, list: &'b mut Vec<u8>) -> Option<Entry<'b>> {
    open_entry_result(path, packed, list).ok().flatten()
}

/// [`open_entry`]: none when the entry is damaged, an error when it cannot be read.
fn open_entry_result<'b>(
    path: &Path,
    packed: &mut Vec<u8>,
    list: &'b mut Vec<u8>,
) -> io::Result<Option<Entry<'b>>> {
    #[cfg(test)]
    tests::ENTRIES_OPENED.with(|n| n.set(n.get() + 1));
    let Some((file, packed, raw_len, len)) = open_list_result(path, packed)? else {
        return Ok(None);
    };
    let metas = unpack_read(raw_len, packed, list)
        .and_then(|l| postcard::from_bytes(l).ok())
        // as many as [`write_frames`] writes
        .filter(|metas: &Vec<_>| (1..=VARIANTS).contains(&metas.len()));
    Ok(metas.map(|metas| Entry {
        metas,
        file,
        at: 12 + packed.len() as u64,
        len,
    }))
}

/// What an entry's list says of its results.
#[derive(Debug, Default)]
pub(crate) struct EntryStats {
    /// the list cannot be read, or the file is not as long as it says: nothing else is known
    pub corrupt: bool,
    pub variants: usize,
    /// failed, with errors or without an `#include`
    pub error_variants: usize,
    pub raw_payload_bytes: u64,
    pub compressed_payload_bytes: u64,
}

/// The [`EntryStats`] of the entry at `path`, from its first frame alone.
pub(crate) fn entry_stats(path: &Path) -> Result<EntryStats, io::Error> {
    regular(path)?;
    let mut bufs = Bufs::default();
    let entry =
        open_entry_result(path, &mut bufs.packed, &mut bufs.list)?.filter(|e| e.whole().is_eq());
    let mut stats = EntryStats {
        corrupt: entry.is_none(),
        ..EntryStats::default()
    };
    for m in entry.iter().flat_map(|e| &e.metas) {
        stats.variants += 1;
        stats.error_variants += usize::from(m.head.bad());
        stats.raw_payload_bytes += u64::from(m.payload_raw_len);
        stats.compressed_payload_bytes += u64::from(m.payload_lz4_len);
    }
    Ok(stats)
}

/// What [`verify_entry_file`] found.
#[derive(Debug, Default)]
pub(crate) struct EntryVerifyResult {
    /// results that were read whole
    pub variants: usize,
    /// why the entry is damaged
    pub corrupt: Option<String>,
}

/// Reads every result of the entry at `path` as a build would; with `deep` their IR too.
pub(crate) fn verify_entry_file(path: &Path, deep: bool) -> Result<EntryVerifyResult, io::Error> {
    regular(path)?;
    let mut bufs = Bufs::default();
    let mut result = EntryVerifyResult::default();
    let Some(mut entry) = open_entry_result(path, &mut bufs.packed, &mut bufs.list)? else {
        result.corrupt = Some("badList".into());
        return Ok(result);
    };
    let end = entry.whole();
    if end.is_ne() {
        let why = if end.is_lt() {
            "truncated"
        } else {
            "trailingBytes"
        };
        result.corrupt = Some(why.into());
        return Ok(result);
    }
    for i in 0..entry.metas.len() {
        let checked = match entry.payload_at(i, &mut bufs.packed)? {
            Some(bytes) => check_payload(&bytes, deep),
            None => Err("badPayload".into()),
        };
        if let Err(why) = checked {
            result.corrupt = Some(format!("variant {i}: {why}"));
            break;
        }
        result.variants += 1;
    }
    Ok(result)
}

/// Why a result as stored cannot be used.
fn check_payload(bytes: &[u8], deep: bool) -> Result<(), String> {
    let tu = decode_cached_tu(bytes).map_err(|e| format!("badResult: {e}"))?;
    if !crate::shard_gather::check_tu_owners(&tu) {
        return Err("badOwners".into());
    }
    if deep && let Some(crate::parse::StoredIr::Compressed { bytes, .. }) = &tu.ir {
        let raw = lz4_flex::decompress_size_prepended(bytes).map_err(|e| format!("badIr: {e}"))?;
        postcard::from_bytes::<atlas_common::mono_ir::UnitIr>(&raw)
            .map_err(|e| format!("badIr: {e}"))?;
    }
    Ok(())
}

fn list_hash(packed: &[u8]) -> u64 {
    FxBuild::default().hash_one(packed)
}

impl Entry<'_> {
    /// The file's length against the end of the last result's frame: equal in a whole entry.
    fn whole(&self) -> std::cmp::Ordering {
        let frames: u64 = self.metas.iter().map(VariantMeta::frame_len).sum();
        self.len.cmp(&(self.at + frames))
    }

    /// How far past the list variant `i`'s frame is, and its lengths; none when the file ends
    /// before it does.
    fn frame(&self, i: usize) -> Option<(u64, (u32, u32))> {
        let skip: u64 = self.metas[..i].iter().map(VariantMeta::frame_len).sum();
        let meta = &self.metas[i];
        let whole = self.at + skip + meta.frame_len() <= self.len;
        whole.then_some((skip, (meta.payload_raw_len, meta.payload_lz4_len)))
    }

    /// Variant `i`'s result as stored, unpacked: its frame is past those before it.
    fn payload(&mut self, i: usize, packed: &mut Vec<u8>) -> Option<Vec<u8>> {
        let (skip, frame) = self.frame(i)?;
        payload(&mut self.file, skip, frame, packed)
    }

    /// [`Self::payload`] wherever the file was read to before: none when the frame is damaged, an
    /// error when it cannot be read.
    fn payload_at(&mut self, i: usize, packed: &mut Vec<u8>) -> io::Result<Option<Vec<u8>>> {
        let Some((skip, frame)) = self.frame(i) else {
            return Ok(None);
        };
        self.file.seek(SeekFrom::Start(self.at + skip))?;
        let mut head = [0u8; 8];
        self.file.read_exact(&mut head)?;
        if lens(head) != frame {
            return Ok(None);
        }
        let packed = sized(packed, frame.1 as usize);
        self.file.read_exact(packed)?;
        let mut raw = Vec::new();
        Ok(unpack_read(frame.0, packed, &mut raw)
            .is_some()
            .then_some(raw))
    }
}

/// The result `skip` bytes further in `file`, unpacked, when its frame has the lengths `frame`.
fn payload(file: &mut File, skip: u64, frame: (u32, u32), packed: &mut Vec<u8>) -> Option<Vec<u8>> {
    if skip > 0 {
        file.seek(SeekFrom::Current(skip.try_into().ok()?)).ok()?;
    }
    let mut head = [0u8; 8];
    file.read_exact(&mut head).ok()?;
    if lens(head) != frame {
        return None;
    }
    let mut raw = Vec::new();
    unpack(file, frame, packed, &mut raw)?;
    Some(raw)
}

/// The default cache's name in its parent.
const DEFAULT_NAME: &str = "cpp-cache";

/// The program's folder in the user's cache folder, by the environment `var` reads.
fn default_parent(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    let dir = |name| (var(name).map(PathBuf::from)).filter(|p| p.is_absolute());
    let own = || match cfg!(windows) {
        true => dir("LOCALAPPDATA"),
        false => dir("HOME").map(|h| h.join(".cache")),
    };
    Some(dir("XDG_CACHE_HOME").or_else(own)?.join("repo-atlas"))
}

fn temp_parent(n: u32) -> PathBuf {
    std::env::temp_dir().join(format!("repo-atlas-{}-{n}", std::process::id()))
}

/// The first [`temp_parent`] that was not there, made: another user may have made one.
fn new_temp_parent() -> io::Result<PathBuf> {
    let mut n = 0;
    loop {
        let dir = temp_parent(n);
        match private_dir(&dir, false) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => n += 1,
            made => return made.map(|()| dir),
        }
    }
}

/// Makes `dir`, which only the user can read or enter on Unix. Unless `reuse`, one that is there is
/// an error (`AlreadyExists` so callers can retry with the next name). A symlink at `dir` is never
/// reused or re-permissioned.
fn private_dir(dir: &Path, reuse: bool) -> io::Result<()> {
    if reuse && std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_symlink() || !m.is_dir()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "cache parent is not a private directory",
        ));
    }
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(reuse);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)?;
    let meta = std::fs::symlink_metadata(dir)?;
    if meta.is_symlink() || !meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "cache parent is not a private directory",
        ));
    }
    #[cfg(unix)]
    std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    Ok(())
}

impl Cache {
    /// The default folder: `cpp-cache` in the user's cache folder of the program
    /// (`$XDG_CACHE_HOME/repo-atlas`, `~/.cache/repo-atlas`, `%LOCALAPPDATA%\repo-atlas`), else in
    /// one of this process in the temporary directory.
    pub fn default_dir() -> PathBuf {
        default_parent(|n| std::env::var_os(n))
            .unwrap_or_else(|| temp_parent(0))
            .join(DEFAULT_NAME)
    }

    /// Opens the default cache. Its parent, which holds the PCHs beside it too, is the user's alone;
    /// where it cannot be, a new folder in the temporary directory is.
    pub fn open_default() -> anyhow::Result<Self> {
        let parent = default_parent(|n| std::env::var_os(n))
            .filter(|p| private_dir(p, true).is_ok())
            .map_or_else(new_temp_parent, Ok)
            .context("기본 캐시 폴더 만들기 실패")?;
        Self::open(&parent.join(DEFAULT_NAME))
    }

    fn new(dir: PathBuf, salt: String) -> Self {
        Self {
            dir,
            salt16: salt16(&salt),
            salt,
            noticed: AtomicBool::new(false),
            outside: Hashes::default(),
            locks: Box::new(std::array::from_fn(|_| Mutex::new(()))),
        }
    }

    /// Opens the cache in `dir` for this extraction and the libclang it loads. Writes nothing: the
    /// folder is made when the first entry is stored.
    pub fn open(dir: &Path) -> anyhow::Result<Self> {
        if dir.exists() && !dir.is_dir() {
            bail!("캐시 폴더 {}이(가) 폴더가 아님", dir.display());
        }
        let (info, clang) =
            crate::probe_libclang_then(|_| clang::get_version()).map_err(|e| anyhow::anyhow!(e))?;
        let abi = info.abi;
        Ok(Self::new(
            dir.to_path_buf(),
            format!("{FORMAT}\nextract={EXTRACT_VERSION}\n{clang}\natlas-abi={abi}"),
        ))
    }

    /// [`Self::open`] to look into the cache alone: a symlink is no cache folder.
    pub(crate) fn open_readonly(dir: &Path) -> anyhow::Result<Self> {
        real_dir(dir)?;
        Self::open(dir)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub(crate) fn salt16(&self) -> &str {
        &self.salt16
    }

    /// SHA-256 digest of the cache salt (format + extraction + libclang version + ABI) for
    /// queue/SG01 binding.
    pub(crate) fn salt_hash(&self) -> [u8; 32] {
        Sha256::digest(self.salt.as_bytes()).into()
    }

    /// Says in the cache's [`META_NAME`] whose entries it has. A file there that is not ours is
    /// left as it is; a failed write only loses what it says.
    fn write_meta(&self) -> Option<()> {
        let old = read_meta(&self.dir)?;
        let mut obsolete_salts = old.obsolete_salts.clone();
        if old.extract_version < EXTRACT_VERSION && !old.salt16.is_empty() {
            obsolete_salts.insert(old.salt16.clone());
        }
        // an older program that still runs keeps its entries
        obsolete_salts.remove(&self.salt16);
        let new = CacheMeta {
            schema: META_SCHEMA.into(),
            extract_version: EXTRACT_VERSION,
            format: FORMAT.into(),
            salt16: self.salt16.clone(),
            obsolete_salts,
        };
        if new != old {
            let json = serde_json::to_vec_pretty(&new).ok()?;
            write_through(&self.dir.join(META_NAME), |mut f| f.write_all(&json)).ok()?;
        }
        Some(())
    }

    /// Looks once a run how many entries [`prune_cache`] would remove, tells of them and gives
    /// their number; 0 when it looked before.
    fn notice_obsolete(&self) -> usize {
        // before the scan, which every commit of a history would pay for again
        if self.noticed.swap(true, Ordering::Relaxed) {
            return 0;
        }
        let obsolete = read_meta(&self.dir).unwrap_or_default().obsolete_salts;
        let files = match real_dir(&self.dir) {
            Ok(true) => scan(&self.dir, &obsolete).unwrap_or_default(),
            _ => return 0,
        };
        let count = |kind| files.iter().filter(|(_, k)| *k == kind).count();
        let formats = count(Kind::LegacyFormat);
        let keys = count(Kind::LegacyKey) + count(Kind::ObsoleteSalt);
        let total = formats + keys;
        if total == 0 {
            return 0;
        }
        eprintln!(
            "[cpp] 구 캐시 {total}개 발견 (구 포맷 {formats}개, 구 캐시 키 {keys}개) — repo-atlas cache prune --cache-dir {}로 정리 가능",
            self.dir.display()
        );
        total
    }

    /// The store of the PCHs kept beside this cache (`--pch-warm`, M3-D).
    pub(crate) fn pch_store(&self) -> crate::pch::Store {
        crate::pch::Store::new(&self.dir, &self.salt)
    }

    /// The cache for one checkout: its canonical root and, when CMake configured it, the build
    /// folder.
    pub fn session<'a>(&'a self, scope: &'a Scope, build: Option<&Path>) -> Session<'a> {
        let build = build.map(|b| scope.normalize(b));
        Session {
            collect_coverage: false,
            cache_errors: false,
            force_miss: None,
            cache: self,
            scope,
            places: Arc::new(Placeholders::new(&scope.root, build.as_deref())),
            build,
            id: SESSIONS.fetch_add(1, Ordering::Relaxed),
            local: Hashes::default(),
            shadows: RwLock::default(),
            bufs: Mutex::default(),
            stats: Stats::default(),
        }
    }
}

/// The cache while one checkout is built: file hashes inside it are read once per build.
pub struct Session<'a> {
    pub(crate) collect_coverage: bool,
    /// `--cache-errors` ([`Self::keeps`])
    pub(crate) cache_errors: bool,
    /// Optional per-unit mask (indexed by the batch's `units`) forcing cache misses (used by
    /// `--shard-queue` after a post-claim `verify_unit_payload` failure).
    pub(crate) force_miss: Option<Vec<bool>>,
    cache: &'a Cache,
    scope: &'a Scope,
    build: Option<PathBuf>,
    places: Arc<Placeholders>,
    /// which hashes of a thread ([`SEEN`]) are this session's
    id: u64,
    /// content hashes of files in the checkout and the build folder
    local: Hashes,
    /// units mostly read the same headers with the same folders
    shadows: RwLock<Shadows>,
    /// the buffers no thread uses now: there are as many as threads used at once, which for the
    /// threads that store results is mostly one, however many wait for the next
    bufs: Mutex<Vec<Bufs>>,
    pub stats: Stats,
}

/// The key of a unit and where its entry is.
pub struct Key {
    path: PathBuf,
    /// full SHA-256 digest of the cache key
    hash: [u8; 32],
}

impl Key {
    /// The first byte of the key's hash: which lock its entry is written under.
    pub(crate) fn key_hash_byte(&self) -> u8 {
        self.hash[0]
    }
}

/// Metadata summary returned by [`Session::probe_unit_meta`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct UnitMetaProbe {
    pub key_hash: [u8; 32],
    pub variant_id: [u8; 32],
    pub payload_bytes: u64,
}

/// What the cache has for a unit, and why a build would parse it. The paths are this checkout's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MatchReason {
    Hit,
    NoEntry,
    SourceUnreadable,
    CorruptEntry,
    /// a result with a missing `#include` or a failed parse, read only with `--cache-errors`
    ErrorCachedExcluded,
    ExcludedDepChanged(String),
    DepMissing(String),
    DepModified(String),
    /// a file there now would be read instead
    Shadowed(String),
}

/// What [`Session::inspect_unit`] found.
#[derive(Debug)]
pub(crate) struct UnitInspectOutcome {
    pub reason: MatchReason,
    /// of the hit's result as it is packed
    pub payload_bytes: u64,
}

/// Result returned by [`parse_cached_with_plan_with_progress`].
#[derive(Debug, Default)]
pub(crate) struct ParseRun {
    pub worker_peak_rss: Option<u64>,
    pub unit_timings: Vec<Option<crate::UnitCostRecord>>,
    pub hit_variants: Vec<Option<[u8; 32]>>,
    pub stored_variants: Vec<Option<[u8; 32]>>,
    pub pch_stats: Option<crate::PchStats>,
    pub pch_groups: std::collections::BTreeMap<String, (std::collections::BTreeSet<usize>, bool)>,
}

impl Session<'_> {
    /// The numbers of the build, which has ended: one that stored results says in the cache whose
    /// they are, and one that parsed tells of entries no program reads any more.
    pub(crate) fn finish(self) -> Stats {
        let mut stats = self.stats;
        if stats.stored > 0 {
            self.cache.write_meta();
        }
        if stats.parsed > 0 {
            stats.obsolete_entries = self.cache.notice_obsolete();
        }
        stats
    }

    /// `s` with the build folder and the checkout written as placeholders.
    fn generic<'s>(&self, s: &'s str) -> Cow<'s, str> {
        self.places.generic(s)
    }

    /// A path with placeholders back in this checkout, not copied when it has none.
    fn concrete<'s>(&self, s: &'s str) -> Cow<'s, Path> {
        match self.places.concrete(s) {
            Cow::Borrowed(s) => Cow::Borrowed(Path::new(s)),
            Cow::Owned(s) => Cow::Owned(PathBuf::from(s)),
        }
    }

    /// `f` given buffers no other thread uses. They keep their bytes, so that [`sized`] writes zeros
    /// only where a buffer grows.
    fn with_bufs<T>(&self, f: impl FnOnce(&mut Bufs) -> T) -> T {
        let free = || self.bufs.lock().unwrap_or_else(PoisonError::into_inner);
        let last = free().pop();
        let mut bufs = last.unwrap_or_default();
        let out = f(&mut bufs);
        cap(&mut bufs.packed, FRAME_BUF);
        cap(&mut bufs.list, FRAME_BUF);
        cap(&mut bufs.result, RESULT_BUF);
        cap(&mut bufs.encoded, RESULT_BUF);
        free().push(bufs);
        out
    }

    /// Lets go of the buffers no thread uses now: what comes after a parse needs the memory.
    fn drop_bufs(&self) {
        *self.bufs.lock().unwrap_or_else(PoisonError::into_inner) = Vec::new();
    }

    fn hash(&self, path: &Path) -> Option<Digest16> {
        SEEN.with_borrow_mut(|seen| {
            let seen = seen.of(self.id);
            if let Some(h) = seen.paths.get(path) {
                return *h;
            }
            let h = self.shared_hash(path);
            seen.paths.insert(path.to_path_buf(), h);
            h
        })
    }

    /// The content hash of a file an entry lists as `path`, with placeholders.
    fn listed_hash(&self, path: &str) -> Option<Digest16> {
        SEEN.with_borrow_mut(|seen| {
            let seen = seen.of(self.id);
            if let Some(h) = seen.listed.get(path) {
                return *h;
            }
            let h = self.shared_hash(&self.concrete(path));
            seen.listed.insert(path.into(), h);
            h
        })
    }

    /// [`Self::listed_hash`] with why there is none.
    fn listed_hash_result(&self, path: &str) -> io::Result<Digest16> {
        if let Some(h) = self.listed_hash(path) {
            return Ok(h);
        }
        let digest = streamed_digest(&self.scope.resolve_disk_path(&self.concrete(path)))?;
        Ok(std::array::from_fn(|i| digest[i]))
    }

    /// [`Self::listed_exists`] with why it cannot be told.
    fn listed_exists_result(&self, path: &str) -> io::Result<bool> {
        if self.listed_exists(path) {
            return Ok(true);
        }
        match std::fs::metadata(self.scope.resolve_disk_path(&self.concrete(path))) {
            Err(e) if !is_missing(&e) => Err(e),
            found => Ok(found.is_ok_and(|m| m.is_file())),
        }
    }

    /// Whether there is a file at a path an entry lists, with placeholders.
    fn listed_exists(&self, path: &str) -> bool {
        SEEN.with_borrow_mut(|seen| {
            let seen = seen.of(self.id);
            if let Some(exists) = seen.exists.get(path) {
                return *exists;
            }
            let exists = self.scope.exists(&self.concrete(path));
            seen.exists.insert(path.into(), exists);
            exists
        })
    }

    fn shared_hash(&self, path: &Path) -> Option<Digest16> {
        let inside = path.starts_with(&self.scope.root)
            || self.build.as_ref().is_some_and(|b| path.starts_with(b));
        // what the parse read: the overlay's file where it has one (a header only it has too)
        let disk = crate::vfs::disk_path(&self.scope.root, self.scope.overlay.as_deref(), path);
        let hashes = if inside || *disk != *path {
            &self.local
        } else {
            &self.cache.outside
        };
        hashes.get_or(path, || file_hash(&disk))
    }

    /// The key of `unit`; none when its source file cannot be read.
    pub fn key(&self, unit: &Unit) -> Option<Key> {
        self.key_for(unit, false)
    }

    /// The hash of the key of `unit`, as [`UnitMetaProbe::key_hash`] gives it.
    pub(crate) fn key_hash(&self, unit: &Unit, skip_ir: bool) -> Option<[u8; 32]> {
        self.key_for(unit, skip_ir).map(|k| k.hash)
    }

    /// The key of `unit` parsed without IR when `skip_ir` (`worker::run`).
    fn key_for(&self, unit: &Unit, skip_ir: bool) -> Option<Key> {
        let content = self.hash(&unit.file)?;
        let mut h = Sha256::new();
        let mut put = |s: &str| {
            h.update(s.as_bytes());
            h.update([0u8]);
        };
        put(&self.cache.salt);
        put(&self.scope.generated.join("\n"));
        // the public paths decide which header-only copies count as vendored (C3-5, vendored.rs)
        put(&self.scope.public.join("\n"));
        // what decides the paths of the result and the builtin headers it read
        put(if self.scope.symlinks_keep {
            "keep"
        } else {
            "resolve"
        });
        for (label, dir) in &self.scope.include_roots {
            put(label.as_deref().unwrap_or_default());
            put(&dir.to_string_lossy());
        }
        let resource = self.scope.clang_resource_dir.as_deref();
        put(&resource.map(|d| d.to_string_lossy()).unwrap_or_default());
        if self.scope.no_ir || skip_ir {
            put("no_ir");
        }
        if self.scope.fast_pch {
            put("fast_pch");
        }
        if !self.scope.command_registrars.is_empty()
            || self.scope.app_vars.is_some()
            || self.scope.messages.is_some()
        {
            put("c8");
            put(&serde_json::to_string(&(
                &self.scope.command_registrars,
                &self.scope.app_vars,
                &self.scope.messages,
            ))
            .unwrap_or_default());
        }
        put(&self.generic(&unit.file.to_string_lossy()));
        put(&self.generic(&unit.dir.to_string_lossy()));
        // the arguments clang gets, without the overlay's temporary VFS file: the overlaid
        // content is in the hashes
        let clang_args = crate::parse::clang_args_for_scope(unit, self.scope);
        for a in &clang_args {
            put(&self.generic(a));
        }
        // A25/A43: version TU cache keys when search/shadow semantics differ from v0.8.0
        // (forwarded/relative forced includes, `-resource-dir`, `--sysroot`, `-isysroot`,
        // forwarded search flags, `-I=`, `-isystem-after`, deduplicated or implicit-overlapping
        // search dirs), keeping ordinary v0.8.0 AC28 cache keys untouched.
        let c_mode = crate::parse::is_c(&unit.file, &clang_args);
        let search_dirs = crate::pch::search_dirs(&clang_args, &unit.dir, c_mode);
        if search_dirs.uses_v2_search()
            || crate::parse::has_forwarded_forced_include(&clang_args)
            || crate::parse::has_relative_forced_include(&clang_args)
        {
            put("search_shadow_v2");
        }
        // the header search environment clang reads besides its arguments
        for (name, value) in crate::pch::search_env(&unit.args) {
            put(&name);
            put(&value);
        }
        put(&hex(&content));
        let digest: [u8; 32] = h.finalize().into();
        let k = hex(&digest);
        let name = format!("{}-{k}.r{FORMAT_NUMBER}", self.cache.salt16);
        Some(Key {
            path: self.cache.dir.join(&k[..2]).join(name),
            hash: digest,
        })
    }

    /// Probes the metadata frame of `unit` (using `skip_ir`) without reading or decompressing its
    /// payload. Returns the cache key hash, matched variant ID, and compressed payload size.
    pub(crate) fn probe_unit_meta(&self, unit: &Unit, skip_ir: bool) -> Option<UnitMetaProbe> {
        let key = self.key_for(unit, skip_ir)?;
        self.with_bufs(|bufs| {
            let entry = open_entry(&key.path, &mut bufs.packed, &mut bufs.list)?;
            let i = entry.metas.iter().position(|m| self.matches(m))?;
            let payload_bytes = entry
                .frame(i)
                .map_or(0, |(_, (_, lz4_len))| u64::from(lz4_len));
            Some(UnitMetaProbe {
                key_hash: key.hash,
                variant_id: entry.metas[i].id,
                payload_bytes,
            })
        })
    }

    /// Verifies that `unit` has a matching cache variant whose payload frame decompresses and
    /// decodes cleanly via [`RawTu::decode`]. Returns the verified variant ID.
    pub(crate) fn verify_unit_payload(&self, unit: &Unit, skip_ir: bool) -> Option<[u8; 32]> {
        let key = self.key_for(unit, skip_ir)?;
        self.with_bufs(|bufs| {
            let mut entry = open_entry(&key.path, &mut bufs.packed, &mut bufs.list)?;
            let i = entry.metas.iter().position(|m| self.matches(m))?;
            let bytes = entry.payload(i, &mut bufs.packed)?;
            let meta = &entry.metas[i];
            let places = meta.has_placeholders.then_some(&self.places);
            let raw = RawTu::new(bytes, places, meta.head.bad());
            let tu = raw.decode().ok()?;
            if !crate::shard_gather::check_tu_owners(&tu) {
                return None;
            }
            Some(meta.id)
        })
    }

    /// Whether the session stores and reads a result: one with a missing `#include` or a failed
    /// parse only with `--cache-errors`.
    pub(crate) fn keeps(&self, missing_include: bool, failed: bool) -> bool {
        self.cache_errors || !(missing_include || failed)
    }

    fn reads(&self, meta: &VariantMeta<&str>) -> bool {
        self.keeps(meta.head.missing_include, meta.head.failed.is_some())
    }

    /// Whether the session reads `meta`'s result and the files its parse read still have their
    /// content and exclusion status, with no file where one would be read instead.
    fn matches(&self, meta: &VariantMeta<&str>) -> bool {
        let Ok(reason) = self.match_reason::<std::convert::Infallible>(
            meta,
            |p| Ok(self.listed_hash(p)),
            |p| Ok(self.listed_exists(p)),
        );
        reason == MatchReason::Hit
    }

    /// [`Self::matches`], and the first thing that differs. An error when a file it goes by is
    /// there and cannot be read.
    fn inspect_reason(&self, meta: &VariantMeta<&str>) -> io::Result<MatchReason> {
        let hash = |p: &str| match self.listed_hash_result(p) {
            Err(e) if is_missing(&e) => Ok(None),
            hash => hash.map(Some),
        };
        self.match_reason(meta, hash, |p| self.listed_exists_result(p))
    }

    /// The first thing that differs, by the `hash` of a listed file (none: not there) and whether
    /// one `exists`.
    fn match_reason<E>(
        &self,
        meta: &VariantMeta<&str>,
        hash: impl Fn(&str) -> Result<Option<Digest16>, E>,
        exists: impl Fn(&str) -> Result<bool, E>,
    ) -> Result<MatchReason, E> {
        let shown = |p: &str| self.concrete(p).to_string_lossy().into_owned();
        if !self.reads(meta) {
            return Ok(MatchReason::ErrorCachedExcluded);
        }
        let mut excluded = meta.excluded_deps.iter();
        if let Some((rel, _)) = excluded.find(|(rel, was)| self.scope.excluded(rel) != *was) {
            return Ok(MatchReason::ExcludedDepChanged((*rel).into()));
        }
        for (p, h) in &meta.deps {
            match hash(p)? {
                Some(now) if now == *h => {}
                Some(_) => return Ok(MatchReason::DepModified(shown(p))),
                None => return Ok(MatchReason::DepMissing(shown(p))),
            }
        }
        for p in &meta.shadow_paths {
            if exists(p)? {
                return Ok(MatchReason::Shadowed(shown(p)));
            }
        }
        Ok(MatchReason::Hit)
    }

    /// What a build finds for `unit` (parsed without IR when `skip_ir`), nothing read but its
    /// entry's list. Without a match the reason is the newest result's. An error when the entry or
    /// a file one of its results was matched by is there and cannot be read, or the entry is no
    /// regular file.
    pub(crate) fn inspect_unit(
        &self,
        unit: &Unit,
        skip_ir: bool,
    ) -> Result<UnitInspectOutcome, io::Error> {
        let miss = |reason| UnitInspectOutcome {
            reason,
            payload_bytes: 0,
        };
        let Some(key) = self.key_for(unit, skip_ir) else {
            return Ok(miss(MatchReason::SourceUnreadable));
        };
        for path in key.path.parent().into_iter().chain([key.path.as_path()]) {
            match std::fs::symlink_metadata(path) {
                Ok(m) if m.is_symlink() => return Err(link_error(path)),
                Err(e) if is_missing(&e) => return Ok(miss(MatchReason::NoEntry)),
                Err(e) => return Err(e),
                Ok(_) => {}
            }
        }
        regular(&key.path)?;
        self.with_bufs(|bufs| {
            let entry = open_entry_result(&key.path, &mut bufs.packed, &mut bufs.list)?;
            let Some(entry) = entry.filter(|e| e.whole().is_eq()) else {
                return Ok(miss(MatchReason::CorruptEntry));
            };
            let mut newest = None;
            for meta in &entry.metas {
                let reason = self.inspect_reason(meta)?;
                if reason == MatchReason::Hit {
                    return Ok(UnitInspectOutcome {
                        reason,
                        payload_bytes: u64::from(meta.payload_lz4_len),
                    });
                }
                newest.get_or_insert(reason);
            }
            Ok(miss(newest.unwrap_or(MatchReason::CorruptEntry)))
        })
    }

    /// The result of `key` that `pick` picks from its entry's list, read past the frames before it.
    fn read_raw(
        &self,
        key: &Key,
        pick: impl FnOnce(&[VariantMeta<&str>]) -> Option<usize>,
    ) -> Option<RawTu> {
        self.with_bufs(|bufs| {
            let mut entry = open_entry(&key.path, &mut bufs.packed, &mut bufs.list)?;
            let i = pick(&entry.metas)?;
            let bytes = entry.payload(i, &mut bufs.packed)?;
            let meta = &entry.metas[i];
            let places = meta.has_placeholders.then_some(&self.places);
            let mut raw = RawTu::new(bytes, places, meta.head.bad());
            if self.collect_coverage {
                raw.includes = self.includes(meta);
            }
            Some(raw)
        })
    }

    /// The stored result of `key` whose read files all still have their content.
    pub fn get(&self, key: &Key) -> Option<Tu> {
        let raw = self.read_raw(key, |metas| metas.iter().position(|m| self.matches(m)))?;
        raw.decode().ok()
    }

    fn includes(&self, meta: &VariantMeta<&str>) -> Vec<PathBuf> {
        meta.deps
            .iter()
            .map(|(p, _)| self.concrete(p).into_owned())
            .collect()
    }

    /// The id, the head and the place of that result, from the first frame of the entry only, with
    /// the files it read for a session that collects coverage: in the head when `heads` are all a
    /// build hands on, else in the place. No place when it is not whole in the file.
    fn check_meta(&self, key: &Key, heads: bool) -> Option<([u8; 32], CachedHead, Option<Place>)> {
        self.with_bufs(|bufs| {
            let mut entry = open_entry(&key.path, &mut bufs.packed, &mut bufs.list)?;
            let i = entry.metas.iter().position(|m| self.matches(m))?;
            let mut includes = match self.collect_coverage {
                true => self.includes(&entry.metas[i]),
                false => Vec::new(),
            };
            let mut head_includes = Vec::new();
            if heads {
                std::mem::swap(&mut includes, &mut head_includes);
            }
            let place = entry.frame(i).map(|(skip, frame)| Place {
                list: list_hash(&bufs.packed[..entry.at as usize - 12]),
                skip,
                frame,
                has_placeholders: entry.metas[i].has_placeholders,
                bad: entry.metas[i].head.bad(),
                includes,
            });
            let mut meta = entry.metas.swap_remove(i);
            meta.head.includes = head_includes;
            Some((meta.id, meta.head, place))
        })
    }

    /// The result at `place`; none when the entry of `key` has another list by now.
    fn load_place_raw(&self, key: &Key, place: &Place) -> Option<RawTu> {
        self.with_bufs(|bufs| {
            let (mut file, list, ..) = open_list(&key.path, &mut bufs.packed)?;
            if list_hash(list) != place.list {
                return None;
            }
            let bytes = payload(&mut file, place.skip, place.frame, &mut bufs.packed)?;
            // only storing a result parsed here uses it
            bufs.encoded = Vec::new();
            let places = place.has_placeholders.then_some(&self.places);
            let mut raw = RawTu::new(bytes, places, place.bad);
            raw.includes = place.includes.clone();
            Some(raw)
        })
    }

    /// The stored result of `key` with id `expected_id`, wherever later writes moved it, read from
    /// the entry the id was found in; none when it is gone or cannot be read.
    fn load_variant_raw(&self, key: &Key, expected_id: &[u8; 32]) -> Option<RawTu> {
        self.read_raw(key, |metas| {
            (metas.iter()).position(|m| m.id == *expected_id && self.reads(m))
        })
    }

    #[cfg(test)]
    fn load_place(&self, key: &Key, place: &Place) -> Option<Tu> {
        self.load_place_raw(key, place)?.decode().ok()
    }

    #[cfg(test)]
    fn load_variant(&self, key: &Key, expected_id: &[u8; 32]) -> Option<Tu> {
        self.load_variant_raw(key, expected_id)?.decode().ok()
    }

    /// The files a parse read, with their hashes; none when one cannot be read, which an `error`
    /// result goes without.
    fn dependency_hashes(
        &self,
        unit: &Unit,
        includes: &[PathBuf],
        searched: &crate::pch::SearchDirs,
        error: bool,
    ) -> Option<Vec<(String, Digest16)>> {
        let mut deps: Vec<(String, Digest16)> = Vec::with_capacity(includes.len());
        let dirs: Vec<_> = (searched.all().iter())
            .map(|d| self.scope.normalize(d))
            .collect();
        for p in includes {
            if *p == unit.file {
                continue;
            }
            let canonical;
            let p = if p.starts_with(&self.scope.root)
                || self
                    .scope
                    .include_roots
                    .iter()
                    .any(|(_, d)| p.starts_with(d))
                || self.build.iter().chain(&dirs).any(|d| p.starts_with(d))
                || *crate::vfs::disk_path(&self.scope.root, self.scope.overlay.as_deref(), p) != **p
            {
                p
            } else {
                canonical = crate::paths::canonical(p);
                &canonical
            };

            let h = match self.hash(p) {
                Some(h) => h,
                None if error => continue,
                None => return None,
            };
            deps.push((self.generic(&p.to_string_lossy()).into_owned(), h));
        }
        deps.sort();
        deps.dedup();

        Some(deps)
    }

    /// Where a new file would be read instead of one the parse read, with placeholders.
    fn shadow_paths(
        &self,
        unit: &Unit,
        args: &[String],
        includes: &[PathBuf],
        dirs: &crate::pch::SearchDirs,
    ) -> Vec<String> {
        let searched = FxBuild::default().hash_one(dirs);
        let mut all = Vec::new();
        let mut computed_dirs: BTreeSet<&Path> = BTreeSet::new();
        for file in std::iter::once(&unit.file).chain(includes) {
            let key = (searched, file.clone());
            // the lock is let go of here: a miss takes it to write
            let known = {
                let shadows = self.shadows.read().unwrap_or_else(PoisonError::into_inner);
                shadows.get(&key).cloned()
            };
            let (found, has_computed) = known.unwrap_or_else(|| {
                let scan = dirs.shadows_scan(file, self.scope);
                let found: Arc<[String]> = (scan.paths.iter())
                    .map(|p| self.generic(&p.to_string_lossy()).into_owned())
                    .collect();
                let entry = (found, scan.has_computed_include);
                let mut shadows = self.shadows.write().unwrap_or_else(PoisonError::into_inner);
                shadows.insert(key, entry.clone());
                entry
            });
            all.extend_from_slice(&found);
            if has_computed && let Some(parent) = file.parent() {
                computed_dirs.insert(parent);
            }
        }
        // Relative forced includes (`-include`/`-imacros`) stay relative to preserve Clang's
        // search-directory position for `#include_next`; record nonexistent higher-priority
        // candidates capable of superseding each selected forced header (A29, A36).
        for cand in dirs.shadows_for_forced(args, includes, self.scope) {
            all.push(self.generic(&cand.to_string_lossy()).into_owned());
        }
        if !computed_dirs.is_empty() {
            let extra = dirs.shadows_for_computed(
                std::iter::once(&unit.file)
                    .chain(includes)
                    .map(PathBuf::as_path),
                &computed_dirs,
                self.scope,
            );
            all.extend(
                extra
                    .iter()
                    .map(|p| self.generic(&p.to_string_lossy()).into_owned()),
            );
        }
        all.sort_unstable();
        all.dedup();
        all
    }

    fn meta(&self, unit: &Unit, includes: &[PathBuf], error: bool) -> Option<VariantMeta> {
        let args = crate::parse::clang_args_for_scope(unit, self.scope);
        let c_mode = crate::parse::is_c(&unit.file, &args);
        let dirs = crate::pch::search_dirs(&args, &unit.dir, c_mode);
        let deps = self.dependency_hashes(unit, includes, &dirs, error)?;
        let shadow_paths = self.shadow_paths(unit, &args, includes, &dirs);
        let mut excluded_deps: Vec<_> = std::iter::once(&unit.file)
            .chain(includes)
            .filter_map(|p| self.scope.unfiltered_relative(p))
            .map(|rel| {
                let excluded = self.scope.excluded(&rel);
                (rel, excluded)
            })
            .collect();
        excluded_deps.sort_unstable();
        excluded_deps.dedup();
        let id = Sha256::digest(postcard::to_stdvec(&(&deps, &excluded_deps, &shadow_paths)).ok()?)
            .into();
        Some(VariantMeta {
            id,
            head: CachedHead::default(),
            deps,
            excluded_deps,
            shadow_paths,
            payload_lz4_len: 0,
            payload_raw_len: 0,
            has_placeholders: false,
        })
    }

    /// Stores a parsed result under `key` when the session keeps it, and counts it.
    pub fn put(&mut self, key: &Key, unit: &Unit, tu: &mut Tu) {
        self.stats.parsed += 1;
        let stored = self.keeps(tu.missing_include, tu.failed.is_some())
            && self.store(key, unit, tu).is_some();
        if stored {
            self.stats.stored += 1;
        } else {
            self.stats.not_stored += 1;
        }
    }

    /// Stores `tu` under `key` as a worker process hands it on: its head, with the files it read,
    /// and the rest written as placeholders. Gives its id, none when it was not written.
    fn store(&self, key: &Key, unit: &Unit, tu: &mut Tu) -> Option<[u8; 32]> {
        let head = ReplyHead::take(tu);
        tu.compress_ir();
        let buf = self.with_bufs(|bufs| std::mem::take(&mut bufs.encoded));
        let encoded = crate::worker::encode(&*tu, &self.places, buf).ok();
        let stored = encoded.and_then(|mut raw| {
            let stored = self.put_raw(key, unit, &head, &raw);
            trim(&mut raw);
            self.with_bufs(|bufs| bufs.encoded = raw);
            stored
        });
        tu.includes = head.includes;
        stored
    }

    /// Stores a parsed result, given as its head (with the files it read) and its bytes as a
    /// worker process writes them, under `key` (newest first, [`VARIANTS`] at most). The caller
    /// stores only results the session keeps ([`Self::keeps`]). The results of one key are
    /// merged one at a time, those of other keys at once; the results kept are copied as they are
    /// stored. Writing goes through a temporary file and a rename, so a reader never sees half an
    /// entry; a failed write only loses the entry. Gives the result's id once it is written.
    pub(crate) fn put_raw(
        &self,
        key: &Key,
        unit: &Unit,
        head: &ReplyHead,
        raw: &[u8],
    ) -> Option<[u8; 32]> {
        let (&placeholders, raw) = raw.split_first()?;
        let error = head.missing_include || head.failed.is_some();
        let mut meta = self.meta(unit, &head.includes, error)?;
        meta.head = CachedHead::of(head, &self.places);
        meta.has_placeholders = placeholders != 0;
        self.with_bufs(|bufs| {
            let (lens, payload) = pack(raw, &mut bufs.result)?;
            (meta.payload_raw_len, meta.payload_lz4_len) = lens;
            let locks = &self.cache.locks;
            let _same_key = locks[usize::from(key.key_hash_byte()) % locks.len()]
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let old = open_entry(&key.path, &mut bufs.packed, &mut bufs.list)
                .filter(|e| e.whole().is_eq());
            write_entry(&key.path, &meta, payload, old).ok()?;
            Some(meta.id)
        })
    }
}

/// What a parse hands each result to as soon as it has it, on the thread that called it: the
/// unit's place among the units it was given, and the result.
pub type Done<'a, T = Tu> = &'a mut dyn FnMut(usize, T);

/// Hands results that come in any order on to `take` in the units' order (17-12): one that
/// comes before those ahead of it waits; one just parsed was shrunk ([`Tu::shrink`]) by the thread
/// that made it.
/// With [`Self::in_runs`], each contiguous run of units advances its own front so parallel gather
/// threads do not wait on earlier runs.
pub struct InOrder<'a, T = Tu> {
    pub(crate) collect_coverage: bool,
    /// the place of the unit handed on next in each run
    next: Vec<usize>,
    run_size: usize,
    total: usize,
    early: HashMap<usize, T>,
    /// the most results that waited at once
    max_early: usize,
    take: Done<'a, T>,
}

impl<'a, T> InOrder<'a, T> {
    /// Hands the results on to `take`, from the first unit.
    pub fn new(take: Done<'a, T>) -> Self {
        Self {
            next: vec![0],
            run_size: usize::MAX,
            total: usize::MAX,
            early: HashMap::new(),
            max_early: 0,
            collect_coverage: false,
            take,
        }
    }

    /// Hands `total` results on to `take`, in order within each of `runs` contiguous runs.
    pub fn in_runs(runs: usize, total: usize, take: Done<'a, T>) -> Self {
        if runs <= 1 || total == 0 {
            return Self::new(take);
        }
        let run_size = total.div_ceil(runs);
        let next = (0..runs).map(|r| (r * run_size).min(total)).collect();
        Self {
            next,
            run_size,
            total,
            early: HashMap::new(),
            max_early: 0,
            collect_coverage: false,
            take,
        }
    }

    /// The result of the unit at place `i`.
    pub fn put(&mut self, i: usize, tu: T) {
        let r = (i / self.run_size).min(self.next.len() - 1);
        let end = (r + 1).saturating_mul(self.run_size).min(self.total);
        if i != self.next[r] {
            self.early.insert(i, tu);
            self.max_early = self.max_early.max(self.early.len());
            return;
        }
        (self.take)(i, tu);
        self.next[r] += 1;
        while self.next[r] < end
            && let Some(tu) = self.early.remove(&self.next[r])
        {
            (self.take)(self.next[r], tu);
            self.next[r] += 1;
        }
    }

    /// How many units were handed on.
    pub fn taken(&self) -> usize {
        (0..self.next.len())
            .map(|r| self.next[r] - r.saturating_mul(self.run_size).min(self.total))
            .sum()
    }

    /// The next expected unit index for each run.
    pub(crate) fn fronts(&self) -> &[usize] {
        &self.next
    }

    /// The number of units in each run (`usize::MAX` for a single run).
    pub(crate) fn run_size(&self) -> usize {
        self.run_size
    }

    /// How many results wait for those before them.
    pub(crate) fn early_len(&self) -> usize {
        self.early.len()
    }

    /// The most results that waited at once.
    pub(crate) fn max_early(&self) -> usize {
        self.max_early
    }
}

/// The keys of the units and the ids of the results the cache has of them (none: a miss), from
/// the entries' first frames: a result is read when its turn comes.
pub(crate) struct Cached<'c> {
    session: &'c Session<'c>,
    keys: Vec<Option<Key>>,
    ids: Vec<Option<[u8; 32]>>,
    places: Vec<Option<Place>>,
    /// the hits' heads, kept when they are all a build hands on (`Out::Heads`)
    heads: Vec<Option<CachedHead>>,
    store: Option<crate::pch::Store>,
}

impl Cached<'_> {
    pub(crate) fn hit(&self, i: usize) -> bool {
        self.ids[i].is_some()
    }

    /// The id of unit `i`'s matched result.
    pub(crate) fn id(&self, i: usize) -> Option<[u8; 32]> {
        self.ids[i]
    }

    /// Whether the cache keeps a result ([`Session::keeps`]).
    pub(crate) fn keeps(&self, missing_include: bool, failed: bool) -> bool {
        self.session.keeps(missing_include, failed)
    }

    /// The session's build folder.
    pub(crate) fn build(&self) -> Option<&Path> {
        self.session.build.as_deref()
    }

    /// Where the PCHs are kept between builds.
    pub(crate) fn pch_store(&self) -> Option<&crate::pch::Store> {
        self.store.as_ref()
    }

    /// Unit `i`'s result; none when it is gone since it was matched.
    pub(crate) fn load(&self, i: usize) -> Option<RawTu> {
        let key = self.keys[i].as_ref()?;
        let id = self.ids[i].as_ref()?;
        let placed = self.places[i].as_ref();
        placed
            .and_then(|place| self.session.load_place_raw(key, place))
            .or_else(|| self.session.load_variant_raw(key, id))
    }

    /// Lets go of the session's buffers when a thread has read its last result.
    pub(crate) fn drop_bufs(&self) {
        self.session.drop_bufs();
    }

    /// Unit `i`'s head as its entry listed it, no result read; none when heads were not kept.
    pub(crate) fn head(&self, i: usize) -> Option<ReplyHead> {
        Some(self.heads[i].as_ref()?.reply(&self.session.places))
    }

    /// Stores unit `i`'s result ([`Session::put_raw`]): its id, none when it has no key or was not
    /// written.
    pub(crate) fn store(
        &self,
        i: usize,
        unit: &Unit,
        head: &ReplyHead,
        raw: &[u8],
    ) -> Option<[u8; 32]> {
        let key = self.keys[i].as_ref()?;
        self.session.put_raw(key, unit, head, raw)
    }

    /// Stores unit `i`'s result parsed here.
    pub(crate) fn store_tu(&self, i: usize, unit: &Unit, tu: &mut Tu) -> Option<[u8; 32]> {
        self.session.store(self.keys[i].as_ref()?, unit, tu)
    }
}

pub(crate) fn progress(total: usize) -> impl FnMut(bool) {
    let start = std::time::Instant::now();
    let mut last = start;
    let (mut done, mut hits) = (0usize, 0usize);
    move |cached| {
        done += 1;
        hits += usize::from(cached);
        if total >= 2
            && (done == total
                || done.is_multiple_of(total.div_ceil(10))
                || last.elapsed().as_secs() >= 5)
        {
            let _ = writeln!(
                std::io::stderr(),
                "[cpp] 파싱 {done}/{total} (캐시 {hits}, {:.1}s)",
                start.elapsed().as_secs_f64()
            );
            let _ = std::io::stderr().flush();
            last = std::time::Instant::now();
        }
    }
}

/// What `lookup` finds of each unit, handed to `found` on this thread whichever thread looked
/// the unit up, on up to `jobs` threads.
pub(crate) fn lookup_units<T: Send>(
    units: &[Unit],
    jobs: usize,
    lookup: impl Fn(usize, &Unit) -> T + Sync,
    mut found: impl FnMut(usize, T),
) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let threads = jobs.clamp(1, units.len().max(1));
    if threads < 2 {
        for (i, u) in units.iter().enumerate() {
            found(i, lookup(i, u));
        }
        return;
    }
    // reading, unzipping and decoding the entries take the time: the threads take the units
    // from one queue and send what they found here
    let next = AtomicUsize::new(0);
    let (tx, rx) = std::sync::mpsc::channel::<(usize, T)>();
    std::thread::scope(|s| {
        for _ in 0..threads {
            let (tx, next, lookup) = (tx.clone(), &next, &lookup);
            s.spawn(move || {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(u) = units.get(i) else { break };
                    // the receiver lives until every thread has ended
                    let _ = tx.send((i, lookup(i, u)));
                }
            });
        }
        drop(tx);
        for (i, found_one) in rx {
            found(i, found_one);
        }
    });
}

/// The results of `units`, handed to `take` one at a time in their order (17-12): what
/// `session` has, as it is read (on up to `jobs` threads), and the rest from `parse` (given the
/// units the cache lacks, in order). `parse` hands each result to its [`Done`] as soon as the unit
/// is parsed, and the result is stored then, while the other units are parsed (C3-3).
pub fn parse(
    session: &mut Session,
    units: &[Unit],
    jobs: usize,
    take: Done,
    parse: impl FnOnce(&[Unit], Done) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let mut progress = progress(units.len());
    let mut order = InOrder::new(take);
    let mut keys: Vec<Option<Key>> = std::iter::repeat_with(|| None).take(units.len()).collect();
    let mut hit = vec![false; units.len()];
    let shared: &Session = session;
    let lookup = |_, u: &Unit| {
        let key = shared.key(u);
        // shrunk here, not on the thread that takes the results
        let tu = key.as_ref().and_then(|k| shared.get(k)).map(|mut tu| {
            tu.shrink();
            tu
        });
        (key, tu)
    };
    lookup_units(units, jobs, lookup, |i, (key, tu)| {
        if let Some(tu) = tu {
            hit[i] = true;
            progress(true);
            order.put(i, tu);
        }
        keys[i] = key;
    });
    // the place in `units` of each miss, in their order
    let missed: Vec<usize> = (0..units.len()).filter(|&i| !hit[i]).collect();
    session.stats.hits += units.len() - missed.len();
    let misses: Vec<Unit> = missed.iter().map(|&i| units[i].clone()).collect();
    if !misses.is_empty() {
        parse(&misses, &mut |j, mut tu| {
            let i = missed[j];
            match &keys[i] {
                Some(k) => session.put(k, &units[i], &mut tu),
                None => {
                    session.stats.parsed += 1;
                    session.stats.not_stored += 1;
                }
            }
            progress(false);
            // one that waits is shrunk, as the hits are
            if i != order.taken() {
                tu.shrink();
            }
            order.put(i, tu);
        })?;
    }
    session.drop_bufs();
    if order.taken() < units.len() {
        anyhow::bail!("파싱 결과가 모자람");
    }
    Ok(())
}

/// The units a build plans its PCHs over when it parses some of them (a shard): all of them, and
/// each parsed unit's place among them.
#[derive(Clone, Copy)]
pub(crate) struct PchPlan<'a> {
    pub units: &'a [Unit],
    pub to_plan: &'a [usize],
}

/// [`parse_cached_with_plan`] with the PCHs planned over `units` and no `--max-rss`.
#[cfg(test)]
pub(crate) fn parse_cached(
    session: Option<&mut Session>,
    scope: &Scope,
    units: &[Unit],
    skip_ir: &[bool],
    jobs: usize,
    worker: Option<&crate::WorkerCommand>,
    out: crate::worker::Out,
) -> anyhow::Result<Option<u64>> {
    parse_cached_with_plan(
        session, scope, units, skip_ir, jobs, worker, None, None, out,
    )
    .map(|r| r.worker_peak_rss)
}

/// [`parse_cached_with_plan_with_progress`] without a progress sink.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn parse_cached_with_plan(
    session: Option<&mut Session>,
    scope: &Scope,
    units: &[Unit],
    skip_ir: &[bool],
    jobs: usize,
    worker: Option<&crate::WorkerCommand>,
    plan: Option<PchPlan>,
    max_rss: Option<u64>,
    out: crate::worker::Out,
) -> anyhow::Result<ParseRun> {
    parse_cached_with_plan_with_progress(
        session, scope, units, skip_ir, jobs, worker, plan, max_rss, out, None,
    )
}

/// The results of `units` handed to `out` (`worker::run`): those `session` has, each read
/// when its turn comes, and the others parsed and stored meanwhile; without a session, all parsed.
/// Gives the largest peak memory the worker processes told of (Linux), in bytes, along with
/// per-unit timings, hit/stored variant IDs, and PCH telemetry. A unit `skip_ir` marks parses
/// without IR, and is stored so. The PCHs are planned over `plan`'s units, else over `units`, and
/// the [`ParseRun`]'s lists are by a unit's place there; `max_rss` is `--max-rss` in bytes.
#[allow(clippy::too_many_arguments)]
pub(crate) fn parse_cached_with_plan_with_progress(
    session: Option<&mut Session>,
    scope: &Scope,
    units: &[Unit],
    skip_ir: &[bool],
    jobs: usize,
    worker: Option<&crate::WorkerCommand>,
    plan: Option<PchPlan>,
    max_rss: Option<u64>,
    out: crate::worker::Out,
    progress_sink: Option<&crate::progress::ProgressSink>,
) -> anyhow::Result<ParseRun> {
    use crate::worker::run;
    let mut progress = crate::progress::parse_ticker(units.len(), progress_sink);
    let Some(session) = session else {
        let ran = run(
            scope,
            units,
            skip_ir,
            jobs,
            worker,
            None,
            plan,
            max_rss,
            out,
            &mut progress,
            progress_sink,
        )?;
        return Ok(parse_run(ran, plan));
    };
    let shared: &Session = session;
    let heads = matches!(out, crate::worker::Out::Heads(_));
    let mut cached = Cached {
        session: shared,
        keys: std::iter::repeat_with(|| None).take(units.len()).collect(),
        ids: vec![None; units.len()],
        places: vec![None; units.len()],
        heads: std::iter::repeat_with(|| None).take(units.len()).collect(),
        // PCHs are kept beside the cache, but not of files an overlay changes
        store: (scope.overlay.is_none())
            .then(|| crate::pch::Store::new(&shared.cache.dir, &shared.cache.salt)),
    };
    // the first frames only: a result is read when its turn comes, a shard's not at all
    let lookup = |i: usize, u: &Unit| {
        let key = shared.key_for(u, skip_ir.get(i) == Some(&true));
        let forced = shared
            .force_miss
            .as_deref()
            .and_then(|m| m.get(i))
            .copied()
            .unwrap_or(false);
        let found = if forced {
            None
        } else {
            key.as_ref().and_then(|k| shared.check_meta(k, heads))
        };
        (key, found)
    };
    lookup_units(units, jobs, lookup, |i, (key, found)| {
        cached.keys[i] = key;
        if let Some((id, head, place)) = found {
            cached.ids[i] = Some(id);
            cached.places[i] = place;
            cached.heads[i] = heads.then_some(head);
        }
    });
    let ran = run(
        scope,
        units,
        skip_ir,
        jobs,
        worker,
        Some(&cached),
        plan,
        max_rss,
        out,
        &mut progress,
        progress_sink,
    )?;
    session.drop_bufs();
    let stats = &mut session.stats;
    stats.hits += ran.hits;
    stats.parsed += ran.parsed;
    stats.stored += ran.stored;
    stats.not_stored += ran.parsed - ran.stored;
    Ok(parse_run(ran, plan))
}

/// What `ran` tells of each unit it was given, by the unit's place in `plan`.
fn parse_run(ran: crate::worker::Ran, plan: Option<PchPlan>) -> ParseRun {
    fn placed<T: Clone>(of: Vec<Option<T>>, plan: Option<PchPlan>) -> Vec<Option<T>> {
        let Some(plan) = plan else { return of };
        let mut all = vec![None; plan.units.len()];
        for (x, &at) in of.into_iter().zip(plan.to_plan) {
            all[at] = x;
        }
        all
    }
    ParseRun {
        worker_peak_rss: ran.worker_rss,
        unit_timings: placed(ran.costs, plan),
        hit_variants: placed(ran.hit_ids, plan),
        stored_variants: placed(ran.stored_ids, plan),
        pch_stats: ran.pch,
        pch_groups: ran.pch_groups,
    }
}

/// A new file beside `path` to write it through, named by the first number of `next` no file has:
/// another process or host may have left or be writing one.
pub(crate) fn create_tmp(path: &Path, next: &AtomicU64) -> io::Result<(PathBuf, File)> {
    loop {
        let n = next.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_extension(format!("tmp.{}.{n}", std::process::id()));
        match (File::options().write(true).create_new(true)).open(&tmp) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            file => return file.map(|f| (tmp, f)),
        }
    }
}

/// Whether `ext` is what [`create_tmp`] writes for an extension: `tmp.<pid>.<n>`.
pub(crate) fn is_tmp(ext: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    ext.strip_prefix("tmp.")
        .and_then(|rest| rest.split_once('.'))
        .is_some_and(|(pid, n)| digits(pid) && digits(n))
}

/// Writes the entry at `path`: `new` and its result first, then those of `old` kept.
fn write_entry(
    path: &Path,
    new: &VariantMeta,
    payload: &[u8],
    old: Option<Entry>,
) -> io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    write_through(path, |file| write_frames(file, new, payload, old))
}

/// Writes `path` through a file of its own beside it, renamed into place: other threads and
/// processes may write the same one.
fn write_through(path: &Path, write: impl FnOnce(File) -> io::Result<()>) -> io::Result<()> {
    static NEXT_TMP: AtomicU64 = AtomicU64::new(0);
    let (tmp, file) = create_tmp(path, &NEXT_TMP)?;
    write(file)
        .and_then(|()| std::fs::rename(&tmp, path))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
}

/// The first 16 digits of the salt's SHA-256: which entries and PCH manifests are read with it.
pub(crate) fn salt16(salt: &str) -> String {
    hex(&Sha256::digest(salt.as_bytes())[..8])
}

/// The file of a cache folder that says whose it is.
pub(crate) const META_NAME: &str = ".cache-meta.json";
const META_SCHEMA: &str = "repo-atlas-cpp-cache-meta/1";

#[derive(Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct CacheMeta {
    schema: String,
    pub(crate) extract_version: u32,
    pub(crate) format: String,
    /// of the last build that stored results
    pub(crate) salt16: String,
    /// those builds of an older `extract_version` had
    pub(crate) obsolete_salts: BTreeSet<String>,
}

impl CacheMeta {
    /// Whether it is as a build writes it. Its salts tell which entries no program reads any more,
    /// so one that names the salt in use is not to be believed.
    fn valid(&self) -> bool {
        self.schema == META_SCHEMA
            && is_hex(&self.salt16, 16)
            && self.obsolete_salts.iter().all(|s| is_hex(s, 16))
            && !self.obsolete_salts.contains(&self.salt16)
    }
}

/// What the cache in `dir` says of itself, empty when it says nothing; none when the file of that
/// name is not ours (another schema, bad salts, a symlink).
fn read_meta(dir: &Path) -> Option<CacheMeta> {
    match read_meta_result(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Some(CacheMeta::default()),
        read => read.ok().flatten(),
    }
}

/// [`read_meta`]: none when the file is not ours, an error when it is not there (`NotFound`), no
/// regular file or cannot be read.
pub(crate) fn read_meta_result(dir: &Path) -> io::Result<Option<CacheMeta>> {
    let path = dir.join(META_NAME);
    regular(&path)?;
    let meta: Option<CacheMeta> = serde_json::from_slice(&std::fs::read(path)?).ok();
    Ok(meta.filter(CacheMeta::valid))
}

/// The salts the cache in `dir` says no program reads any more; none without metadata of ours.
pub(crate) fn obsolete_salts(dir: &Path) -> io::Result<BTreeSet<String>> {
    let meta = there(read_meta_result(dir))?.flatten();
    Ok(meta.map(|m| m.obsolete_salts).unwrap_or_default())
}

/// Whether `e` says that there is no such file.
fn is_missing(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

/// What was read, none when the file is not there: another process may have removed it.
pub(crate) fn there<T>(read: io::Result<T>) -> io::Result<Option<T>> {
    match read {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        read => read.map(Some),
    }
}

pub(crate) fn link_error(path: &Path) -> io::Error {
    let text = format!("{}은(는) 심볼릭 링크임", path.display());
    io::Error::new(io::ErrorKind::InvalidInput, text)
}

/// An error unless there is a regular file at `path`: reading a FIFO would wait for its writer.
pub(crate) fn regular(path: &Path) -> io::Result<()> {
    let kind = std::fs::symlink_metadata(path)?.file_type();
    if kind.is_symlink() {
        return Err(link_error(path));
    }
    if !kind.is_file() {
        let text = format!("{}은(는) 일반 파일이 아님", path.display());
        return Err(io::Error::new(io::ErrorKind::InvalidInput, text));
    }
    Ok(())
}

/// What a file in a cache folder is to [`prune_cache`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// some program may read it, or be writing it
    Live,
    /// an entry of an older [`FORMAT`]
    LegacyFormat,
    /// named without a `salt16`: its key had a hash of the program
    LegacyKey,
    /// of an older [`EXTRACT_VERSION`]
    ObsoleteSalt,
    /// not a cache's file, or a later program's
    Unknown,
}

/// `text` is `len` digits as [`hex`] writes them.
pub(crate) fn is_hex(text: &str, len: usize) -> bool {
    text.len() == len && (text.bytes()).all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A file name's `salt16`, when it starts with one, and the rest.
pub(crate) fn split_salt(name: &str) -> (Option<&str>, &str) {
    match name.split_once('-') {
        Some((salt, rest)) if is_hex(salt, 16) => (Some(salt), rest),
        _ => (None, name),
    }
}

/// The kind of what is named with `salt` in the current layout.
pub(crate) fn salted_kind(salt: Option<&str>, obsolete: &BTreeSet<String>) -> Kind {
    match salt {
        None => Kind::LegacyKey,
        Some(s) if obsolete.contains(s) => Kind::ObsoleteSalt,
        Some(_) => Kind::Live,
    }
}

/// The kind of the file `name` in a bucket.
pub(crate) fn entry_kind(name: &str, obsolete: &BTreeSet<String>) -> Kind {
    let (salt, rest) = split_salt(name);
    let Some((_, ext)) = rest.split_once('.').filter(|(key, _)| is_hex(key, 64)) else {
        return Kind::Unknown;
    };
    if is_tmp(ext) {
        return Kind::Live;
    }
    match (1..=FORMAT_NUMBER).rev().find(|n| ext == format!("r{n}")) {
        Some(FORMAT_NUMBER) => salted_kind(salt, obsolete),
        Some(_) if salt.is_none() => Kind::LegacyFormat,
        _ => Kind::Unknown,
    }
}

/// Whether `path` is named as an entry of this format, not as one being written.
pub(crate) fn is_entry(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| *e == *format!("r{FORMAT_NUMBER}"))
}

/// Whether there is a folder at `dir`: an error when something else is, a symlink too.
pub(crate) fn real_dir(dir: &Path) -> anyhow::Result<bool> {
    match std::fs::symlink_metadata(dir) {
        Ok(m) if m.is_dir() => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Ok(_) => bail!("{}은(는) 심볼릭 링크이거나 폴더가 아님", dir.display()),
        Err(e) => Err(e).with_context(|| format!("{} 읽기 실패", dir.display())),
    }
}

/// An error unless `dir` has the mode [`private_dir`] leaves it with: one closed to other users that
/// this process can still read is the user's own.
fn check_private(dir: &Path) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        let meta = std::fs::symlink_metadata(dir)?;
        if std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o777 != 0o700 {
            bail!(
                "{}이(가) 사용자 전용 폴더(0700)가 아니어서 쓰지 않음. 폴더를 확인하고 --cache-dir로 지정할 것",
                dir.display()
            );
        }
    }
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// The cache folder `given`, else the default one, and whether it and the PCH folder beside it are
/// there. An error when one is a symlink, or when the default one's parent is not one
/// [`Cache::open_default`] uses. Makes no folder.
pub(crate) fn cache_dirs(given: Option<&Path>) -> anyhow::Result<(PathBuf, bool, bool)> {
    let dir = given.map_or_else(Cache::default_dir, Path::to_path_buf);
    // without a trailing slash, which would follow a symlink
    let dir: PathBuf = dir.components().collect();
    let parent = dir.parent().filter(|_| given.is_none());
    if let Some(parent) = parent
        && real_dir(parent)?
    {
        check_private(parent)?;
    }
    let has_dir = real_dir(&dir)?;
    let has_pch = real_dir(&crate::pch::Store::dir_of(&dir))?;
    Ok((dir, has_dir, has_pch))
}

pub(crate) type Files = Vec<(PathBuf, Kind)>;

/// An error when one of `files` is no regular file (a symlink, a FIFO, a folder) where the cache has
/// one or a folder of its own (`named`): [`scan`] only takes it as unknown.
pub(crate) fn refuse_irregular(files: &Files, named: impl Fn(&str) -> bool) -> io::Result<()> {
    for (path, _) in files.iter().filter(|(_, k)| *k == Kind::Unknown) {
        let name = path.file_name().and_then(|n| n.to_str());
        if name.is_some_and(&named) {
            there(regular(path))?;
        }
    }
    Ok(())
}

/// Every file of the cache in `dir`, without following a symlink.
pub(crate) fn scan(dir: &Path, obsolete: &BTreeSet<String>) -> io::Result<Files> {
    let mut files = Vec::new();
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        let (name, of) = (e.file_name(), e.file_type()?);
        let name = name.to_str().unwrap_or_default();
        if of.is_dir() && is_hex(name, 2) {
            scan_files(&e.path(), &mut files, |n| entry_kind(n, obsolete))?;
            continue;
        }
        let ours = name == META_NAME && read_meta(dir).is_some()
            || of.is_file() && name.strip_prefix(".cache-meta.").is_some_and(is_tmp);
        files.push((e.path(), if ours { Kind::Live } else { Kind::Unknown }));
    }
    Ok(files)
}

/// The files in `dir` by their names; what is no regular file is unknown.
pub(crate) fn scan_files(
    dir: &Path,
    files: &mut Files,
    kind: impl Fn(&str) -> Kind,
) -> io::Result<()> {
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        let kind = match e.file_name().to_str() {
            Some(name) if e.file_type()?.is_file() => kind(name),
            _ => Kind::Unknown,
        };
        files.push((e.path(), kind));
    }
    Ok(())
}

/// What [`prune_cache`] removes.
#[derive(Debug, Clone, Default)]
pub struct PruneOptions {
    /// none: [`Cache::default_dir`]
    pub cache_dir: Option<PathBuf>,
    /// only tell what would be removed
    pub dry_run: bool,
    /// the whole cache and its PCHs, not only what no program reads any more
    pub all: bool,
}

/// What [`prune_cache`] removed, or would with `dry_run`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PruneReport {
    pub cache_dir: PathBuf,
    pub dry_run: bool,
    pub all: bool,
    pub removed_files: usize,
    pub removed_bytes: u64,
    /// of `removed_files`: entries of an older format
    pub legacy_format: usize,
    /// entries whose key had a hash of the program
    pub legacy_key: usize,
    /// entries of an older [`EXTRACT_VERSION`]
    pub obsolete_salt: usize,
    /// files of the PCH folder beside the cache
    pub pch_files: usize,
}

/// Removes the entries and PCH manifests no program reads any more; with `all` the whole cache,
/// or nothing when a file in it is not a cache's. PCHs and temporary files go only with `all`: a
/// manifest or a running build may need them. Follows no symlink and makes no folder. The default
/// cache is only taken from a parent [`Cache::open_default`] uses.
pub fn prune_cache(opts: &PruneOptions) -> anyhow::Result<PruneReport> {
    let (dir, has_dir, has_pch) = cache_dirs(opts.cache_dir.as_deref())?;
    let pch_dir = crate::pch::Store::dir_of(&dir);
    let failed = |dir: &Path| format!("{} 읽기 실패", dir.display());
    let (mut obsolete, mut files, mut pch_files) = (BTreeSet::new(), Vec::new(), Vec::new());
    if has_dir {
        obsolete = read_meta(&dir).unwrap_or_default().obsolete_salts;
        files = scan(&dir, &obsolete).with_context(|| failed(&dir))?;
    }
    if has_pch {
        let kind = |name: &str| crate::pch::Store::file_kind(name, &obsolete);
        scan_files(&pch_dir, &mut pch_files, kind).with_context(|| failed(&pch_dir))?;
    }
    let unknown = |(path, kind): &(PathBuf, Kind)| (*kind == Kind::Unknown).then(|| path.clone());
    if opts.all
        && let Some(path) = files.iter().chain(&pch_files).filter_map(unknown).min()
    {
        bail!(
            "{}은(는) 캐시 파일이 아니어서 --all로 지울 수 없음 (아무것도 지우지 않음)",
            path.display()
        );
    }
    let mut report = PruneReport {
        cache_dir: dir.clone(),
        dry_run: opts.dry_run,
        all: opts.all,
        ..PruneReport::default()
    };
    let entries = files.len();
    for (i, (path, kind)) in files.into_iter().chain(pch_files).enumerate() {
        if kind == Kind::Unknown || kind == Kind::Live && !opts.all {
            continue;
        }
        let bytes = std::fs::symlink_metadata(&path).map_or(0, |m| m.len());
        if !opts.dry_run {
            match std::fs::remove_file(&path) {
                // another process removed it
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                done => done.with_context(|| format!("{} 삭제 실패", path.display()))?,
            }
        }
        report.removed_files += 1;
        report.removed_bytes += bytes;
        match kind {
            _ if i >= entries => report.pch_files += 1,
            Kind::LegacyFormat => report.legacy_format += 1,
            Kind::LegacyKey => report.legacy_key += 1,
            Kind::ObsoleteSalt => report.obsolete_salt += 1,
            Kind::Live | Kind::Unknown => {}
        }
    }
    if opts.all && !opts.dry_run {
        // the folders left empty: one a build wrote to meanwhile stays
        let buckets = std::fs::read_dir(&dir).into_iter().flatten().flatten();
        for made in buckets.map(|e| e.path()).chain([dir, pch_dir]) {
            let _ = std::fs::remove_dir(made);
        }
    }
    Ok(report)
}

/// The list of the variants, `new`'s result, then the results of `old` other than `new`'s
/// ([`VARIANTS`] in all), their frames copied as they are.
fn write_frames(
    mut out: File,
    new: &VariantMeta,
    payload: &[u8],
    old: Option<Entry>,
) -> io::Result<()> {
    let (old, mut from) = match old {
        Some(e) => (e.metas, Some(e.file)),
        None => (Vec::new(), None),
    };
    let mut kept = 1;
    let keep: Vec<bool> = old
        .iter()
        .map(|m| {
            let keep = m.id != new.id && kept < VARIANTS;
            kept += usize::from(keep);
            keep
        })
        .collect();
    let kept_metas = old.iter().zip(&keep).filter(|(_, k)| **k).map(|(m, _)| m);
    let mut start = list_frame(new, &kept_metas.collect::<Vec<_>>())?;
    start.extend_from_slice(&frame_head(new.payload_raw_len, new.payload_lz4_len));
    out.write_all(&start)?;
    out.write_all(payload)?;
    if let Some(from) = from.as_mut() {
        for (m, keep) in old.iter().zip(keep) {
            copy_frame(from, m.frame_len(), keep.then_some(&mut out))?;
        }
    }
    Ok(())
}

/// The magic and the list frame: `new`, then `kept`.
fn list_frame(new: &VariantMeta, kept: &[&VariantMeta<&str>]) -> io::Result<Vec<u8>> {
    // a postcard sequence, its length before its items: those of `kept` are of another type
    let list = postcard::to_stdvec(&(1 + kept.len(), new))
        .and_then(|list| {
            kept.iter()
                .try_fold(list, |list, m| postcard::to_extend(m, list))
        })
        .map_err(io::Error::other)?;
    let packed = lz4_flex::block::compress(&list);
    let len = |n: usize| u32::try_from(n).map_err(io::Error::other);
    let mut out = Vec::with_capacity(20 + packed.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&frame_head(len(list.len())?, len(packed.len())?));
    out.extend_from_slice(&packed);
    Ok(out)
}

/// The next `frame` bytes of `from`, copied to `out` or skipped.
fn copy_frame(from: &mut File, frame: u64, out: Option<&mut File>) -> io::Result<()> {
    let Some(out) = out else {
        let skip = i64::try_from(frame).map_err(io::Error::other)?;
        return from.seek(SeekFrom::Current(skip)).map(drop);
    };
    if io::copy(&mut from.take(frame), out)? != frame {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(())
}

/// The variants of the entry at `path` as stored, placeholders and all: their read files and
/// results as JSON.
#[cfg(test)]
pub(crate) fn stored_variants(path: &Path) -> Vec<serde_json::Value> {
    let mut bufs = Bufs::default();
    let mut variants = Vec::new();
    for i in 0.. {
        let mut entry = open_entry(path, &mut bufs.packed, &mut bufs.list).expect("entry");
        if i == entry.metas.len() {
            break;
        }
        let bytes = entry.payload(i, &mut bufs.packed).expect("result");
        let mut tu = decode_cached_tu(&bytes).expect("result");
        tu.ir = (tu.ir).map(|ir| crate::parse::StoredIr::live(ir.into_ir()));
        let m = &entry.metas[i];
        let (deps, excluded_deps) = (&m.deps, &m.excluded_deps);
        variants.push(serde_json::json!({"deps": deps, "excluded_deps": excluded_deps, "tu": tu}));
    }
    variants
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        /// [`open_entry`]'s calls on this thread
        pub(super) static ENTRIES_OPENED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    /// With coverage a hit unpacks its entry's list once: the place found then has the files the
    /// result read, unless the entry was written again since.
    #[test]
    fn a_hit_with_coverage_opens_its_entry_once() {
        let dir = temp("once");
        let header = dir.join("h.h");
        std::fs::write(&header, "one").expect("write");
        let (a, scope) = (unit(&dir, "a.cpp"), scope(&dir.to_string_lossy()));
        let cache = Cache::new(dir.join("cache"), String::new());
        let parsed = || Tu {
            file: "a.cpp".into(),
            includes: vec![header.clone()],
            ..Tu::default()
        };
        let mut session = cache.session(&scope, None);
        session.collect_coverage = true;
        let key = session.key(&a).expect("key");
        session.put(&key, &a, &mut parsed());
        let opened = || ENTRIES_OPENED.replace(0);
        opened();
        let (id, head, place) = session.check_meta(&key, false).expect("matched");
        assert!(head.includes.is_empty());
        let place = place.expect("whole");
        assert_eq!(session.load_place(&key, &place), Some(parsed()));
        assert_eq!(opened(), 1);
        // a shard hands the head on, with them
        let (_, head, place_of_head) = session.check_meta(&key, true).expect("matched");
        assert_eq!(head.includes, std::slice::from_ref(&header));
        assert!(place_of_head.expect("whole").includes.is_empty());
        // another variant is first now
        std::fs::write(&header, "two").expect("write");
        let mut other = cache.session(&scope, None);
        other.put(&key, &a, &mut parsed());
        assert_eq!(session.load_place(&key, &place), None);
        assert_eq!(session.load_variant(&key, &id), Some(parsed()));
        std::fs::remove_dir_all(&dir).expect("rm");
    }

    /// A parse tells of each unit, by its place in the plan: what it cost, and the id of the result
    /// the cache gave or took, with worker processes and here, in order and heads alone.
    #[test]
    fn a_parse_tells_the_cost_and_the_cached_result_of_each_unit() {
        use crate::worker::Out;
        let dir = crate::paths::canonical(&temp("costs"));
        let mut units: Vec<Unit> = [
            "int a(void) { return 0; }\nint b(void) { return 1; }\n",
            "int c;\n",
        ]
        .iter()
        .enumerate()
        .map(|(i, text)| crate::worker::tests::source(&dir, i, text))
        .collect();
        // not stored: a missing include
        units.push(crate::worker::tests::source(
            &dir,
            2,
            "#include \"none.h\"\n",
        ));
        let mut all = units.clone();
        all.insert(0, crate::worker::tests::source(&dir, 9, "int z;\n"));
        let scope = scope(&dir.to_string_lossy());
        for (jobs, heads) in [(1, false), (1, true), (2, false), (2, true)] {
            let cache = Cache::open(&dir.join(format!("cache-{jobs}-{heads}"))).expect("cache");
            let run = || {
                let mut session = cache.session(&scope, None);
                let mut take = |_: usize, _: GatheredTu| {};
                let mut order = InOrder::new(&mut take);
                let mut head = |_: usize, _: ReplyHead| {};
                let out = match heads {
                    true => Out::Heads(&mut head),
                    false => Out::InOrder(&mut order),
                };
                let plan = PchPlan {
                    units: &all,
                    to_plan: &[1, 2, 3],
                };
                let worker: Option<&crate::WorkerCommand> = (jobs > 1).then_some(&worker);
                parse_cached_with_plan(
                    Some(&mut session),
                    &scope,
                    &units,
                    &[],
                    jobs,
                    worker,
                    Some(plan),
                    None,
                    out,
                )
                .expect("parsed")
            };
            let (cold, warm) = (run(), run());
            let case = format!("jobs {jobs}, heads {heads}");
            let defs = |r: &ParseRun| -> Vec<Option<(bool, bool, Option<u32>)>> {
                let cost =
                    |c: &crate::UnitCostRecord| (c.cache_hit, c.parse_ms.is_some(), c.def_count);
                r.unit_timings
                    .iter()
                    .map(|c| c.as_ref().map(cost))
                    .collect()
            };
            let parsed = |n| Some((false, true, Some(n)));
            let hit = Some((true, false, None));
            assert_eq!(
                defs(&cold),
                [None, parsed(2), parsed(0), parsed(0)],
                "{case}"
            );
            assert_eq!(defs(&warm), [None, hit, hit, parsed(0)], "{case}");
            assert_eq!(cold.hit_variants, [None; 4], "{case}");
            assert_eq!(warm.stored_variants, [None; 4], "{case}");
            assert_eq!(warm.hit_variants, cold.stored_variants, "{case}");
            let stored: Vec<bool> = cold.stored_variants.iter().map(Option::is_some).collect();
            assert_eq!(stored, [false, true, true, false], "{case}");
            let pch = cold.pch_stats.expect("units were parsed");
            assert_eq!(
                (pch.units_with_pch, pch.units_without_pch),
                (0, 3),
                "{case}"
            );
        }
        std::fs::remove_dir_all(&dir).expect("rm");
    }

    fn scope(root: &str) -> Scope {
        Scope {
            root: PathBuf::from(root),
            ..Scope::default()
        }
    }

    #[test]
    fn kept_sdk_link_revalidates_its_current_target() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("atlas-cache-sdk-{}", std::process::id()));
        let root = dir.join("repo");
        fs::create_dir_all(&root).unwrap();
        let link = dir.join("sdk").join("current");
        let scope = Scope {
            root: root.clone(),
            symlinks_keep: true,
            include_roots: vec![(Some("ext".into()), link.clone())],
            ..Scope::default()
        };
        let unit = Unit {
            file: root.join("main.cpp"),
            dir: root,
            args: vec!["clang++".into(), "-I".into(), link.display().to_string()],
            outputs: Vec::new(),
        };
        fs::write(&unit.file, "#include <api.h>\n").unwrap();
        for (version, name) in [("v1", "old_fn"), ("v2", "new_fn")] {
            let target = dir.join("sdk").join(version);
            fs::create_dir_all(&target).unwrap();
            fs::write(target.join("api.h"), format!("inline void {name}() {{}}\n")).unwrap();
            #[cfg(unix)]
            std::os::unix::fs::symlink(&target, &link).unwrap();
            #[cfg(windows)]
            assert!(
                std::process::Command::new("cmd")
                    .args(["/C", "mklink", "/J"])
                    .args([&link, &target])
                    .output()
                    .unwrap()
                    .status
                    .success()
            );

            let cache = Cache::open(&dir.join("cache")).unwrap();
            let mut session = cache.session(&scope, None);
            let key = session.key(&unit).unwrap();
            assert!(session.get(&key).is_none(), "{version} should miss");
            let mut tu = {
                let _guard = crate::lock();
                crate::parse::Parser::new().unwrap().parse(&unit, &scope)
            };
            session.put(&key, &unit, &mut tu);
            let stored = session.get(&key).unwrap();
            assert_eq!(
                stored
                    .defs
                    .iter()
                    .map(|d| d.name.as_str())
                    .collect::<Vec<_>>(),
                [name]
            );
            #[cfg(unix)]
            fs::remove_file(&link).unwrap();
            #[cfg(windows)]
            fs::remove_dir(&link).unwrap();
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn paths_become_placeholders_and_back() {
        let a = Placeholders::new(Path::new("/tmp/wt-a"), Some(Path::new("/tmp/wt-a/build")));
        assert_eq!(a.generic("-I/tmp/wt-a/build/gen"), "-I\u{1}B/gen");
        assert_eq!(a.generic("-I/tmp/wt-a/include"), "-I\u{1}R/include");
        let b = Placeholders::new(Path::new("/tmp/wt-b"), Some(Path::new("/tmp/bb")));
        let g = a.generic("/tmp/wt-a/x.h /tmp/wt-a/build/y.h");
        assert_eq!(b.concrete(&g), "/tmp/wt-b/x.h /tmp/bb/y.h");
        // a text without the paths or the placeholders is not copied
        assert!(matches!(a.generic("/elsewhere/x.h"), Cow::Borrowed(_)));
        assert!(matches!(b.concrete("/elsewhere/x.h"), Cow::Borrowed(_)));
        // Windows paths, to a share, the build folder deeper in the checkout
        let w1 = Placeholders::new(Path::new(r"C:\wt-a"), Some(Path::new(r"C:\wt-a\out\build")));
        let share = r"\\srv\share\wt-b";
        let share_build = format!(r"{share}\out\build");
        let w2 = Placeholders::new(Path::new(share), Some(Path::new(&share_build)));
        let g = w1.generic(r"C:\wt-a\x.h;C:\wt-a\out\build\gen\y.h");
        assert_eq!(g, "\u{1}R\\x.h;\u{1}B\\gen\\y.h");
        let expected = format!(r"{share}\x.h;{share}\out\build\gen\y.h");
        assert_eq!(w2.concrete(&g), expected);
        // a worker process given no checkout (`Scope::default`) writes no placeholder
        let none = Placeholders::new(Path::new(""), None);
        assert!(matches!(none.generic("a.c"), Cow::Borrowed("a.c")));
        // the session's, as paths
        let c = Cache::new(PathBuf::from("/nowhere"), String::new());
        let s = scope("/tmp/wt-a");
        let s = c.session(&s, None);
        assert_eq!(s.generic("/tmp/wt-a/x.h"), "\u{1}R/x.h");
        assert_eq!(s.concrete("\u{1}R/a.h"), Path::new("/tmp/wt-a/a.h"));
        assert!(matches!(s.concrete("/elsewhere/a.h"), Cow::Borrowed(_)));
    }

    #[test]
    fn a_placeholder_is_found_at_any_place_of_a_text_of_any_length() {
        // bytes next to 1, and those a borrow between the bytes of a word could take for it
        for fill in ["\0", "\u{2}", "a", "\u{81}", "\u{101}"] {
            for n in 0..40 {
                let text = fill.repeat(n);
                assert!(!Placeholders::has_placeholder(&text), "{text:?}");
                for (at, _) in text.char_indices() {
                    let text = format!("{}\u{1}{}", &text[..at], &text[at..]);
                    assert!(Placeholders::has_placeholder(&text), "{text:?}");
                }
            }
        }
    }

    #[test]
    fn a_sessions_large_buffers_are_cut_between_results() {
        let c = Cache::new(PathBuf::from("/nowhere"), String::new());
        let s = scope("/tmp/wt-a");
        let s = c.session(&s, None);
        let sizes = |b: &mut Bufs| [&b.packed, &b.list, &b.result].map(Vec::capacity);
        s.with_bufs(|b| {
            for buf in [&mut b.packed, &mut b.list, &mut b.result] {
                sized(buf, 16 << 20);
            }
        });
        let [packed, list, result] = s.with_bufs(|b| sizes(b));
        assert!(packed <= FRAME_BUF.0 && list <= FRAME_BUF.0 && result <= RESULT_BUF.0);
        // one within the limit keeps its bytes
        s.with_bufs(|b| sized(&mut b.result, 3 << 20).fill(7));
        assert_eq!(s.with_bufs(|b| b.result.len()), 3 << 20);
    }

    /// The rewriting in one pass gives what replacing the build folder, then the checkout gave.
    #[test]
    fn paths_are_rewritten_as_by_two_replacements() {
        let builds = [None, Some("/a/a/b"), Some("/a/a"), Some("/out"), Some("/a")];
        let texts = [
            "",
            "/",
            "f",
            "_ZN1a1bEv",
            "/a/a",
            "/a/a/a/b",
            "/a/a/b/a/a/b/x /a/a/a/a/y",
            "-I/out/gen:/a/a/out/é.h/out",
            "x/a/a/bb/a",
        ];
        for build in builds {
            let places = Placeholders::new(Path::new("/a/a"), build.map(Path::new));
            for text in texts {
                let two = text.replace(build.unwrap_or("\0"), BUILD);
                let two = two.replace("/a/a", ROOT);
                assert_eq!(places.generic(text), two, "{build:?} {text}");
                assert_eq!(places.has_path(text), two != text, "{build:?} {text}");
                assert_eq!(places.concrete(&two), text, "{build:?} {text}");
            }
            for text in ["\u{1}", "\u{1}\u{1}Rx\u{1}", "\u{1}é\u{1}B"] {
                let two = text.replace(ROOT, "/a/a");
                let two = build.map_or(two.clone(), |b| two.replace(BUILD, b));
                assert_eq!(places.concrete(text), two, "{build:?} {text:?}");
            }
        }
    }

    /// The list of an entry is one postcard sequence of its variants, those kept borrowed or not.
    #[test]
    fn the_list_is_a_postcard_sequence_of_owned_or_borrowed_variants() {
        let meta = |n: u8| VariantMeta {
            id: [n; 32],
            head: CachedHead {
                file: format!("\u{1}R/{n}.c"),
                error_count: 300,
                ..CachedHead::default()
            },
            deps: vec![
                (format!("\u{1}R/{n}.h"), [n; 16]),
                ("/usr/x.h".into(), [7; 16]),
            ],
            excluded_deps: vec![(format!("{n}.h"), n == 1)],
            shadow_paths: vec![format!("\u{1}R/early/{n}.h")],
            payload_lz4_len: 70_000,
            payload_raw_len: 5,
            has_placeholders: n == 2,
        };
        let all = [meta(1), meta(2), meta(3)];
        let sequence = postcard::to_stdvec(all.as_slice()).expect("list");
        let borrowed: Vec<VariantMeta<&str>> = postcard::from_bytes(&sequence).expect("read");
        let frame = list_frame(&all[0], &[&borrowed[1], &borrowed[2]]).expect("frame");
        let (raw_len, lz4_len) = lens(frame[4..12].try_into().expect("lens"));
        assert_eq!(
            (&frame[..4], frame.len()),
            (&MAGIC[..], 12 + lz4_len as usize)
        );
        let list = lz4_flex::block::decompress(&frame[12..], raw_len as usize).expect("unpack");
        assert_eq!(list, sequence);
    }

    #[test]
    fn the_public_paths_are_part_of_the_key() {
        let dir = std::env::temp_dir().join(format!("atlas-cache-key-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let file = dir.join("a.cpp");
        std::fs::write(&file, "int f() { return 1; }\n").expect("write");
        let c = Cache::new(dir.join("cache"), String::new());
        let unit = Unit {
            file: file.clone(),
            dir: dir.clone(),
            args: vec!["-std=c++17".into()],
            outputs: Vec::new(),
        };
        let a = Scope {
            root: dir.clone(),
            ..scope("/unused")
        };
        let b = Scope {
            public: vec!["include/".into()],
            ..a.clone()
        };
        let ka = c.session(&a, None).key(&unit).expect("key").path;
        let kb = c.session(&b, None).key(&unit).expect("key").path;
        assert_ne!(ka, kb);
        // a unit parsed without IR has the key it has with --no-ir
        let no_ir = c.session(&a, None).key_for(&unit, true).expect("key").path;
        let a_no_ir = Scope { no_ir: true, ..a };
        assert_ne!(no_ir, ka);
        assert_eq!(
            no_ir,
            c.session(&a_no_ir, None).key(&unit).expect("key").path
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Stage 1 scope fields: the symlink mode, the include roots and clang's resource folder
    /// are in the key; the overlay is there only as the bytes it shows, wherever its VFS file is.
    #[test]
    fn the_key_follows_the_scope_and_the_overlaid_bytes() {
        let dir = std::env::temp_dir().join(format!("atlas-cache-scope-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (file, text) in [
            ("base/a.cpp", "int f() { return 1; }\n"),
            ("ov1/a.cpp", "int f() { return 2; }\n"),
            ("ov1/new/n.h", "int n();\n"),
            ("ov2/a.cpp", "int f() { return 2; }\n"),
            ("ov2/new/n.h", "int n();\n"),
            ("ov3/a.cpp", "int f() { return 3; }\n"),
        ] {
            std::fs::create_dir_all(dir.join(file).parent().expect("parent")).expect("dir");
            std::fs::write(dir.join(file), text).expect("write");
        }
        let c = Cache::new(dir.join("cache"), String::new());
        let root = dir.join("base");
        let unit = Unit {
            file: root.join("a.cpp"),
            dir: root.clone(),
            args: vec!["clang++".into(), "-std=c++17".into()],
            outputs: Vec::new(),
        };
        let base = scope(&root.to_string_lossy());
        let key = |s: &Scope| c.session(s, None).key(&unit).expect("key").path;
        let changed = [
            Scope {
                symlinks_keep: true,
                ..base.clone()
            },
            Scope {
                include_roots: vec![(Some("ext".into()), dir.join("ext"))],
                ..base.clone()
            },
            Scope {
                clang_resource_dir: Some(dir.join("resource")),
                ..base.clone()
            },
        ];
        let mut keys: Vec<_> = changed.iter().map(&key).collect();
        keys.push(key(&base));
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), 4);

        let overlaid = |ov: &str, yaml: &str| Scope {
            overlay: Some(dir.join(ov)),
            vfs_overlay: Some(dir.join(yaml)),
            ..base.clone()
        };
        let (one, two) = (overlaid("ov1", "t1.yaml"), overlaid("ov2", "t2.yaml"));
        assert_eq!(key(&one), key(&two));
        assert_ne!(key(&one), key(&overlaid("ov3", "t1.yaml")));
        assert_ne!(key(&one), key(&base));

        // a result that read a header only the overlay has is stored, and found again by the
        // same bytes in another overlay, not without it
        let mut tu = Tu {
            file: "a.cpp".into(),
            includes: vec![root.join("new/n.h")],
            ..Tu::default()
        };
        let mut session = c.session(&one, None);
        let k = session.key(&unit).expect("key");
        session.put(&k, &unit, &mut tu);
        assert_eq!((session.stats.stored, session.stats.not_stored), (1, 0));
        let other = c.session(&two, None);
        assert!(other.get(&other.key(&unit).expect("key")).is_some());
        let plain = c.session(&base, None);
        assert!(plain.get(&k).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lookups_on_threads_hand_on_what_one_thread_does() {
        let dir = std::env::temp_dir().join(format!("atlas-cache-jobs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        // the last unit's source file is missing, so it has no key
        let units: Vec<Unit> = (0..12)
            .map(|i| {
                let file = dir.join(format!("u{i}.c"));
                if i < 11 {
                    std::fs::write(&file, format!("int f{i}(void) {{ return {i}; }}\n"))
                        .expect("write");
                }
                Unit {
                    file,
                    dir: dir.clone(),
                    args: vec!["-c".into()],
                    outputs: Vec::new(),
                }
            })
            .collect();
        let scope = Scope {
            root: dir.clone(),
            ..scope("/unused")
        };
        let tu = |u: &Unit| Tu {
            file: u
                .file
                .file_name()
                .expect("name")
                .to_string_lossy()
                .into_owned(),
            ..Tu::default()
        };
        let run = |jobs: usize| {
            let c = Cache::new(dir.join(format!("cache-{jobs}")), String::new());
            // units 2, 5, 8 and 11 are not in the cache
            let mut fill = c.session(&scope, None);
            for (_, u) in units[..11].iter().enumerate().filter(|(i, _)| i % 3 != 2) {
                let key = fill.key(u).expect("key");
                fill.put(&key, u, &mut tu(u));
            }
            let mut session = c.session(&scope, None);
            let (mut taken, mut misses) = (Vec::new(), Vec::new());
            parse(
                &mut session,
                &units,
                jobs,
                &mut |i, t| taken.push((i, t.file)),
                |m, done| {
                    misses = m.iter().map(|u| tu(u).file).collect();
                    // the last first, as worker processes may hand them on
                    for (j, u) in m.iter().enumerate().rev() {
                        done(j, tu(u));
                    }
                    Ok(())
                },
            )
            .expect("parse");
            (misses, taken, session.stats)
        };
        let one = run(1);
        assert_eq!(run(4), one);
        let (misses, taken, stats) = one;
        assert_eq!(misses, ["u2.c", "u5.c", "u8.c", "u11.c"]);
        let all: Vec<_> = (0..12).map(|i| (i, format!("u{i}.c"))).collect();
        assert_eq!(taken, all);
        let expected = Stats {
            hits: 8,
            parsed: 4,
            stored: 3,
            not_stored: 1,
            ..Stats::default()
        };
        assert_eq!(stats, expected);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn coverage_survives_workers_in_process_and_both_cache_paths() -> anyhow::Result<()> {
        use crate::{Extra, Options, build_with};
        use atlas_model::schema::{BaseCommit, Repo};
        use std::fs;
        let root = crate::paths::canonical(&temp("coverage"));
        let options = Options {
            dir: root.clone(),
            compile_commands: None,
            worker: Some(&worker),
            jobs: 2,
            repo: Repo {
                name: "coverage".into(),
                badge: None,
                example: None,
                version: None,
                lang: None,
                library: None,
            },
            commit: BaseCommit {
                sha: "worktree".into(),
                title: None,
                pr: None,
                merged_at: None,
            },
            config: &Default::default(),
        };
        let cache = Cache::open(&root.join("cache"))?;
        let mut extra = Extra {
            cache: Some(&cache),
            no_git: true,
            no_cmake: true,
            no_ir: true,
            collect_coverage: true,
            ..Default::default()
        };
        fs::write(
            root.join("CMakeLists.txt"),
            "message(FATAL_ERROR forbidden)",
        )?;
        assert!(
            build_with(&options, &extra)
                .err()
                .unwrap()
                .to_string()
                .contains("--no-cmake")
        );
        fs::write(root.join("h.h"), "int h();\n")?;
        let mut entries = vec![];
        for name in ["a.cc", "b.cc", "skip.rc"] {
            fs::write(
                root.join(name),
                format!("#include \"h.h\"\nint f{}(){{return h();}}\n", &name[..1]),
            )?;
            entries.push(
                serde_json::json!({"directory":root,"file":name,"arguments":["clang++","-c",name]}),
            );
        }
        fs::write(
            root.join("compile_commands.json"),
            serde_json::to_vec(&entries)?,
        )?;
        let fresh = build_with(&options, &extra)?.report;
        assert_eq!(fresh.targets_from, "folders");
        assert!(fresh.targets_note.is_none());
        assert_eq!(
            fresh.source_input.unwrap().git_state,
            atlas_common::source_input::GitState::Unknown
        );
        assert_eq!(fresh.skipped_unit_files, ["skip.rc"]);
        assert_eq!(fresh.unit_coverage.len(), 2);
        for u in &fresh.unit_coverage {
            assert_eq!(u.status, "ok");
            assert!(u.includes.iter().any(|p| p == "h.h"), "{u:?}");
        }
        for shard in [None, Some((0, 1))] {
            extra.shard = shard;
            let warm = build_with(&options, &extra)?.report;
            assert_eq!(warm.cache.unwrap().hits, 2);
            assert_eq!(warm.unit_coverage, fresh.unit_coverage);
        }
        extra.shard = None;
        extra.cache = None;
        let single = Options { jobs: 1, ..options };
        assert_eq!(
            build_with(&single, &extra)?.report.unit_coverage,
            fresh.unit_coverage
        );
        extra.collect_coverage = false;
        let json = serde_json::to_value(build_with(&single, &extra)?.report)?;
        assert!(json.get("unitCoverage").is_none() && json.get("skippedUnitFiles").is_none());
        fs::remove_dir_all(root)?;
        Ok(())
    }

    /// A temporary folder of the test, made empty.
    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("atlas-cache-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        dir
    }

    fn unit(dir: &Path, name: &str) -> Unit {
        let file = dir.join(name);
        std::fs::write(&file, format!("// {name}\n")).expect("write");
        Unit {
            file,
            dir: dir.to_path_buf(),
            args: vec!["-c".into()],
            outputs: Vec::new(),
        }
    }

    /// An entry says whether its result has a path to put back, and the IR is stored compressed.
    #[test]
    fn a_result_with_a_path_in_it_is_marked_and_read_back() {
        let dir = temp("placeholders");
        let c = Cache::new(dir.join("cache"), String::new());
        let scope = scope(&dir.to_string_lossy());
        let mut s = c.session(&scope, None);
        let path = format!("{}/h.h:1:1: error", dir.to_string_lossy());
        for (name, error, marked) in [("a.cpp", "error", false), ("b.cpp", path.as_str(), true)] {
            let unit = unit(&dir, name);
            let k = s.key(&unit).expect("key");
            let mut tu = Tu {
                file: name.into(),
                errors: vec![error.into(), error.into()],
                ir: Some(crate::parse::StoredIr::live(Default::default())),
                ..Tu::default()
            };
            let parsed = tu.clone();
            s.put(&k, &unit, &mut tu);
            let compressed = |tu: &Tu| {
                let ir = tu.ir.as_ref();
                ir.is_some_and(|ir| matches!(ir, crate::parse::StoredIr::Compressed { .. }))
            };
            assert!(compressed(&tu));
            let place = s.check_meta(&k, false).expect("stored").2.expect("whole");
            assert_eq!(place.has_placeholders, marked, "{name}");
            for read in [s.get(&k), s.load_place(&k, &place)] {
                let read = read.expect("read");
                assert!(compressed(&read));
                assert_eq!(read, parsed);
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A file another writer has under the next temporary names is left as it is.
    #[test]
    fn a_colliding_temporary_file_is_neither_cut_nor_removed() {
        let dir = temp("collide");
        let entry = dir.join("k.r28");
        let next = AtomicU64::new(7);
        let named = |n: u32| entry.with_extension(format!("tmp.{}.{n}", std::process::id()));
        for n in [7, 8] {
            std::fs::write(named(n), "theirs").expect("write");
        }
        let (tmp, _) = create_tmp(&entry, &next).expect("the next number");
        assert_eq!(tmp, named(9));
        assert_eq!(next.load(Ordering::Relaxed), 10);
        for n in [7, 8] {
            assert_eq!(std::fs::read(named(n)).expect("read"), b"theirs");
        }
        // an error that is no collision ends it
        assert!(create_tmp(&dir.join("none").join("k.r28"), &next).is_err());
        std::fs::remove_dir_all(&dir).expect("rm");
    }

    #[test]
    fn the_default_cache_is_in_a_private_folder_of_the_user() {
        let base = temp("default");
        let at = |set: &[(&str, &Path)]| {
            let set: HashMap<_, _> = set.iter().map(|(n, p)| (n.to_string(), *p)).collect();
            default_parent(|n| set.get(n).map(|p| p.as_os_str().to_owned()))
        };
        let (xdg, home) = (base.join("xdg"), base.join("home"));
        let (var, own) = if cfg!(windows) {
            ("LOCALAPPDATA", home.join("repo-atlas"))
        } else {
            ("HOME", home.join(".cache").join("repo-atlas"))
        };
        let both = at(&[("XDG_CACHE_HOME", &xdg), (var, &home)]);
        assert_eq!(both, Some(xdg.join("repo-atlas")));
        assert_eq!(at(&[(var, &home)]), Some(own.clone()));
        let relative = at(&[("XDG_CACHE_HOME", Path::new("rel")), (var, &home)]);
        assert_eq!(relative, Some(own.clone()));
        assert_eq!(at(&[]), None);
        // made again and used again, but not where only a new folder will do
        private_dir(&own, true).expect("made");
        private_dir(&own, true).expect("used again");
        let taken = private_dir(&own, false).expect_err("there");
        assert_eq!(taken.kind(), io::ErrorKind::AlreadyExists);
        let (one, two) = (
            new_temp_parent().expect("one"),
            new_temp_parent().expect("two"),
        );
        assert_ne!(one, two);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt, symlink};
            for dir in [&own, &one] {
                let mode = std::fs::metadata(dir)
                    .expect("metadata")
                    .permissions()
                    .mode();
                assert_eq!(mode & 0o777, 0o700, "{}", dir.display());
            }
            // A symlink at `repo-atlas` is rejected and its target permissions stay untouched.
            let target = base.join("shared-target");
            std::fs::create_dir_all(&target).expect("target");
            std::fs::set_permissions(&target, PermissionsExt::from_mode(0o755)).expect("chmod");
            let link = base.join("linked-repo-atlas");
            symlink(&target, &link).expect("symlink");
            assert!(private_dir(&link, true).is_err());
            assert_eq!(
                private_dir(&link, false)
                    .expect_err("link collision")
                    .kind(),
                io::ErrorKind::AlreadyExists
            );
            let file = base.join("existing-file");
            std::fs::write(&file, "x").expect("file");
            assert_eq!(
                private_dir(&file, false)
                    .expect_err("file collision")
                    .kind(),
                io::ErrorKind::AlreadyExists
            );
            let target_mode = std::fs::metadata(&target)
                .expect("meta")
                .permissions()
                .mode();
            assert_eq!(target_mode & 0o777, 0o755);
        }
        for dir in [base, one, two] {
            std::fs::remove_dir_all(dir).expect("rm");
        }
    }

    /// The matching reads only the first frame; a result is loaded by its id wherever a later
    /// write moved it, and not when it is gone, cut short or does not unpack.
    #[test]
    fn results_are_matched_on_the_first_frame_and_loaded_by_id() {
        let dir = temp("ids");
        let (unit, header) = (unit(&dir, "a.cpp"), dir.join("h.h"));
        let c = Cache::new(dir.join("cache"), String::new());
        let scope = scope(&dir.to_string_lossy());
        let tu = |v: &str| Tu {
            file: "a.cpp".into(),
            errors: vec![v.into()],
            ..Tu::default()
        };
        // a result per content of the header, each in a session of its own (hashes are read once)
        let mut ids = Vec::new();
        for v in ["one", "two"] {
            std::fs::write(&header, v).expect("write");
            let mut s = c.session(&scope, None);
            let k = s.key(&unit).expect("key");
            let mut parsed = Tu {
                includes: vec![header.clone()],
                ..tu(v)
            };
            s.put(&k, &unit, &mut parsed);
            ids.push(s.check_meta(&k, false).expect("stored").0);
        }
        assert_ne!(ids[0], ids[1]);
        let s = c.session(&scope, None);
        let k = s.key(&unit).expect("key");
        assert_eq!(k.path.extension(), Some("r28".as_ref()));
        assert_eq!(s.get(&k), Some(tu("two")));
        assert_eq!(s.load_variant(&k, &ids[0]), Some(tu("one")), "second now");
        assert_eq!(s.load_variant(&k, &ids[1]), Some(tu("two")));
        assert_eq!(s.load_variant(&k, &[0; 32]), None);
        std::fs::write(&header, "one").expect("write");
        let s = c.session(&scope, None);
        let (id, head, place) = s.check_meta(&k, false).expect("matched");
        assert_eq!((id, head.errors), (ids[0], vec!["one".to_string()]));
        let place = place.expect("whole");
        assert!(place.skip > 0, "second now");
        assert_eq!(s.load_place(&k, &place), Some(tu("one")));
        let whole = std::fs::read(&k.path).expect("read");
        let list_len = u32::from_le_bytes(whole[8..12].try_into().expect("len"));
        let results = 12 + list_len as usize;
        let id = |s: &Session| s.check_meta(&k, false).map(|m| m.0);
        // the results do not unpack, the entry is cut short: they are matched, not loaded
        let mut spoiled = whole.clone();
        spoiled[results..].fill(0xFF);
        for bytes in [&spoiled[..], &whole[..whole.len() - 1]] {
            std::fs::write(&k.path, bytes).expect("write");
            assert_eq!(id(&s), Some(ids[0]));
            assert_eq!(s.load_variant(&k, &ids[0]), None);
            assert_eq!(s.load_place(&k, &place), None);
        }
        // an entry of another format, or a list cut short, is not matched
        let mut other = whole.clone();
        other[..4].copy_from_slice(b"AC22");
        for bytes in [&other[..], &whole[..results - 1]] {
            std::fs::write(&k.path, bytes).expect("write");
            assert_eq!(id(&s), None);
            assert_eq!(s.load_variant(&k, &ids[0]), None);
        }
        std::fs::write(&k.path, &whole).expect("write");
        assert_eq!(s.load_variant(&k, &ids[0]), Some(tu("one")));
        // written again, the entry has the result first: not where it was, but still by its id
        let includes = std::slice::from_ref(&header);
        let (head, raw) = {
            let mut t = Tu {
                includes: includes.to_vec(),
                ..tu("one")
            };
            let head = ReplyHead::take(&mut t);
            let raw = crate::worker::encode(&t, &s.places, Vec::new()).expect("encode");
            (head, raw)
        };
        assert!(s.put_raw(&k, &unit, &head, &raw).is_some());
        assert_eq!(s.load_place(&k, &place), None);
        assert_eq!(s.load_variant(&k, &ids[0]), Some(tu("one")));
        std::fs::remove_file(&k.path).expect("remove");
        assert_eq!(id(&s), None);
        assert_eq!(s.load_variant(&k, &ids[0]), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Results put on threads at once: every one of one key is kept, each key's own is found.
    #[test]
    fn puts_on_threads_keep_every_result() {
        let dir = temp("put");
        let units: Vec<Unit> = (0..16).map(|i| unit(&dir, &format!("u{i}.c"))).collect();
        let headers: Vec<PathBuf> = (0..8).map(|i| dir.join(format!("h{i}.h"))).collect();
        for h in &headers {
            std::fs::write(h, h.to_string_lossy().as_bytes()).expect("write");
        }
        let scope = scope(&dir.to_string_lossy());
        let (one, many) = (
            Cache::new(dir.join("one"), String::new()),
            Cache::new(dir.join("many"), String::new()),
        );
        let (s, t) = (one.session(&scope, None), many.session(&scope, None));
        let tu = |i: usize| Tu {
            file: format!("u{i}.c"),
            ..Tu::default()
        };
        // a result as a worker process hands it on: the head with the files it read, the rest
        let raw = |i: usize, includes: &[PathBuf]| {
            let mut t = Tu {
                includes: includes.to_vec(),
                ..tu(i)
            };
            let head = ReplyHead::take(&mut t);
            (
                head,
                crate::worker::encode(&t, &s.places, Vec::new()).expect("encode"),
            )
        };
        let first = &units[0];
        let key = s.key(first).expect("key");
        std::thread::scope(|threads| {
            for (i, u) in units.iter().enumerate() {
                let (s, t, key, headers) = (&s, &t, &key, &headers);
                threads.spawn(move || {
                    if let Some(h) = headers.get(i) {
                        let (head, raw) = raw(i, std::slice::from_ref(h));
                        assert!(s.put_raw(key, first, &head, &raw).is_some());
                    }
                    let k = t.key(u).expect("key");
                    let (head, raw) = raw(i, &[]);
                    assert!(t.put_raw(&k, u, &head, &raw).is_some());
                });
            }
        });
        for (i, h) in headers.iter().enumerate() {
            let id = s
                .meta(first, std::slice::from_ref(h), false)
                .expect("meta")
                .id;
            assert_eq!(s.load_variant(&key, &id), Some(tu(i)));
        }
        let bucket = key.path.parent().expect("bucket");
        let files = std::fs::read_dir(bucket).expect("bucket").count();
        assert_eq!(files, 1, "a temporary file is left");
        for (i, u) in units.iter().enumerate() {
            assert_eq!(t.get(&t.key(u).expect("key")), Some(tu(i)));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    use crate::worker::tests::{source, worker};
    use crate::worker::{Out, ReplyHead};

    /// Units of real C: `f<i>` in `u<i>.c`, those but the first stored with a stand-in result
    /// (no definitions), and the cache.
    fn stored(name: &str, n: usize) -> (PathBuf, Scope, Vec<Unit>, Cache) {
        let dir = crate::paths::canonical(&temp(name));
        let units: Vec<Unit> = (0..n)
            .map(|i| source(&dir, i, &format!("int f{i}(void) {{ return {i}; }}\n")))
            .collect();
        let scope = scope(&dir.to_string_lossy());
        let c = Cache::new(dir.join("cache"), String::new());
        let mut fill = c.session(&scope, None);
        for u in &units[1..] {
            let k = fill.key(u).expect("key");
            fill.put(&k, u, &mut Tu::default());
        }
        (dir, scope, units, c)
    }

    /// The first unit is parsed while the others are read, no further than the window past it;
    /// a result gone after it was matched is parsed again by the worker processes, not counted
    /// as read.
    #[test]
    fn hits_are_read_within_a_window_while_the_first_unit_is_parsed() {
        let (dir, scope, units, c) = stored("window", 20);
        let mut session = c.session(&scope, None);
        // past the window (4 with 2 jobs) until the first result is handed on
        let gone = session.key(&units[9]).expect("key").path;
        let mut taken = Vec::new();
        let mut take = |i: usize, tu: GatheredTu| {
            let tu = tu.into_tu();
            if i == 0 {
                std::fs::remove_file(&gone).expect("remove");
            }
            taken.push((i, tu.defs.first().map(|d| d.name.clone())));
        };
        let mut order = InOrder::new(&mut take);
        let out = Out::InOrder(&mut order);
        parse_cached(
            Some(&mut session),
            &scope,
            &units,
            &[],
            2,
            Some(&worker),
            out,
        )
        .expect("parse");
        let max_early = order.max_early();
        assert!(max_early <= 4, "{max_early} results waited");
        let parsed = |i: usize| Some(format!("f{i}"));
        let expected: Vec<_> = (0..20)
            .map(|i| (i, [0, 9].contains(&i).then(|| parsed(i)).flatten()))
            .collect();
        assert_eq!(taken, expected);
        let stats = Stats {
            hits: 18,
            parsed: 2,
            stored: 2,
            not_stored: 0,
            ..Stats::default()
        };
        assert_eq!(session.stats, stats);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A cache that has every unit starts a worker process only for a result gone after it was
    /// matched, and one for all of those.
    #[test]
    fn a_full_cache_starts_a_worker_only_for_a_result_gone() {
        let (dir, scope, units, c) = stored("full", 8);
        let mut fill = c.session(&scope, None);
        let k = fill.key(&units[0]).expect("key");
        fill.put(&k, &units[0], &mut Tu::default());
        let mut session = c.session(&scope, None);
        // past the window (4 with 2 jobs) until the first result is handed on
        let gone = [5, 7].map(|i| session.key(&units[i]).expect("key").path);
        let mut names = Vec::new();
        let mut take = |i: usize, tu: GatheredTu| {
            let tu = tu.into_tu();
            if i == 0 {
                gone.iter()
                    .for_each(|g| std::fs::remove_file(g).expect("remove"));
            }
            names.push(tu.defs.first().map(|d| d.name.clone()));
        };
        let started = std::sync::Arc::new(AtomicU64::new(0));
        let count = started.clone();
        let counted = move || {
            count.fetch_add(1, Ordering::Relaxed);
            worker()
        };
        let out = Out::InOrder(&mut InOrder::new(&mut take));
        parse_cached(
            Some(&mut session),
            &scope,
            &units,
            &[],
            2,
            Some(&counted),
            out,
        )
        .expect("parse");
        assert_eq!(started.load(Ordering::Relaxed), 1);
        let mut expected = vec![None; 8];
        expected[5] = Some("f5".to_string());
        expected[7] = Some("f7".to_string());
        assert_eq!(names, expected);
        let stats = Stats {
            hits: 6,
            parsed: 2,
            stored: 2,
            not_stored: 0,
            ..Stats::default()
        };
        assert_eq!(session.stats, stats);
        // what was parsed again is stored
        let s = c.session(&scope, None);
        let k = s.key(&units[5]).expect("key");
        assert_eq!(s.get(&k).expect("stored").defs[0].name, "f5");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A result with a missing `#include` or a failure is stored and read with `--cache-errors`
    /// alone, whichever way it is looked up, with its paths in this checkout.
    #[test]
    fn error_results_are_kept_with_cache_errors_alone() {
        let dir = temp("errors");
        let unit = unit(&dir, "a.cpp");
        let scope = scope(&dir.to_string_lossy());
        let missing = Tu {
            includes: vec![dir.join("gone.h")],
            missing_include: true,
            ..Tu::default()
        };
        let failed = Tu {
            failed: Some(format!("{}: no", unit.file.display())),
            ..Tu::default()
        };
        for (n, mut tu) in [missing, failed].into_iter().enumerate() {
            let c = Cache::new(dir.join(format!("cache{n}")), String::new());
            let session = |cache_errors| {
                let mut s = c.session(&scope, None);
                s.cache_errors = cache_errors;
                s
            };
            let (mut on, mut off) = (session(true), session(false));
            let k = on.key(&unit).expect("key");
            off.put(&k, &unit, &mut tu);
            assert_eq!((off.stats.stored, off.stats.not_stored), (0, 1));
            on.put(&k, &unit, &mut tu);
            assert_eq!((on.stats.stored, on.stats.not_stored), (1, 0));
            tu.includes.clear();
            let (id, head, _) = on.check_meta(&k, true).expect("matched");
            let head = head.reply(&on.places);
            assert_eq!(
                (head.missing_include, &head.failed),
                (tu.missing_include, &tu.failed)
            );
            assert_eq!(on.get(&k).as_ref(), Some(&tu));
            assert_eq!(on.load_variant(&k, &id).as_ref(), Some(&tu));
            assert!(off.check_meta(&k, true).is_none());
            assert_eq!((off.get(&k), off.load_variant(&k, &id)), (None, None));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A shard hands on each result's head as it comes and stores the result as the worker wrote
    /// it, which a later build reads.
    #[test]
    fn a_shard_hands_on_heads_and_stores_what_a_full_build_reads() {
        let dir = crate::paths::canonical(&temp("heads"));
        std::fs::write(dir.join("h.h"), "int h(void);\n").expect("write");
        let units = [
            source(&dir, 0, "#include \"h.h\"\nint a(void) { return h(); }\n"),
            source(&dir, 1, "int b(void) { return nope; }\n"),
            source(&dir, 2, "#include \"gone.h\"\nint c(void) { return 0; }\n"),
        ];
        let scope = scope(&dir.to_string_lossy());
        let c = Cache::new(dir.join("cache"), String::new());
        let mut session = c.session(&scope, None);
        let mut heads: [Option<ReplyHead>; 3] = Default::default();
        let mut put = |i: usize, head: ReplyHead| heads[i] = Some(head);
        let out = Out::Heads(&mut put);
        parse_cached(
            Some(&mut session),
            &scope,
            &units,
            &[],
            2,
            Some(&worker),
            out,
        )
        .expect("parse");
        let stats = Stats {
            hits: 0,
            parsed: 3,
            stored: 2,
            not_stored: 1,
            ..Stats::default()
        };
        assert_eq!(session.stats, stats);
        let [a, b, gone] = heads.map(|h| h.expect("head"));
        for (head, i) in [(&a, 0), (&b, 1), (&gone, 2)] {
            assert!(head.file.ends_with(&format!("u{i}.c")), "{head:?}");
            assert_eq!(head.failed, None);
        }
        assert!(a.includes.iter().any(|p| p.ends_with("h.h")), "{a:?}");
        let clean = (a.error_count, a.errors.len(), a.missing_include);
        assert_eq!(clean, (0, 0, false));
        assert!(a.error_categories.is_empty());
        assert!(
            b.error_count > 0 && !b.errors.is_empty() && !b.missing_include,
            "{b:?}"
        );
        assert!(!b.error_categories.is_empty(), "{b:?}");
        assert!(gone.missing_include && gone.error_count > 0, "{gone:?}");
        assert!(gone.error_categories.missing_header > 0, "{gone:?}");
        // an unsharded build reads both results the shard stored
        let mut session = c.session(&scope, None);
        let mut names = Vec::new();
        let mut take = |_: usize, tu: GatheredTu| names.push(tu.into_tu().defs[0].name.clone());
        let out = Out::InOrder(&mut InOrder::new(&mut take));
        parse_cached(
            Some(&mut session),
            &scope,
            &units,
            &[],
            2,
            Some(&worker),
            out,
        )
        .expect("parse");
        assert_eq!(names, ["a", "b", "c"]);
        let stats = Stats {
            hits: 2,
            parsed: 1,
            stored: 0,
            not_stored: 1,
            ..Stats::default()
        };
        assert_eq!(session.stats, stats);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A shard hands on the heads its entries list and reads no result, on this thread
    /// (`--jobs 1`) or with worker processes: every result is spoiled, and one read would miss
    /// and be parsed.
    #[test]
    fn a_shard_reads_no_result_of_a_hit() {
        let dir = crate::paths::canonical(&temp("shard-hits"));
        let units: Vec<Unit> = (0..6).map(|i| source(&dir, i, "int f(void);\n")).collect();
        let scope = scope(&dir.to_string_lossy());
        let c = Cache::new(dir.join("cache"), String::new());
        let result = |u: &Unit| Tu {
            file: u.file.display().to_string(),
            error_count: 1,
            errors: vec![format!("{}:1:1: error", u.file.display())],
            diagnostics: vec![DiagRecord {
                file: u.file.display().to_string(),
                message: format!("in {}", dir.display()),
                ..DiagRecord::default()
            }],
            ..Tu::default()
        };
        let mut fill = c.session(&scope, None);
        for u in &units {
            let k = fill.key(u).expect("key");
            fill.put(&k, u, &mut result(u));
            let mut bytes = std::fs::read(&k.path).expect("read");
            let list_len = u32::from_le_bytes(bytes[8..12].try_into().expect("len"));
            bytes[12 + list_len as usize..].fill(0xFF);
            std::fs::write(&k.path, bytes).expect("write");
        }
        let no_worker = || -> std::process::Command { panic!("a worker process for a full cache") };
        for jobs in [1, 2] {
            let mut session = c.session(&scope, None);
            let mut heads: Vec<Option<ReplyHead>> = vec![None; units.len()];
            let mut put = |i: usize, head: ReplyHead| heads[i] = Some(head);
            let out = Out::Heads(&mut put);
            parse_cached(
                Some(&mut session),
                &scope,
                &units,
                &[],
                jobs,
                Some(&no_worker),
                out,
            )
            .expect("parse");
            let stats = Stats {
                hits: 6,
                ..Stats::default()
            };
            assert_eq!(session.stats, stats, "jobs {jobs}");
            for (u, head) in units.iter().zip(heads) {
                let (head, tu) = (head.expect("head"), result(u));
                let got = (head.file, head.error_count, head.errors, head.failed);
                assert_eq!(got, (tu.file, 1, tu.errors, None), "jobs {jobs}");
                assert_eq!(head.diagnostics, tu.diagnostics, "jobs {jobs}");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Without a session, every unit is parsed, in order.
    #[test]
    fn without_a_cache_every_unit_is_parsed_in_order() {
        let (dir, scope, units, _) = stored("nocache", 6);
        let mut names = Vec::new();
        let mut take =
            |i: usize, tu: GatheredTu| names.push((i, tu.into_tu().defs[0].name.clone()));
        let out = Out::InOrder(&mut InOrder::new(&mut take));
        parse_cached(None, &scope, &units, &[], 3, Some(&worker), out).expect("parse");
        let expected: Vec<_> = (0..6).map(|i| (i, format!("f{i}"))).collect();
        assert_eq!(names, expected);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn in_order_in_runs_advances_each_run_independently() {
        let mut got = Vec::new();
        let mut take = |i: usize, _: Tu| got.push(i);
        // 10 units across 3 runs of size 4: [0..4], [4..8], [8..10]
        let mut order = InOrder::in_runs(3, 10, &mut take);
        for i in [5, 4, 9, 8, 1, 0, 2, 3, 6, 7] {
            order.put(i, Tu::default());
        }
        assert_eq!(order.taken(), 10);
        assert_eq!(order.early_len(), 0);
        drop(order);
        assert_eq!(got, [4, 5, 8, 9, 0, 1, 2, 3, 6, 7]);
    }

    #[test]
    fn a_file_name_tells_what_prune_does_with_it() {
        assert!(FORMAT.ends_with(&format!("/{FORMAT_NUMBER}")));
        assert_eq!(MAGIC, format!("AC{FORMAT_NUMBER}").as_bytes());
        let (key, old, other) = ("0f".repeat(32), "a".repeat(16), "b".repeat(16));
        let obsolete = BTreeSet::from([old.clone()]);
        for (name, kind) in [
            (format!("{key}.r1"), Kind::LegacyFormat),
            (format!("{key}.r27"), Kind::LegacyFormat),
            (format!("{key}.r28"), Kind::LegacyKey),
            (format!("{old}-{key}.r28"), Kind::ObsoleteSalt),
            (format!("{other}-{key}.r28"), Kind::Live),
            (format!("{key}.tmp.1.2"), Kind::Live),
            (format!("{old}-{key}.tmp.1.2"), Kind::Live),
            (format!("{key}.tmp.notes"), Kind::Unknown),
            (format!("{key}.tmp.1"), Kind::Unknown),
            (format!("{key}.tmp.1."), Kind::Unknown),
            (format!("{key}.tmp..2"), Kind::Unknown),
            (format!("{key}.tmp.1.2.3"), Kind::Unknown),
            (format!("{key}.tmp.1.2x"), Kind::Unknown),
            (format!("{key}.r0"), Kind::Unknown),
            (format!("{key}.r027"), Kind::Unknown),
            (format!("{key}.r+27"), Kind::Unknown),
            (format!("{key}.r29"), Kind::Unknown),
            (format!("{old}-{key}.r29"), Kind::Unknown),
            (format!("{old}-{key}.r27"), Kind::Unknown),
            (format!("{}.r27", key.to_uppercase()), Kind::Unknown),
            (format!("{}.r27", &key[1..]), Kind::Unknown),
            (key.clone(), Kind::Unknown),
            ("notes.r27".into(), Kind::Unknown),
        ] {
            assert_eq!(entry_kind(&name, &obsolete), kind, "{name}");
        }
    }

    /// The salts of older extractions are kept as obsolete, but not that of the program running:
    /// an older one may still use the cache.
    #[test]
    fn the_metadata_keeps_the_salts_of_older_extractions() {
        const OLD: &str = "aaaaaaaaaaaaaaaa";
        const OLDER: &str = "bbbbbbbbbbbbbbbb";
        const OTHER: &str = "cccccccccccccccc";
        let dir = temp("meta");
        let c = Cache::new(dir.clone(), "salt".into());
        let meta = |version, salt16: &str, obsolete: &[&str]| CacheMeta {
            schema: META_SCHEMA.into(),
            extract_version: version,
            format: FORMAT.into(),
            salt16: salt16.into(),
            obsolete_salts: obsolete.iter().map(|s| s.to_string()).collect(),
        };
        let ours = c.salt16.as_str();
        for (before, obsolete) in [
            (None, &[][..]),
            (
                Some(meta(EXTRACT_VERSION - 1, OLD, &[OLDER])),
                &[OLD, OLDER],
            ),
            // another libclang with the same extraction, and a later program
            (Some(meta(EXTRACT_VERSION, OTHER, &[OLD])), &[OLD]),
            (Some(meta(EXTRACT_VERSION + 1, OTHER, &[OLD, ours])), &[OLD]),
        ] {
            let path = dir.join(META_NAME);
            let _ = std::fs::remove_file(&path);
            if let Some(before) = before {
                std::fs::write(&path, serde_json::to_vec(&before).expect("json")).expect("write");
            }
            c.write_meta().expect("written");
            assert!(read_meta(&dir) == Some(meta(EXTRACT_VERSION, ours, obsolete)));
        }
        assert_eq!(std::fs::read_dir(&dir).expect("dir").count(), 1);
        std::fs::remove_dir_all(&dir).expect("rm");
    }

    #[test]
    fn a_file_hash_is_read_in_pieces() {
        let exe = std::env::current_exe().expect("exe");
        assert_eq!(
            streamed_file_hash(&exe).expect("read"),
            atlas_model::hash::file_hash(&std::fs::read(&exe).expect("read"))
        );
    }

    /// A25: forwarded `-include`/`-imacros` commands hash differently from legacy pre-v0.9.0 keys
    /// while ordinary commands keep identical keys.
    #[test]
    fn forwarded_forced_include_distinguishes_legacy_cache_key() {
        let dir = temp("fwd-key");
        let src = dir.join("a.c");
        let hdr = dir.join("cfg.h");
        std::fs::write(&src, "int main(void) { return 0; }\n").expect("src");
        std::fs::write(&hdr, "#define OK 1\n").expect("hdr");
        let cache = Cache::new(dir.join("cache"), "salt".into());
        let scope = Scope {
            root: dir.clone(),
            no_ir: true,
            ..Scope::default()
        };
        let sess = cache.session(&scope, None);
        let fwd_arg = format!("-Wp,-include,{}", hdr.to_string_lossy());
        let unit = Unit {
            file: src.clone(),
            dir: dir.clone(),
            args: vec!["cc".into(), fwd_arg, "-c".into(), "a.c".into()],
            outputs: Vec::new(),
        };
        let plain = Unit {
            file: src,
            dir: dir.clone(),
            args: vec!["cc".into(), "-c".into(), "a.c".into()],
            outputs: Vec::new(),
        };
        assert!(crate::parse::has_forwarded_forced_include(
            &crate::parse::clang_args_for_scope(&unit, &scope)
        ));
        assert!(!crate::parse::has_forwarded_forced_include(
            &crate::parse::clang_args_for_scope(&plain, &scope)
        ));
        let legacy_hash = |u: &Unit| -> [u8; 32] {
            let content = sess.hash(&u.file).expect("hash");
            let mut h = Sha256::new();
            let mut put = |s: &str| {
                h.update(s.as_bytes());
                h.update([0u8]);
            };
            put(&cache.salt);
            put(&scope.generated.join("\n"));
            put(&scope.public.join("\n"));
            put(if scope.symlinks_keep {
                "keep"
            } else {
                "resolve"
            });
            put("");
            put("no_ir");
            put(&sess.generic(&u.file.to_string_lossy()));
            put(&sess.generic(&u.dir.to_string_lossy()));
            for a in crate::parse::clang_args_for_scope(u, &scope) {
                put(&sess.generic(&a));
            }
            for (name, value) in crate::pch::search_env(&u.args) {
                put(&name);
                put(&value);
            }
            put(&hex(&content));
            h.finalize().into()
        };
        // Ordinary commands remain 100% compatible with legacy pre-v0.9.0 cache keys.
        assert_eq!(
            sess.key_for(&plain, true).expect("plain key").hash,
            legacy_hash(&plain)
        );
        // Forwarded `-Wp,-include,<abs>` cannot collide with a legacy pre-v0.9.0 cache entry.
        let actual = sess.key_for(&unit, true).expect("fwd key");
        assert_ne!(actual.hash, legacy_hash(&unit));
        // A43: `-resource-dir` with direct absolute `-include` also gets a distinct key so legacy
        // v0.8.0 entries that omitted resource-dir shadow tracking cannot cause stale hits.
        let res_unit = Unit {
            file: plain.file.clone(),
            dir: dir.clone(),
            args: vec![
                "cc".into(),
                "-include".into(),
                hdr.to_string_lossy().into_owned(),
                "-resource-dir".into(),
                dir.join("sdk").to_string_lossy().into_owned(),
                "-idirafter".into(),
                dir.join("fallback").to_string_lossy().into_owned(),
                "-c".into(),
                "a.c".into(),
            ],
            outputs: Vec::new(),
        };
        let res_key = sess.key_for(&res_unit, true).expect("res key");
        assert_ne!(res_key.hash, legacy_hash(&res_unit));
        std::fs::remove_dir_all(&dir).expect("rm");
    }
}
