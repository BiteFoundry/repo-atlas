//! The binary form of an atlas (`ABIN` v1): a data file that was read and checked once, kept so that
//! the next run reads only the sections it needs.
//!
//! All numbers are little-endian:
//!
//! - the head: [`MAGIC`], flags (bit 0: the data passed validation), the SHA-256 and the length of
//!   the JSON it was made from, the version of the program that made it (length and text), and for
//!   each section its number, offset, raw length, stored length and the first 16 bytes of the
//!   SHA-256 of what is stored
//! - `Header`, `Graph` and `Refs`: JSON in one LZ4 block. JSON, because the records leave out absent
//!   fields, which formats that go by position cannot read back
//! - `Code`: the bodies in the order of [`functions_in_order`](crate::packed::functions_in_order),
//!   in blocks of [`CODE_CHUNK`]. An index comes first: how many bodies and blocks there are, each
//!   block's offset after the index, lengths and hash, and each body's block, offset and length. Of
//!   this section the raw length and the hash are those of the index
use crate::json::{self, read::Reader};
use crate::packed::CODE_CHUNK;
use crate::schema::*;
use lz4_flex::block::{compress_prepend_size, decompress_size_prepended};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const MAGIC: &[u8; 6] = b"ABIN\x01\x00";
const TRUSTED_VALIDATED: u16 = 1;

const HEADER: usize = 0;
const GRAPH: usize = 1;
const REFS: usize = 2;
const CODE: usize = 3;

/// A block in the index of the bodies: offset, stored length, raw length, hash.
const CHUNK_ENTRY: usize = 8 + 4 + 4 + 16;
/// A body in it: block, offset, length.
const SLOT_ENTRY: usize = 4 + 4 + 4;

/// Everything but the base, the commits, the references and the tests.
pub type AtlasHeader = AtlasOf<()>;

/// Which sections to read. The header always is; the commits and the tests come with the graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadSections {
    pub graph: bool,
    pub refs: bool,
    /// The bodies, which are empty otherwise. They need the graph, so it is read too.
    pub code: bool,
}

impl ReadSections {
    pub const ALL: Self = Self {
        graph: true,
        refs: true,
        code: true,
    };
    pub const GRAPH: Self = Self {
        graph: true,
        refs: false,
        code: false,
    };
}

/// The JSON file an atlas was read from, by its content, and the version of the reader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub sha256: [u8; 32],
    pub len: u64,
    pub tool_version: String,
}

impl Source {
    /// Reads the whole of `file`, and leaves it at its start.
    pub fn of(file: &mut File, tool_version: &str) -> io::Result<Self> {
        let (sha256, len) = content_hash(file)?;
        Ok(Self {
            sha256,
            len,
            tool_version: tool_version.into(),
        })
    }
}

/// The SHA-256 and the length of all that is in `file`, which is left at its start.
pub fn content_hash(file: &mut File) -> io::Result<([u8; 32], u64)> {
    file.rewind()?;
    let (mut hash, mut len) = (Sha256::new(), 0);
    let mut buffer = vec![0; 256 * 1024];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                hash.update(&buffer[..n]);
                len += n as u64;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    file.rewind()?;
    Ok((hash.finalize().into(), len))
}

/// Wraps a writer and computes the SHA-256 digest and byte length of everything written through it.
pub struct HashingWriter<W> {
    inner: W,
    hasher: Sha256,
    len: u64,
}

impl<W> HashingWriter<W> {
    pub fn new(inner: W) -> Self {
        Self {
            inner,
            hasher: Sha256::new(),
            len: 0,
        }
    }

    pub fn into_source(self, tool_version: &str) -> (W, Source) {
        (
            self.inner,
            Source {
                sha256: self.hasher.finalize().into(),
                len: self.len,
                tool_version: tool_version.into(),
            },
        )
    }
}

impl<W: Write> Write for HashingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.hasher.update(&buf[..n]);
        self.len += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

#[derive(Serialize)]
struct GraphRef<'a> {
    base: &'a Base,
    commits: &'a Option<Vec<Commit>>,
    tests: &'a Option<Vec<Test>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Graph {
    base: Base,
    commits: Option<Vec<Commit>>,
    tests: Option<Vec<Test>>,
}

