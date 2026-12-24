use crate::cache::{self, GatheredTu, Placeholders, RawTu};
use crate::parse::{ParseOpts, Scope, Tu, Unit};
use crate::report::{current_peak_rss_bytes, current_rss_bytes};
use crate::{PchStats, UnitCostRecord, WorkerCommand, lock, parse, pch};
use anyhow::{Context, bail};
use atlas_clang_ext::LoadedPpMode;
use atlas_model::fx::FxIndexSet;
use serde::de::{
    self, DeserializeOwned, DeserializeSeed, Deserializer, EnumAccess, MapAccess, SeqAccess,
    VariantAccess, Visitor,
};
use serde::ser::{self, Serializer};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender};
use std::sync::{Condvar, Mutex};
use std::time::Instant;

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct WorkerJob<U = Unit> {
    unit: U,
    #[serde(default)]
    exclude_pch: bool,
    #[serde(default)]
    loaded_pp: LoadedPpMode,
    #[serde(default)]
    speculative: bool,
    #[serde(default)]
    skip_ir: bool,
    #[serde(default)]
    pch_has_excluded: bool,
}

/// The head of a worker process's reply for a unit: what a build counts and the cache decides
/// on. The rest of the reply is the [`Tu`] without `includes`, as the cache stores it, so a shard
/// that only warms the cache hands it on without decoding it.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub(crate) struct ReplyHead {
    pub(crate) file: String,
    pub(crate) includes: Vec<PathBuf>,
    pub(crate) failed: Option<String>,
    pub(crate) error_count: usize,
    pub(crate) missing_include: bool,
    pub(crate) errors: Vec<String>,
    pub(crate) diagnostics: Vec<parse::DiagRecord>,
    pub(crate) error_categories: parse::ErrorCategories,
    /// how long the parse took, with one dropped for it ([`pch::retry`]), and the definitions it
    /// found: 0 of a cached result, which does not say
    pub(crate) parse_ms: u64,
    pub(crate) def_count: u32,
}

impl ReplyHead {
    /// The head of `tu`, which hands it its `includes`: the result is written without them.
    pub(crate) fn take(tu: &mut Tu) -> Self {
        Self {
            file: tu.file.clone(),
            includes: std::mem::take(&mut tu.includes),
            failed: tu.failed.clone(),
            error_count: tu.error_count,
            missing_include: tu.missing_include,
            errors: tu.errors.clone(),
            diagnostics: tu.diagnostics.clone(),
            error_categories: tu.error_categories.clone(),
            parse_ms: 0,
            def_count: tu.defs.len() as u32,
        }
    }
}

/// The last frame of a worker process that knows its peak memory (Linux), after its results.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct WorkerMeta {
    pub(super) worker_peak_rss_bytes: u64,
}

/// The first byte of a worker process's frames: a reply, and its peak memory at the end.
const REPLY: u8 = 1;
const META: u8 = 2;

/// What a parsing process writes once it has loaded libclang, before its first reply: one that ends
/// without it cannot parse at all, one that ends after it failed on a unit.
const READY_MAGIC: &[u8; 4] = b"RDY1";

/// The start of a first frame that asks a worker process for one PCH ([`run_pch_build`]): read
/// as the length of the [`Scope`]'s root it is over `u32::MAX`, so no parse's first frame starts
/// with it.
const PCH_BUILD_MAGIC: &[u8; 7] = b"\xff\xff\xff\xffPCH";

/// A PCH for a worker process to compile with `libatlas_clang`, after [`PCH_BUILD_MAGIC`].
#[derive(Serialize, Deserialize)]
struct PchBuildReq {
    args: Vec<String>,
    cwd: PathBuf,
    allow_project: bool,
    dir: PathBuf,
}

/// The start of a first frame that asks a worker process which units find no builtin headers
/// ([`resource_needs`]), as [`PCH_BUILD_MAGIC`] does for a PCH: `(Vec<Unit>, force_cpp)` follows. The
/// answer starts with [`READY_MAGIC`] too.
const RESOURCE_MAGIC: &[u8; 7] = b"\xff\xff\xff\xffRES";

/// A PCH compiled: its `-resource-dir` and its inputs.
#[derive(Serialize, Deserialize)]
struct PchBuildResp {
    resource: Option<String>,
    deps: Vec<PathBuf>,
}

/// The peak memory in a worker process's last frame, `[u8 2][u32 len][postcard WorkerMeta]`;
/// none when its output ends without one.
pub(super) fn worker_meta(mut output: impl Read) -> Option<u64> {
    let mut head = [0u8; 5];
    output.read_exact(&mut head).ok()?;
    let [tag, len @ ..] = head;
    if tag != META {
        return None;
    }
    let mut meta = Vec::new();
    let len = u64::from(u32::from_le_bytes(len));
    output.take(len).read_to_end(&mut meta).ok()?;
    let meta: WorkerMeta = postcard::from_bytes(&meta).ok()?;
    Some(meta.worker_peak_rss_bytes)
}

/// The work of one parsing process, a unit at a time (C3-3). Its input is frames of
/// `[u32 len][postcard]` (little-endian): the first the [`Scope`] and the normalized build folder,
/// each next a job (a [`Unit`] with `exclude_pch`, `loaded_pp` and `speculative`), `[u32 0]` the end.
/// Writes [`READY_MAGIC`] when it has loaded libclang, then a reply for each unit as soon as it is
/// parsed, `[u8 1][u32][ReplyHead][u32][Tu]`: the [`Tu`] without `includes`, as [`encode`] writes it. Where peak memory is known (Linux), ends with `[u8 2][u32][WorkerMeta]` (B4).
/// A first frame of [`PCH_BUILD_MAGIC`] and a [`PchBuildReq`] asks for one PCH instead: the
/// answer is one frame, `Result<PchBuildResp, String>`, and the process ends. One of
/// [`RESOURCE_MAGIC`] asks for a byte per unit, after [`READY_MAGIC`].
pub fn worker_lines(mut input: impl BufRead, mut output: impl Write) -> anyhow::Result<()> {
    let mut frame = Vec::new();
    if !read_frame(&mut input, &mut frame)? {
        return Ok(());
    }
    if let Some(req) = frame.strip_prefix(PCH_BUILD_MAGIC) {
        return answer_pch_build(req, output);
    }
    if let Some(req) = frame.strip_prefix(RESOURCE_MAGIC) {
        return answer_resource_needs(req, output);
    }
    let _guard = lock();
    let clang = clang::Clang::new().map_err(|e| anyhow::anyhow!("libclang: {e}"))?;
    let session = parse::ParseSession::new(&clang);
    let (scope, build): (Scope, Option<PathBuf>) =
        postcard::from_bytes(&frame).context("작업 형식")?;
    let places = Placeholders::new(&scope.root, build.as_deref());
    output.write_all(READY_MAGIC).context("결과 쓰기")?;
    output.flush().context("결과 쓰기")?;
    // a reply is written whole with one write, from a buffer kept for the next
    let mut buf = Vec::new();
    while read_frame(&mut input, &mut frame)? {
        let job: WorkerJob = postcard::from_bytes(&frame).context("작업 형식")?;
        let opts = ParseOpts {
            exclude_pch: job.exclude_pch,
            loaded_pp: job.loaded_pp,
            speculative: job.speculative,
            skip_ir: job.skip_ir,
            pch_has_excluded: job.pch_has_excluded,
        };
        let started = Instant::now();
        let mut tu = session.parse_with_opts(&job.unit, &scope, opts);
        let mut head = ReplyHead::take(&mut tu);
        head.parse_ms = millis(started);
        buf.push(REPLY);
        put_block(&mut buf, |b| postcard::to_extend(&head, b))?;
        tu.compress_ir();
        put_block(&mut buf, |b| encode(&tu, &places, b))?;
        drop(tu);
        output.write_all(&buf).context("결과 쓰기")?;
        output.flush().context("결과 쓰기")?;
        cache::trim(&mut buf);
    }
    write_worker_meta(output)
}

pub(crate) fn millis(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Compiles the PCH `req` asks for (a [`PchBuildReq`]) with `libatlas_clang` and writes the
/// answer's one frame.
fn answer_pch_build(req: &[u8], mut output: impl Write) -> anyhow::Result<()> {
    let req: PchBuildReq = postcard::from_bytes(req).context("작업 형식")?;
    let built = crate::libclang::resolved_library_path()
        .and_then(|p| atlas_clang_ext::AtlasClangExt::open(&p))
        .ok_or_else(|| "libatlas_clang을 열지 못함".to_owned())
        .and_then(|atlas| atlas.build_pch(&req.args, &req.cwd, req.allow_project, &req.dir))
        .map(|b| PchBuildResp {
            resource: b.resource,
            deps: b.deps,
        });
    write_frame(&mut output, &postcard::to_stdvec(&built)?).context("결과 쓰기")?;
    output.flush().context("결과 쓰기")
}

/// Absolutizes relative entries in Clang's header-search environment variables against the
/// current working directory so child worker and driver processes keep process-relative env
/// semantics even when running with `-working-directory <unit.dir>` or `.current_dir(&unit.dir)`.
pub(crate) fn apply_absolute_search_env(cmd: &mut std::process::Command) {
    let Ok(cwd) = std::env::current_dir() else {
        return;
    };
    let mut names: Vec<&str> = vec![
        "CPATH",
        "C_INCLUDE_PATH",
        "CPLUS_INCLUDE_PATH",
        "OBJC_INCLUDE_PATH",
        "OBJCPLUS_INCLUDE_PATH",
    ];
    if cfg!(windows) {
        names.extend(["INCLUDE", "EXTERNAL_INCLUDE"]);
    }
    for name in names {
        if let Ok(val) = std::env::var(name)
            && !val.is_empty()
        {
            cmd.env(name, crate::pch::absolutize_env_list(&val, &cwd));
        }
    }
}

/// Compiles a PCH with `libatlas_clang` in a process `start` starts ([`worker_lines`]), so that
/// what the compile holds goes when the process ends: the PCH's `-resource-dir` and inputs, or why
/// the compile or the process failed.
pub(crate) fn run_pch_build(
    start: &WorkerCommand,
    args: &[String],
    cwd: &Path,
    allow_project: bool,
    dir: &Path,
) -> Result<(Option<String>, Vec<PathBuf>), String> {
    let profile = std::env::var_os("ATLAS_CPP_PROFILE").is_some();
    let mut cmd = start();
    apply_absolute_search_env(&mut cmd);
    let mut child = cmd
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(if profile {
            std::process::Stdio::inherit()
        } else {
            std::process::Stdio::null()
        })
        .spawn()
        .map_err(|e| format!("PCH 프로세스 실행 실패: {e}"))?;
    let req = PchBuildReq {
        args: args.to_vec(),
        cwd: cwd.to_path_buf(),
        allow_project,
        dir: dir.to_path_buf(),
    };
    let mut ask = || -> anyhow::Result<Result<PchBuildResp, String>> {
        let mut stdin = child.stdin.take().context("stdin")?;
        write_frame(
            &mut stdin,
            &postcard::to_extend(&req, PCH_BUILD_MAGIC.to_vec())?,
        )?;
        stdin.flush()?;
        drop(stdin);
        let mut frame = Vec::new();
        read_frame(&mut child.stdout.take().context("stdout")?, &mut frame)?;
        Ok(postcard::from_bytes(&frame)?)
    };
    let answer = ask();
    if answer.is_err() {
        // cut off mid-answer, it may write on or hang: `wait` would wait for it
        let _ = child.kill();
    }
    match (answer, child.wait()) {
        (Ok(Ok(built)), Ok(status)) if status.success() => Ok((built.resource, built.deps)),
        (Ok(Err(why)), _) => Err(why),
        (Err(e), _) => Err(format!("PCH 프로세스: {e:#}")),
        (_, Ok(status)) => Err(format!("PCH 프로세스 실패 ({status})")),
        (_, Err(e)) => Err(format!("PCH 프로세스: {e}")),
    }
}

/// Writes [`READY_MAGIC`], then for each unit `req` has whether it finds no builtin headers, as soon
/// as it is known.
fn answer_resource_needs(req: &[u8], mut output: impl Write) -> anyhow::Result<()> {
    let (units, force_cpp): (Vec<Unit>, bool) = postcard::from_bytes(req).context("작업 형식")?;
    let _guard = lock();
    let clang = clang::Clang::new().map_err(|e| anyhow::anyhow!("libclang: {e}"))?;
    output.write_all(READY_MAGIC).context("결과 쓰기")?;
    output.flush().context("결과 쓰기")?;
    for unit in &units {
        let needs = parse::needs_resource_dir(&clang, unit, force_cpp);
        output.write_all(&[u8::from(needs)]).context("결과 쓰기")?;
        output.flush().context("결과 쓰기")?;
    }
    Ok(())
}

/// [`parse::probe_needs_resource_dir`] of each unit, in processes `worker` starts (none: here), up to
/// `jobs` at once. None for a unit whose process ended before it answered: libclang crashed on it.
/// An error when a process does not even get ready: no other would either.
pub(crate) fn resource_needs(
    worker: Option<&WorkerCommand>,
    jobs: usize,
    units: &[Unit],
    force_cpp: bool,
) -> anyhow::Result<Vec<Option<bool>>> {
    let Some(start) = worker else {
        let needs = |u| Some(parse::probe_needs_resource_dir(u, force_cpp));
        return Ok(units.iter().map(needs).collect());
    };
    let parts: Vec<&[Unit]> = units
        .chunks(units.len().div_ceil(jobs.max(1)).max(1))
        .collect();
    let answers = atlas_common::par::map(
        parts.len(),
        |i| parts[i].len(),
        |i| {
            let mut out = Vec::new();
            while out.len() < parts[i].len() {
                let left = &parts[i][out.len()..];
                let answered = ask_resource_needs(start, left, force_cpp)?;
                let crashed = answered.len() < left.len();
                out.extend(answered.into_iter().map(|b| Some(b != 0)));
                // the units after the one it crashed on go to another process
                out.extend(crashed.then_some(None));
            }
            Ok(out)
        },
    );
    let answers: anyhow::Result<Vec<Vec<_>>> = answers.into_iter().collect();
    Ok(answers?.into_iter().flatten().collect())
}

/// The answers of one process for `units`, as many as it gave; an error when it did not get ready.
fn ask_resource_needs(
    start: &WorkerCommand,
    units: &[Unit],
    force_cpp: bool,
) -> anyhow::Result<Vec<u8>> {
    let mut cmd = start();
    apply_absolute_search_env(&mut cmd);
    let mut child = cmd
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .context("파싱 프로세스 실행 실패")?;
    let log = messages(&mut child);
    let mut stdout = child.stdout.take().context("stdout")?;
    let req = postcard::to_extend(&(units, force_cpp), RESOURCE_MAGIC.to_vec())?;
    // one that ended before it read all of it has no answer to give
    if let Some(mut stdin) = child.stdin.take() {
        let _ = write_frame(&mut stdin, &req).and_then(|()| Ok(stdin.flush()?));
    }
    if let Err(why) = read_ready(&mut stdout) {
        // it may hang
        let _ = child.kill();
        let status = child
            .wait()
            .map_or_else(|e| e.to_string(), |s| s.to_string());
        return Err(never_ready(&why, &status, log));
    }
    // cut short, they are those of the units before the one it crashed on
    let mut answers = Vec::new();
    let _ = stdout.take(units.len() as u64).read_to_end(&mut answers);
    let _ = child.wait();
    Ok(answers)
}

/// What a worker process writes to stderr, read as it comes, so that the process never waits for
/// room to write it.
fn messages(child: &mut std::process::Child) -> Option<std::thread::JoinHandle<Vec<u8>>> {
    child.stderr.take().map(|mut e| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = e.read_to_end(&mut buf);
            buf
        })
    })
}

