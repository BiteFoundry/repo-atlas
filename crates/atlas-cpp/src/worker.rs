use crate::parse::{ParseOpts, Scope, Tu, Unit};
use crate::report::current_peak_rss_bytes;
use crate::{WorkerCommand, cache, lock, parse, pch};
use anyhow::{Context, bail};
use atlas_clang_ext::LoadedPpMode;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender};
use std::sync::{Condvar, Mutex};

#[derive(Serialize, Deserialize)]
struct WorkerJob<U = Unit> {
    #[serde(flatten)]
    unit: U,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    exclude_pch: bool,
    #[serde(default, skip_serializing_if = "LoadedPpMode::is_full")]
    loaded_pp: LoadedPpMode,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    speculative: bool,
}

/// The first of the two lines a worker process writes for a unit: what a build counts and the
/// cache decides on. The second is the [`Tu`] without `includes`, as the cache stores it, so a
/// shard that only warms the cache hands it on without decoding it.
#[derive(Serialize, Deserialize, Debug)]
pub(crate) struct ReplyHead {
    pub(crate) file: String,
    pub(crate) includes: Vec<PathBuf>,
    pub(crate) failed: Option<String>,
    pub(crate) error_count: usize,
    pub(crate) missing_include: bool,
    pub(crate) errors: Vec<String>,
    pub(crate) error_categories: parse::ErrorCategories,
}

impl ReplyHead {
    /// The head of `tu`, which hands it its `includes`: the result is written without them.
    fn take(tu: &mut Tu) -> Self {
        Self {
            file: tu.file.clone(),
            includes: std::mem::take(&mut tu.includes),
            failed: tu.failed.clone(),
            error_count: tu.error_count,
            missing_include: tu.missing_include,
            errors: tu.errors.clone(),
            error_categories: tu.error_categories.clone(),
        }
    }

    /// Whether the cache keeps the result: a missing `#include` or a failure would change it.
    fn storable(&self) -> bool {
        !self.missing_include && self.failed.is_none()
    }
}

/// The last line of a worker process that knows its peak memory (Linux), after its results.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct WorkerMeta {
    pub(super) worker_peak_rss_bytes: u64,
}

pub(super) fn worker_meta_line(line: &str) -> Option<u64> {
    let meta: WorkerMeta = serde_json::from_str(line).ok()?;
    Some(meta.worker_peak_rss_bytes)
}

/// The work of one parsing process, a unit at a time (C3-3): the first line of `input` is the
/// [`Scope`] as JSON, every next line a [`Unit`] with optional `exclude_pch`, `loaded_pp` and
/// `speculative`. Writes two lines for each unit as soon as it is parsed: its [`ReplyHead`], then
/// the [`Tu`] without `includes`. Where peak memory is known (Linux), writes one last line at
/// the end of `input`: `{"workerPeakRssBytes": bytes}` (B4).
pub fn worker_lines(input: impl BufRead, mut output: impl Write) -> anyhow::Result<()> {
    let _guard = lock();
    let parser = parse::Parser::new().map_err(|e| anyhow::anyhow!("libclang: {e}"))?;
    // a result is written whole with one write, not in the pieces the JSON writer makes
    let mut buf: Vec<u8> = Vec::new();
    let mut lines = input.lines();
    let scope: Scope = match lines.next() {
        Some(l) => serde_json::from_str(&l.context("작업 읽기")?).context("작업 형식")?,
        None => return Ok(()),
    };
    for line in lines {
        let line = line.context("작업 읽기")?;
        if line.is_empty() {
            continue;
        }
        let job: WorkerJob = serde_json::from_str(&line).context("작업 형식")?;
        let opts = ParseOpts {
            exclude_pch: job.exclude_pch,
            loaded_pp: job.loaded_pp,
            speculative: job.speculative,
        };
        let mut tu = parser.parse_with_opts(&job.unit, &scope, opts);
        buf.clear();
        serde_json::to_writer(&mut buf, &ReplyHead::take(&mut tu))?;
        buf.push(b'\n');
        serde_json::to_writer(&mut buf, &tu)?;
        drop(tu);
        buf.push(b'\n');
        output.write_all(&buf)?;
        output.flush().context("결과 쓰기")?;
    }
    write_worker_meta(output)
}

