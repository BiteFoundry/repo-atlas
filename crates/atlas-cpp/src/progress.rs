//! Live JSONL progress events of a build (`--progress-jsonl`): one JSON object a line, each written
//! and flushed as it happens, the first a `build_start` that names the [`SCHEMA`].

use crate::PhaseTiming;
use crate::report::{current_peak_rss_bytes, current_rss_bytes, phase};
use anyhow::{Context, bail};
use serde_json::{Value, json};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, Write};
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const SCHEMA: &str = "repo-atlas-progress/1";

/// The longest first line of an existing file that is read to tell whose it is.
const FIRST_LINE: usize = 64 * 1024;

/// The file of `--progress-jsonl`, written by any thread of the build.
#[derive(Debug)]
pub struct ProgressSink {
    out: Mutex<Output>,
    start: Instant,
}

#[derive(Debug)]
struct Output {
    file: File,
    /// the first write that failed: nothing is written after it, which could join half a line
    failed: Option<io::Error>,
}

impl ProgressSink {
    /// Opens `path` and writes `build_start`. An existing file is an error, or with `overwrite`
    /// one that is not a progress file of ours: it may be a source, an empty one too.
    pub fn open(path: &Path, overwrite: bool, lang: &str) -> anyhow::Result<Self> {
        let open = || {
            let sink = Self::new(open_file(path, overwrite)?);
            sink.emit("build_start", json!({"schema": SCHEMA, "lang": lang}));
            sink.finish()?;
            anyhow::Ok(sink)
        };
        open().with_context(|| format!("--progress-jsonl {}", path.display()))
    }

    fn new(file: File) -> Self {
        Self {
            out: Mutex::new(Output { file, failed: None }),
            start: Instant::now(),
        }
    }

    fn out(&self) -> MutexGuard<'_, Output> {
        self.out.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The first write that failed, if any: the build goes on without the events after it, and
    /// tells of it at the end.
    pub fn finish(&self) -> io::Result<()> {
        match &self.out().failed {
            Some(e) => Err(io::Error::new(e.kind(), e.to_string())),
            None => Ok(()),
        }
    }

    fn emit(&self, event: &str, mut fields: Value) {
        let mut out = self.out();
        if out.failed.is_some() {
            return;
        }
        // taken under the lock: the times ascend in the file
        let ts = SystemTime::now().duration_since(UNIX_EPOCH);
        fields["event"] = json!(event);
        fields["ts"] = json!(ts.map_or(0, |d| d.as_secs()));
        fields["elapsedMs"] = json!(millis(self.start.elapsed()));
        let line = format!("{fields}\n");
        let written = out.file.write_all(line.as_bytes());
        out.failed = written.and_then(|()| out.file.flush()).err();
    }

    pub(crate) fn phase_start(&self, phase: &str) {
        self.emit("phase_start", json!({"phase": phase}));
    }

    pub(crate) fn phase_end(&self, timing: &PhaseTiming) {
        self.emit("phase_end", json!(timing));
    }

    fn parse_progress(&self, (done, total, hits): (usize, usize, usize), since: Instant) {
        let mut fields = json!({"done": done, "total": total, "hits": hits, "parsed": done - hits});
        if done > 0 {
            let left = since.elapsed().as_millis() * (total - done.min(total)) as u128;
            fields["etaMs"] = json!(u64::try_from(left / done as u128).unwrap_or(u64::MAX));
        }
        if let Some(rss) = current_rss_bytes(None) {
            fields["rssBytes"] = json!(rss);
        }
        self.emit("parse_progress", fields);
    }

    /// A PCH pass ended: `done` of the `total` command groups have had one end.
    pub(crate) fn pch_progress(&self, group: &str, outcome: &str, done: usize, total: usize) {
        let fields = json!({"group": group, "outcome": outcome, "done": done, "total": total});
        self.emit("pch_progress", fields);
    }

    pub(crate) fn commit_progress(&self, index: usize, total: usize, sha: &str) {
        let fields = json!({"index": index, "total": total, "sha": sha});
        self.emit("commit_progress", fields);
    }

    /// The last line of a build that succeeded.
    pub fn done(&self) {
        let mut fields = json!({});
        if let Some(peak) = current_peak_rss_bytes() {
            fields["peakRssBytes"] = json!(peak);
        }
        self.emit("done", fields);
    }

    /// The last line of a build that failed.
    pub fn error(&self, message: &str) {
        self.emit("error", json!({"message": message}));
    }
}

fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

fn open_file(path: &Path, overwrite: bool) -> anyhow::Result<File> {
    if !overwrite || !path.exists() {
        return Ok(OpenOptions::new().write(true).create_new(true).open(path)?);
    }
    if !path.is_file() {
        bail!("일반 파일이 아님");
    }
    // the file that was looked at is the one emptied, whatever `path` names by then
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    let mut first = Vec::new();
    BufReader::new((&file).take(FIRST_LINE as u64 + 1)).read_until(b'\n', &mut first)?;
    // a line cut at the limit could read as JSON that the whole line is not
    let cut = first.len() > FIRST_LINE && !first.ends_with(b"\n");
    if cut || !serde_json::from_slice::<Value>(&first).is_ok_and(|v| v["schema"] == SCHEMA) {
        bail!("이미 있는 파일이 {SCHEMA} 진행 기록이 아니어서 --overwrite로도 덮어쓰지 않음");
    }
    file.set_len(0)?;
    file.rewind()?;
    Ok(file)
}

