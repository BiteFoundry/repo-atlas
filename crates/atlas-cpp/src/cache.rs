//! Parse cache (C3-1): the result of parsing one translation unit ([`Tu`]) kept on disk, so a
//! file whose compile command and read files did not change is not parsed again, in the next
//! commit of a history or in the next run.
//!
//! - key: the cache format, this program (a hash of its executable) and libclang's version, the
//!   scope's public and generated paths, the unit's path in the repository, its compile command
//!   and the content of its source file. Paths in the checkout and in the CMake build folder are
//!   written as placeholders, so another checkout of the same commit (a history worktree) hits
//! - an entry holds up to [`VARIANTS`] results of the key, each with the files the parse read
//!   (`Tu::includes`, system headers too) and their content hashes. A result is used only when
//!   those hashes and the exclusion status of its checkout dependencies still match
//! - an entry is gzipped lines: the variants' read files and ids (`VariantMeta`) as one JSON line,
//!   then each variant's `Tu` as a JSON line in the same order, so a lookup that misses reads
//!   only the first line
//! - a unit with an `#include` clang did not find is not stored: a file of that name added later
//!   would change it
//!
//! The same inputs give the same `Tu` with or without the cache, so the data does not depend on
//! it (`tests/history.rs` builds every commit both ways).
use crate::parse::{Scope, Tu, Unit};
use anyhow::Context;
use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

/// Bumped when the entry layout or the meaning of a key changes.
const FORMAT: &str = "repo-atlas-cpp-cache/22";
/// Results kept per key (one source file with the headers of several commits).
pub const VARIANTS: usize = 16;
/// Placeholders for the checkout and the build folder in keys and stored results. A control
/// character no path has; JSON writes it as `\u0001`.
const ROOT: &str = "\u{1}R";
const BUILD: &str = "\u{1}B";

/// Content hashes by path; none when the file cannot be read.
type Hashes = RwLock<HashMap<PathBuf, Option<Arc<str>>>>;

/// A cache folder opened for one run of `repo-atlas`.
pub struct Cache {
    dir: PathBuf,
    /// what every key starts with: format, program, libclang
    salt: String,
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
}

/// The first line of an entry lists these, one per stored result, in the order of the lines after.
#[derive(Serialize, Deserialize)]
struct VariantMeta {
    /// hex SHA-256 of `(deps, excluded_deps)` as JSON: the same read files give the same id
    id: String,
    /// (file with placeholders, content hash), sorted
    deps: Vec<(String, String)>,
    excluded_deps: Vec<(String, bool)>,
}

/// Whether [`Session::put_raw`] wrote the result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PutOutcome {
    Stored,
    NotStored,
}

/// An entry being read: past the first line, at the first result.
type Reader = BufReader<GzDecoder<File>>;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The content hash of a file, none when it cannot be read.
fn file_hash(path: &Path) -> Option<String> {
    Some(atlas_model::hash::file_hash(&std::fs::read(path).ok()?))
}

/// The same hash, read in pieces: the program's executable is large.
fn streamed_file_hash(path: &Path) -> std::io::Result<String> {
    let mut file = File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match file.read(&mut buf)? {
            0 => break,
            n => h.update(&buf[..n]),
        }
    }
    Ok(atlas_model::hash::file_hash_digest(&h.finalize().into()))
}

/// `p` as JSON writes it inside a string.
fn json_escaped(p: &Path) -> String {
    let q = serde_json::to_string(&*p.to_string_lossy()).unwrap_or_default();
    q[1..q.len().saturating_sub(1)].to_string()
}

/// `text` with every `from` written as `to`, not copied when it has none.
fn replaced<'t>(text: Cow<'t, str>, from: &str, to: &str) -> Cow<'t, str> {
    if text.contains(from) {
        Cow::Owned(text.replace(from, to))
    } else {
        text
    }
}

/// The variants of the entry at `path`, and the reader at the first variant's result.
fn open_entry(path: &Path) -> Option<(Vec<VariantMeta>, Reader)> {
    let file = File::open(path).ok()?;
    let mut reader = BufReader::with_capacity(64 * 1024, GzDecoder::new(file));
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    Some((serde_json::from_str(&line).ok()?, reader))
}