/// The functions in the order of [`functions_in_order`](crate::packed::functions_in_order).
fn functions_mut(atlas: &mut Atlas) -> impl Iterator<Item = &mut Function> {
    let deltas = atlas.commits.iter_mut().flatten();
    let deltas = deltas.filter_map(|c| c.delta.as_mut()?.functions.as_mut());
    let changed = deltas.flat_map(|fx| {
        let added = fx.added.iter_mut().flatten();
        added.chain(fx.modified.iter_mut().flatten())
    });
    atlas.base.functions.iter_mut().chain(changed)
}

fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("ABIN: {what}"))
}

fn sum(bytes: &[u8]) -> [u8; 16] {
    *Sha256::digest(bytes).first_chunk().expect("32 bytes")
}

fn small(len: usize) -> io::Result<u32> {
    u32::try_from(len).map_err(|_| bad("section over 4 GiB"))
}

/// A section as it is stored.
struct Packed {
    bytes: Vec<u8>,
    raw_len: u32,
    sum: [u8; 16],
}

fn pack(value: &impl Serialize) -> io::Result<Packed> {
    let mut raw = Vec::new();
    json::write(&mut raw, value, 0)?;
    let raw_len = small(raw.len())?;
    let bytes = compress_prepend_size(&raw);
    let sum = sum(&bytes);
    Ok(Packed {
        bytes,
        raw_len,
        sum,
    })
}

fn pack_codes(codes: &[String]) -> io::Result<Packed> {
    let (mut chunks, mut slots, mut blocks) = (Vec::new(), Vec::new(), Vec::new());
    for (k, list) in codes.chunks(CODE_CHUNK).enumerate() {
        let mut raw = String::new();
        for code in list {
            for n in [k, raw.len(), code.len()] {
                slots.extend(small(n)?.to_le_bytes());
            }
            raw.push_str(code);
        }
        let raw_len = small(raw.len())?;
        let block = compress_prepend_size(raw.as_bytes());
        chunks.extend((blocks.len() as u64).to_le_bytes());
        chunks.extend(small(block.len())?.to_le_bytes());
        chunks.extend(raw_len.to_le_bytes());
        chunks.extend(sum(&block));
        blocks.extend(block);
    }
    let mut bytes = Vec::with_capacity(8 + chunks.len() + slots.len() + blocks.len());
    bytes.extend(small(codes.len())?.to_le_bytes());
    bytes.extend(small(codes.len().div_ceil(CODE_CHUNK))?.to_le_bytes());
    bytes.extend(chunks);
    bytes.extend(slots);
    let (raw_len, sum) = (small(bytes.len())?, sum(&bytes));
    bytes.extend(blocks);
    Ok(Packed {
        bytes,
        raw_len,
        sum,
    })
}

/// Writes `atlas`, which was made from `source`. `validated`: it has passed validation. The bodies
/// are out of `atlas` while the graph is written, and back in it afterwards.
pub fn write(
    out: &mut impl Write,
    atlas: &mut Atlas,
    source: &Source,
    validated: bool,
) -> io::Result<()> {
    let header = pack(&AtlasOf {
        schema: atlas.schema.clone(),
        repo: atlas.repo.clone(),
        index: atlas.index.clone(),
        snapshot: atlas.snapshot.clone(),
        compile_config: atlas.compile_config.clone(),
        surfaces: atlas.surfaces.clone(),
        refs: None,
        file_hashes: atlas.file_hashes.clone(),
        no_code: atlas.no_code,
        crates: atlas.crates.clone(),
        base: (),
        commits: None,
        tests: None,
        couplings: atlas.couplings.clone(),
        policy: atlas.policy.clone(),
        ui: atlas.ui.clone(),
        statechart: atlas.statechart.clone(),
    })?;
    let refs = pack(&atlas.refs)?;
    let codes: Vec<String> = functions_mut(atlas)
        .map(|f| std::mem::take(&mut f.code))
        .collect();
    let code = pack_codes(&codes);
    let graph = pack(&GraphRef {
        base: &atlas.base,
        commits: &atlas.commits,
        tests: &atlas.tests,
    });
    for (f, code) in functions_mut(atlas).zip(codes) {
        f.code = code;
    }
    let sections = [header, graph?, refs, code?];

    let version = source.tool_version.as_bytes();
    let version_len = u16::try_from(version.len()).map_err(|_| bad("tool version"))?;
    let mut head = MAGIC.to_vec();
    let flags = if validated { TRUSTED_VALIDATED } else { 0 };
    head.extend(flags.to_le_bytes());
    head.extend(source.sha256);
    head.extend(source.len.to_le_bytes());
    head.extend(version_len.to_le_bytes());
    head.extend(version);
    let mut offset = (head.len() + sections.len() * Entry::LEN) as u64;
    for (id, s) in sections.iter().enumerate() {
        head.push(id as u8);
        head.extend(offset.to_le_bytes());
        head.extend(s.raw_len.to_le_bytes());
        head.extend(small(s.bytes.len())?.to_le_bytes());
        head.extend(s.sum);
        offset += s.bytes.len() as u64;
    }
    out.write_all(&head)?;
    sections.iter().try_for_each(|s| out.write_all(&s.bytes))
}

