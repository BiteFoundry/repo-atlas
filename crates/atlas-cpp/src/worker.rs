use crate::parse::{Scope, Tu, Unit};
use crate::report::current_peak_rss_bytes;
use crate::{WorkerCommand, cache, lock, parse, pch};
use anyhow::{Context, bail};
use atlas_clang_ext::LoadedPpMode;
use serde::Serialize;

#[derive(Serialize, serde::Deserialize)]
struct WorkerJob<U = Unit> {
    #[serde(flatten)]
    unit: U,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    exclude_pch: bool,
    #[serde(default, skip_serializing_if = "LoadedPpMode::is_full")]
    loaded_pp: LoadedPpMode,
}

/// The last line of a worker process that knows its peak memory (Linux), after its results.
#[derive(Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct WorkerMeta {
    pub(super) worker_peak_rss_bytes: u64,
}

pub(super) fn worker_meta_line(line: &str) -> Option<u64> {
    let meta: WorkerMeta = serde_json::from_str(line).ok()?;
    Some(meta.worker_peak_rss_bytes)
}

/// Parses `units` in this process and hands each result to `done` in their order.
fn parse_here(
    scope: &Scope,
    original: &[Unit],
    pch: &pch::GroupPch<'_>,
    done: cache::Done,
) -> anyhow::Result<()> {
    let _guard = lock();
    let parser = parse::Parser::new().map_err(|e| anyhow::anyhow!("libclang: {e}"))?;
    for (i, u) in pch.units.as_ref().iter().enumerate() {
        let mut tu =
            parser.parse_with_pch_mode(u, scope, pch.is_external_only(i), pch.loaded_pp_mode(i));
        if pch.retry_on_error(i) && (tu.failed.is_some() || tu.error_count > 0) {
            tu = parser.parse_with_pch_mode(&original[i], scope, false, LoadedPpMode::Full);
        } else {
            pch.includes(i, &mut tu.includes);
        }
        done(i, tu);
    }
    Ok(())
}

/// The work of one parsing process, a unit at a time (C3-3): the first line of `input` is the
/// [`Scope`] as JSON, every next line a [`Unit`] with optional `exclude_pch` and `loaded_pp`.
/// Writes each [`Tu`] to `output` on its own line as soon as it is parsed. Where peak memory
/// is known (Linux), writes one last line at the end of `input`: `{"workerPeakRssBytes": bytes}` (B4).
pub fn worker_lines(
    input: impl std::io::BufRead,
    mut output: impl std::io::Write,
) -> anyhow::Result<()> {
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
        let tu = parser.parse_with_pch_mode(&job.unit, &scope, job.exclude_pch, job.loaded_pp);
        buf.clear();
        serde_json::to_writer(&mut buf, &tu)?;
        drop(tu);
        buf.push(b'\n');
        output.write_all(&buf)?;
        output.flush().context("결과 쓰기")?;
    }
    write_worker_meta(output)
}

fn write_worker_meta(mut output: impl std::io::Write) -> anyhow::Result<()> {
    if let Some(worker_peak_rss_bytes) = current_peak_rss_bytes() {
        let meta = WorkerMeta {
            worker_peak_rss_bytes,
        };
        writeln!(output, "{}", serde_json::to_string(&meta)?).context("결과 쓰기")?;
        output.flush().context("결과 쓰기")?;
    }
    Ok(())
}