fn write_worker_meta(mut output: impl Write) -> anyhow::Result<()> {
    if let Some(worker_peak_rss_bytes) = current_peak_rss_bytes() {
        let meta = WorkerMeta {
            worker_peak_rss_bytes,
        };
        writeln!(output, "{}", serde_json::to_string(&meta)?).context("결과 쓰기")?;
        output.flush().context("결과 쓰기")?;
    }
    Ok(())
}

/// Where a parse hands its results, on the thread that called it.
pub(crate) enum Out<'o, 'a> {
    /// in the units' order: a result that comes early waits, a window of them at most
    InOrder(&'o mut cache::InOrder<'a>),
    /// each result's head as it comes: a worker process's result is stored, not decoded
    Heads(&'o mut dyn FnMut(usize, ReplyHead)),
}

impl Out<'_, '_> {
    fn put(&mut self, i: usize, reply: Reply) {
        match (self, reply) {
            (Out::InOrder(order), Reply::Tu(tu)) => order.put(i, *tu),
            (Out::Heads(heads), Reply::Tu(mut tu)) => heads(i, ReplyHead::take(&mut tu)),
            (Out::Heads(heads), Reply::Head(head)) => heads(i, head),
            (Out::InOrder(_), Reply::Head(_)) => unreachable!("results in order are decoded"),
        }
    }

    /// The unit the results wait for and how many wait: none without an order.
    fn position(&self) -> (usize, usize) {
        match self {
            Out::InOrder(order) => (order.taken(), order.early_len()),
            Out::Heads(_) => (0, 0),
        }
    }
}

/// A result on its way to [`Out`]: decoded, or a worker process's head alone.
enum Reply {
    Tu(Box<Tu>),
    Head(ReplyHead),
}

/// Where a result comes from: the cache, a worker process, or a parse on a thread here (whether
/// it was stored).
#[derive(PartialEq)]
enum Src {
    Cache,
    Worker,
    Here(bool),
}

/// What a parse did: the largest peak memory its worker processes told of, the results read
/// from the cache, the units parsed and the results stored.
#[derive(Default)]
pub(crate) struct Ran {
    pub(crate) worker_rss: Option<u64>,
    pub(crate) hits: usize,
    pub(crate) parsed: usize,
    pub(crate) stored: usize,
}

/// How many cached hits (and queued cache writes) stay ahead of the front, with `jobs` workers.
fn window(jobs: usize) -> usize {
    (jobs * 2).max(4)
}

/// How many parsed misses may sit ahead of the front before LPT pauses to drain in-window units.
/// Larger than [`window`] so async PCH builds and slow TUs do not starve parallel workers while
/// still bounding `InOrder::early` on multi-thousand-TU repositories.
fn miss_window(jobs: usize) -> usize {
    (jobs * 8).max(4)
}

/// Parses `units` (those `cached` lacks) and reads the others from it, handing each result to
/// `out` and to `progress` whether it was read on this thread. With `worker` and `jobs > 1`,
/// `jobs` worker processes take the units as they become ready (when their PCH is built,
/// pch.rs), those without a PCH and the largest first, so that one slow unit does not hold up the
/// end (C3-3); meanwhile threads read the cache and others store the results. In order, past a
/// window of results that wait or are being parsed, only the unit they wait for is given out and
/// read (17-12); parsed misses allow a wider [`miss_window`] and fall back to draining the
/// earliest ready units inside `[next_needed, next_needed + miss_window)` when full. Without, the
/// units are parsed here in their order.
pub(crate) fn run(
    scope: &Scope,
    units: &[Unit],
    jobs: usize,
    worker: Option<&WorkerCommand>,
    cached: Option<&cache::Cached>,
    out: Out,
    progress: &mut dyn FnMut(bool),
) -> anyhow::Result<Ran> {
    let jobs = jobs.clamp(1, units.len().max(1));
    let need_tu = matches!(out, Out::InOrder(_));
    let c = Ctx {
        scope,
        units,
        cached,
        misses: (0..units.len())
            .filter(|&i| cached.is_none_or(|c| !c.hit(i)))
            .collect(),
        need_tu,
        hit_window: if need_tu { window(jobs) } else { usize::MAX },
        queue: Mutex::new(Queue {
            heap: BinaryHeap::new(),
            ready: BTreeMap::new(),
            pending_producers: 0,
            stop: false,
            next_needed: 0,
            early: 0,
            in_flight: 0,
            window: if need_tu {
                miss_window(jobs)
            } else {
                usize::MAX
            },
        }),
        cv: Condvar::new(),
    };
    match worker.filter(|_| jobs > 1) {
        Some(start) => run_workers(&c, start, jobs, out, progress),
        None => run_here(&c, out, progress),
    }
}

/// What the threads of one parse share.
struct Ctx<'c> {
    scope: &'c Scope,
    units: &'c [Unit],
    cached: Option<&'c cache::Cached<'c>>,
    /// the units the cache lacks, in their order
    misses: Vec<usize>,
    need_tu: bool,
    hit_window: usize,
    queue: Mutex<Queue>,
    cv: Condvar,
}