/// Reads [`READY_MAGIC`].
fn read_ready(output: &mut impl Read) -> anyhow::Result<()> {
    let mut magic = [0u8; READY_MAGIC.len()];
    let read = output.read_exact(&mut magic);
    read.context("파싱 프로세스가 준비되기 전에 끝남")?;
    if magic != *READY_MAGIC {
        bail!("파싱 프로세스 출력 형식: 준비 신호가 아님");
    }
    Ok(())
}

/// Why a worker process that has ended did not get ready, with the last of its [`messages`].
fn never_ready(
    why: &anyhow::Error,
    status: &str,
    log: Option<std::thread::JoinHandle<Vec<u8>>>,
) -> anyhow::Error {
    let log = log.and_then(|h| h.join().ok()).unwrap_or_default();
    let log = String::from_utf8_lossy(&log);
    let lines: Vec<&str> = log.lines().collect();
    let tail = lines[lines.len().saturating_sub(10)..].join("\n");
    anyhow::anyhow!("파싱 프로세스 실패 ({status})\n{why:#}\n{tail}")
}

/// The next frame of a worker process's input, `[u32 len][len bytes]`, into `frame`: false at
/// `[u32 0]`, the end.
fn read_frame(input: &mut impl Read, frame: &mut Vec<u8>) -> anyhow::Result<bool> {
    let mut len = [0u8; 4];
    input.read_exact(&mut len).context("작업 읽기")?;
    let len = u32::from_le_bytes(len);
    frame.clear();
    let read = input.by_ref().take(u64::from(len)).read_to_end(frame);
    read.context("작업 읽기")?;
    if frame.len() != len as usize {
        bail!("작업 읽기: {len}바이트 중 {}바이트에서 끝남", frame.len());
    }
    Ok(len > 0)
}

/// A frame of a worker process's input, `[u32 len][bytes]`.
fn write_frame(input: &mut impl Write, bytes: &[u8]) -> anyhow::Result<()> {
    input.write_all(&u32::try_from(bytes.len())?.to_le_bytes())?;
    input.write_all(bytes)?;
    Ok(())
}

/// Appends `[u32 len]` to `buf`, then the `len` bytes `put` appends.
fn put_block(
    buf: &mut Vec<u8>,
    put: impl FnOnce(Vec<u8>) -> postcard::Result<Vec<u8>>,
) -> anyhow::Result<()> {
    let at = buf.len();
    buf.extend_from_slice(&[0; 4]);
    *buf = put(std::mem::take(buf))?;
    let len = u32::try_from(buf.len() - at - 4)?;
    buf[at..at + 4].copy_from_slice(&len.to_le_bytes());
    Ok(())
}

fn write_worker_meta(mut output: impl Write) -> anyhow::Result<()> {
    if let Some(worker_peak_rss_bytes) = current_peak_rss_bytes() {
        let meta = WorkerMeta {
            worker_peak_rss_bytes,
        };
        let mut frame = vec![META];
        put_block(&mut frame, |b| postcard::to_extend(&meta, b))?;
        output.write_all(&frame).context("결과 쓰기")?;
        output.flush().context("결과 쓰기")?;
    }
    Ok(())
}

/// The distinct strings of a value, in the order first seen.
type Strings = RefCell<FxIndexSet<String>>;

/// `value` after `buf` as `[u8 placeholders][table][body]`, the latter two postcard: the table has
/// each distinct string once, the checkout and the build folder written as placeholders (the first
/// byte says whether any is), and the body has a string's place in it for each
/// ([`StringTableSerializer`]). The same bytes for every checkout of a commit.
pub(crate) fn encode<T: Serialize + ?Sized>(
    value: &T,
    places: &Placeholders,
    mut buf: Vec<u8>,
) -> postcard::Result<Vec<u8>> {
    let start = buf.len() + 1;
    buf.push(0);
    let strings = Strings::default();
    let table = &strings;
    let buf = postcard::serialize_with_flavor(&Interned { value, table }, Append(buf))?;
    let body_end = buf.len();
    let strings = strings.into_inner();
    let table: Vec<Cow<str>> = strings.iter().map(|s| places.generic(s)).collect();
    let mut buf = postcard::serialize_with_flavor(&table, Append(buf))?;
    buf[start - 1] = u8::from(table.iter().any(|s| matches!(s, Cow::Owned(_))));
    // the table is known only after the body, and is read before it
    buf[start..].rotate_left(body_end - start);
    Ok(buf)
}

/// postcard's output after what a `Vec` has: a string is copied whole, where `to_extend` takes
/// any [`Extend`] a byte at a time.
struct Append(Vec<u8>);

impl postcard::ser_flavors::Flavor for Append {
    type Output = Vec<u8>;

    #[inline]
    fn try_push(&mut self, byte: u8) -> postcard::Result<()> {
        self.0.push(byte);
        Ok(())
    }

    #[inline]
    fn try_extend(&mut self, bytes: &[u8]) -> postcard::Result<()> {
        match bytes {
            // most numbers and lengths
            [byte] => self.0.push(*byte),
            _ => self.0.extend_from_slice(bytes),
        }
        Ok(())
    }

    fn finalize(self) -> postcard::Result<Vec<u8>> {
        Ok(self.0)
    }
}

/// What [`encode`] wrote, with the placeholders back in this checkout.
pub(crate) fn decode<T: DeserializeOwned>(
    bytes: &[u8],
    places: &Placeholders,
) -> postcard::Result<T> {
    let (&placeholders, bytes) =
        (bytes.split_first()).ok_or(postcard::Error::DeserializeUnexpectedEnd)?;
    decode_table(bytes, (placeholders != 0).then_some(places))
}

/// [`decode`] of what follows the first byte; without `places`, the strings as they are written.
pub(crate) fn decode_table<T: DeserializeOwned>(
    bytes: &[u8],
    places: Option<&Placeholders>,
) -> postcard::Result<T> {
    let (table, body) = split_table(bytes, places)?;
    Fields::new(body, &table).read()
}

/// The string table [`decode_table`] reads the strings from, and the body after it.
pub(crate) fn split_table<'b>(
    bytes: &'b [u8],
    places: Option<&Placeholders>,
) -> postcard::Result<(Vec<Cow<'b, str>>, &'b [u8])> {
    let (table, body): (Vec<&str>, _) = postcard::take_from_bytes(bytes)?;
    let table = (table.into_iter())
        .map(|s| places.map_or(Cow::Borrowed(s), |p| p.concrete(s)))
        .collect();
    Ok((table, body))
}

/// A body [`encode`] wrote, read a value at a time: postcard writes a struct as its fields, and a
/// list as its length and its items, one after another. A `&str` borrows from the string table.
pub(crate) struct Fields<'t> {
    inner: postcard::Deserializer<'t, postcard::de_flavors::Slice<'t>>,
    table: &'t [Cow<'t, str>],
}

impl<'t> Fields<'t> {
    pub(crate) fn new(body: &'t [u8], table: &'t [Cow<'t, str>]) -> Self {
        let inner = postcard::Deserializer::from_bytes(body);
        Self { inner, table }
    }

    /// The next value.
    #[inline]
    pub(crate) fn read<T: Deserialize<'t>>(&mut self) -> postcard::Result<T> {
        T::deserialize(StringTableDeserializer {
            inner: &mut self.inner,
            table: self.table,
        })
    }
}

/// A serializer that writes every string, at any depth (fields, variants, sequences, map keys and
/// values, options, newtypes, paths), as a `u32`: 0 the empty one, else one more than its index in
/// `table`, where it is put when new. The rest it writes as `inner` does.
pub(crate) struct StringTableSerializer<'t, S> {
    inner: S,
    table: &'t Strings,
}

/// `value` serialized through [`StringTableSerializer`].
struct Interned<'t, 'v, T: ?Sized> {
    value: &'v T,
    table: &'t Strings,
}

impl<T: Serialize + ?Sized> Serialize for Interned<'_, '_, T> {
    fn serialize<S: Serializer>(&self, inner: S) -> Result<S::Ok, S::Error> {
        let table = self.table;
        self.value.serialize(StringTableSerializer { inner, table })
    }
}

/// The parts of a sequence, a tuple, a map or a struct of [`StringTableSerializer`]: each one
/// through it too.
pub(crate) struct RewriteParts<'t, C> {
    inner: C,
    table: &'t Strings,
}

impl<'t, C> RewriteParts<'t, C> {
    fn of<'v, T: ?Sized>(&self, value: &'v T) -> Interned<'t, 'v, T> {
        Interned {
            value,
            table: self.table,
        }
    }
}

macro_rules! forward_ser {
    ($($f:ident($t:ty)),* $(,)?) => {$(
        fn $f(self, v: $t) -> Result<S::Ok, S::Error> {
            self.inner.$f(v)
        }
    )*};
}

macro_rules! rewrite_compound {
    ($($f:ident($($arg:ident: $t:ty),* $(,)?) -> $kind:ident),* $(,)?) => {$(
        fn $f(self, $($arg: $t),*) -> Result<Self::$kind, S::Error> {
            let inner = self.inner.$f($($arg),*)?;
            Ok(RewriteParts { inner, table: self.table })
        }
    )*};
}

impl<'t, S: Serializer> Serializer for StringTableSerializer<'t, S> {
    type Ok = S::Ok;
    type Error = S::Error;
    type SerializeSeq = RewriteParts<'t, S::SerializeSeq>;
    type SerializeTuple = RewriteParts<'t, S::SerializeTuple>;
    type SerializeTupleStruct = RewriteParts<'t, S::SerializeTupleStruct>;
    type SerializeTupleVariant = RewriteParts<'t, S::SerializeTupleVariant>;
    type SerializeMap = RewriteParts<'t, S::SerializeMap>;
    type SerializeStruct = RewriteParts<'t, S::SerializeStruct>;
    type SerializeStructVariant = RewriteParts<'t, S::SerializeStructVariant>;

    forward_ser!(
        serialize_bool(bool),
        serialize_i8(i8),
        serialize_i16(i16),
        serialize_i32(i32),
        serialize_i64(i64),
        serialize_i128(i128),
        serialize_u8(u8),
        serialize_u16(u16),
        serialize_u32(u32),
        serialize_u64(u64),
        serialize_u128(u128),
        serialize_f32(f32),
        serialize_f64(f64),
        serialize_char(char),
        serialize_bytes(&[u8]),
        serialize_unit_struct(&'static str),
    );

    rewrite_compound!(
        serialize_seq(len: Option<usize>) -> SerializeSeq,
        serialize_tuple(len: usize) -> SerializeTuple,
        serialize_tuple_struct(name: &'static str, len: usize) -> SerializeTupleStruct,
        serialize_tuple_variant(
            name: &'static str,
            index: u32,
            variant: &'static str,
            len: usize,
        ) -> SerializeTupleVariant,
        serialize_map(len: Option<usize>) -> SerializeMap,
        serialize_struct(name: &'static str, len: usize) -> SerializeStruct,
        serialize_struct_variant(
            name: &'static str,
            index: u32,
            variant: &'static str,
            len: usize,
        ) -> SerializeStructVariant,
    );

    /// postcard is not: without this, serde's default (true) would make `tcl_bridge::Facts`
    /// leave out its empty fields, which a positional format cannot read back
    fn is_human_readable(&self) -> bool {
        self.inner.is_human_readable()
    }

    fn serialize_str(self, v: &str) -> Result<S::Ok, S::Error> {
        let id = if v.is_empty() {
            0
        } else {
            let mut table = self.table.borrow_mut();
            let index = match table.get_index_of(v) {
                Some(index) => index,
                None => table.insert_full(v.to_owned()).0,
            };
            index as u32 + 1
        };
        self.inner.serialize_u32(id)
    }

    fn serialize_none(self) -> Result<S::Ok, S::Error> {
        self.inner.serialize_none()
    }

    fn serialize_unit(self) -> Result<S::Ok, S::Error> {
        self.inner.serialize_unit()
    }

    fn serialize_unit_variant(
        self,
        name: &'static str,
        index: u32,
        variant: &'static str,
    ) -> Result<S::Ok, S::Error> {
        self.inner.serialize_unit_variant(name, index, variant)
    }

    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<S::Ok, S::Error> {
        let table = self.table;
        self.inner.serialize_some(&Interned { value, table })
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        name: &'static str,
        value: &T,
    ) -> Result<S::Ok, S::Error> {
        let table = self.table;
        self.inner
            .serialize_newtype_struct(name, &Interned { value, table })
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        name: &'static str,
        index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<S::Ok, S::Error> {
        let table = self.table;
        let value = &Interned { value, table };
        self.inner
            .serialize_newtype_variant(name, index, variant, value)
    }
}

macro_rules! rewrite_parts {
    ($($tr:ident::$f:ident),* $(,)?) => {$(
        impl<C: ser::$tr> ser::$tr for RewriteParts<'_, C> {
            type Ok = C::Ok;
            type Error = C::Error;

            fn $f<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), C::Error> {
                let value = self.of(value);
                self.inner.$f(&value)
            }

            fn end(self) -> Result<C::Ok, C::Error> {
                self.inner.end()
            }
        }
    )*};
}

rewrite_parts!(
    SerializeSeq::serialize_element,
    SerializeTuple::serialize_element,
    SerializeTupleStruct::serialize_field,
    SerializeTupleVariant::serialize_field,
);

impl<C: ser::SerializeMap> ser::SerializeMap for RewriteParts<'_, C> {
    type Ok = C::Ok;
    type Error = C::Error;

    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<(), C::Error> {
        let key = self.of(key);
        self.inner.serialize_key(&key)
    }

    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), C::Error> {
        let value = self.of(value);
        self.inner.serialize_value(&value)
    }