/// The next `N` bytes of `bytes`.
fn take<const N: usize>(bytes: &mut &[u8]) -> io::Result<[u8; N]> {
    let (first, rest) = bytes.split_first_chunk().ok_or_else(|| bad("cut off"))?;
    *bytes = rest;
    Ok(*first)
}

fn number(bytes: &mut &[u8]) -> io::Result<u32> {
    take(bytes).map(u32::from_le_bytes)
}

/// Where something is stored: a section in the file, or a block of bodies after the index.
#[derive(Debug, Clone, Copy)]
struct Entry {
    offset: u64,
    raw_len: u32,
    len: u32,
    sum: [u8; 16],
}

impl Entry {
    const LEN: usize = 1 + 8 + 4 + 4 + 16;

    fn within(self, size: u64) -> io::Result<Self> {
        match self.offset.checked_add(self.len.into()) {
            Some(end) if end <= size => Ok(self),
            _ => Err(bad("section out of bounds")),
        }
    }
}

fn checked(bytes: Vec<u8>, want: [u8; 16]) -> io::Result<Vec<u8>> {
    if sum(&bytes) != want {
        return Err(bad("checksum"));
    }
    Ok(bytes)
}

fn unpack(block: &[u8], raw_len: u32) -> io::Result<Vec<u8>> {
    // the length is allocated before it is reached, and LZ4 makes a byte into 255 at most
    let possible = u64::from(raw_len) <= 255 * block.len() as u64;
    if !possible || number(&mut &*block)? != raw_len {
        return Err(bad("raw length"));
    }
    let raw = decompress_size_prepended(block).map_err(|e| bad(&e.to_string()))?;
    if raw.len() != raw_len as usize {
        return Err(bad("raw length"));
    }
    Ok(raw)
}

fn parse<T: DeserializeOwned>(raw: &[u8]) -> io::Result<T> {
    let _guard = Reading {
        text_len: raw.len(),
        options: ReadOptions::default(),
    }
    .enter();
    if let Ok(value) = Reader::new(&mut &*raw).read() {
        return Ok(value);
    }
    Ok(serde_json::from_slice(raw)?)
}

/// The index of the `Code` section.
struct CodeIndex {
    /// Where the blocks start in the file, and how many bytes they have.
    blocks: (u64, u64),
    chunks: Vec<Entry>,
    /// The block, the offset in it and the length of each body.
    slots: Vec<[u32; 3]>,
}

/// An open `ABIN` file. What is read is checked against its bounds and its hash.
pub struct BinaryAtlas {
    file: File,
    validated: bool,
    source: Source,
    sections: [Entry; 4],
}

/// Whether the file at `path` starts as an `ABIN` one.
pub fn is_abin(path: &Path) -> bool {
    let mut magic = [0; MAGIC.len()];
    File::open(path).is_ok_and(|mut f| f.read_exact(&mut magic).is_ok()) && magic == *MAGIC
}