impl Ctx<'_> {
    fn miss_units(&self) -> Cow<'_, [Unit]> {
        if self.misses.len() == self.units.len() {
            Cow::Borrowed(self.units)
        } else {
            self.misses.iter().map(|&i| self.units[i].clone()).collect()
        }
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

    fn take(&self) -> Option<(usize, Option<PchPatch>)> {
        let mut q = self.queue.lock().unwrap();
        loop {
            if q.stop {
                return None;
            }
            if let Some(job) = q.pop() {
                return Some(job);
            }
            if q.ready.is_empty() && q.pending_producers == 0 {
                return None;
            }
            q = self.cv.wait(q).unwrap();
        }
    }

    /// Waits until unit `i` is within the window past the unit the results wait for; false when
    /// the parse stops.
    fn wait_window(&self, i: usize) -> bool {
        let mut q = self.queue.lock().unwrap();
        while !q.stop && i >= q.next_needed.saturating_add(self.hit_window) {
            q = self.cv.wait(q).unwrap();
        }
        !q.stop
    }

    /// Ends the parse when `r` failed: no unit is given out or read after it.
    fn stopping<T>(&self, r: anyhow::Result<T>) -> anyhow::Result<T> {
        if r.is_err() {
            self.queue.lock().unwrap().stop = true;
            self.cv.notify_all();
        }
        r
    }

    /// Stores a result parsed here when the cache keeps it.
    fn store_here(&self, i: usize, tu: &mut Tu) -> anyhow::Result<bool> {
        let Some(cached) = self
            .cached
            .filter(|_| !tu.missing_include && tu.failed.is_none())
        else {
            return Ok(false);
        };
        let includes = std::mem::take(&mut tu.includes);
        let raw = serde_json::to_string(&*tu);
        tu.includes = includes;
        Ok(cached.store(i, &self.units[i], &tu.includes, &raw?))
    }
}

/// The units in their order on this thread: one the cache has read, the others parsed, with the
/// PCHs built first (pch.rs), and stored.
fn run_here(c: &Ctx, mut out: Out, progress: &mut dyn FnMut(bool)) -> anyhow::Result<Ran> {
    let miss_units = c.miss_units();
    let pch = pch::prepare(&miss_units, c.scope);
    let _guard = lock();
    let parser = parse::Parser::new().map_err(|e| anyhow::anyhow!("libclang: {e}"))?;
    let parse = |u: &Unit, opts: ParseOpts| parser.parse_with_opts(u, c.scope, opts);
    let mut ran = Ran::default();
    for (i, unit) in c.units.iter().enumerate() {
        let mut tu = match c.misses.binary_search(&i) {
            Ok(j) => parse_planned(&parse, &pch, j, unit),
            Err(_) => match c.cached.and_then(|cached| cached.load(i)) {
                Some(tu) => {
                    ran.hits += 1;
                    progress(true);
                    out.put(i, Reply::Tu(Box::new(tu)));
                    continue;
                }
                // gone since it was matched: parsed again, without a PCH
                None => parser.parse(unit, c.scope),
            },
        };
        ran.parsed += 1;
        ran.stored += usize::from(c.store_here(i, &mut tu)?);
        progress(false);
        out.put(i, Reply::Tu(Box::new(tu)));
    }
    Ok(ran)
}

/// Unit `j` of `pch.units` (`original` with its PCH) parsed, speculatively where the PCH asks.
fn parse_planned(
    parse: &dyn Fn(&Unit, ParseOpts) -> Tu,
    pch: &pch::GroupPch,
    j: usize,
    original: &Unit,
) -> Tu {
    let opts = ParseOpts {
        exclude_pch: pch.is_external_only(j),
        loaded_pp: pch.loaded_pp_mode(j),
        speculative: pch.retry_on_error(j),
    };
    let (mut tu, retried) = parse_or_retry(parse, &pch.units[j], original, opts);
    if !retried {
        pch.includes(j, &mut tu.includes);
    }
    tu
}