    fn end(self) -> Result<C::Ok, C::Error> {
        self.inner.end()
    }
}

macro_rules! rewrite_fields {
    ($($tr:ident),* $(,)?) => {$(
        impl<C: ser::$tr> ser::$tr for RewriteParts<'_, C> {
            type Ok = C::Ok;
            type Error = C::Error;

            fn serialize_field<T: Serialize + ?Sized>(
                &mut self,
                key: &'static str,
                value: &T,
            ) -> Result<(), C::Error> {
                let value = self.of(value);
                self.inner.serialize_field(key, &value)
            }

            fn skip_field(&mut self, key: &'static str) -> Result<(), C::Error> {
                self.inner.skip_field(key)
            }

            fn end(self) -> Result<C::Ok, C::Error> {
                self.inner.end()
            }
        }
    )*};
}

rewrite_fields!(SerializeStruct, SerializeStructVariant);

/// A deserializer that reads every string, at any depth, from `table`: what
/// [`StringTableSerializer`] wrote.
pub(crate) struct StringTableDeserializer<'t, D> {
    inner: D,
    table: &'t [Cow<'t, str>],
}

/// A visitor, a seed or an access of [`StringTableDeserializer`]: what it hands on goes through
/// it too.
pub(crate) struct Restore<'t, T> {
    inner: T,
    table: &'t [Cow<'t, str>],
}

impl<'t, D> StringTableDeserializer<'t, D> {
    fn restore<T>(&self, inner: T) -> Restore<'t, T> {
        Restore {
            inner,
            table: self.table,
        }
    }
}

impl<'t, T> Restore<'t, T> {
    fn restore<U>(&self, inner: U) -> Restore<'t, U> {
        Restore {
            inner,
            table: self.table,
        }
    }

    fn deserializer<D>(&self, inner: D) -> StringTableDeserializer<'t, D> {
        StringTableDeserializer {
            inner,
            table: self.table,
        }
    }
}

macro_rules! restore_de {
    ($($f:ident($($arg:ident: $t:ty),*)),* $(,)?) => {$(
        #[inline]
        fn $f<V: Visitor<'de>>(self, $($arg: $t,)* visitor: V) -> Result<V::Value, D::Error> {
            let visitor = self.restore(visitor);
            self.inner.$f($($arg,)* visitor)
        }
    )*};
}

/// Values with no string in them, and the names of fields and variants: read by the visitor itself.
macro_rules! forward_de {
    ($($f:ident($($arg:ident: $t:ty),*)),* $(,)?) => {$(
        #[inline]
        fn $f<V: Visitor<'de>>(self, $($arg: $t,)* visitor: V) -> Result<V::Value, D::Error> {
            self.inner.$f($($arg,)* visitor)
        }
    )*};
}

impl<'de, 't: 'de, D: Deserializer<'de>> Deserializer<'de> for StringTableDeserializer<'t, D> {
    type Error = D::Error;

    forward_de!(
        deserialize_bool(),
        deserialize_i8(),
        deserialize_i16(),
        deserialize_i32(),
        deserialize_i64(),
        deserialize_i128(),
        deserialize_u8(),
        deserialize_u16(),
        deserialize_u32(),
        deserialize_u64(),
        deserialize_u128(),
        deserialize_f32(),
        deserialize_f64(),
        deserialize_char(),
        deserialize_bytes(),
        deserialize_byte_buf(),
        deserialize_unit(),
        deserialize_unit_struct(name: &'static str),
        deserialize_identifier(),
    );

    restore_de!(
        deserialize_any(),
        deserialize_option(),
        deserialize_newtype_struct(name: &'static str),
        deserialize_seq(),
        deserialize_tuple(len: usize),
        deserialize_tuple_struct(name: &'static str, len: usize),
        deserialize_map(),
        deserialize_struct(name: &'static str, fields: &'static [&'static str]),
        deserialize_enum(name: &'static str, variants: &'static [&'static str]),
        deserialize_ignored_any(),
    );

    #[inline]
    fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        let text: &'t str = match u32::deserialize(self.inner)? {
            0 => "",
            id => (self.table.get(id as usize - 1))
                .ok_or_else(|| de::Error::custom("a string past the table"))?,
        };
        visitor.visit_borrowed_str(text)
    }

    #[inline]
    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        self.deserialize_str(visitor)
    }

    /// as [`StringTableSerializer::is_human_readable`]
    fn is_human_readable(&self) -> bool {
        self.inner.is_human_readable()
    }
}

macro_rules! forward_visit {
    ($($f:ident($t:ty)),* $(,)?) => {$(
        #[inline]
        fn $f<E: de::Error>(self, v: $t) -> Result<V::Value, E> {
            self.inner.$f(v)
        }
    )*};
}

impl<'de, 't: 'de, V: Visitor<'de>> Visitor<'de> for Restore<'t, V> {
    type Value = V::Value;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        self.inner.expecting(f)
    }

    forward_visit!(
        visit_bool(bool),
        visit_i8(i8),
        visit_i16(i16),
        visit_i32(i32),
        visit_i64(i64),
        visit_i128(i128),
        visit_u8(u8),
        visit_u16(u16),
        visit_u32(u32),
        visit_u64(u64),
        visit_u128(u128),
        visit_f32(f32),
        visit_f64(f64),
        visit_char(char),
        visit_bytes(&[u8]),
        visit_borrowed_bytes(&'de [u8]),
        visit_byte_buf(Vec<u8>),
        visit_str(&str),
        visit_borrowed_str(&'de str),
        visit_string(String),
    );

    #[inline]
    fn visit_none<E: de::Error>(self) -> Result<V::Value, E> {
        self.inner.visit_none()
    }

    #[inline]
    fn visit_unit<E: de::Error>(self) -> Result<V::Value, E> {
        self.inner.visit_unit()
    }

    #[inline]
    fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<V::Value, D::Error> {
        let d = self.deserializer(d);
        self.inner.visit_some(d)
    }

    #[inline]
    fn visit_newtype_struct<D: Deserializer<'de>>(self, d: D) -> Result<V::Value, D::Error> {
        let d = self.deserializer(d);
        self.inner.visit_newtype_struct(d)
    }

    #[inline]
    fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<V::Value, A::Error> {
        let seq = self.restore(seq);
        self.inner.visit_seq(seq)
    }

    #[inline]
    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<V::Value, A::Error> {
        let map = self.restore(map);
        self.inner.visit_map(map)
    }

    #[inline]
    fn visit_enum<A: EnumAccess<'de>>(self, data: A) -> Result<V::Value, A::Error> {
        let data = self.restore(data);
        self.inner.visit_enum(data)
    }
}

impl<'de, 't: 'de, S: DeserializeSeed<'de>> DeserializeSeed<'de> for Restore<'t, S> {
    type Value = S::Value;

    #[inline]
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<S::Value, D::Error> {
        let d = self.deserializer(d);
        self.inner.deserialize(d)
    }
}

impl<'de, 't: 'de, A: SeqAccess<'de>> SeqAccess<'de> for Restore<'t, A> {
    type Error = A::Error;

    #[inline]
    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, A::Error> {
        let seed = self.restore(seed);
        self.inner.next_element_seed(seed)
    }

    #[inline]
    fn size_hint(&self) -> Option<usize> {
        self.inner.size_hint()
    }
}

impl<'de, 't: 'de, A: MapAccess<'de>> MapAccess<'de> for Restore<'t, A> {
    type Error = A::Error;

    #[inline]
    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, A::Error> {
        let seed = self.restore(seed);
        self.inner.next_key_seed(seed)
    }

    #[inline]
    fn next_value_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<T::Value, A::Error> {
        let seed = self.restore(seed);
        self.inner.next_value_seed(seed)
    }

    #[inline]
    fn size_hint(&self) -> Option<usize> {
        self.inner.size_hint()
    }
}

impl<'de, 't: 'de, A: EnumAccess<'de>> EnumAccess<'de> for Restore<'t, A> {
    type Error = A::Error;
    type Variant = Restore<'t, A::Variant>;

    #[inline]
    fn variant_seed<T: DeserializeSeed<'de>>(
        self,
        seed: T,
    ) -> Result<(T::Value, Self::Variant), A::Error> {
        let table = self.table;
        let (value, inner) = self.inner.variant_seed(seed)?;
        Ok((value, Restore { inner, table }))
    }
}

impl<'de, 't: 'de, A: VariantAccess<'de>> VariantAccess<'de> for Restore<'t, A> {
    type Error = A::Error;

    #[inline]
    fn unit_variant(self) -> Result<(), A::Error> {
        self.inner.unit_variant()
    }

    #[inline]
    fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value, A::Error> {
        let seed = self.restore(seed);
        self.inner.newtype_variant_seed(seed)
    }

    #[inline]
    fn tuple_variant<V: Visitor<'de>>(self, len: usize, visitor: V) -> Result<V::Value, A::Error> {
        let visitor = self.restore(visitor);
        self.inner.tuple_variant(len, visitor)
    }

    #[inline]
    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, A::Error> {
        let visitor = self.restore(visitor);
        self.inner.struct_variant(fields, visitor)
    }
}

/// Where a parse hands its results, on the thread that called it.
pub(crate) enum Out<'o, 'a> {
    /// in the units' order: a result that comes early waits, a window of them at most
    InOrder(&'o mut cache::InOrder<'a, GatheredTu>),
    /// each result's head as it comes: a worker process's result is stored, not decoded
    Heads(&'o mut dyn FnMut(usize, ReplyHead)),
}

impl Out<'_, '_> {
    fn put(&mut self, i: usize, reply: Reply) {
        match (self, reply) {
            (Out::InOrder(order), Reply::Tu(tu)) => order.put(i, GatheredTu::Tu(tu)),
            (Out::InOrder(order), Reply::Raw(raw)) => order.put(i, GatheredTu::Raw(raw)),
            (Out::Heads(heads), Reply::Tu(mut tu)) => heads(i, ReplyHead::take(&mut tu)),
            (Out::Heads(heads), Reply::Head(head)) => heads(i, head),
            (Out::InOrder(_), Reply::Head(_)) => unreachable!("results in order are whole"),
            (Out::Heads(_), Reply::Raw(_)) => unreachable!("a hit's head is handed on alone"),
        }
    }

    /// The run size and initial front of each run.
    fn run_layout(&self) -> (usize, Vec<usize>) {
        match self {
            Out::InOrder(order) => (order.run_size(), order.fronts().to_vec()),
            Out::Heads(_) => (usize::MAX, vec![0]),
        }
    }

    /// Updates each run's front in `fronts` and returns how many results are waiting early.
    fn update_fronts(&self, fronts: &mut [usize]) -> usize {
        match self {
            Out::InOrder(order) => {
                fronts.copy_from_slice(order.fronts());
                order.early_len()
            }
            Out::Heads(_) => 0,
        }
    }
}

/// A result on its way to [`Out`]: decoded, as the cache has it, or its head alone.
enum Reply {
    Tu(Box<Tu>),
    Raw(RawTu),
    Head(ReplyHead),
}

impl Reply {
    /// A decoded result without what it holds beyond its items ([`Tu::shrink`]): what waits for
    /// those before it is let go of on the thread that made it, not on the one that takes them.
    fn shrunk(self, coverage: bool) -> Self {
        match self {
            Reply::Tu(mut tu) => {
                let includes = coverage.then(|| std::mem::take(&mut tu.includes));
                tu.shrink();
                if let Some(paths) = includes {
                    tu.includes = paths;
                }
                Reply::Tu(tu)
            }
            other => other,
        }
    }
}

/// Where a result comes from: the cache, or a unit given to a worker process, with its cost.
enum Src {
    Cache,
    Worker(UnitCostRecord),
}

/// What a parse did: the largest peak memory its worker processes told of, the results read
/// from the cache, the units parsed and the results stored; by unit, what it cost and the ids of
/// the cached result handed on and of the one stored; and what the PCHs did, when units were parsed.
#[derive(Default)]
pub(crate) struct Ran {
    pub(crate) worker_rss: Option<u64>,
    pub(crate) hits: usize,
    pub(crate) parsed: usize,
    pub(crate) stored: usize,
    pub(crate) costs: Vec<Option<UnitCostRecord>>,
    pub(crate) hit_ids: Vec<Option<[u8; 32]>>,
    pub(crate) stored_ids: Vec<Option<[u8; 32]>>,
    pub(crate) pch: Option<PchStats>,
    /// Per command-group ID: `(global unit indices, any_active)` for consistent multi-batch
    /// `groups_total` / `groups_active` / `groups_singleton` aggregation.
    pub(crate) pch_groups:
        std::collections::BTreeMap<String, (std::collections::BTreeSet<usize>, bool)>,
}

impl Ran {
    fn new(units: usize) -> Self {
        Self {
            costs: vec![None; units],
            hit_ids: vec![None; units],
            stored_ids: vec![None; units],
            ..Self::default()
        }
    }