/// The variants of the entry at `path` with their results as stored, one line each.
fn read_entry(path: &Path) -> Option<Vec<(VariantMeta, String)>> {
    let (metas, reader) = open_entry(path)?;
    let lines = reader
        .lines()
        .take(metas.len())
        .collect::<std::io::Result<Vec<_>>>();
    Some(metas.into_iter().zip(lines.ok()?).collect())
}

impl Cache {
    /// The default folder: `repo-atlas-cpp-cache` in the temporary directory.
    pub fn default_dir() -> PathBuf {
        std::env::temp_dir().join("repo-atlas-cpp-cache")
    }

    fn new(dir: PathBuf, salt: String) -> Self {
        Self {
            dir,
            salt,
            outside: Hashes::default(),
            locks: Box::new(std::array::from_fn(|_| Mutex::new(()))),
        }
    }

    /// Opens (and makes) the cache in `dir` for this program and the libclang it loads.
    pub fn open(dir: &Path) -> anyhow::Result<Self> {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("캐시 폴더 {} 만들기 실패", dir.display()))?;
        let exe = std::env::current_exe().context("실행 파일 경로")?;
        let program =
            streamed_file_hash(&exe).with_context(|| format!("{} 읽기 실패", exe.display()))?;
        let clang = crate::libclang_version().map_err(|e| anyhow::anyhow!(e))?;
        let abi = crate::libclang_abi_version();
        Ok(Self::new(
            dir.to_path_buf(),
            format!("{FORMAT}\n{program}\n{clang}\natlas-abi={abi}"),
        ))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The cache for one checkout: its canonical root and, when CMake configured it, the build
    /// folder.
    pub fn session<'a>(&'a self, scope: &'a Scope, build: Option<&Path>) -> Session<'a> {
        let build = build.map(|b| scope.normalize(b));
        Session {
            cache: self,
            scope,
            root_esc: json_escaped(&scope.root),
            build_esc: build.as_deref().map(json_escaped),
            build,
            local: Hashes::default(),
            stats: Stats::default(),
        }
    }
}

/// The cache while one checkout is built: file hashes inside it are read once per build.
pub struct Session<'a> {
    cache: &'a Cache,
    scope: &'a Scope,
    build: Option<PathBuf>,
    /// the checkout and the build folder as JSON writes them inside a string
    root_esc: String,
    build_esc: Option<String>,
    /// content hashes of files in the checkout and the build folder
    local: Hashes,
    pub stats: Stats,
}

/// The key of a unit and where its entry is.
pub struct Key {
    path: PathBuf,
    /// the first byte of the key's hash
    byte: u8,
}

impl Key {
    /// The first byte of the key's hash: which lock its entry is written under.
    pub(crate) fn key_hash_byte(&self) -> u8 {
        self.byte
    }
}