/// `with_pch` parsed with `opts`; a speculative result with an error is dropped and `original`
/// parsed without the PCH instead. Says whether it was.
fn parse_or_retry(
    parse: &dyn Fn(&Unit, ParseOpts) -> Tu,
    with_pch: &Unit,
    original: &Unit,
    opts: ParseOpts,
) -> (Tu, bool) {
    let tu = parse(with_pch, opts);
    if opts.speculative && (tu.failed.is_some() || tu.error_count > 0) {
        return (parse(original, ParseOpts::default()), true);
    }
    (tu, false)
}

/// Parses unit `i` on this thread, without a PCH, and stores it: a cached result gone since it
/// was matched, with no worker process to give it to.
fn parse_alone(c: &Ctx, i: usize) -> anyhow::Result<(Tu, Src)> {
    let mut tu = {
        let _guard = lock();
        let parser = parse::Parser::new().map_err(|e| anyhow::anyhow!("libclang: {e}"))?;
        parser.parse(&c.units[i], c.scope)
    };
    let stored = c.store_here(i, &mut tu)?;
    Ok((tu, Src::Here(stored)))
}

/// The results to the main thread, and those the cache keeps to its writers.
#[derive(Clone)]
struct Ends<'e> {
    tx: Sender<(usize, Reply, Src)>,
    write: Option<SyncSender<WriteJob>>,
    backlog: &'e Backlog,
}

/// A result for the cache: the files its parse read and its JSON without them.
struct WriteJob {
    i: usize,
    includes: Vec<PathBuf>,
    raw: String,
}

/// The bytes of results waiting for the writers, and the most there were.
#[derive(Default)]
struct Backlog {
    queued: AtomicUsize,
    peak: AtomicUsize,
}

impl Ends<'_> {
    /// Hands on a worker process's reply for unit `i`, decoded when `need_tu`, and its result to
    /// the writers when the cache keeps it.
    fn hand_on(&self, need_tu: bool, i: usize, head: ReplyHead, raw: String) -> anyhow::Result<()> {
        let tu = need_tu
            .then(|| serde_json::from_str::<Tu>(&raw))
            .transpose()
            .context("파싱 프로세스 출력 형식")?;
        if let Some(write) = self.write.as_ref().filter(|_| head.storable()) {
            let queued = self.backlog.queued.fetch_add(raw.len(), Ordering::Relaxed) + raw.len();
            self.backlog.peak.fetch_max(queued, Ordering::Relaxed);
            let includes = head.includes.clone();
            // the writers live until every thread has ended
            let _ = write.send(WriteJob { i, includes, raw });
        }
        let reply = match tu {
            Some(mut tu) => {
                tu.includes = head.includes;
                Reply::Tu(Box::new(tu))
            }
            None => Reply::Head(head),
        };
        // the receiver lives until every thread has ended
        let _ = self.tx.send((i, reply, Src::Worker));
        Ok(())
    }
}

/// A writer of the cache: stores the results it takes, says how many.
fn write_results(c: &Ctx, rx: &Mutex<Receiver<WriteJob>>, backlog: &Backlog) -> usize {
    let mut stored = 0;
    loop {
        let job = rx.lock().unwrap().recv();
        let (Ok(job), Some(cached)) = (job, c.cached) else {
            return stored;
        };
        backlog.queued.fetch_sub(job.raw.len(), Ordering::Relaxed);
        let unit = &c.units[job.i];
        stored += usize::from(cached.store(job.i, unit, &job.includes, &job.raw));
    }
}

/// Reads the cached results of `hits`, as threads take them in order, each within the window.
/// One gone since it was matched is parsed again without a PCH: by the worker processes when
/// there are, else here.
fn load_hits(
    c: &Ctx,
    hits: &[usize],
    next: &AtomicUsize,
    workers: bool,
    tx: &Sender<(usize, Reply, Src)>,
) -> anyhow::Result<Option<u64>> {
    let _loading = ProducerGuard(&c.queue, &c.cv);
    while let Some(&i) = hits.get(next.fetch_add(1, Ordering::Relaxed)) {
        if !c.wait_window(i) {
            break;
        }
        let (tu, src) = match c.cached.and_then(|cached| cached.load(i)) {
            Some(tu) => (tu, Src::Cache),
            None if workers => {
                c.push(std::iter::once(i), None);
                continue;
            }
            None => parse_alone(c, i)?,
        };
        // the receiver lives until every thread has ended
        let _ = tx.send((i, Reply::Tu(Box::new(tu)), src));
    }
    Ok(None)
}