    fn hit(&mut self, c: &Ctx, i: usize) {
        self.hits += 1;
        self.hit_ids[i] = c.cached.and_then(|cached| cached.id(i));
        self.costs[i] = Some(UnitCostRecord {
            cache_hit: true,
            ..UnitCostRecord::default()
        });
    }

    fn parsed(&mut self, i: usize, cost: UnitCostRecord) {
        self.parsed += 1;
        self.costs[i] = Some(cost);
    }

    fn stored(&mut self, i: usize, id: [u8; 32]) {
        self.stored += 1;
        self.stored_ids[i] = Some(id);
    }
}

fn parse_cost(parse_ms: u64, def_count: u32) -> UnitCostRecord {
    UnitCostRecord {
        parse_ms: Some(parse_ms),
        cache_hit: false,
        def_count: Some(def_count),
    }
}

/// How many cache writes may be queued, with `jobs` workers.
fn window(jobs: usize) -> usize {
    (jobs * 2).max(4)
}

/// How many parsed misses may sit ahead of the front before LPT pauses to drain in-window units.
/// Larger than [`window`] so async PCH builds and slow TUs do not starve parallel workers while
/// still bounding `InOrder::early` on multi-thousand-TU repositories.
fn miss_window(jobs: usize) -> usize {
    (jobs * 4).max(4)
}

/// Parses `units` (those `cached` lacks) and reads the others from it, handing each result to
/// `out` and to `progress` whether it was read on this thread. With `worker`,
/// `jobs` worker processes take the units as they become ready (when their PCH is built,
/// pch.rs), those without a PCH and the largest first, so that one slow unit does not hold up the
/// end (C3-3); meanwhile threads read the cache and others store the results. In order, past a
/// window of results that wait or are being parsed, only the unit they wait for is given out and
/// read (17-12); parsed misses allow a wider [`miss_window`] and fall back to draining the
/// earliest ready units inside `[next_needed, next_needed + miss_window)` when full. Without, the
/// units are parsed here in their order. A unit `skip_ir` marks parses without IR. Past shares of
/// `max_rss` (`--max-rss`) the worker processes are replaced, and units are given out nearest
/// the front first, then one at a time.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run(
    scope: &Scope,
    units: &[Unit],
    skip_ir: &[bool],
    jobs: usize,
    worker: Option<&WorkerCommand>,
    cached: Option<&cache::Cached>,
    pch_plan: Option<cache::PchPlan>,
    max_rss: Option<u64>,
    out: Out,
    progress: &mut dyn FnMut(bool),
    progress_sink: Option<&crate::progress::ProgressSink>,
) -> anyhow::Result<Ran> {
    let jobs = jobs.clamp(1, units.len().max(1));
    let need_tu = matches!(out, Out::InOrder(_));
    let build = cached.and_then(|c| c.build());
    let (run_size, fronts) = out.run_layout();
    let runs = fronts.len();
    let c = Ctx {
        scope,
        units,
        skip_ir,
        cached,
        pch_plan,
        build,
        places: Placeholders::new(&scope.root, build),
        misses: (0..units.len())
            .filter(|&i| cached.is_none_or(|c| !c.hit(i)))
            .collect(),
        need_tu,
        collect_coverage: matches!(&out, Out::InOrder(order) if order.collect_coverage),
        run_size,
        runs,
        // each loader's result, and two that wait (at least 4 when single-run so j1 does not stall)
        hit_window: if need_tu {
            if runs == 1 {
                (jobs.min(8) + 2).max(4)
            } else {
                (jobs.min(8) + 2).div_ceil(runs).max(2)
            }
        } else {
            usize::MAX
        },
        queue: Mutex::new(Queue {
            heap: BinaryHeap::new(),
            ready: BTreeMap::new(),
            pending_producers: 0,
            stop: false,
            next_needed: fronts,
            run_size,
            early: 0,
            in_flight: 0,
            active_loaders: 0,
            window: if need_tu {
                miss_window(jobs)
            } else {
                usize::MAX
            },
        }),
        cv: Condvar::new(),
        permits: pch::Permits::new(jobs),
        max_rss,
        worker_cap: max_rss.map(|limit| limit / 100 * 40 / jobs as u64),
    };
    match worker {
        Some(start) => run_workers(&c, start, jobs, out, progress, progress_sink),
        None => run_here(&c, out, progress),
    }
}

/// What the threads of one parse share.
struct Ctx<'c> {
    scope: &'c Scope,
    units: &'c [Unit],
    skip_ir: &'c [bool],
    cached: Option<&'c cache::Cached<'c>>,
    pch_plan: Option<cache::PchPlan<'c>>,
    /// the session's build folder, and what the results' paths are written as in the cache and
    /// by the worker processes
    build: Option<&'c Path>,
    places: Placeholders,
    /// the units the cache lacks, in their order
    misses: Vec<usize>,
    need_tu: bool,
    collect_coverage: bool,
    run_size: usize,
    runs: usize,
    hit_window: usize,
    queue: Mutex<Queue>,
    cv: Condvar,
    /// the PCH compiles and the worker processes' parses at once
    permits: pch::Permits,
    /// `--max-rss` in bytes, and what a worker process may hold of it before another replaces it
    max_rss: Option<u64>,
    worker_cap: Option<u64>,
}

impl Ctx<'_> {
    fn skip_ir(&self, i: usize) -> bool {
        self.skip_ir.get(i) == Some(&true)
    }

    fn store(&self) -> Option<&pch::Store> {
        self.cached.and_then(cache::Cached::pch_store)
    }

    fn miss_units(&self) -> Cow<'_, [Unit]> {
        if self.misses.len() == self.units.len() {
            Cow::Borrowed(self.units)
        } else {
            self.misses.iter().map(|&i| self.units[i].clone()).collect()
        }
    }

    /// The units the PCHs are planned over, the misses among them ([`pch::BuildOpts::active`])
    /// and each miss's place there: with the store, every unit of the build ([`cache::PchPlan`]),
    /// so that the passes are those of a build of them all and take its PCHs; without, the misses.
    fn pch_units(&self) -> (Cow<'_, [Unit]>, Option<Vec<bool>>, Vec<usize>) {
        if self.store().is_none() {
            return (self.miss_units(), None, (0..self.misses.len()).collect());
        }
        let plan = self.pch_plan;
        let to_plan = |i: usize| plan.map_or(i, |p| p.to_plan[i]);
        let at: Vec<usize> = self.misses.iter().map(|&i| to_plan(i)).collect();
        let units = plan.map_or(self.units, |p| p.units);
        let mut active = vec![false; units.len()];
        for &p in &at {
            active[p] = true;
        }
        (Cow::Borrowed(units), Some(active), at)
    }

    /// Translates `pch.group_members()` indices from the slice returned by [`Self::pch_units`] into
    /// global unit indices (using `pch_plan.to_plan` when present).
    fn global_pch_groups(
        &self,
        pch: &pch::GroupPch<'_>,
    ) -> std::collections::BTreeMap<String, (std::collections::BTreeSet<usize>, bool)> {
        let store_present = self.store().is_some();
        let to_global = |idx: usize| -> usize {
            if store_present {
                idx
            } else {
                let batch_idx = self.misses[idx];
                self.pch_plan.map_or(batch_idx, |p| p.to_plan[batch_idx])
            }
        };
        pch.group_members()
            .into_iter()
            .map(|(id, (members, active))| {
                (id, (members.into_iter().map(to_global).collect(), active))
            })
            .collect()
    }

    /// Units ready for a worker process, with their PCH.
    fn push(&self, lot: impl Iterator<Item = usize>, pch: Option<PchPatch>) {
        let size = |i: usize| std::fs::metadata(&self.units[i].file).map_or(0, |m| m.len());
        let lot: Vec<(usize, u64)> = lot.map(|i| (i, size(i))).collect();
        let mut q = self.queue.lock().unwrap();
        for (i, size) in lot {
            q.heap.push((pch.is_none(), size, Reverse(i)));
            q.ready.insert(i, pch.clone());
        }
        drop(q);
        self.cv.notify_all();
    }

    /// Whether this process holds more than `percent` of `--max-rss`.
    fn over(&self, percent: u64) -> bool {
        self.max_rss.is_some_and(|limit| {
            current_rss_bytes(None).is_some_and(|rss| rss > limit / 100 * percent)
        })
    }

    /// The next unit for a worker process, once there is one; none when there will be no more.
    /// Close to `--max-rss` (75%) only while no other is parsed, so that one always goes on.
    fn take(&self) -> Option<(usize, Option<PchPatch>)> {
        let mut q = self.queue.lock().unwrap();
        loop {
            if q.stop {
                return None;
            }
            if (q.in_flight == 0 || !self.over(75))
                && let Some(job) = q.pop(self.need_tu && self.over(65))
            {
                return Some(job);
            }
            if q.ready.is_empty() && q.pending_producers == 0 {
                return None;
            }
            q = self.cv.wait(q).unwrap();
        }
    }

    /// Waits until unit `i` is within the per-run window past its run's front; false when
    /// the parse stops.
    fn wait_window(&self, i: usize) -> bool {
        let mut q = self.queue.lock().unwrap();
        if self.hit_window == usize::MAX {
            return !q.stop;
        }
        let r = (i / self.run_size).min(self.runs - 1);
        while !q.stop && i >= q.next_needed[r].saturating_add(self.hit_window) {
            q = self.cv.wait(q).unwrap();
        }
        !q.stop
    }

    /// Close to `--max-rss` (75%), waits until no other thread reads a result. Asked for within the
    /// window ([`Self::wait_window`]), so that the one reading is never one the front waits behind.
    fn loader_permit(&self) -> LoaderPermit<'_> {
        if self.max_rss.is_some() {
            let mut q = self.queue.lock().unwrap();
            while !q.stop && q.active_loaders > 0 && self.over(75) {
                q = self.cv.wait(q).unwrap();
            }
            q.active_loaders += 1;
        }
        LoaderPermit(self)
    }

    /// Ends the parse when `r` failed: no unit is given out or read after it.
    fn stopping<T>(&self, r: anyhow::Result<T>) -> anyhow::Result<T> {
        if r.is_err() {
            self.queue.lock().unwrap().stop = true;
            self.cv.notify_all();
        }
        r
    }

    /// Stores a result parsed here when the cache keeps it: its id once stored.
    fn store_here(&self, i: usize, tu: &mut Tu) -> Option<[u8; 32]> {
        self.cached
            .filter(|c| c.keeps(tu.missing_include, tu.failed.is_some()))?
            .store_tu(i, &self.units[i], tu)
    }

    /// Unit `i`'s result from the cache: in order, unpacked, for its gather to read; without
    /// (`Out::Heads`), the head the cache listed, no result read. None when it is gone since it was
    /// matched.
    fn cached_reply(&self, i: usize) -> Option<Reply> {
        let cached = self.cached?;
        if self.need_tu {
            cached.load(i).map(Reply::Raw)
        } else {
            cached.head(i).map(Reply::Head)
        }
    }
}

/// A result read from the cache, counted under `--max-rss` until it is handed on.
struct LoaderPermit<'c>(&'c Ctx<'c>);

impl Drop for LoaderPermit<'_> {
    fn drop(&mut self) {
        if self.0.max_rss.is_some() {
            self.0.queue.lock().unwrap().active_loaders -= 1;
            self.0.cv.notify_all();
        }
    }
}

/// The units in their order on this thread: one the cache has read, the others parsed, with the
/// PCHs built first (pch.rs), and stored.
fn run_here(c: &Ctx, mut out: Out, progress: &mut dyn FnMut(bool)) -> anyhow::Result<Ran> {
    let (plan_units, active, at) = c.pch_units();
    let pch = pch::prepare_with_opts(&plan_units, c.scope, c.store(), active.as_deref());
    let _guard = lock();
    let clang = clang::Clang::new().map_err(|e| anyhow::anyhow!("libclang: {e}"))?;
    let session = parse::ParseSession::new(&clang);
    let parse = |u: &Unit, opts: ParseOpts| session.parse_with_opts(u, c.scope, opts);
    let mut ran = Ran::new(c.units.len());
    for (i, unit) in c.units.iter().enumerate() {
        let started = Instant::now();
        let mut tu = match c.misses.binary_search(&i) {
            Ok(j) => parse_planned(&parse, &pch, at[j], unit, c.skip_ir(i)),
            Err(_) => match c.cached_reply(i) {
                Some(reply) => {
                    ran.hit(c, i);
                    progress(true);
                    out.put(i, reply);
                    continue;
                }
                // gone since it was matched: parsed again, without a PCH
                None => session.parse_with_opts(unit, c.scope, plain(c.skip_ir(i))),
            },
        };
        ran.parsed(i, parse_cost(millis(started), tu.defs.len() as u32));
        if let Some(id) = c.store_here(i, &mut tu) {
            ran.stored(i, id);
        }
        progress(false);
        out.put(i, Reply::Tu(Box::new(tu)));
    }
    if !c.misses.is_empty() {
        ran.pch = Some(pch.stats(Some(ran.parsed)));
        ran.pch_groups = c.global_pch_groups(&pch);
    }
    Ok(ran)
}

/// How a unit parses without a PCH.
fn plain(skip_ir: bool) -> ParseOpts {
    ParseOpts {
        skip_ir,
        ..ParseOpts::default()
    }
}

/// Unit `j` of `pch.units` (`original` with its PCH) parsed, speculatively where the PCH asks.
fn parse_planned(
    parse: &dyn Fn(&Unit, ParseOpts) -> Tu,
    pch: &pch::GroupPch,
    j: usize,
    original: &Unit,
    skip_ir: bool,
) -> Tu {
    let (mut tu, retried) = parse_or_retry(parse, &pch.units[j], original, pch.pch(j), skip_ir);
    if !retried {
        pch.includes(j, &mut tu.includes);
    }
    tu
}