impl Session<'_> {
    /// `s` with the build folder and the checkout written as placeholders (the build folder first,
    /// in case it is inside the checkout).
    fn generic(&self, s: &str) -> String {
        let mut s = s.to_string();
        if let Some(b) = &self.build {
            s = s.replace(&*b.to_string_lossy(), BUILD);
        }
        s.replace(&*self.scope.root.to_string_lossy(), ROOT)
    }

    /// A path with placeholders back in this checkout.
    fn concrete(&self, s: &str) -> PathBuf {
        let mut s = s.replace(ROOT, &self.scope.root.to_string_lossy());
        if let Some(b) = &self.build {
            s = s.replace(BUILD, &b.to_string_lossy());
        }
        PathBuf::from(s)
    }

    /// The same for a JSON text: the placeholders as JSON writes them (`\u0001R`, seven
    /// characters), the text itself when it has no path to replace.
    fn json_generic<'t>(&self, text: &'t str) -> Cow<'t, str> {
        let mut text = Cow::Borrowed(text);
        if let Some(b) = &self.build_esc {
            text = replaced(text, b, "\\u0001B");
        }
        replaced(text, &self.root_esc, "\\u0001R")
    }

    fn json_concrete<'t>(&self, text: &'t str) -> Cow<'t, str> {
        let text = replaced(Cow::Borrowed(text), "\\u0001R", &self.root_esc);
        match &self.build_esc {
            Some(b) => replaced(text, "\\u0001B", b),
            None => text,
        }
    }

    fn hash(&self, path: &Path) -> Option<Arc<str>> {
        let inside = path.starts_with(&self.scope.root)
            || self.build.as_ref().is_some_and(|b| path.starts_with(b));
        // what the parse read: the overlay's file where it has one (a header only it has too)
        let disk = self.scope.resolve_disk_path(path);
        let hashes = if inside || disk != path {
            &self.local
        } else {
            &self.cache.outside
        };
        if let Some(h) = hashes
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(path)
        {
            return h.clone();
        }
        // read without the lock, so the other threads go on
        let h: Option<Arc<str>> = file_hash(&disk).map(Arc::from);
        let mut hashes = hashes.write().unwrap_or_else(PoisonError::into_inner);
        hashes.entry(path.to_path_buf()).or_insert(h).clone()
    }

    /// The key of `unit`; none when its source file cannot be read.
    pub fn key(&self, unit: &Unit) -> Option<Key> {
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
        if self.scope.no_ir {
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
        for a in crate::parse::clang_args_for_scope(unit, self.scope) {
            put(&self.generic(&a));
        }
        put(&content);
        let digest = h.finalize();
        let k = hex(&digest);
        Some(Key {
            path: self.cache.dir.join(&k[..2]).join(format!("{k}.json.gz")),
            byte: digest[0],
        })
    }

    /// Whether the files `meta`'s parse read still have their content and exclusion status.
    fn matches(&self, meta: &VariantMeta) -> bool {
        meta.excluded_deps
            .iter()
            .all(|(rel, excluded)| self.scope.excluded(rel) == *excluded)
            && meta
                .deps
                .iter()
                .all(|(p, h)| self.hash(&self.concrete(p)).as_deref() == Some(h.as_str()))
    }

    /// The result on the line after the `skip` results `reader` is at.
    fn read_tu(&self, reader: &mut Reader, skip: usize) -> Option<Tu> {
        for _ in 0..skip {
            reader.skip_until(b'\n').ok()?;
        }
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        serde_json::from_str(&self.json_concrete(&line)).ok()
    }

    /// The stored result of `key` whose read files all still have their content.
    pub fn get(&self, key: &Key) -> Option<Tu> {
        let (metas, mut reader) = open_entry(&key.path)?;
        let i = metas.iter().position(|m| self.matches(m))?;
        self.read_tu(&mut reader, i)
    }

    /// The id of that result, from the first line of the entry only.
    pub(crate) fn check_meta(&self, key: &Key) -> Option<String> {
        let (metas, _) = open_entry(&key.path)?;
        metas.into_iter().find(|m| self.matches(m)).map(|m| m.id)
    }

    /// The stored result of `key` with id `expected_id`, wherever later writes moved it; none
    /// when it is gone.
    pub(crate) fn load_variant(&self, key: &Key, expected_id: &str) -> Option<Tu> {
        let (metas, mut reader) = open_entry(&key.path)?;
        let i = metas.iter().position(|m| m.id == expected_id)?;
        self.read_tu(&mut reader, i)
    }

    fn dependency_hashes(
        &self,
        unit: &Unit,
        includes: &[PathBuf],
    ) -> Option<Vec<(String, String)>> {
        let mut deps: Vec<(String, String)> = Vec::with_capacity(includes.len());
        let mut dirs = Vec::new();
        for (i, arg) in unit.args.iter().enumerate().skip(1) {
            for flag in ["-I", "-iquote", "-isystem", "-idirafter"] {
                let dir = match arg.strip_prefix(flag) {
                    Some("") => unit.args.get(i + 1).map(String::as_str),
                    suffix => suffix,
                };
                if let Some(dir) = dir {
                    dirs.push(self.scope.normalize(&unit.dir.join(dir)));
                }
            }
        }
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
                || self.scope.resolve_disk_path(p) != *p
            {
                p
            } else {
                canonical = crate::paths::canonical(p);
                &canonical
            };

            let h = self.hash(p)?;
            deps.push((self.generic(&p.to_string_lossy()), h.to_string()));
        }
        deps.sort();
        deps.dedup();

        Some(deps)
    }

    fn meta(&self, unit: &Unit, includes: &[PathBuf]) -> Option<VariantMeta> {
        let deps = self.dependency_hashes(unit, includes)?;
        let mut excluded_deps: Vec<_> = std::iter::once(&unit.file)
            .chain(includes)
            .filter_map(|p| crate::paths::relative_to(&self.scope.root, p))
            .map(|rel| {
                let excluded = self.scope.excluded(&rel);
                (rel, excluded)
            })
            .collect();
        excluded_deps.sort_unstable();
        excluded_deps.dedup();
        let id = hex(&Sha256::digest(
            serde_json::to_vec(&(&deps, &excluded_deps)).ok()?,
        ));
        Some(VariantMeta {
            id,
            deps,
            excluded_deps,
        })
    }

    /// Stores a parsed result under `key` and counts it: one with a missing `#include` or a
    /// failed parse is not stored.
    pub fn put(&mut self, key: &Key, unit: &Unit, tu: &mut Tu) {
        self.stats.parsed += 1;
        let stored = !tu.missing_include && tu.failed.is_none() && {
            // the result without `includes` (not written when empty), without copying it
            let includes = std::mem::take(&mut tu.includes);
            let text = serde_json::to_string(&*tu);
            tu.includes = includes;
            text.is_ok_and(|t| self.put_raw(key, unit, &tu.includes, &t) == PutOutcome::Stored)
        };
        if stored {
            self.stats.stored += 1;
        } else {
            self.stats.not_stored += 1;
        }
    }

    /// Stores a parsed result, given as the files it read and its JSON without `includes`, under
    /// `key` (newest first, [`VARIANTS`] at most). The caller stores only results without a
    /// missing `#include` or a failure. The results of one key are merged one at a time, those of
    /// other keys at once. Writing goes through a temporary file and a rename, so a reader never
    /// sees half an entry; a failed write only loses the entry.
    pub(crate) fn put_raw(
        &self,
        key: &Key,
        unit: &Unit,
        includes: &[PathBuf],
        raw_tu_no_includes: &str,
    ) -> PutOutcome {
        let Some(meta) = self.meta(unit, includes) else {
            return PutOutcome::NotStored;
        };
        let tu = self.json_generic(raw_tu_no_includes);
        let locks = &self.cache.locks;
        let _same_key = locks[usize::from(key.key_hash_byte()) % locks.len()]
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // the results kept are written back as they were read
        let old = read_entry(&key.path).unwrap_or_default();
        let variants: Vec<(&VariantMeta, &str)> = std::iter::once((&meta, &*tu))
            .chain(
                old.iter()
                    .filter(|(m, _)| m.id != meta.id)
                    .map(|(m, l)| (m, l.as_str())),
            )
            .take(VARIANTS)
            .collect();
        match write_entry(&key.path, &variants) {
            Ok(()) => PutOutcome::Stored,
            Err(_) => PutOutcome::NotStored,
        }
    }
}