impl BinaryAtlas {
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut file = File::open(path)?;
        let size = file.metadata()?.len();
        let mut head = [0; MAGIC.len() + 2 + 32 + 8 + 2];
        file.read_exact(&mut head)?;
        let mut head = &head[..];
        if take(&mut head)? != *MAGIC {
            return Err(bad("magic"));
        }
        let flags = u16::from_le_bytes(take(&mut head)?);
        let sha256 = take(&mut head)?;
        let len = u64::from_le_bytes(take(&mut head)?);
        let version_len = u16::from_le_bytes(take(&mut head)?);
        let mut version = vec![0; version_len.into()];
        file.read_exact(&mut version)?;
        let mut directory = [0; 4 * Entry::LEN];
        file.read_exact(&mut directory)?;
        let mut directory = &directory[..];
        let mut sections = Vec::with_capacity(4);
        for id in 0..4 {
            if take(&mut directory)? != [id] {
                return Err(bad("section number"));
            }
            let entry = Entry {
                offset: u64::from_le_bytes(take(&mut directory)?),
                raw_len: number(&mut directory)?,
                len: number(&mut directory)?,
                sum: take(&mut directory)?,
            };
            sections.push(entry.within(size)?);
        }
        Ok(Self {
            file,
            validated: flags & TRUSTED_VALIDATED != 0,
            source: Source {
                sha256,
                len,
                tool_version: String::from_utf8(version).map_err(|_| bad("tool version"))?,
            },
            sections: sections.try_into().expect("four sections"),
        })
    }

    pub fn source(&self) -> &Source {
        &self.source
    }

    fn bytes(&mut self, offset: u64, len: u32, sum: [u8; 16]) -> io::Result<Vec<u8>> {
        self.file.seek(SeekFrom::Start(offset))?;
        let mut bytes = vec![0; len as usize];
        self.file.read_exact(&mut bytes)?;
        checked(bytes, sum)
    }

    fn section<T: DeserializeOwned>(&mut self, id: usize) -> io::Result<T> {
        let s = self.sections[id];
        let block = self.bytes(s.offset, s.len, s.sum)?;
        let raw = unpack(&block, s.raw_len)?;
        drop(block);
        parse(&raw)
    }

    pub fn read_header(&mut self) -> io::Result<AtlasHeader> {
        let header: AtlasHeader = self.section(HEADER)?;
        if header.schema != crate::SCHEMA {
            return Err(bad(&format!("schema {}", header.schema)));
        }
        Ok(header)
    }

    /// The atlas with what `want` leaves out empty or absent.
    pub fn read_atlas(&mut self, want: ReadSections) -> io::Result<Atlas> {
        let h = self.read_header()?;
        let graph = if want.graph || want.code {
            self.section(GRAPH)?
        } else {
            let commit = BaseCommit {
                sha: String::new(),
                title: None,
                pr: None,
                merged_at: None,
            };
            Graph {
                base: Base {
                    test_coverage: None,
                    commit,
                    functions: Vec::new(),
                    edges: Vec::new(),
                    commands: Vec::new(),
                    tests: None,
                },
                commits: None,
                tests: None,
            }
        };
        let refs = if want.refs { self.section(REFS)? } else { None };
        let mut atlas = Atlas {
            schema: h.schema,
            repo: h.repo,
            index: h.index,
            snapshot: h.snapshot,
            compile_config: h.compile_config,
            surfaces: h.surfaces,
            refs,
            file_hashes: h.file_hashes,
            no_code: h.no_code,
            crates: h.crates,
            base: graph.base,
            commits: graph.commits,
            tests: graph.tests,
            couplings: h.couplings,
            policy: h.policy,
            ui: h.ui,
            statechart: h.statechart,
        };
        if want.code {
            let index = self.code_index()?;
            if index.slots.len() != functions_mut(&mut atlas).count() {
                return Err(bad("number of bodies"));
            }
            let codes = self.codes(&index, 0..index.slots.len())?;
            for (f, code) in functions_mut(&mut atlas).zip(codes) {
                f.code = code;
            }
        }
        Ok(atlas)
    }

    /// The bodies of the functions at `slots` in the order of
    /// [`functions_in_order`](crate::packed::functions_in_order). Only their blocks are read.
    pub fn read_function_codes(&mut self, slots: &[usize]) -> io::Result<Vec<String>> {
        let index = self.code_index()?;
        self.codes(&index, slots.iter().copied())
    }

    fn code_index(&mut self) -> io::Result<CodeIndex> {
        let s = self.sections[CODE];
        let blocks_len = s.len.checked_sub(s.raw_len);
        let blocks_len = blocks_len.ok_or_else(|| bad("index of bodies"))?;
        let bytes = self.bytes(s.offset, s.raw_len, s.sum)?;
        let mut at = &bytes[..];
        let (slots, chunks) = (number(&mut at)? as usize, number(&mut at)? as usize);
        let tables = chunks as u64 * CHUNK_ENTRY as u64 + slots as u64 * SLOT_ENTRY as u64;
        if at.len() as u64 != tables {
            return Err(bad("index of bodies"));
        }
        let chunks = (0..chunks).map(|_| {
            let offset = u64::from_le_bytes(take(&mut at)?);
            let (len, raw_len) = (number(&mut at)?, number(&mut at)?);
            let sum = take(&mut at)?;
            let entry = Entry {
                offset,
                raw_len,
                len,
                sum,
            };
            entry.within(blocks_len.into())
        });
        let chunks = chunks.collect::<io::Result<_>>()?;
        let slots = (0..slots).map(|_| Ok([number(&mut at)?, number(&mut at)?, number(&mut at)?]));
        Ok(CodeIndex {
            blocks: (s.offset + u64::from(s.raw_len), blocks_len.into()),
            chunks,
            slots: slots.collect::<io::Result<_>>()?,
        })
    }

    fn codes(
        &mut self,
        index: &CodeIndex,
        slots: impl Iterator<Item = usize>,
    ) -> io::Result<Vec<String>> {
        let mut last: Option<(u32, String)> = None;
        let mut codes = Vec::with_capacity(slots.size_hint().0);
        for slot in slots {
            let &[k, start, len] = index.slots.get(slot).ok_or_else(|| bad("body number"))?;
            if last.as_ref().is_none_or(|(have, _)| *have != k) {
                let chunk = index.chunks.get(k as usize);
                let chunk = chunk.ok_or_else(|| bad("block number"))?;
                let block = self.bytes(index.blocks.0 + chunk.offset, chunk.len, chunk.sum)?;
                let text = String::from_utf8(unpack(&block, chunk.raw_len)?);
                last = Some((k, text.map_err(|_| bad("body not UTF-8"))?));
            }
            let text = &last.as_ref().expect("read above").1;
            let end = (start as usize).checked_add(len as usize);
            let code = end.and_then(|end| text.get(start as usize..end));
            codes.push(code.ok_or_else(|| bad("body out of bounds"))?.to_owned());
        }
        Ok(codes)
    }
}