/// `with_pch` parsed with `pch`; a result [`pch::retry`] drops is replaced by `original` parsed
/// without the PCH. Says whether it was.
fn parse_or_retry(
    parse: &dyn Fn(&Unit, ParseOpts) -> Tu,
    with_pch: &Unit,
    original: &Unit,
    pch: Option<&pch::Pch>,
    skip_ir: bool,
) -> (Tu, bool) {
    let tu = parse(with_pch, pch::parse_opts(pch, skip_ir));
    if !pch::retry(pch, tu.failed.is_some(), tu.error_count) {
        pch::consumed(pch);
        return (tu, false);
    }
    let without = parse(original, plain(skip_ir));
    pch::retried(pch, tu.failed.is_some(), without.failed.is_some());
    (without, true)
}

/// The results to the main thread, and those the cache keeps to its writers.
#[derive(Clone)]
struct Ends<'e> {
    tx: Sender<(usize, Reply, Src)>,
    write: Option<SyncSender<WriteJob>>,
    backlog: &'e Backlog,
}

/// A result for the cache: its head, with the files its parse read, and its bytes as the worker
/// process wrote them.
struct WriteJob {
    i: usize,
    head: ReplyHead,
    raw: Vec<u8>,
}

/// The bytes of results waiting for the writers, and the most there were.
#[derive(Default)]
struct Backlog {
    queued: AtomicUsize,
    peak: AtomicUsize,
}

impl Ends<'_> {
    /// Hands on a worker process's reply for unit `i`: in order, decoded and shrunk here, not on
    /// the thread that takes the results; its result to the writers, with the head and its
    /// `includes`, when the cache keeps it.
    fn hand_on(&self, c: &Ctx, i: usize, head: ReplyHead, raw: Vec<u8>) -> anyhow::Result<()> {
        let cost = parse_cost(head.parse_ms, head.def_count);
        let reply = if c.need_tu {
            let mut tu: Tu = decode(&raw, &c.places).context("파싱 프로세스 출력 형식")?;
            if c.collect_coverage {
                tu.includes.clone_from(&head.includes);
            }
            Reply::Tu(Box::new(tu)).shrunk(c.collect_coverage)
        } else {
            Reply::Head(head.clone())
        };
        let keeps = |c: &cache::Cached| c.keeps(head.missing_include, head.failed.is_some());
        if let Some(write) = self.write.as_ref().filter(|_| c.cached.is_some_and(keeps)) {
            let queued = self.backlog.queued.fetch_add(raw.len(), Ordering::Relaxed) + raw.len();
            self.backlog.peak.fetch_max(queued, Ordering::Relaxed);
            // the writers live until every thread has ended
            let _ = write.send(WriteJob { i, head, raw });
        }
        // the receiver lives until every thread has ended
        let _ = self.tx.send((i, reply, Src::Worker(cost)));
        Ok(())
    }

    /// Hands on unit `i`, whose worker process failed with `why`, as a failed parse. It never goes
    /// to the writers: the next build parses it again.
    fn hand_on_crash(&self, c: &Ctx, i: usize, why: String) {
        let file = &c.units[i].file;
        let tu = Tu {
            file: (c.scope.relative(file)).unwrap_or_else(|| file.to_string_lossy().into_owned()),
            failed: Some(why),
            ..Tu::default()
        };
        // the receiver lives until every thread has ended
        let cost = UnitCostRecord::default();
        let _ = self
            .tx
            .send((i, Reply::Tu(Box::new(tu)), Src::Worker(cost)));
    }
}

/// A writer of the cache: stores the results it takes, gives the units of those written with their
/// results' ids.
fn write_results(
    c: &Ctx,
    rx: &Mutex<Receiver<WriteJob>>,
    backlog: &Backlog,
) -> Vec<(usize, [u8; 32])> {
    let mut stored = Vec::new();
    loop {
        let job = rx.lock().unwrap().recv();
        let (Ok(job), Some(cached)) = (job, c.cached) else {
            return stored;
        };
        backlog.queued.fetch_sub(job.raw.len(), Ordering::Relaxed);
        let unit = &c.units[job.i];
        let id = cached.store(job.i, unit, &job.head, &job.raw);
        stored.extend(id.map(|id| (job.i, id)));
        drop(job);
        c.cv.notify_all();
    }
}

/// Reads the cached results of `hits`, as threads take them in order, each within the window.
/// One gone since it was matched is parsed again by a worker process, without a PCH.
fn load_hits(c: &Ctx, hits: &[usize], next: &AtomicUsize, tx: &Sender<(usize, Reply, Src)>) {
    let _loading = ProducerGuard(&c.queue, &c.cv);
    while let Some(&i) = hits.get(next.fetch_add(1, Ordering::Relaxed)) {
        if !c.wait_window(i) {
            break;
        }
        let _permit = c.loader_permit();
        let Some(reply) = c.cached_reply(i) else {
            c.push(std::iter::once(i), None);
            continue;
        };
        // the receiver lives until every thread has ended
        let _ = tx.send((i, reply, Src::Cache));
    }
    if let Some(cached) = c.cached {
        cached.drop_bufs();
    }
}

/// The parse with worker processes: the PCHs built, the hits read and the results stored on
/// threads of their own, every result handed on here.
fn run_workers(
    c: &Ctx,
    start: &WorkerCommand,
    jobs: usize,
    mut out: Out,
    progress: &mut dyn FnMut(bool),
    progress_sink: Option<&crate::progress::ProgressSink>,
) -> anyhow::Result<Ran> {
    let (plan_units, active, at) = c.pch_units();
    let mut plan_to_shard = vec![None; plan_units.len()];
    for (&p, &i) in at.iter().zip(&c.misses) {
        plan_to_shard[p] = Some(i);
    }
    let hits: Vec<usize> = interleave_by_run(
        (0..c.units.len())
            .filter(|i| c.misses.binary_search(i).is_err())
            .collect(),
        c.runs,
        c.run_size,
    );
    // for a build the cache has whole, one that starts no process until a result is gone
    let workers = match c.misses.len() {
        0 => hits.len().min(1),
        n => jobs.min(n),
    };
    let builds_pch = !c.misses.is_empty();
    let loaders = if hits.is_empty() { 0 } else { jobs.min(8) };
    c.queue.lock().unwrap().pending_producers = usize::from(builds_pch) + loaders;
    let init = postcard::to_stdvec(&(c.scope, c.build))?;
    let (next_hit, backlog) = (AtomicUsize::new(0), Backlog::default());
    let (tx, rx) = std::sync::mpsc::channel();
    let (write, written) = std::sync::mpsc::sync_channel(window(jobs));
    let written = Mutex::new(written);
    let ends = Ends {
        tx,
        write: c.cached.map(|_| write),
        backlog: &backlog,
    };
    let (hits, next_hit, written, init) = (&hits, &next_hit, &written, &init);
    let (mut ran, results, stored, built) = std::thread::scope(|s| {
        let producer = builds_pch.then(|| {
            s.spawn(|| {
                let _producing = ProducerGuard(&c.queue, &c.cv);
                let publish = |lot: &[usize], pch: Option<PchPatch>| {
                    c.push(lot.iter().filter_map(|&p| plan_to_shard[p]), pch);
                };
                let opts = pch::BuildOpts {
                    permits: &c.permits,
                    store: c.store(),
                    worker: Some(start),
                    active: active.as_deref(),
                    warm_only: false,
                    progress: progress_sink,
                };
                pch::build_with(&plan_units, c.scope, &opts, &publish)
            })
        });
        // without a cache they find no sender and end
        let writers: Vec<_> = (0..jobs.clamp(1, 8))
            .map(|_| s.spawn(|| write_results(c, written, &backlog)))
            .collect();
        let mut handles = Vec::new();
        for _ in 0..loaders {
            let tx = ends.tx.clone();
            handles.push(s.spawn(move || {
                load_hits(c, hits, next_hit, &tx);
                Ok(None)
            }));
        }
        for _ in 0..workers {
            let ends = ends.clone();
            handles.push(s.spawn(move || c.stopping(run_worker(start, init, c, ends))));
        }
        drop(ends);
        let ran = receive(c, rx, &mut out, progress);
        let results: Vec<anyhow::Result<Option<u64>>> = handles
            .into_iter()
            .map(|h| h.join().unwrap_or_else(|_| bail!("파싱 스레드가 멈춤")))
            .collect();
        let stored: Vec<(usize, [u8; 32])> = writers
            .into_iter()
            .flat_map(|h| h.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
            .collect();
        (ran, results, stored, producer.map(|p| p.join()))
    });
    for r in results {
        ran.worker_rss = ran.worker_rss.max(r?);
    }
    // owns the PCHs' folder: every process has ended
    let pch = built
        .transpose()
        .unwrap_or_else(|e| std::panic::resume_unwind(e));
    ran.pch = pch.as_ref().map(|p| p.stats(Some(ran.parsed)));
    if let Some(p) = pch.as_ref() {
        ran.pch_groups = c.global_pch_groups(p);
    }
    for (i, id) in stored {
        ran.stored(i, id);
    }
    if ran.hits + ran.parsed < c.units.len() {
        bail!("파싱 프로세스의 결과가 모자람");
    }
    profile_window(&out, backlog.peak.into_inner());
    Ok(ran)
}

/// Under `ATLAS_CPP_PROFILE`: the most results that waited at once, and the most bytes that
/// waited for the writers.
fn profile_window(out: &Out, writer_peak: usize) {
    if std::env::var_os("ATLAS_CPP_PROFILE").is_some() {
        let max_early = match out {
            Out::InOrder(order) => order.max_early(),
            Out::Heads(_) => 0,
        };
        let _ = writeln!(
            std::io::stderr(),
            "profile parse max_early={max_early} writer_queue_peak_bytes={writer_peak}"
        );
    }
}

/// The results as they come, on this thread: counted, handed on, and the queue told where they
/// stand.
fn receive(
    c: &Ctx,
    rx: Receiver<(usize, Reply, Src)>,
    out: &mut Out,
    progress: &mut dyn FnMut(bool),
) -> Ran {
    let mut ran = Ran::new(c.units.len());
    for (i, reply, src) in rx {
        let cached = matches!(src, Src::Cache);
        match src {
            Src::Cache => ran.hit(c, i),
            Src::Worker(cost) => ran.parsed(i, cost),
        }
        progress(cached);
        out.put(i, reply);
        let mut q = c.queue.lock().unwrap();
        q.in_flight -= usize::from(!cached);
        q.early = out.update_fronts(&mut q.next_needed);
        drop(q);
        c.cv.notify_all();
    }
    ran
}

/// A unit's PCH in a worker process: `pch::Pch`, shared by the units it serves.
type PchPatch = std::sync::Arc<pch::Pch>;

/// The units ready for a worker process, with their PCHs, whether more may come, and where the
/// results stand.
struct Queue {
    /// the units ready: those without a PCH, then the largest, first (LPT)
    heap: BinaryHeap<(bool, u64, Reverse<usize>)>,
    /// their PCHs; a unit given out ahead of its turn in `heap` is gone from here only
    ready: BTreeMap<usize, Option<PchPatch>>,
    pending_producers: usize,
    stop: bool,
    /// the unit each run waits for, its run size, how many wait, and how many worker processes parse
    next_needed: Vec<usize>,
    run_size: usize,
    early: usize,
    in_flight: usize,
    /// the threads reading a cached result, counted under `--max-rss`
    active_loaders: usize,
    window: usize,
}

/// Orders `hits` round-robin across `runs` contiguous runs of `run_size`, so all parallel gather
/// threads receive work together instead of draining run 0 before run 1 starts.
fn interleave_by_run(hits: Vec<usize>, runs: usize, run_size: usize) -> Vec<usize> {
    if runs <= 1 || hits.len() <= 1 {
        return hits;
    }
    let mut buckets: Vec<std::collections::VecDeque<usize>> = (0..runs)
        .map(|_| std::collections::VecDeque::new())
        .collect();
    for i in hits {
        buckets[(i / run_size).min(runs - 1)].push_back(i);
    }
    let mut out = Vec::with_capacity(buckets.iter().map(std::collections::VecDeque::len).sum());
    while buckets.iter().any(|b| !b.is_empty()) {
        for b in &mut buckets {
            if let Some(i) = b.pop_front() {
                out.push(i);
            }
        }
    }
    out
}

impl Queue {
    /// The next unit for a worker process: the first in `heap` while fewer than `window` results
    /// wait or are parsed, else the ready unit closest to its run's front within that run's share
    /// of `window` so all workers keep draining the fronts without letting out-of-window results
    /// pile up; with `nearest`, always the one closest to its run's front.
    fn pop(&mut self, nearest: bool) -> Option<(usize, Option<PchPatch>)> {
        let room = self.early + self.in_flight < self.window;
        let i = if room && !nearest {
            loop {
                let (_, _, Reverse(i)) = self.heap.pop()?;
                if self.ready.contains_key(&i) {
                    break i;
                }
            }
        } else {
            let per = match room {
                true => usize::MAX,
                false => self.window.div_ceil(self.next_needed.len()).max(4),
            };
            self.ready
                .keys()
                .copied()
                .filter_map(|i| {
                    let r = (i / self.run_size).min(self.next_needed.len() - 1);
                    let dist = i.checked_sub(self.next_needed[r])?;
                    (dist < per).then_some((dist, i))
                })
                .min()?
                .1
        };
        let pch = self.ready.remove(&i)?;
        self.in_flight += 1;
        Some((i, pch))
    }
}

/// Ends a producer's part in the queue however it ends, so that no process waits for it.
struct ProducerGuard<'a>(&'a Mutex<Queue>, &'a Condvar);

impl Drop for ProducerGuard<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap().pending_producers -= 1;
        self.1.notify_all();
    }
}

/// A worker process that is ready to parse.
struct Process {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    stdout: std::io::BufReader<std::process::ChildStdout>,
}