/// What a parse hands each result to as soon as it has it, on the thread that called it: the
/// unit's place among the units it was given, and the result.
pub type Done<'a> = &'a mut dyn FnMut(usize, Tu);

/// Hands results that come in any order on to `take` in the units' order (17-12): one that
/// comes before those ahead of it waits, [`Tu::shrink`]ed.
pub struct InOrder<'a> {
    /// the place of the unit handed on next
    next: usize,
    early: HashMap<usize, Tu>,
    /// the most results that waited at once
    max_early: usize,
    take: Done<'a>,
}

impl<'a> InOrder<'a> {
    /// Hands the results on to `take`, from the first unit.
    pub fn new(take: Done<'a>) -> Self {
        Self {
            next: 0,
            early: HashMap::new(),
            max_early: 0,
            take,
        }
    }

    /// The result of the unit at place `i`.
    pub fn put(&mut self, i: usize, mut tu: Tu) {
        if i != self.next {
            tu.shrink();
            self.early.insert(i, tu);
            self.max_early = self.max_early.max(self.early.len());
            return;
        }
        (self.take)(i, tu);
        self.next += 1;
        while let Some(tu) = self.early.remove(&self.next) {
            (self.take)(self.next, tu);
            self.next += 1;
        }
    }

    /// How many units were handed on.
    pub fn taken(&self) -> usize {
        self.next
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
/// the entries' first lines: a result is read when its turn comes.
pub(crate) struct Cached<'c> {
    session: &'c Session<'c>,
    keys: Vec<Option<Key>>,
    ids: Vec<Option<String>>,
}

impl Cached<'_> {
    pub(crate) fn hit(&self, i: usize) -> bool {
        self.ids[i].is_some()
    }