/// The parse with worker processes: the PCHs built, the hits read and the results stored on
/// threads of their own, every result handed on here.
fn run_workers(
    c: &Ctx,
    start: &WorkerCommand,
    jobs: usize,
    mut out: Out,
    progress: &mut dyn FnMut(bool),
) -> anyhow::Result<Ran> {
    let miss_units = c.miss_units();
    let hits: Vec<usize> = (0..c.units.len())
        .filter(|i| c.misses.binary_search(i).is_err())
        .collect();
    // no process for a build the cache has whole
    let workers = jobs.min(c.misses.len());
    let loaders = if hits.is_empty() { 0 } else { jobs.min(8) };
    c.queue.lock().unwrap().pending_producers = usize::from(workers > 0) + loaders;
    let scope_line = serde_json::to_string(c.scope)?;
    let (next_hit, backlog) = (AtomicUsize::new(0), Backlog::default());
    let (tx, rx) = std::sync::mpsc::channel();
    let (write, written) = std::sync::mpsc::sync_channel(window(jobs));
    let written = Mutex::new(written);
    let ends = Ends {
        tx,
        write: c.cached.map(|_| write),
        backlog: &backlog,
    };
    let (hits, next_hit, written, scope_line) = (&hits, &next_hit, &written, &scope_line);
    let (mut ran, results, stored, built) = std::thread::scope(|s| {
        let producer = (workers > 0).then(|| {
            s.spawn(|| {
                let _producing = ProducerGuard(&c.queue, &c.cv);
                let publish = |lot: &[usize], pch: Option<PchPatch>| {
                    c.push(lot.iter().map(|&j| c.misses[j]), pch);
                };
                pch::build_with(&miss_units, c.scope, &pch::BuildOpts { jobs }, &publish)
            })
        });
        // without a cache they find no sender and end
        let writers: Vec<_> = (0..jobs.clamp(1, 4))
            .map(|_| s.spawn(|| write_results(c, written, &backlog)))
            .collect();
        let mut handles = Vec::new();
        for _ in 0..loaders {
            let tx = ends.tx.clone();
            let load = move || c.stopping(load_hits(c, hits, next_hit, workers > 0, &tx));
            handles.push(s.spawn(load));
        }
        for _ in 0..workers {
            let ends = ends.clone();
            handles.push(s.spawn(move || c.stopping(run_worker(start, scope_line, c, ends))));
        }
        drop(ends);
        let ran = receive(c, rx, &mut out, progress);
        let results: Vec<anyhow::Result<Option<u64>>> = handles
            .into_iter()
            .map(|h| h.join().unwrap_or_else(|_| bail!("파싱 스레드가 멈춤")))
            .collect();
        let stored: usize = writers
            .into_iter()
            .map(|h| h.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
            .sum();
        (ran, results, stored, producer.map(|p| p.join()))
    });
    for r in results {
        ran.worker_rss = ran.worker_rss.max(r?);
    }
    // owns the PCHs' folder: every process has ended
    let _pch = built
        .transpose()
        .unwrap_or_else(|e| std::panic::resume_unwind(e));
    ran.stored += stored;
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
    let mut ran = Ran::default();
    for (i, reply, src) in rx {
        match src {
            Src::Cache => ran.hits += 1,
            Src::Worker => ran.parsed += 1,
            Src::Here(stored) => {
                ran.parsed += 1;
                ran.stored += usize::from(stored);
            }
        }
        progress(src == Src::Cache);
        out.put(i, reply);
        let mut q = c.queue.lock().unwrap();
        q.in_flight -= usize::from(src == Src::Worker);
        (q.next_needed, q.early) = out.position();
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
    /// the unit the results wait for, how many wait, and how many worker processes parse
    next_needed: usize,
    early: usize,
    in_flight: usize,
    window: usize,
}

impl Queue {
    /// The next unit for a worker process: the first in `heap` while fewer than `window` results
    /// wait or are parsed, else the earliest ready unit within `[next_needed, next_needed + window)`
    /// so all workers keep draining the front without letting out-of-window results pile up.
    fn pop(&mut self) -> Option<(usize, Option<PchPatch>)> {
        let i = if self.early + self.in_flight < self.window {
            loop {
                let (_, _, Reverse(i)) = self.heap.pop()?;
                if self.ready.contains_key(&i) {
                    break i;
                }
            }
        } else {
            let limit = self.next_needed.saturating_add(self.window);
            *self.ready.keys().next().filter(|&&i| i < limit)?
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

/// One worker process: gives it units from `c` one at a time, each with its PCH if it has one,
/// and hands each reply on before it takes the next. Gives the peak memory the process told of
/// when its input ended, if it did.
fn run_worker(
    start: &WorkerCommand,
    scope_line: &str,
    c: &Ctx,
    ends: Ends,
) -> anyhow::Result<Option<u64>> {
    use std::io::Read;
    let profile = std::env::var_os("ATLAS_CPP_PROFILE").is_some();
    let mut child = start()
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(if profile {
            std::process::Stdio::inherit()
        } else {
            std::process::Stdio::piped()
        })
        .spawn()
        .context("파싱 프로세스 실행 실패")?;
    // the process's messages, kept for when it fails
    let log = child.stderr.take().map(|mut e| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = e.read_to_end(&mut buf);
            buf
        })
    });
    let mut stdin = child.stdin.take().context("stdin")?;
    let stdout = child.stdout.take().context("stdout")?;
    let mut stdout = std::io::BufReader::with_capacity(256 * 1024, stdout);
    let worked = c.stopping(exchange(&mut stdin, &mut stdout, scope_line, c, &ends));
    drop(stdin);
    let mut meta = String::new();
    if worked.is_err() {
        // cut off mid-reply, it may write on or hang: `wait` would wait for it
        let _ = child.kill();
    } else if c.queue.lock().unwrap().stop {
        // a sibling aborted the parse before this worker read a reply: kill without masking its error
        let _ = child.kill();
        let _ = child.wait();
        return Ok(None);
    } else {
        let _ = stdout.read_line(&mut meta);
    }
    let status = child.wait().context("파싱 프로세스")?;
    let log = log
        .and_then(|h| h.join().ok())
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    if !status.success() || worked.is_err() {
        let tail: Vec<&str> = log.lines().rev().take(10).collect();
        let tail: Vec<&str> = tail.into_iter().rev().collect();
        let why = worked.err().map(|e| format!("{e:#}\n")).unwrap_or_default();
        bail!("파싱 프로세스 실패 ({status})\n{why}{}", tail.join("\n"));
    }
    Ok(worker_meta_line(&meta))
}

/// One line of a worker process's reply, without its line break: one cut short is an error.
fn reply_line(stdout: &mut impl BufRead, unit: &Unit) -> anyhow::Result<String> {
    let mut line = String::new();
    stdout.read_line(&mut line).context("파싱 프로세스 출력")?;
    if !line.ends_with('\n') {
        bail!("파싱 프로세스가 {}의 결과 없이 끝남", unit.file.display());
    }
    line.truncate(line.trim_end_matches(['\r', '\n']).len());
    Ok(line)
}

fn send_job(
    stdin: &mut impl Write,
    stdout: &mut impl BufRead,
    base_unit: &Unit,
    pch: Option<&pch::Pch>,
    speculative: bool,
) -> anyhow::Result<(ReplyHead, String)> {
    let mut unit = Cow::Borrowed(base_unit);
    if let Some(pch) = pch {
        pch::use_pch(&mut unit.to_mut().args, pch);
    }
    let job = WorkerJob {
        unit: unit.as_ref(),
        exclude_pch: pch.is_some_and(|p| p.external_only),
        loaded_pp: pch.map_or_else(Default::default, |p| p.loaded_pp_mode),
        speculative,
    };
    writeln!(stdin, "{}", serde_json::to_string(&job)?).context("작업 쓰기")?;
    stdin.flush().context("작업 쓰기")?;
    let head = reply_line(stdout, base_unit)?;
    let head = serde_json::from_str(&head).context("파싱 프로세스 출력 형식")?;
    Ok((head, reply_line(stdout, base_unit)?))
}

/// A worker process's reply for `unit`: with its PCH, speculatively where the PCH asks, a
/// result with an error dropped and the unit parsed again without the PCH.
fn reply(
    stdin: &mut impl Write,
    stdout: &mut impl BufRead,
    unit: &Unit,
    pch: Option<&pch::Pch>,
) -> anyhow::Result<(ReplyHead, String)> {
    let speculative = pch.is_some_and(|p| p.retry_on_error);
    let (mut head, raw) = send_job(stdin, stdout, unit, pch, speculative)?;
    if speculative && (head.failed.is_some() || head.error_count > 0) {
        return send_job(stdin, stdout, unit, None, false);
    }
    if let Some(pch) = pch {
        pch::apply_includes(&pch.dir, &pch.deps, &mut head.includes);
    }
    Ok((head, raw))
}

fn exchange(
    stdin: &mut impl Write,
    stdout: &mut impl BufRead,
    scope_line: &str,
    c: &Ctx,
    ends: &Ends,
) -> anyhow::Result<()> {
    writeln!(stdin, "{scope_line}").context("작업 쓰기")?;
    while let Some((i, pch)) = c.take() {
        let (head, raw) = reply(stdin, stdout, &c.units[i], pch.as_deref())?;
        ends.hand_on(c.need_tu, i, head, raw)?;
    }
    Ok(())
}

#[test]
fn queue_pop_keeps_draining_inside_window_when_full() {
    let mut q = Queue {
        heap: BinaryHeap::new(),
        ready: (0..6).map(|i| (i, None)).collect(),
        pending_producers: 0,
        stop: false,
        next_needed: 0,
        early: 4,
        in_flight: 0,
        window: 4,
    };
    let batch: Vec<usize> = std::iter::from_fn(|| q.pop().map(|(i, _)| i)).collect();
    assert_eq!(batch, [0, 1, 2, 3]);
    assert_eq!(q.in_flight, 4);
    q.next_needed = 4;
    let next: Vec<usize> = std::iter::from_fn(|| q.pop().map(|(i, _)| i)).collect();
    assert_eq!(next, [4, 5]);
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
    let mut input = serde_json::to_string(&scope).unwrap();
    let mut wire = serde_json::to_value(&unit).unwrap();
    for pch_job in [false, true] {
        if pch_job {
            wire["exclude_pch"] = true.into();
            wire["speculative"] = true.into();
        }
        let job: WorkerJob = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!((job.exclude_pch, job.speculative), (pch_job, pch_job));
        assert!(job.loaded_pp.is_full());
        assert_eq!(serde_json::to_value(&job).unwrap(), wire);
        input.push('\n');
        input.push_str(&wire.to_string());
    }
    let mut out = Vec::new();
    worker_lines(input.as_bytes(), &mut out).unwrap();
    std::fs::remove_file(unit.file).unwrap();
    let out = String::from_utf8(out).unwrap();
    let mut lines = out.lines();
    for _ in 0..2 {
        let head: ReplyHead = serde_json::from_str(lines.next().unwrap()).unwrap();
        let tu: Tu = serde_json::from_str(lines.next().unwrap()).unwrap();
        assert_eq!(tu.defs[0].name, "run");
        assert_eq!(
            (head.file, head.error_count, head.failed),
            (tu.file, 0, None)
        );
        assert!(tu.includes.is_empty(), "the head has them");
    }
    assert!(lines.next().is_none_or(|l| worker_meta_line(l).is_some()));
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
            error_categories: Default::default(),
        }
    }

    /// Replies as a worker process writes them: each head, then its result.
    fn replies(replies: &[(ReplyHead, &str)]) -> Vec<u8> {
        let mut out = String::new();
        for (head, tu) in replies {
            out += &format!("{}\n{tu}\n", serde_json::to_string(head).unwrap());
        }
        out.into_bytes()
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
        let opts = ParseOpts {
            exclude_pch: true,
            ..ParseOpts::default()
        };
        let (tu, retried) = parse_or_retry(&parse, &with_pch, &original, opts);
        assert_eq!(
            (tu.error_count, retried),
            (1, false),
            "not speculative: kept"
        );
        let speculative = ParseOpts {
            speculative: true,
            ..opts
        };
        let (tu, retried) = parse_or_retry(&parse, &with_pch, &original, speculative);
        assert_eq!((tu.error_count, retried), (0, true));
        let (p, a) = (with_pch.file, original.file);
        let expected = [(p.clone(), true, false), (p, true, true), (a, false, false)];
        assert_eq!(calls.take(), expected);
    }

    #[test]
    fn a_worker_reply_with_an_error_is_dropped_for_one_without_the_pch() {
        let pch = pch::Pch {
            resource: None,
            path: "/pch/g.pch".into(),
            dir: "/pch".into(),
            deps: vec![PathBuf::from("/inc/a.h")].into(),
            external_only: true,
            loaded_pp_mode: LoadedPpMode::default(),
            retry_on_error: true,
        };
        let a = unit("/src/a.c");
        let (mut stdin, plain) = (Vec::new(), r#"{"file":"plain"}"#);
        let out = replies(&[(head(1), r#"{"file":"pch"}"#), (head(0), plain)]);
        let (got, raw) = reply(&mut stdin, &mut out.as_slice(), &a, Some(&pch)).unwrap();
        assert_eq!((got.error_count, raw.as_str()), (0, plain));
        assert_eq!(got.includes, head(0).includes, "no PCH's inputs");
        let jobs: Vec<serde_json::Value> = String::from_utf8(stdin)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(jobs.len(), 2);
        assert_eq!(
            (&jobs[0]["speculative"], &jobs[0]["exclude_pch"]),
            (&true.into(), &true.into())
        );
        assert!(jobs[0]["args"].to_string().contains("-include-pch"));
        assert_eq!(jobs[1], serde_json::to_value(&a).unwrap(), "plain");
        // without an error, the PCH's inputs stand for its folder
        let mut stdin = Vec::new();
        let out = replies(&[(head(0), plain)]);
        let (got, _) = reply(&mut stdin, &mut out.as_slice(), &a, Some(&pch)).unwrap();
        let expected: Vec<PathBuf> = vec!["/inc/a.h".into(), "/src/b.h".into()];
        assert_eq!(got.includes, expected);
        assert_eq!(String::from_utf8(stdin).unwrap().lines().count(), 1);
    }

    #[test]
    fn a_worker_reply_cut_short_or_not_json_is_an_error() {
        let a = unit("/src/a.c");
        let whole = String::from_utf8(replies(&[(head(0), "{}")])).unwrap();
        let first = whole.lines().next().unwrap();
        let short = [
            String::new(),
            first.to_string(),
            format!("{first}\n"),
            format!("{first}\n{{}}"),
        ];
        for out in short {
            let err = reply(&mut Vec::new(), &mut out.as_bytes(), &a, None).unwrap_err();
            assert!(err.to_string().contains("a.c"), "{out:?}: {err:#}");
        }
        let err = reply(&mut Vec::new(), &mut "not json\n{}\n".as_bytes(), &a, None).unwrap_err();
        assert!(format!("{err:#}").contains("형식"), "{err:#}");
        assert_eq!(
            reply(&mut Vec::new(), &mut whole.as_bytes(), &a, None)
                .unwrap()
                .1,
            "{}"
        );
    }

    /// A process that answers a line that is not a reply, then hangs: the parse fails at once.
    #[test]
    fn a_worker_answering_garbage_then_hanging_ends_the_parse_with_an_error() {
        let hang = || {
            #[cfg(windows)]
            let mut c = {
                let mut c = Command::new("powershell");
                let script =
                    "[Console]::Out.WriteLine('not json');[Console]::Out.Flush();Start-Sleep 60";
                c.args(["-NoProfile", "-Command", script]);
                c
            };
            #[cfg(not(windows))]
            let mut c = {
                let mut c = Command::new("sh");
                c.args(["-c", "echo 'not json'; exec sleep 60"]);
                c
            };
            c.env_remove("ATLAS_CPP_PROFILE");
            c
        };
        let dir = std::env::temp_dir().join(format!("atlas-worker-hang-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let units: Vec<Unit> = (0..2).map(|i| source(&dir, i, "int f(void);\n")).collect();
        let scope = Scope {
            root: dir.clone(),
            ..Scope::default()
        };
        let start = std::time::Instant::now();
        let mut done = |_: usize, _: Tu| panic!("no result");
        let mut order = cache::InOrder::new(&mut done);
        let err = cache::parse_cached(
            None,
            &scope,
            &units,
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
}