impl Process {
    /// Starts one and waits until it has loaded libclang. One that does not get there fails the
    /// build, with the last of its messages: no other would either.
    fn start(start: &WorkerCommand, init: &[u8]) -> anyhow::Result<Self> {
        let profile = std::env::var_os("ATLAS_CPP_PROFILE").is_some();
        let mut cmd = start();
        apply_absolute_search_env(&mut cmd);
        let mut child = cmd
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(if profile {
                std::process::Stdio::inherit()
            } else {
                std::process::Stdio::piped()
            })
            .spawn()
            .context("파싱 프로세스 실행 실패")?;
        let log = messages(&mut child);
        let stdin = child.stdin.take().context("stdin")?;
        let stdout = child.stdout.take().context("stdout")?;
        let mut process = Self {
            child,
            stdin,
            stdout: std::io::BufReader::with_capacity(256 * 1024, stdout),
        };
        let Err(why) = process.ready(init) else {
            return Ok(process);
        };
        let status = process.kill();
        Err(never_ready(&why, &status, log))
    }

    fn ready(&mut self, init: &[u8]) -> anyhow::Result<()> {
        write_frame(&mut self.stdin, init).context("작업 쓰기")?;
        self.stdin.flush().context("작업 쓰기")?;
        read_ready(&mut self.stdout)
    }

    /// Ends the process, which may write on or hang, and says how it ended.
    fn kill(mut self) -> String {
        let _ = self.child.kill();
        drop((self.stdin, self.stdout));
        match self.child.wait() {
            Ok(status) => status.to_string(),
            Err(e) => e.to_string(),
        }
    }

    /// Ends the process's input: it tells its peak memory, where it knows it, and ends.
    fn finish(mut self) -> Option<u64> {
        let ended = write_frame(&mut self.stdin, &[]).and_then(|()| Ok(self.stdin.flush()?));
        let rss = ended.ok().and_then(|()| worker_meta(&mut self.stdout));
        if rss.is_none() {
            // it has ended, or does not answer as it should
            self.kill();
        } else {
            let _ = self.child.wait();
        }
        rss
    }
}

/// Gives units from `c` to a worker process one at a time, each with its PCH if it has one, and
/// hands each reply on before it takes the next. A process that fails on a unit fails that unit
/// alone; another takes its place, as it does for one that holds too much memory
/// ([`Ctx::worker_cap`]), when there is a next unit. Gives the largest peak memory the processes
/// told of.
fn run_worker(
    start: &WorkerCommand,
    init: &[u8],
    c: &Ctx,
    ends: Ends,
) -> anyhow::Result<Option<u64>> {
    let mut rss = None;
    // started before its first unit is ready (its PCH is built), unless there may be none
    let mut idle = match c.misses.is_empty() {
        true => None,
        false => Some(Process::start(start, init)?),
    };
    while let Some((i, pch)) = c.take() {
        let mut process = match idle.take() {
            Some(process) => process,
            None => Process::start(start, init)?,
        };
        let permit = c.permits.acquire();
        let (stdin, stdout) = (&mut process.stdin, &mut process.stdout);
        let replied = reply(stdin, stdout, &c.units[i], pch.as_deref(), c.skip_ir(i));
        drop(permit);
        if let Err(why) = replied.and_then(|(head, raw)| ends.hand_on(c, i, head, raw)) {
            let status = process.kill();
            ends.hand_on_crash(c, i, format!("worker failed ({status}): {why:#}"));
        } else if c.worker_cap.is_some_and(|cap| {
            current_rss_bytes(Some(process.child.id())).is_some_and(|held| held > cap)
        }) {
            rss = rss.max(process.finish());
        } else {
            idle = Some(process);
        }
    }
    if let Some(process) = idle {
        if c.queue.lock().unwrap().stop {
            // a sibling could not start: its error is the build's
            process.kill();
        } else {
            rss = rss.max(process.finish());
        }
    }
    Ok(rss)
}

fn cut_short(unit: &Unit) -> anyhow::Error {
    anyhow::anyhow!("파싱 프로세스가 {}의 결과 없이 끝남", unit.file.display())
}

/// Fills `buf` from a worker process's output: one that ends first is cut short.
fn read_all(stdout: &mut impl Read, buf: &mut [u8], unit: &Unit) -> anyhow::Result<()> {
    match stdout.read_exact(buf) {
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => Err(cut_short(unit)),
        r => r.context("파싱 프로세스 출력"),
    }
}

/// `[u32 len][len bytes]` of a worker process's output. No more than 16 MiB are set aside before
/// they come: a length that is not one ends with the output, cut short.
fn read_block(stdout: &mut impl Read, unit: &Unit) -> anyhow::Result<Vec<u8>> {
    let mut len = [0u8; 4];
    read_all(stdout, &mut len, unit)?;
    let len = u32::from_le_bytes(len);
    let mut block = Vec::with_capacity((len as usize).min(16 * 1024 * 1024));
    let read = stdout.by_ref().take(u64::from(len)).read_to_end(&mut block);
    read.context("파싱 프로세스 출력")?;
    if block.len() != len as usize {
        return Err(cut_short(unit));
    }
    Ok(block)
}

/// A worker process's reply for `unit`: its head, and its result as the cache stores it. Output
/// that is not a reply is an error at once.
fn read_reply(stdout: &mut impl Read, unit: &Unit) -> anyhow::Result<(ReplyHead, Vec<u8>)> {
    let mut tag = [0u8];
    read_all(stdout, &mut tag, unit)?;
    if tag[0] != REPLY {
        bail!(
            "파싱 프로세스 출력 형식: {}의 결과가 아님",
            unit.file.display()
        );
    }
    let head = read_block(stdout, unit)?;
    let head = postcard::from_bytes(&head).context("파싱 프로세스 출력 형식")?;
    Ok((head, read_block(stdout, unit)?))
}

fn send_job(
    stdin: &mut impl Write,
    stdout: &mut impl Read,
    base_unit: &Unit,
    pch: Option<&pch::Pch>,
    skip_ir: bool,
) -> anyhow::Result<(ReplyHead, Vec<u8>)> {
    let mut unit = Cow::Borrowed(base_unit);
    if let Some(pch) = pch {
        pch::use_pch(&mut unit.to_mut().args, pch);
    }
    let opts = pch::parse_opts(pch, skip_ir);
    let job = WorkerJob {
        unit: unit.as_ref(),
        exclude_pch: opts.exclude_pch,
        loaded_pp: opts.loaded_pp,
        speculative: opts.speculative,
        skip_ir,
        pch_has_excluded: opts.pch_has_excluded,
    };
    write_frame(stdin, &postcard::to_stdvec(&job)?).context("작업 쓰기")?;
    stdin.flush().context("작업 쓰기")?;
    read_reply(stdout, base_unit)
}

/// A worker process's reply for `unit`: with its PCH, speculatively where the PCH asks, a
/// result [`pch::retry`] drops replaced by the unit parsed again without the PCH.
fn reply(
    stdin: &mut impl Write,
    stdout: &mut impl Read,
    unit: &Unit,
    pch: Option<&pch::Pch>,
    skip_ir: bool,
) -> anyhow::Result<(ReplyHead, Vec<u8>)> {
    let (mut head, raw) = send_job(stdin, stdout, unit, pch, skip_ir)?;
    let failed = head.failed.is_some();
    if pch::retry(pch, failed, head.error_count) {
        let mut without = send_job(stdin, stdout, unit, None, skip_ir)?;
        without.0.parse_ms += head.parse_ms;
        pch::retried(pch, failed, without.0.failed.is_some());
        return Ok(without);
    }
    pch::consumed(pch);
    if let Some(pch) = pch {
        pch::apply_includes(&pch.dir, &pch.deps, &mut head.includes);
    }
    Ok((head, raw))
}

#[test]
fn queue_pop_keeps_draining_inside_window_when_full() {
    let mut q = Queue {
        heap: BinaryHeap::new(),
        ready: (0..6).map(|i| (i, None)).collect(),
        pending_producers: 0,
        stop: false,
        next_needed: vec![0],
        run_size: usize::MAX,
        early: 4,
        in_flight: 0,
        active_loaders: 0,
        window: 4,
    };
    let batch: Vec<usize> = std::iter::from_fn(|| q.pop(false).map(|(i, _)| i)).collect();
    assert_eq!(batch, [0, 1, 2, 3]);
    assert_eq!(q.in_flight, 4);
    q.next_needed[0] = 4;
    let next: Vec<usize> = std::iter::from_fn(|| q.pop(false).map(|(i, _)| i)).collect();
    assert_eq!(next, [4, 5]);
    // with room, the one nearest a run's front instead of the largest
    q.heap = (0..3).map(|i| (true, i as u64, Reverse(i))).collect();
    q.ready = (0..3).map(|i| (i, None)).collect();
    (q.next_needed[0], q.early, q.window) = (0, 0, 16);
    assert_eq!(q.pop(true).map(|(i, _)| i), Some(0));
    assert_eq!(q.pop(false).map(|(i, _)| i), Some(2));
}

#[test]
fn interleave_by_run_spreads_hits_across_runs() {
    assert_eq!(
        interleave_by_run((0..10).collect(), 3, 4),
        [0, 4, 8, 1, 5, 9, 2, 6, 3, 7]
    );
    assert_eq!(interleave_by_run(vec![0, 1, 2], 1, usize::MAX), [0, 1, 2]);
}

/// A worker process's input: each frame `[u32 len][bytes]`, then the end.
#[cfg(test)]
fn frames<'a>(frames: impl IntoIterator<Item = &'a [u8]>) -> Vec<u8> {
    let mut input = Vec::new();
    for f in frames {
        write_frame(&mut input, f).unwrap();
    }
    write_frame(&mut input, &[]).unwrap();
    input
}