    /// Unit `i`'s result; none when it is gone since it was matched.
    pub(crate) fn load(&self, i: usize) -> Option<Tu> {
        let key = self.keys[i].as_ref()?;
        self.session.load_variant(key, self.ids[i].as_deref()?)
    }

    /// Stores unit `i`'s result ([`Session::put_raw`]); false when it has no key or was not
    /// written.
    pub(crate) fn store(&self, i: usize, unit: &Unit, includes: &[PathBuf], raw: &str) -> bool {
        self.keys[i]
            .as_ref()
            .is_some_and(|k| self.session.put_raw(k, unit, includes, raw) == PutOutcome::Stored)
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
fn lookup_units<T: Send>(
    units: &[Unit],
    jobs: usize,
    lookup: impl Fn(&Unit) -> T + Sync,
    mut found: impl FnMut(usize, T),
) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let threads = jobs.clamp(1, units.len().max(1));
    if threads < 2 {
        for (i, u) in units.iter().enumerate() {
            found(i, lookup(u));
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
                    let _ = tx.send((i, lookup(u)));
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
    let lookup = |u: &Unit| {
        let key = shared.key(u);
        let tu = key.as_ref().and_then(|k| shared.get(k));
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
            order.put(i, tu);
        })?;
    }
    if order.taken() < units.len() {
        anyhow::bail!("파싱 결과가 모자람");
    }
    Ok(())
}

/// The results of `units` handed to `out` (`worker::run`): those `session` has, each read
/// when its turn comes, and the others parsed and stored meanwhile; without a session, all parsed.
/// Gives the largest peak memory the worker processes told of (Linux), in bytes.
pub(crate) fn parse_cached(
    session: Option<&mut Session>,
    scope: &Scope,
    units: &[Unit],
    jobs: usize,
    worker: Option<&crate::WorkerCommand>,
    out: crate::worker::Out,
) -> anyhow::Result<Option<u64>> {
    use crate::worker::run;
    let mut progress = progress(units.len());
    let Some(session) = session else {
        return Ok(run(scope, units, jobs, worker, None, out, &mut progress)?.worker_rss);
    };
    let shared: &Session = session;
    let mut cached = Cached {
        session: shared,
        keys: std::iter::repeat_with(|| None).take(units.len()).collect(),
        ids: vec![None; units.len()],
    };
    // the first lines only: a result is read when its turn comes
    let lookup = |u: &Unit| {
        let key = shared.key(u);
        let id = key.as_ref().and_then(|k| shared.check_meta(k));
        (key, id)
    };
    lookup_units(units, jobs, lookup, |i, (key, id)| {
        cached.keys[i] = key;
        cached.ids[i] = id;
    });
    let ran = run(
        scope,
        units,
        jobs,
        worker,
        Some(&cached),
        out,
        &mut progress,
    )?;
    let stats = &mut session.stats;
    stats.hits += ran.hits;
    stats.parsed += ran.parsed;
    stats.stored += ran.stored;
    stats.not_stored += ran.parsed - ran.stored;
    Ok(ran.worker_rss)
}

/// Writes the variants as the entry at `path`: their metadata on the first line, then each result
/// on a line of its own (compact JSON has no line break).
fn write_entry(path: &Path, variants: &[(&VariantMeta, &str)]) -> std::io::Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_TMP: AtomicU64 = AtomicU64::new(0);
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    // a name of its own: other threads and processes may write the same key
    let n = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp.{}.{n}", std::process::id()));
    {
        let file = BufWriter::new(File::create(&tmp)?);
        let mut gz = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
        let metas: Vec<&VariantMeta> = variants.iter().map(|(m, _)| *m).collect();
        serde_json::to_writer(&mut gz, &metas)?;
        gz.write_all(b"\n")?;
        for (_, tu) in variants {
            gz.write_all(tu.as_bytes())?;
            gz.write_all(b"\n")?;
        }
        gz.finish()?.flush()?;
    }
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let c = Cache::new(PathBuf::from("/nowhere"), String::new());
        let with_build = |s: &mut Session, b: &str| {
            s.build = Some(PathBuf::from(b));
            s.build_esc = Some(json_escaped(Path::new(b)));
        };
        let a = scope("/tmp/wt-a");
        let mut s = c.session(&a, None);
        with_build(&mut s, "/tmp/wt-a/build");
        assert_eq!(s.generic("-I/tmp/wt-a/build/gen"), "-I\u{1}B/gen");
        assert_eq!(s.generic("-I/tmp/wt-a/include"), "-I\u{1}R/include");
        let json = r#"{"file":"/tmp/wt-a/x.h","b":"/tmp/wt-a/build/y.h"}"#;
        let g = s.json_generic(json);
        assert_eq!(g, r#"{"file":"\u0001R/x.h","b":"\u0001B/y.h"}"#);
        let b = scope("/tmp/wt-b");
        let mut t = c.session(&b, None);
        with_build(&mut t, "/tmp/bb");
        assert_eq!(
            t.json_concrete(&g),
            r#"{"file":"/tmp/wt-b/x.h","b":"/tmp/bb/y.h"}"#
        );
        assert_eq!(t.concrete("\u{1}R/a.h"), PathBuf::from("/tmp/wt-b/a.h"));
        // a text without the paths, or with the placeholder characters unescaped, is not copied
        for text in [r#"{"file":"/elsewhere/x.h"}"#, "{\"file\":\"\u{1}R/x.h\"}"] {
            assert!(matches!(s.json_generic(text), Cow::Borrowed(_)), "{text}");
            assert!(matches!(t.json_concrete(text), Cow::Borrowed(_)), "{text}");
        }
        // Windows paths: JSON doubles their backslashes
        let (w1, w2) = (scope(r"C:\wt-a"), scope(r"D:\wt-b"));
        let (w1, w2) = (c.session(&w1, None), c.session(&w2, None));
        let g = w1.json_generic(r#"{"file":"C:\\wt-a\\x.h"}"#);
        assert_eq!(g, r#"{"file":"\u0001R\\x.h"}"#);
        assert_eq!(w2.json_concrete(&g), r#"{"file":"D:\\wt-b\\x.h"}"#);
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
        };
        assert_eq!(stats, expected);
        let _ = std::fs::remove_dir_all(&dir);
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

    /// The matching reads only the first line; a result is loaded by its id wherever a later
    /// write moved it, and not when it is gone or does not decode.
    #[test]
    fn results_are_matched_on_the_first_line_and_loaded_by_id() {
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
            ids.push(s.check_meta(&k).expect("stored"));
        }
        assert_ne!(ids[0], ids[1]);
        let s = c.session(&scope, None);
        let k = s.key(&unit).expect("key");
        assert_eq!(s.get(&k), Some(tu("two")));
        assert_eq!(s.load_variant(&k, &ids[0]), Some(tu("one")), "second now");
        assert_eq!(s.load_variant(&k, &ids[1]), Some(tu("two")));
        assert_eq!(s.load_variant(&k, "0"), None);
        std::fs::write(&header, "one").expect("write");
        let s = c.session(&scope, None);
        assert_eq!(s.check_meta(&k).as_ref(), Some(&ids[0]));
        // the results do not decode: they are matched, not loaded
        let text = std::io::read_to_string(GzDecoder::new(File::open(&k.path).expect("open")));
        let first = text
            .expect("read")
            .lines()
            .next()
            .expect("line")
            .to_string();
        let mut gz = flate2::write::GzEncoder::new(
            File::create(&k.path).expect("create"),
            flate2::Compression::fast(),
        );
        write!(gz, "{first}\nnot json\nnot json\n").expect("write");
        gz.finish().expect("finish");
        assert_eq!(s.check_meta(&k).as_ref(), Some(&ids[0]));
        assert_eq!(s.load_variant(&k, &ids[0]), None);
        std::fs::remove_file(&k.path).expect("remove");
        assert_eq!(s.check_meta(&k), None);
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
        let raw = |i: usize| serde_json::to_string(&tu(i)).expect("json");
        let first = &units[0];
        let key = s.key(first).expect("key");
        std::thread::scope(|threads| {
            for (i, u) in units.iter().enumerate() {
                let (s, t, key, headers) = (&s, &t, &key, &headers);
                threads.spawn(move || {
                    if let Some(h) = headers.get(i) {
                        let stored = s.put_raw(key, first, std::slice::from_ref(h), &raw(i));
                        assert_eq!(stored, PutOutcome::Stored);
                    }
                    let k = t.key(u).expect("key");
                    assert_eq!(t.put_raw(&k, u, &[], &raw(i)), PutOutcome::Stored);
                });
            }
        });
        for (i, h) in headers.iter().enumerate() {
            let id = s.meta(first, std::slice::from_ref(h)).expect("meta").id;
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
        let mut take = |i: usize, tu: Tu| {
            if i == 0 {
                std::fs::remove_file(&gone).expect("remove");
            }
            taken.push((i, tu.defs.first().map(|d| d.name.clone())));
        };
        let mut order = InOrder::new(&mut take);
        let out = Out::InOrder(&mut order);
        parse_cached(Some(&mut session), &scope, &units, 2, Some(&worker), out).expect("parse");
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
        };
        assert_eq!(session.stats, stats);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A cache that has every unit starts no worker process; a result gone after it was matched
    /// is parsed here.
    #[test]
    fn a_full_cache_starts_no_worker_and_parses_a_result_gone_here() {
        let (dir, scope, units, c) = stored("full", 8);
        let mut fill = c.session(&scope, None);
        let k = fill.key(&units[0]).expect("key");
        fill.put(&k, &units[0], &mut Tu::default());
        let mut session = c.session(&scope, None);
        let gone = session.key(&units[5]).expect("key").path;
        let mut names = Vec::new();
        let mut take = |i: usize, tu: Tu| {
            if i == 0 {
                std::fs::remove_file(&gone).expect("remove");
            }
            names.push(tu.defs.first().map(|d| d.name.clone()));
        };
        let no_worker = || -> std::process::Command { panic!("a worker process for a full cache") };
        let out = Out::InOrder(&mut InOrder::new(&mut take));
        parse_cached(Some(&mut session), &scope, &units, 2, Some(&no_worker), out).expect("parse");
        let mut expected = vec![None; 8];
        expected[5] = Some("f5".to_string());
        assert_eq!(names, expected);
        let stats = Stats {
            hits: 7,
            parsed: 1,
            stored: 1,
            not_stored: 0,
        };
        assert_eq!(session.stats, stats);
        // what was parsed again is stored
        let s = c.session(&scope, None);
        let k = s.key(&units[5]).expect("key");
        assert_eq!(s.get(&k).expect("stored").defs[0].name, "f5");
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
        parse_cached(Some(&mut session), &scope, &units, 2, Some(&worker), out).expect("parse");
        let stats = Stats {
            hits: 0,
            parsed: 3,
            stored: 2,
            not_stored: 1,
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
        let mut take = |_: usize, tu: Tu| names.push(tu.defs[0].name.clone());
        let out = Out::InOrder(&mut InOrder::new(&mut take));
        parse_cached(Some(&mut session), &scope, &units, 2, Some(&worker), out).expect("parse");
        assert_eq!(names, ["a", "b", "c"]);
        let stats = Stats {
            hits: 2,
            parsed: 1,
            stored: 0,
            not_stored: 1,
        };
        assert_eq!(session.stats, stats);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Without a session, every unit is parsed, in order.
    #[test]
    fn without_a_cache_every_unit_is_parsed_in_order() {
        let (dir, scope, units, _) = stored("nocache", 6);
        let mut names = Vec::new();
        let mut take = |i: usize, tu: Tu| names.push((i, tu.defs[0].name.clone()));
        let out = Out::InOrder(&mut InOrder::new(&mut take));
        parse_cached(None, &scope, &units, 3, Some(&worker), out).expect("parse");
        let expected: Vec<_> = (0..6).map(|i| (i, format!("f{i}"))).collect();
        assert_eq!(names, expected);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_program_hash_is_read_in_pieces() {
        let exe = std::env::current_exe().expect("exe");
        assert_eq!(
            streamed_file_hash(&exe).expect("read"),
            atlas_model::hash::file_hash(&std::fs::read(&exe).expect("read"))
        );
    }
}