/// Where the binary form of the data file `source` is kept, in a folder of the user's cache that
/// only they can read: `$XDG_CACHE_HOME/repo-atlas/atlas-bin`, else under `~/.cache` or
/// `%LOCALAPPDATA%`. None when there can be no such folder.
pub fn cache_path(source: &Path) -> Option<PathBuf> {
    let var = |name| (std::env::var_os(name).map(PathBuf::from)).filter(|p| p.is_absolute());
    let own = || match cfg!(windows) {
        true => var("LOCALAPPDATA"),
        false => var("HOME").map(|home| home.join(".cache")),
    };
    let app = var("XDG_CACHE_HOME").or_else(own)?.join("repo-atlas");
    let dir = app.join("atlas-bin");
    private_dir(&app).and_then(|()| private_dir(&dir)).ok()?;
    let source = std::fs::canonicalize(source).ok()?;
    let name = Sha256::digest(source.as_os_str().as_encoded_bytes());
    let name: String = name.iter().map(|b| format!("{b:02x}")).collect();
    Some(dir.join(name + ".abin"))
}

/// Makes `dir` unless it is there, for the user alone on Unix; a link in its place is an error.
fn private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)?;
    if !std::fs::symlink_metadata(dir)?.is_dir() {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    #[cfg(unix)]
    std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    Ok(())
}

/// What is kept at `cached`, a [`cache_path`], when it was made from just `source`.
pub fn read_cached(cached: &Path, source: &Source, want: ReadSections) -> Option<Atlas> {
    let mut kept = BinaryAtlas::open(cached).ok()?;
    if !kept.validated || kept.source != *source {
        return None;
    }
    kept.read_atlas(want).ok()
}

/// Keeps `atlas` at `cached`, a [`cache_path`]. It has to be all of what `source` holds, and to
/// have passed validation: [`read_cached`] gives it without another one.
pub fn publish(cached: &Path, atlas: &mut Atlas, source: &Source) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut options = File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let (tmp, file) = loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let tmp = cached.with_extension(format!("tmp.{}.{n}", std::process::id()));
        match options.open(&tmp) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            file => break (tmp, file?),
        }
    };
    let mut out = BufWriter::new(file);
    let written = write(&mut out, atlas, source, true).and_then(|()| out.flush());
    drop(out);
    written
        .and_then(|()| std::fs::rename(&tmp, cached))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
}