/// A phase that a caller of the build times itself; without [`Span::end`] it failed.
pub struct Span<'a> {
    sink: Option<&'a ProgressSink>,
    phase: &'static str,
    start: Instant,
}

impl<'a> Span<'a> {
    pub fn start(sink: Option<&'a ProgressSink>, phase: &'static str) -> Self {
        if let Some(sink) = sink {
            sink.phase_start(phase);
        }
        let start = Instant::now();
        Self { sink, phase, start }
    }

    pub fn end(self) {
        if let Some(sink) = self.sink {
            let mut timing = Vec::new();
            phase(&mut timing, self.phase, self.start.elapsed());
            sink.phase_end(&timing[0]);
        }
    }
}

/// Counts parsed units on stderr (`cache::progress`) and, with a sink, as `parse_progress` events:
/// one at the start, one for each hundredth of the units or second, and one at the end.
pub(crate) fn parse_ticker<'a>(
    total: usize,
    sink: Option<&'a ProgressSink>,
) -> Box<dyn FnMut(bool) + 'a> {
    let mut stderr = crate::cache::progress(total);
    let Some(sink) = sink.filter(|_| total > 0) else {
        return Box::new(stderr);
    };
    let start = Instant::now();
    let (mut done, mut hits, mut last) = (0, 0, start);
    sink.parse_progress((done, total, hits), start);
    Box::new(move |cached| {
        stderr(cached);
        done += 1;
        hits += usize::from(cached);
        if done == total
            || done.is_multiple_of(total.div_ceil(100))
            || last.elapsed() >= Duration::from_secs(1)
        {
            sink.parse_progress((done, total, hits), start);
            last = Instant::now();
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Extra, Options};
    use atlas_model::schema::{BaseCommit, Repo};
    use std::path::PathBuf;

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("atlas-progress-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        crate::paths::canonical(&dir)
    }

    fn lines(path: &Path) -> Vec<Value> {
        let text = std::fs::read_to_string(path).unwrap();
        assert!(text.ends_with('\n'));
        (text.lines().map(|l| serde_json::from_str(l).unwrap())).collect()
    }

    fn of<'a>(lines: &'a [Value], event: &str) -> Vec<&'a Value> {
        lines.iter().filter(|v| v["event"] == event).collect()
    }

    #[test]
    fn progress_file_replaces_only_a_progress_file() {
        let dir = temp("guard");
        let path = dir.join("p.jsonl");
        ProgressSink::open(&path, false, "cpp").unwrap().done();
        assert!(ProgressSink::open(&path, false, "cpp").is_err(), "exists");
        assert_eq!(lines(&path).len(), 2);
        drop(ProgressSink::open(&path, true, "go").unwrap());
        let got = lines(&path);
        assert_eq!(got.len(), 1);
        assert_eq!(
            (&got[0]["event"], &got[0]["schema"], &got[0]["lang"]),
            (&json!("build_start"), &json!(SCHEMA), &json!("go"))
        );
        assert!(got[0]["ts"].is_u64() && got[0]["elapsedMs"].is_u64());

        let long = " ".repeat(FIRST_LINE) + "{}";
        // ours up to the limit, and not JSON as a whole
        let ours = json!({"schema": SCHEMA}).to_string();
        let padded = ours.clone() + &" ".repeat(FIRST_LINE - ours.len());
        let longer = format!("{padded}x\n");
        for text in [
            "",
            "\n",
            "fn main() {}\n",
            "[1]\n",
            "{\"schema\":\"atlas/4\"}\n",
            "{\"meta\":{\"schema\":\"repo-atlas-progress/1\"}}\n",
            "\n{\"schema\":\"repo-atlas-progress/1\"}\n",
            &long,
            &longer,
        ] {
            std::fs::write(&path, text).unwrap();
            for overwrite in [false, true] {
                assert!(ProgressSink::open(&path, overwrite, "cpp").is_err());
                assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
            }
        }
        assert!(ProgressSink::open(&dir, true, "cpp").is_err(), "a folder");
        std::fs::write(&path, padded + "\n").unwrap();
        ProgressSink::open(&path, true, "cpp").unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn progress_ends_with_the_first_failed_write() {
        let dir = temp("failed");
        let path = dir.join("p.jsonl");
        std::fs::write(&path, "").unwrap();
        // a file that is not open for writing
        let sink = ProgressSink::new(File::open(&path).unwrap());
        sink.finish().unwrap();
        sink.done();
        let first = sink.finish().unwrap_err();
        // what could be written now would follow a hole
        sink.out().file = File::create(&path).unwrap();
        sink.done();
        let last = sink.finish().unwrap_err();
        assert_eq!(
            (last.kind(), last.to_string()),
            (first.kind(), first.to_string())
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn parse_progress_counts_to_the_end() {
        let dir = temp("ticker");
        for total in [0, 1, 3, 1000] {
            let path = dir.join(format!("{total}.jsonl"));
            let sink = ProgressSink::open(&path, false, "cpp").unwrap();
            let mut tick = parse_ticker(total, Some(&sink));
            (0..total).for_each(|i| tick(i == 0));
            drop(tick);
            let got = lines(&path);
            let got = of(&got, "parse_progress");
            if total == 0 {
                assert!(got.is_empty());
                continue;
            }
            assert_eq!(
                (&got[0]["done"], &got[0]["total"]),
                (&json!(0), &json!(total))
            );
            assert!(got[0].get("etaMs").is_none());
            let last = got.last().unwrap();
            assert_eq!((&last["done"], &last["etaMs"]), (&json!(total), &json!(0)));
            assert_eq!(
                (&last["hits"], &last["parsed"]),
                (&json!(1), &json!(total - 1))
            );
            assert!(got.len() >= 2 && got[1..].iter().all(|v| v["etaMs"].is_u64()));
            assert!(
                got.windows(2)
                    .all(|w| w[0]["done"].as_u64() < w[1]["done"].as_u64())
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn progress_phases_are_the_reports_timings() {
        let root = temp("build");
        std::fs::write(root.join("h.h"), "int h(void);\n").unwrap();
        let entries: Vec<_> = (0..3)
            .map(|i| {
                let name = format!("u{i}.c");
                let text = format!("#include \"h.h\"\nint f{i}(void) {{ return h(); }}\n");
                std::fs::write(root.join(&name), text).unwrap();
                json!({"directory": root, "file": name, "arguments": ["clang", "-c", name]})
            })
            .collect();
        let db = serde_json::to_vec(&entries).unwrap();
        std::fs::write(root.join("compile_commands.json"), db).unwrap();
        let config = atlas_common::config::Config::default();
        let options = Options {
            dir: root.clone(),
            compile_commands: None,
            jobs: 1,
            worker: None,
            repo: Repo {
                name: "p".into(),
                badge: None,
                example: None,
                version: None,
                lang: None,
                library: None,
            },
            commit: BaseCommit {
                sha: "WORKTREE".into(),
                title: None,
                pr: None,
                merged_at: None,
            },
            config: &config,
        };
        let build = |tag: &str, extra: Extra| {
            let path = root.join(format!("{tag}.jsonl"));
            let sink = ProgressSink::open(&path, false, "cpp").unwrap();
            let extra = Extra {
                progress: Some(&sink),
                no_ir: true,
                ..extra
            };
            let report = crate::build_with(&options, &extra).unwrap().report;
            let got = lines(&path);
            let names = |event| -> Vec<Value> {
                (of(&got, event).iter().map(|v| v["phase"].clone())).collect()
            };
            assert_eq!(names("phase_start"), names("phase_end"), "{tag}");
            let ended: Vec<PhaseTiming> = (of(&got, "phase_end").into_iter())
                .map(|v| serde_json::from_value(v.clone()).unwrap())
                .collect();
            assert_eq!(ended, report.timings, "{tag}");
            assert!(ended.len() >= 2, "{tag}");
            got
        };
        let got = build("snapshot", Extra::default());
        let last = *of(&got, "parse_progress").last().unwrap();
        assert_eq!((&last["done"], &last["hits"]), (&json!(3), &json!(0)));

        let cache = |name: &str| crate::cache::Cache::open(&root.join(name)).unwrap();
        let shards = cache("shards");
        for k in 0..2 {
            let gathered = root.join(format!("{k}.sg01"));
            let shard = Extra {
                cache: Some(&shards),
                shard: Some((k, 2)),
                shard_by: crate::ShardBy::Block,
                shard_gather_out: (k == 0).then_some(gathered),
                ..Extra::default()
            };
            let got = build(&format!("shard{k}"), shard);
            assert!(!of(&got, "parse_progress").is_empty());
        }
        let merge = Extra {
            cache: Some(&shards),
            merge_shards: vec![root.join("0.sg01")],
            ..Extra::default()
        };
        // the units of the shard that has no file are gathered again, from the cache
        let got = build("merge", merge);
        let last = *of(&got, "parse_progress").last().unwrap();
        assert_eq!(last["done"], last["hits"]);

        let queued = cache("queued");
        let queue = Extra {
            cache: Some(&queued),
            shard_queue: Some(root.join("queue")),
            ..Extra::default()
        };
        assert!(!of(&build("queue", queue), "parse_progress").is_empty());

        let warmed = cache("warmed");
        let warm = Extra {
            cache: Some(&warmed),
            pch_warm: true,
            ..Extra::default()
        };
        // the passes need a clang driver: pch's tests tell of their events
        assert!(of(&build("warm", warm), "parse_progress").is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }
}