#[test]
fn worker_lines_accepts_plain_units_and_pch_jobs() {
    let scope = Scope {
        root: crate::paths::canonical(&std::env::temp_dir()),
        ..Scope::default()
    };
    let name = format!("atlas-worker-{}.c", std::process::id());
    let unit = Unit {
        file: scope.root.join(name),
        dir: scope.root.clone(),
        args: vec!["clang".into()],
        outputs: Vec::new(),
    };
    std::fs::write(&unit.file, "int run(void) { return 1; }").unwrap();
    let mut input = vec![postcard::to_stdvec(&(&scope, None::<PathBuf>)).unwrap()];
    for pch_job in [false, true] {
        let mut wire = serde_json::json!({ "unit": &unit });
        if pch_job {
            wire["exclude_pch"] = true.into();
            wire["speculative"] = true.into();
        }
        let job: WorkerJob = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!((job.exclude_pch, job.speculative), (pch_job, pch_job));
        assert!(job.loaded_pp.is_full());
        let expected = serde_json::json!({
            "unit": &unit,
            "exclude_pch": pch_job,
            "loaded_pp": "full",
            "speculative": pch_job,
            "skip_ir": false,
            "pch_has_excluded": false,
        });
        assert_eq!(serde_json::to_value(&job).unwrap(), expected);
        input.push(postcard::to_stdvec(&job).unwrap());
    }
    let mut out = Vec::new();
    worker_lines(frames(input.iter().map(Vec::as_slice)).as_slice(), &mut out).unwrap();
    std::fs::remove_file(&unit.file).unwrap();
    let mut out = out.strip_prefix(READY_MAGIC).expect("ready first");
    let places = Placeholders::new(&scope.root, None);
    for _ in 0..2 {
        let (head, raw) = read_reply(&mut out, &unit).unwrap();
        let tu: Tu = decode(&raw, &places).unwrap();
        assert_eq!(tu.defs[0].name, "run");
        assert_eq!(
            (head.file, head.error_count, head.failed),
            (tu.file.clone(), 0, None)
        );
        assert!(tu.includes.is_empty(), "the head has them");
    }
    assert!(out.is_empty() || worker_meta(out).is_some());
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::process::Command;

    const WORKER: &str = "ATLAS_CPP_TEST_WORKER";

    /// A worker process: this test binary running `worker_process` alone. The test harness
    /// writes to stdout before a test starts, so the process answers on stderr and the shell
    /// makes that its stdout (as in tests/pch.rs).
    pub(crate) fn worker() -> Command {
        let exe = std::env::current_exe().unwrap();
        let run = "worker::tests::worker_process --exact --ignored -q 2>&1";
        #[cfg(windows)]
        let mut c = {
            use std::os::windows::process::CommandExt;
            let mut c = Command::new("cmd");
            c.raw_arg(format!("/d /s /c \"\"{}\" {run} 1>nul\"", exe.display()));
            c
        };
        #[cfg(not(windows))]
        let mut c = {
            let mut c = Command::new("sh");
            c.args(["-c", &format!("exec \"$0\" {run} >/dev/null")])
                .arg(exe);
            c
        };
        c.env(WORKER, "1").env_remove("ATLAS_CPP_PROFILE");
        c
    }

    #[test]
    #[ignore = "the worker process of the tests with jobs > 1"]
    fn worker_process() {
        if std::env::var_os(WORKER).is_some() {
            worker_lines(std::io::stdin().lock(), std::io::stderr()).unwrap();
        }
    }

    /// A unit of real C in `dir` that defines `f<i>`, with a command of its own (no PCH group).
    pub(crate) fn source(dir: &std::path::Path, i: usize, text: &str) -> Unit {
        let file = dir.join(format!("u{i}.c"));
        std::fs::write(&file, text).unwrap();
        Unit {
            file,
            dir: dir.to_path_buf(),
            args: vec!["clang".into(), format!("-DUNIT_{i}")],
            outputs: Vec::new(),
        }
    }

    fn unit(file: &str) -> Unit {
        Unit {
            file: file.into(),
            dir: "/src".into(),
            args: vec!["clang".into()],
            outputs: Vec::new(),
        }
    }

    fn head(error_count: usize) -> ReplyHead {
        ReplyHead {
            file: "a.c".into(),
            includes: vec!["/pch/a.h".into(), "/src/b.h".into()],
            failed: None,
            error_count,
            missing_include: false,
            errors: Vec::new(),
            diagnostics: Vec::new(),
            error_categories: Default::default(),
            parse_ms: 5,
            def_count: 2,
        }
    }

    /// Replies as a worker process writes them: each head, then its result.
    fn replies(replies: &[(ReplyHead, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        for (head, tu) in replies {
            out.push(REPLY);
            put_block(&mut out, |b| postcard::to_extend(head, b)).unwrap();
            put_block(&mut out, |mut b| {
                b.extend_from_slice(tu);
                Ok(b)
            })
            .unwrap();
        }
        out
    }

    /// The jobs a worker process was sent.
    fn jobs(mut stdin: &[u8]) -> Vec<WorkerJob> {
        let mut frame = Vec::new();
        let mut jobs = Vec::new();
        while !stdin.is_empty() && read_frame(&mut stdin, &mut frame).unwrap() {
            jobs.push(postcard::from_bytes(&frame).unwrap());
        }
        jobs
    }

    #[test]
    fn a_speculative_parse_with_an_error_is_dropped_for_a_plain_one() {
        let (with_pch, original) = (unit("/src/p.c"), unit("/src/a.c"));
        let calls = std::cell::RefCell::new(Vec::new());
        let parse = |u: &Unit, o: ParseOpts| {
            calls
                .borrow_mut()
                .push((u.file.clone(), o.exclude_pch, o.speculative));
            Tu {
                error_count: usize::from(u.file == with_pch.file),
                ..Tu::default()
            }
        };
        let mut pch = test_pch();
        pch.retry_on_error = false;
        let (tu, retried) = parse_or_retry(&parse, &with_pch, &original, Some(&pch), false);
        assert_eq!(
            (tu.error_count, retried),
            (1, false),
            "not speculative: kept"
        );
        pch.retry_on_error = true;
        let (tu, retried) = parse_or_retry(&parse, &with_pch, &original, Some(&pch), false);
        assert_eq!((tu.error_count, retried), (0, true));
        let (p, a) = (with_pch.file, original.file);
        let expected = [(p.clone(), true, false), (p, true, true), (a, false, false)];
        assert_eq!(calls.take(), expected);
    }

    fn test_pch() -> pch::Pch {
        pch::Pch {
            resource: None,
            path: "/pch/g.pch".into(),
            dir: "/pch".into(),
            deps: vec![PathBuf::from("/inc/a.h")].into(),
            external_only: true,
            loaded_pp_mode: LoadedPpMode::default(),
            retry_on_error: true,
            has_excluded: false,
            generation_id: None,
            parent_generation_id: None,
            manifest: None,
            uses: Default::default(),
        }
    }

    #[test]
    fn a_parse_that_fails_with_a_stored_pch_is_retried_and_the_store_forgets_it() {
        let dir = std::env::temp_dir().join(format!("atlas-forget-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = dir.join("g.json");
        std::fs::write(&manifest, "{}").unwrap();
        let pch = pch::Pch {
            retry_on_error: false,
            manifest: Some(manifest.clone()),
            ..test_pch()
        };
        let (with_pch, original) = (unit("/src/p.c"), unit("/src/a.c"));
        let parse = |u: &Unit, _: ParseOpts| Tu {
            failed: (u.file == with_pch.file).then(|| "ASTReadError".into()),
            ..Tu::default()
        };
        let (tu, retried) = parse_or_retry(&parse, &with_pch, &original, Some(&pch), true);
        assert_eq!((tu.failed, retried), (None, true));
        assert!(!manifest.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_worker_reply_with_an_error_is_dropped_for_one_without_the_pch() {
        let pch = test_pch();
        let a = unit("/src/a.c");
        let (mut stdin, plain) = (Vec::new(), &b"plain"[..]);
        let out = replies(&[(head(1), b"pch"), (head(0), plain)]);
        let (got, raw) = reply(&mut stdin, &mut out.as_slice(), &a, Some(&pch), false).unwrap();
        assert_eq!((got.error_count, raw.as_slice()), (0, plain));
        assert_eq!(got.includes, head(0).includes, "no PCH's inputs");
        assert_eq!((got.parse_ms, got.def_count), (10, 2), "both parses' time");
        let jobs = jobs(&stdin);
        assert_eq!(jobs.len(), 2);
        assert_eq!((jobs[0].speculative, jobs[0].exclude_pch), (true, true));
        assert!(jobs[0].unit.args.iter().any(|a| a.contains("-include-pch")));
        let expected = WorkerJob {
            unit: a.clone(),
            exclude_pch: false,
            loaded_pp: LoadedPpMode::Full,
            speculative: false,
            skip_ir: false,
            pch_has_excluded: false,
        };
        assert_eq!(jobs[1], expected, "plain");
        // without an error, the PCH's inputs stand for its folder
        let mut stdin = Vec::new();
        let out = replies(&[(head(0), plain)]);
        let (got, _) = reply(&mut stdin, &mut out.as_slice(), &a, Some(&pch), false).unwrap();
        let expected: Vec<PathBuf> = vec!["/inc/a.h".into(), "/src/b.h".into()];
        assert_eq!(got.includes, expected);
        assert_eq!(self::tests::jobs(&stdin).len(), 1);
    }

    #[test]
    fn a_worker_reply_cut_short_or_not_json_is_an_error() {
        let a = unit("/src/a.c");
        let whole = replies(&[(head(0), b"{}")]);
        let head_end = 5 + u32::from_le_bytes(whole[1..5].try_into().unwrap()) as usize;
        // nothing, the tag, a length, the head, the result's length, all but a byte; a length
        // past what comes
        let mut too_long = whole[..head_end].to_vec();
        too_long.extend_from_slice(&u32::MAX.to_le_bytes());
        let short = [0, 1, 3, head_end, head_end + 2, whole.len() - 1].map(|n| whole[..n].to_vec());
        for out in short.into_iter().chain([too_long]) {
            let err = reply(&mut Vec::new(), &mut out.as_slice(), &a, None, false).unwrap_err();
            assert!(err.to_string().contains("a.c"), "{out:?}: {err:#}");
        }
        let err = reply(
            &mut Vec::new(),
            &mut &b"not json\n{}\n"[..],
            &a,
            None,
            false,
        )
        .unwrap_err();
        let err = format!("{err:#}");
        assert!(err.contains("형식") && err.contains("a.c"), "{err}");
        // a head that does not decode
        let mut bad = vec![REPLY];
        put_block(&mut bad, |mut b| {
            b.push(0xFF);
            Ok(b)
        })
        .unwrap();
        let err = reply(&mut Vec::new(), &mut bad.as_slice(), &a, None, false).unwrap_err();
        assert!(format!("{err:#}").contains("형식"), "{err:#}");
        let got = reply(&mut Vec::new(), &mut whole.as_slice(), &a, None, false).unwrap();
        assert_eq!(got.1, b"{}");
    }

    /// A process that writes a line, then hangs.
    fn hanging(line: &str) -> Command {
        #[cfg(windows)]
        let mut c = {
            let mut c = Command::new("powershell");
            let script =
                format!("[Console]::Out.WriteLine('{line}');[Console]::Out.Flush();Start-Sleep 60");
            c.args(["-NoProfile", "-Command", &script]);
            c
        };
        #[cfg(not(windows))]
        let mut c = {
            let mut c = Command::new("sh");
            c.args(["-c", &format!("echo '{line}'; exec sleep 60")]);
            c
        };
        c.env_remove("ATLAS_CPP_PROFILE");
        c
    }

    /// A process that does not say it is ready fails the parse at once, also one that hangs.
    #[test]
    fn a_worker_that_is_never_ready_ends_the_parse_with_an_error() {
        let hang = || hanging("not json");
        let dir = std::env::temp_dir().join(format!("atlas-worker-hang-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let units: Vec<Unit> = (0..2).map(|i| source(&dir, i, "int f(void);\n")).collect();
        let scope = Scope {
            root: dir.clone(),
            ..Scope::default()
        };
        let start = std::time::Instant::now();
        let mut done = |_: usize, _: GatheredTu| panic!("no result");
        let mut order = cache::InOrder::new(&mut done);
        let err = cache::parse_cached(
            None,
            &scope,
            &units,
            &[],
            2,
            Some(&hang),
            Out::InOrder(&mut order),
        )
        .unwrap_err();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            start.elapsed().as_secs() < 30,
            "waited {:?}",
            start.elapsed()
        );
        assert!(format!("{err:#}").contains("형식"), "{err:#}");
    }

    /// A process that answers a unit with garbage and hangs fails that unit alone, once: another
    /// process parses the others, also with one job, and the failure is not stored.
    #[test]
    fn a_worker_failing_on_a_unit_fails_that_unit_alone() {
        let dir = std::env::temp_dir().join(format!("atlas-worker-crash-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dir = crate::paths::canonical(&dir);
        let units: Vec<Unit> = (0..4)
            .map(|i| source(&dir, i, &format!("int f{i}(void) {{ return 0; }}\n")))
            .collect();
        let scope = Scope {
            root: dir.clone(),
            ..Scope::default()
        };
        for (jobs, heads) in [(1, false), (2, false), (2, true)] {
            let started = std::sync::Arc::new(AtomicUsize::new(0));
            let count = started.clone();
            let start = move || match count.fetch_add(1, Ordering::Relaxed) {
                n if n < jobs => hanging("RDY1 not a reply"),
                _ => worker(),
            };
            let cache = cache::Cache::open(&dir.join(format!("cache-{jobs}-{heads}"))).unwrap();
            let mut session = cache.session(&scope, None);
            session.cache_errors = true;
            let mut got = Vec::new();
            let mut take = |i: usize, tu: GatheredTu| {
                let tu = tu.into_tu();
                got.push((i, tu.file, tu.failed));
            };
            let mut order = cache::InOrder::new(&mut take);
            let mut shard = Vec::new();
            let mut head = |i: usize, h: ReplyHead| shard.push((i, h.file, h.failed));
            let out = match heads {
                true => Out::Heads(&mut head),
                false => Out::InOrder(&mut order),
            };
            cache::parse_cached(
                Some(&mut session),
                &scope,
                &units,
                &[],
                jobs,
                Some(&start),
                out,
            )
            .unwrap();
            got.append(&mut shard);
            got.sort();
            let files: Vec<_> = got.iter().map(|(i, file, _)| (*i, file.as_str())).collect();
            assert_eq!(files, [(0, "u0.c"), (1, "u1.c"), (2, "u2.c"), (3, "u3.c")]);
            let failed: Vec<&String> = got.iter().filter_map(|g| g.2.as_ref()).collect();
            // one for each such process that was ready before the units were all given out
            assert!(
                (1..=jobs).contains(&failed.len()),
                "jobs {jobs}: {failed:?}"
            );
            assert!(
                failed.iter().all(|f| f.starts_with("worker failed (")),
                "{failed:?}"
            );
            let stats = &session.stats;
            let counts = (stats.parsed, stats.stored, stats.not_stored);
            assert_eq!(counts, (4, 4 - failed.len(), failed.len()));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A PCH asked for in the first frame ([`PCH_BUILD_MAGIC`]) gets one frame back, the
    /// compile's result, with nothing after it (no [`WorkerMeta`]); no parse reads that frame as
    /// its own.
    #[test]
    fn a_worker_answers_a_pch_build_with_one_frame() {
        let dir = std::env::temp_dir().join(format!("atlas-worker-pch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("h.hpp"), "struct S { int x; };\n").unwrap();
        let ask = |header: &str| {
            let path = |name: &str| dir.join(name).to_string_lossy().into_owned();
            let req = PchBuildReq {
                args: vec![
                    "clang++".into(),
                    "-x".into(),
                    "c++-header".into(),
                    path(header),
                    "-o".into(),
                    path("h.pch"),
                ],
                cwd: dir.clone(),
                allow_project: true,
                dir: dir.clone(),
            };
            let frame = postcard::to_extend(&req, PCH_BUILD_MAGIC.to_vec()).unwrap();
            assert!(postcard::from_bytes::<(Scope, Option<PathBuf>)>(&frame).is_err());
            let mut out = Vec::new();
            worker_lines(frames([frame.as_slice()]).as_slice(), &mut out).unwrap();
            let (mut out, mut answer) = (out.as_slice(), Vec::new());
            assert!(read_frame(&mut out, &mut answer).unwrap());
            assert!(out.is_empty(), "after the answer: {out:?}");
            postcard::from_bytes::<Result<PchBuildResp, String>>(&answer).unwrap()
        };
        assert!(ask("missing.hpp").is_err());
        let built = ask("h.hpp");
        let ext = crate::libclang::resolved_library_path()
            .and_then(|p| atlas_clang_ext::AtlasClangExt::open(&p));
        assert_eq!(built.is_ok(), ext.is_some(), "{:?}", built.err());
        assert_eq!(dir.join("h.pch").is_file(), ext.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A process that reads its input to the end, then writes `bytes` and ends with `code`.
    fn answering(bytes: &[u8], code: i32) -> impl Fn() -> Command + Sync + 'static {
        #[cfg(windows)]
        let (shell, args) = {
            let list: Vec<String> = bytes.iter().map(u8::to_string).collect();
            let script = format!(
                "$null=[Console]::In.ReadToEnd();$o=[Console]::OpenStandardOutput();\
                 $o.Write([byte[]]@({}),0,{});$o.Flush();exit {code}",
                list.join(","),
                bytes.len()
            );
            (
                "powershell",
                ["-NoProfile".to_owned(), "-Command".to_owned(), script],
            )
        };
        #[cfg(not(windows))]
        let (shell, args) = {
            let octal: String = bytes.iter().map(|b| format!("\\{b:03o}")).collect();
            let script = format!("cat >/dev/null; printf '{octal}'; exit {code}");
            ("sh", ["-c".to_owned(), script])
        };
        move || {
            let mut c = Command::new(shell);
            c.args(&args).env_remove("ATLAS_CPP_PROFILE");
            c
        }
    }

    /// A process that ends early costs the answer of the unit it was at, not of those after it.
    #[test]
    fn a_unit_libclang_crashes_on_leaves_the_probes_of_the_others() {
        let dir = std::env::temp_dir();
        let unit = |arg: &str| Unit {
            file: dir.join("a.c"),
            dir: dir.clone(),
            args: vec!["cc".into(), arg.into()],
            outputs: Vec::new(),
        };
        // the builtin headers are not found, whether this libclang has its own or not
        let units = ["-nostdinc", "-nostdinc", "-nostdinc"].map(unit);
        for jobs in [1, 2, 8] {
            let needs = resource_needs(Some(&worker), jobs, &units, false).unwrap();
            assert_eq!(needs, [Some(true); 3], "{jobs}");
        }
        let here = resource_needs(None, 1, &units, false).unwrap();
        assert_eq!(here, [Some(true); 3]);
        assert_eq!(resource_needs(Some(&worker), 1, &[], false).unwrap(), []);
        let one = |answer: &[u8]| {
            let answer = [READY_MAGIC, answer].concat();
            resource_needs(Some(&answering(&answer, 9)), 1, &units, false).unwrap()
        };
        assert_eq!(one(&[]), [None; 3]);
        assert_eq!(one(&[1]), [Some(true), None, Some(true)]);
    }

    /// One that does not start, or ends or hangs before it is ready, is not started again for each
    /// unit that is left.
    #[test]
    fn a_worker_that_never_gets_ready_ends_the_probes_at_once() {
        let dir = std::env::temp_dir();
        let units = [(); 5].map(|()| Unit {
            file: dir.join("a.c"),
            dir: dir.clone(),
            args: vec!["cc".into()],
            outputs: Vec::new(),
        });
        let (ends, writes) = (answering(&[], 3), answering(&[1, 1, 1, 1, 1], 0));
        let hangs = || hanging("not ready");
        let absent = || Command::new("atlas-no-such-worker");
        let broken: [(Box<WorkerCommand>, &str); 4] = [
            (Box::new(ends), "준비되기 전에"),
            (Box::new(writes), "형식"),
            (Box::new(hangs), "형식"),
            (Box::new(absent), "실행 실패"),
        ];
        let begun = Instant::now();
        for (start, why) in broken {
            let started = std::sync::Arc::new(AtomicUsize::new(0));
            let count = started.clone();
            let counted = move || {
                count.fetch_add(1, Ordering::Relaxed);
                start()
            };
            let err = resource_needs(Some(&counted), 1, &units, false).unwrap_err();
            assert!(format!("{err:#}").contains(why), "{err:#}");
            assert_eq!(started.load(Ordering::Relaxed), 1, "{why}");
        }
        assert!(begun.elapsed().as_secs() < 30, "{:?}", begun.elapsed());
    }

    /// A PCH compiled in a process: its answer when the process ends well, else why not, and the
    /// process ended either way, also after an answer cut short or not an answer.
    #[test]
    fn a_pch_build_process_gives_its_answer_or_why_not() {
        let frame = |a: Result<PchBuildResp, String>| {
            let mut f = Vec::new();
            write_frame(&mut f, &postcard::to_stdvec(&a).unwrap()).unwrap();
            f
        };
        let ok = frame(Ok(PchBuildResp {
            resource: Some("r".into()),
            deps: vec!["d".into()],
        }));
        let failed = frame(Err("no".into()));
        let tmp = std::env::temp_dir();
        let build =
            |start: &WorkerCommand, args: &[String]| run_pch_build(start, args, &tmp, true, &tmp);
        let t = std::time::Instant::now();
        let got = build(&answering(&ok, 0), &[]);
        assert_eq!(got, Ok((Some("r".into()), vec![PathBuf::from("d")])));
        let why = build(&answering(&ok, 3), &[]).expect_err("the process failed");
        assert!(why.contains('3'), "{why}");
        let why = build(&answering(&failed, 0), &[]);
        assert_eq!(why, Err("no".into()), "the compiler's own words");
        assert!(build(&answering(b"not a frame\n", 0), &[]).is_err());
        assert!(build(&answering(&[3, 0, 0, 0, 9, 9, 9], 0), &[]).is_err());
        assert!(t.elapsed().as_secs() < 30, "waited {:?}", t.elapsed());
        // this test binary's worker process compiles where `libatlas_clang` does
        let hpp = tmp.join(format!("atlas-pch-worker-{}.hpp", std::process::id()));
        std::fs::write(&hpp, "struct S { int x; };\n").unwrap();
        let pch = hpp.with_extension("pch");
        let args = vec![
            "clang++".into(),
            "-x".into(),
            "c++-header".into(),
            hpp.to_string_lossy().into_owned(),
            "-o".into(),
            pch.to_string_lossy().into_owned(),
        ];
        let got = build(&worker, &args);
        let ext = crate::libclang::resolved_library_path()
            .and_then(|p| atlas_clang_ext::AtlasClangExt::open(&p));
        assert_eq!(got.is_ok(), ext.is_some(), "{got:?}");
        let _ = std::fs::remove_file(&hpp);
        let _ = std::fs::remove_file(&pch);
    }

    /// Strings at every depth are written with placeholders and read back in another checkout;
    /// the serde wrappers are as little human-readable as postcard, so `tcl_bridge::Facts`
    /// writes its empty fields and reads back.
    #[test]
    fn paths_are_rewritten_at_any_depth_and_restored() {
        use std::collections::BTreeMap;
        #[derive(Serialize, Deserialize, Debug, PartialEq)]
        struct Newtype(PathBuf);
        #[derive(Serialize, Deserialize, Debug, PartialEq)]
        enum Shape {
            Unit,
            New(String),
            Tuple(String, u8),
            Struct { at: PathBuf },
        }
        #[derive(Serialize, Deserialize, Debug, PartialEq)]
        struct Deep {
            map: BTreeMap<String, Vec<Option<String>>>,
            shapes: Vec<Shape>,
            newtype: Newtype,
            tuple: (String, Option<PathBuf>),
        }
        let deep = |root: &str| {
            let (src, out) = (format!("{root}/src/a.h"), format!("{root}/out/gen.h"));
            Deep {
                map: BTreeMap::from([(src.clone(), vec![Some(out.clone()), None])]),
                shapes: vec![
                    Shape::Unit,
                    Shape::New(src.clone()),
                    Shape::Tuple(out.clone(), 7),
                    Shape::Struct {
                        at: src.clone().into(),
                    },
                ],
                newtype: Newtype(out.clone().into()),
                tuple: (src, Some(out.into())),
            }
        };
        let a = Placeholders::new(Path::new("/wt-a"), Some(Path::new("/wt-a/out")));
        let b = Placeholders::new(Path::new("/wt-b"), Some(Path::new("/wt-b/out")));
        let bytes = encode(&deep("/wt-a"), &a, Vec::new()).unwrap();
        assert!(!bytes.windows(5).any(|w| w == b"/wt-a"), "{bytes:?}");
        assert_eq!(encode(&deep("/wt-b"), &b, Vec::new()).unwrap(), bytes);
        assert_eq!(decode::<Deep>(&bytes, &b).unwrap(), deep("/wt-b"));

        let mut ser = postcard::Serializer {
            output: postcard::ser_flavors::AllocVec::new(),
        };
        let table = &Strings::default();
        let inner = &mut ser;
        assert!(!StringTableSerializer { inner, table }.is_human_readable());
        let inner = &mut postcard::Deserializer::from_bytes(&[]);
        assert!(!StringTableDeserializer { inner, table: &[] }.is_human_readable());
        let facts = crate::tcl_bridge::Facts::default();
        let plain = postcard::to_stdvec(&facts).unwrap();
        // no placeholder, no string, then the value
        let bytes = encode(&facts, &a, Vec::new()).unwrap();
        assert_eq!((&bytes[..2], &bytes[2..]), (&[0, 0][..], &plain[..]));
        let back: crate::tcl_bridge::Facts = decode(&bytes, &b).unwrap();
        assert_eq!(back, facts);
        let tu = |root: &str| Tu {
            file: format!("{root}/src/a.c"),
            errors: vec![format!("{root}/out/gen.h:1:1: error")],
            tcl: crate::tcl_bridge::Facts::default(),
            ..Tu::default()
        };
        let bytes = encode(&tu("/wt-a"), &a, Vec::new()).unwrap();
        assert_eq!(decode::<Tu>(&bytes, &b).unwrap(), tu("/wt-b"));
        // a string is written once, after what the buffer has, and read as it is where no path was
        // rewritten; one past the table is an error
        let twice = ["", "name", "\u{1}R", "name"].map(String::from);
        let bytes = encode(&twice, &a, vec![9]).unwrap();
        assert_eq!(bytes, b"\x09\x00\x02\x04name\x02\x01R\x00\x01\x02\x01");
        assert_eq!(decode::<[String; 4]>(&bytes[1..], &b).unwrap(), twice);
        assert!(decode::<String>(&[0, 0, 1], &b).is_err());
        assert!(decode::<String>(&[], &b).is_err());
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let odd = PathBuf::from(std::ffi::OsStr::from_bytes(b"/wt-a/\xff"));
            assert!(encode(&odd, &a, Vec::new()).is_err(), "not UTF-8");
        }
    }

    #[test]
    fn postcard_roundtrip_wire_types() {
        let rt = |label: &str, bytes: Vec<u8>| -> Vec<u8> {
            assert!(!bytes.is_empty(), "{label}");
            bytes
        };
        let scope = Scope {
            root: PathBuf::from("/repo"),
            exclude: vec!["third_party/".into()],
            include_roots: vec![(Some("ext".into()), PathBuf::from("/ext"))],
            overlay: Some(PathBuf::from("/ov")),
            command_registrars: vec![atlas_common::config::CommandRegistrar {
                function: "reg_cmd".into(),
                name_arg: 0,
                handler_arg: 1,
            }],
            app_vars: Some(atlas_common::config::AppVarConfig::default()),
            messages: Some(atlas_common::config::MessageConfig::default()),
            ..Scope::default()
        };
        let init = (scope, Some(PathBuf::from("/repo/build")));
        let init_dec: (Scope, Option<PathBuf>) =
            postcard::from_bytes(&rt("init", postcard::to_stdvec(&init).unwrap())).unwrap();
        assert_eq!(
            serde_json::to_value(&init_dec).unwrap(),
            serde_json::to_value(&init).unwrap()
        );
        let init_def: (Scope, Option<PathBuf>) = (Scope::default(), None);
        let init_def_dec: (Scope, Option<PathBuf>) =
            postcard::from_bytes(&postcard::to_stdvec(&init_def).unwrap()).unwrap();
        assert_eq!(
            serde_json::to_value(&init_def_dec).unwrap(),
            serde_json::to_value(&init_def).unwrap()
        );

        let u = unit("/repo/src/a.cc");
        for job in [
            WorkerJob {
                unit: u.clone(),
                exclude_pch: false,
                loaded_pp: LoadedPpMode::Full,
                speculative: false,
                skip_ir: false,
                pch_has_excluded: false,
            },
            WorkerJob {
                unit: Unit {
                    outputs: vec![PathBuf::from("a.o")],
                    ..u
                },
                exclude_pch: true,
                loaded_pp: LoadedPpMode::SkipAll,
                speculative: true,
                skip_ir: true,
                pch_has_excluded: true,
            },
        ] {
            let dec: WorkerJob =
                postcard::from_bytes(&rt("job", postcard::to_stdvec(&job).unwrap())).unwrap();
            assert_eq!(dec, job);
        }

        let rh = head(2);
        let rh_dec: ReplyHead =
            postcard::from_bytes(&rt("head", postcard::to_stdvec(&rh).unwrap())).unwrap();
        assert_eq!(
            (
                rh_dec.file,
                rh_dec.includes,
                rh_dec.error_count,
                rh_dec.errors
            ),
            (rh.file, rh.includes, rh.error_count, rh.errors)
        );

        let meta = WorkerMeta {
            worker_peak_rss_bytes: 123_456_789,
        };
        let meta_dec: WorkerMeta =
            postcard::from_bytes(&rt("meta", postcard::to_stdvec(&meta).unwrap())).unwrap();
        assert_eq!(meta_dec.worker_peak_rss_bytes, meta.worker_peak_rss_bytes);

        let empty_tcl = crate::tcl_bridge::Facts::default();
        let tcl_json = serde_json::to_value(&empty_tcl).unwrap();
        for omitted in [
            "wrappers",
            "wrapper_calls",
            "app_vars",
            "messages",
            "non_literal_registrations",
        ] {
            assert!(tcl_json.get(omitted).is_none(), "omitted {omitted}");
        }
        let tcl_dec: crate::tcl_bridge::Facts =
            postcard::from_bytes(&rt("tcl", postcard::to_stdvec(&empty_tcl).unwrap())).unwrap();
        assert_eq!(tcl_dec, empty_tcl);

        let empty_ir = atlas_common::mono_ir::UnitIr::default();
        let pop_ir: atlas_common::mono_ir::UnitIr = serde_json::from_value(serde_json::json!({
            "file": "src/a.cc",
            "definitions": [{"symbol": "_Z1fv", "local": false, "debug": 1, "calls": [{"symbol": "_Z1gv", "debug": 2, "line": 3}]}],
            "vtable": ["_ZTV1A"],
            "cpp_tables": {"_ZTV1A": ["_ZN1A1fEv"]},
            "dead_cleanups": [0],
            "rust_tables": {},
            "table_args": {"0": ["_ZTV1A"]},
            "generic_subprograms": {"1": 1},
            "metadata": {
                "files": {"1": "src/a.cc"},
                "unit": 1,
                "subprograms": [[1, 1, 2, "f"]],
                "scopes": {"2": 1},
                "scope_files": {"2": 1},
                "locations": {"2": {"scope": 2, "parent": null, "line": 3}}
            },
            "ssa": 7
        }))
        .unwrap();
        let pop_tu = Tu {
            file: "src/a.cc".into(),
            ir: Some(crate::parse::StoredIr::live(pop_ir)),
            tcl: crate::tcl_bridge::Facts {
                non_literal_registrations: 3,
                ..Default::default()
            },
            includes: vec![PathBuf::from("/repo/src/a.cc")],
            vendored: vec!["CLI".into()],
            refs_op_unknown: 1,
            ..Tu::default()
        };
        let empty_ir_tu = Tu {
            ir: Some(crate::parse::StoredIr::live(empty_ir)),
            ..Tu::default()
        };
        for tu in [Tu::default(), empty_ir_tu, pop_tu] {
            let dec: Tu =
                postcard::from_bytes(&rt("tu", postcard::to_stdvec(&tu).unwrap())).unwrap();
            assert_eq!(dec, tu);
        }
    }
}