/// Parses `units` in `jobs` worker processes. The processes take the units from one queue: the 64
/// largest source files first, so that one slow process does not hold up the end (C3-3), then the
/// others in their order, so that few results wait for the ones before them (`InOrder`); a result
/// is read as soon as its unit is parsed and handed to `done` (by the unit's index, in the order
/// the results come) on this thread while the processes go on. Which process parses a unit does
/// not change its result. A unit joins the queue when its PCH is built, or at once (pch.rs).
/// Gives the largest peak memory the worker processes told of (Linux), in bytes.
pub(super) fn parse_all(
    scope: &Scope,
    units: &[Unit],
    jobs: usize,
    worker: Option<&WorkerCommand>,
    done: cache::Done,
) -> anyhow::Result<Option<u64>> {
    let jobs = jobs.clamp(1, units.len().max(1));
    let Some(start) = worker.filter(|_| jobs > 1) else {
        let pch = pch::prepare(units, scope);
        parse_here(scope, units, &pch, done)?;
        return Ok(None);
    };
    let size = |u: &Unit| std::fs::metadata(&u.file).map_or(0, |m| m.len());
    let mut order: Vec<usize> = (0..units.len()).collect();
    order.sort_by_key(|&i| (std::cmp::Reverse(size(&units[i])), i));
    let top = order.len().min(64);
    order[top..].sort_unstable();
    let mut rank = vec![0; units.len()];
    for (r, &i) in order.iter().enumerate() {
        rank[i] = r;
    }
    let queue = std::sync::Mutex::new(Queue {
        ready: std::collections::VecDeque::new(),
        pending_producers: 1,
        stop: false,
    });
    let cv = std::sync::Condvar::new();
    let publish = |lot: &[usize], pch: Option<PchPatch>| {
        let mut lot = lot.to_vec();
        lot.sort_unstable_by_key(|&i| rank[i]);
        let mut q = queue.lock().unwrap();
        q.ready.extend(lot.into_iter().map(|i| (i, pch.clone())));
        cv.notify_all();
    };
    let take = || take_ready(&queue, &cv);
    // results handed on: each unit's comes once
    let mut got = 0;
    let scope_line = serde_json::to_string(scope)?;
    let (queue, cv, take, scope_line) = (&queue, &cv, &take, &scope_line);
    // the threads that talk to the processes decode the results and send them here: `done`
    // (the parse cache's store) runs on this thread, one result at a time, as in a build
    // without processes
    let (tx, rx) = std::sync::mpsc::channel::<(usize, Tu)>();
    let (results, built) = std::thread::scope(|s| {
        let producer = s.spawn(|| {
            let _producing = ProducerGuard(queue, cv);
            pch::build(units, scope, &publish)
        });
        let handles: Vec<_> = (0..jobs)
            .map(|_| {
                let tx = tx.clone();
                let put = move |i: usize, tu: Tu| {
                    // the receiver lives until every thread has ended
                    let _ = tx.send((i, tu));
                };
                s.spawn(move || {
                    let r = run_worker(start, scope_line, units, take, &put);
                    if r.is_err() {
                        queue.lock().unwrap().stop = true;
                        cv.notify_all();
                    }
                    r
                })
            })
            .collect();
        drop(tx);
        for (i, tu) in rx {
            done(i, tu);
            got += 1;
        }
        let results: Vec<anyhow::Result<Option<u64>>> = handles
            .into_iter()
            .map(|h| h.join().unwrap_or_else(|_| bail!("파싱 스레드가 멈춤")))
            .collect();
        (results, producer.join())
    });
    let mut peak = None;
    for r in results {
        peak = peak.max(r?);
    }
    // owns the PCHs' folder: every process has ended
    let _pch = built.unwrap_or_else(|e| std::panic::resume_unwind(e));
    if got < units.len() {
        bail!("파싱 프로세스의 결과가 모자람");
    }
    Ok(peak)
}

/// A unit's PCH in a worker process: `pch::Pch`, shared by the units it serves.
type PchPatch = std::sync::Arc<pch::Pch>;

/// The units ready for a worker process, with their PCHs, and whether more may come.
struct Queue {
    ready: std::collections::VecDeque<(usize, Option<PchPatch>)>,
    pending_producers: usize,
    stop: bool,
}

fn take_ready(
    queue: &std::sync::Mutex<Queue>,
    cv: &std::sync::Condvar,
) -> Option<(usize, Option<PchPatch>)> {
    let mut q = queue.lock().unwrap();
    while !q.stop && q.ready.is_empty() && q.pending_producers > 0 {
        q = cv.wait(q).unwrap();
    }
    if q.stop { None } else { q.ready.pop_front() }
}

/// Ends a producer's part in the queue however it ends, so that no process waits for it.
struct ProducerGuard<'a>(&'a std::sync::Mutex<Queue>, &'a std::sync::Condvar);

impl Drop for ProducerGuard<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap().pending_producers -= 1;
        self.1.notify_all();
    }
}

/// One worker process: gives it units from `take` one at a time, each with its PCH if it has one,
/// and hands each result to `put` before it takes the next. Gives the peak memory the process
/// told of when its input ended, if it did.
fn run_worker(
    start: &WorkerCommand,
    scope_line: &str,
    units: &[Unit],
    take: &dyn Fn() -> Option<(usize, Option<PchPatch>)>,
    put: &dyn Fn(usize, Tu),
) -> anyhow::Result<Option<u64>> {
    use std::io::{BufRead, Read};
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
    let mut stdout = std::io::BufReader::new(child.stdout.take().context("stdout")?);
    let worked = exchange(&mut stdin, &mut stdout, scope_line, units, take, put);
    drop(stdin);
    let mut meta = String::new();
    if worked.is_ok() {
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

fn send_job(
    stdin: &mut impl std::io::Write,
    stdout: &mut impl std::io::BufRead,
    base_unit: &Unit,
    pch: Option<&pch::Pch>,
    line: &mut String,
) -> anyhow::Result<Tu> {
    let mut unit = std::borrow::Cow::Borrowed(base_unit);
    if let Some(pch) = pch {
        pch::use_pch(&mut unit.to_mut().args, pch);
    }
    let job = WorkerJob {
        unit: unit.as_ref(),
        exclude_pch: pch.is_some_and(|p| p.external_only),
        loaded_pp: pch.map_or_else(Default::default, |p| p.loaded_pp_mode),
    };
    writeln!(stdin, "{}", serde_json::to_string(&job)?).context("작업 쓰기")?;
    stdin.flush().context("작업 쓰기")?;
    line.clear();
    if stdout.read_line(line).context("파싱 프로세스 출력")? == 0 {
        bail!(
            "파싱 프로세스가 {}의 결과 없이 끝남",
            base_unit.file.display()
        );
    }
    serde_json::from_str(line).context("파싱 프로세스 출력 형식")
}

fn exchange(
    stdin: &mut impl std::io::Write,
    stdout: &mut impl std::io::BufRead,
    scope_line: &str,
    units: &[Unit],
    take: &dyn Fn() -> Option<(usize, Option<PchPatch>)>,
    put: &dyn Fn(usize, Tu),
) -> anyhow::Result<()> {
    writeln!(stdin, "{scope_line}").context("작업 쓰기")?;
    let mut line = String::new();
    while let Some((i, patch)) = take() {
        let mut tu = send_job(stdin, stdout, &units[i], patch.as_deref(), &mut line)?;
        if patch.as_ref().is_some_and(|p| p.retry_on_error)
            && (tu.failed.is_some() || tu.error_count > 0)
        {
            tu = send_job(stdin, stdout, &units[i], None, &mut line)?;
        } else if let Some(pch) = patch.as_deref() {
            pch::apply_includes(&pch.dir, &pch.deps, &mut tu.includes);
        }
        put(i, tu);
    }
    Ok(())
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
    for exclude_pch in [false, true] {
        if exclude_pch {
            wire["exclude_pch"] = true.into();
        }
        let job: WorkerJob = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(job.exclude_pch, exclude_pch);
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
        let tu: Tu = serde_json::from_str(lines.next().unwrap()).unwrap();
        assert_eq!(tu.defs[0].name, "run");
    }
}
