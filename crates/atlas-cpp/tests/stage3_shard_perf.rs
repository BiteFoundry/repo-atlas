//! Stage 3B (B4): the phases' times and peak memory in the report, and `Extra.shard`: the shards
//! of a build fill the parse cache an unsharded build then reads whole. Real libclang on temporary
//! sources.
use atlas_common::config::Config;
use atlas_cpp::parse::Scope;
use atlas_cpp::{Built, Extra, Options, cache::Cache};
use atlas_model::schema::{BaseCommit, Repo};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::{env, fs};

/// One build at a time: libclang, and stderr's progress lines.
static ONE: Mutex<()> = Mutex::new(());

const WORKER: &str = "ATLAS_CPP_TEST_WORKER";

/// A parsing process for the builds with `jobs > 1`: this test binary running `worker_process`
/// alone. The test harness writes to stdout before a test starts, so the process answers on
/// stderr and the shell makes that its stdout (as in pch.rs).
fn worker() -> Command {
    let exe = env::current_exe().unwrap();
    let run = "worker_process --exact --ignored -q 2>&1";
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
#[ignore = "the parsing process of the builds with jobs > 1"]
fn worker_process() {
    if env::var_os(WORKER).is_none() {
        return;
    }
    atlas_cpp::worker_lines(std::io::stdin().lock(), std::io::stderr()).unwrap();
}

const FILES: [&str; 6] = ["a.cpp", "b.cpp", "c.cpp", "d.cpp", "e.cpp", "f.c"];

/// A new repository of six units that call each other through `inc/api.h`, and its compile
/// commands.
fn project(tag: &str) -> (PathBuf, PathBuf) {
    let root = env::temp_dir().join(format!("atlas-s3-shard-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("inc")).unwrap();
    let root = atlas_cpp::paths::simplify(fs::canonicalize(&root).unwrap());
    let header = "#pragma once
#ifdef __cplusplus
extern \"C\" {
#endif
int f_c(int v);
#ifdef __cplusplus
}
struct Shape { virtual ~Shape() {} virtual int area() const = 0; };
template <typename T> T twice(T v) { return v + v; }
int a_fn(int v);
int b_fn(int v);
int c_fn(const Shape& s);
int d_fn(int v);
int e_fn(int v);
#endif
";
    fs::write(root.join("inc/api.h"), header).unwrap();
    let sources = [
        "#include \"inc/api.h\"\nint a_fn(int v) { return b_fn(v) + twice(v); }\nint main() { return a_fn(1) + e_fn(2); }\n",
        "#include \"inc/api.h\"\nstruct Sq : Shape { int s = 2; int area() const override { return s * s; } };\nint b_fn(int v) { Sq q; return c_fn(q) + v; }\n",
        "#include \"inc/api.h\"\nint c_fn(const Shape& s) { return s.area() + d_fn(1); }\n",
        "#include \"inc/api.h\"\nint d_fn(int v) { return f_c(v) + twice(3); }\n",
        "#include \"inc/api.h\"\nstatic int local(int v) { return v + 1; }\nint e_fn(int v) { return local(v) + d_fn(v); }\n",
        "#include \"inc/api.h\"\nint f_c(int v) { return v * 3; }\n",
    ];
    let mut entries = Vec::new();
    for (name, source) in FILES.iter().zip(sources) {
        let file = root.join(name);
        fs::write(&file, source).unwrap();
        let arguments = if name.ends_with(".c") {
            json!(["clang", "-std=c11", "-c", file])
        } else {
            json!(["clang++", "-std=c++17", "-c", file])
        };
        entries.push(json!({"directory": root, "file": file, "arguments": arguments}));
    }
    let db = root.join("compile_commands.json");
    fs::write(&db, json!(entries).to_string()).unwrap();
    (root, db)
}

fn build(
    root: &Path,
    db: &Path,
    jobs: usize,
    cache: Option<&Cache>,
    shard: Option<(usize, usize)>,
) -> anyhow::Result<Built> {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    atlas_cpp::build_with(
        &Options {
            dir: root.to_path_buf(),
            compile_commands: Some(db.to_path_buf()),
            worker: Some(&worker),
            jobs,
            repo: Repo {
                name: "shard".into(),
                badge: None,
                example: None,
                version: None,
                lang: None,
                library: None,
            },
            commit: BaseCommit {
                sha: "0000000".into(),
                title: None,
                pr: None,
                merged_at: None,
            },
            config: &Config::default(),
        },
        &Extra {
            cache,
            shard,
            ..Extra::default()
        },
    )
}

#[test]
fn vmhwm_of_proc_status_in_bytes() {
    let status = "Name:\trepo-atlas\nVmPeak:\t  999999 kB\nVmSize:\t  500000 kB\nVmHWM:\t  123456 kB\nVmRSS:\t  100000 kB\n";
    assert_eq!(
        atlas_cpp::parse_proc_status_vmhwm(status),
        Some(123_456 * 1024)
    );
    assert_eq!(
        atlas_cpp::parse_proc_status_vmhwm("VmHWM: 8 kB"),
        Some(8192)
    );
    assert_eq!(
        atlas_cpp::parse_proc_status_vmhwm("VmHWM:\t18446744073709551615 kB\n"),
        Some(u64::MAX)
    );
    assert_eq!(
        atlas_cpp::parse_proc_status_vmhwm("Name:\tx\nVmRSS:\t 4 kB\n"),
        None
    );
    assert_eq!(
        atlas_cpp::parse_proc_status_vmhwm("VmHWM:\tmany kB\n"),
        None
    );
}

/// A worker process ends its output with its peak memory where the system tells it (Linux), and
/// with nothing more elsewhere.
#[test]
fn worker_ends_with_its_peak_memory_on_linux_only() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let input = format!("{}\n", serde_json::to_string(&Scope::default()).unwrap());
    let mut out = Vec::new();
    atlas_cpp::worker_lines(input.as_bytes(), &mut out).unwrap();
    let out = String::from_utf8(out).unwrap();
    if cfg!(target_os = "linux") {
        let meta: serde_json::Value = serde_json::from_str(out.trim_end()).unwrap();
        assert!(meta["workerPeakRssBytes"].as_u64().unwrap() > 0, "{out}");
        assert_eq!(out.lines().count(), 1);
    } else {
        assert_eq!(out, "");
    }
}

#[test]
fn report_has_the_phases_times_and_peak_memory() {
    let (root, db) = project("timings");
    let built = build(&root, &db, 2, None, None).unwrap();
    let report = &built.report;
    let phases: Vec<&str> = report.timings.iter().map(|t| t.phase.as_str()).collect();
    assert_eq!(phases, ["compdb", "targets", "parse", "gather", "assemble"]);
    let linux = cfg!(target_os = "linux");
    assert!(
        report
            .timings
            .iter()
            .all(|t| t.peak_rss_bytes.is_some() == linux)
    );
    assert_eq!(report.peak_rss_bytes.is_some(), linux);
    // two processes parsed the six units
    assert_eq!(report.jobs, 2);
    assert_eq!(report.worker_peak_rss_bytes.is_some(), linux);
    if linux {
        assert!(report.peak_rss_bytes.unwrap() > 0 && report.worker_peak_rss_bytes.unwrap() > 0);
    }
    let text = serde_json::to_value(report).unwrap();
    assert_eq!(text["timings"][0]["phase"], "compdb");
    assert!(text["timings"][0]["wallMs"].is_u64());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn shards_warm_the_cache_for_an_identical_unsharded_build() {
    let (root, db) = project("equal");
    let baseline = build(&root, &db, 1, None, None).unwrap();
    assert_eq!(
        baseline.report.units_with_errors, 0,
        "{:?}",
        baseline.report.errors
    );
    assert_eq!(baseline.report.translation_units, FILES.len());
    assert!(baseline.atlas.base.functions.len() >= 8);
    assert!(!baseline.atlas.base.edges.is_empty());
    let baseline_json = serde_json::to_string(&baseline.atlas).unwrap();

    let cache_dir = root.join("shard-cache");
    let (mut units, mut stored) = (0, 0);
    for k in 0..3 {
        let cache = Cache::open(&cache_dir).unwrap();
        // two units a shard: two processes
        let shard = build(&root, &db, 2, Some(&cache), Some((k, 3))).unwrap();
        let report = &shard.report;
        assert_eq!(report.translation_units, 2, "shard {k}");
        assert_eq!(report.units_with_errors, 0, "{:?}", report.errors);
        let stats = report.cache.as_ref().unwrap();
        assert_eq!(
            (stats.hits, stats.parsed, stats.stored),
            (0, 2, 2),
            "shard {k}"
        );
        let phases: Vec<&str> = report.timings.iter().map(|t| t.phase.as_str()).collect();
        assert_eq!(phases, ["compdb", "parse"]);
        // an empty atlas: nothing was assembled
        assert!(shard.atlas.base.functions.is_empty() && shard.atlas.crates.is_empty());
        units += report.translation_units;
        stored += stats.stored;
    }
    assert_eq!((units, stored), (FILES.len(), FILES.len()));

    // a shard again: all from the cache
    let cache = Cache::open(&cache_dir).unwrap();
    let again = build(&root, &db, 2, Some(&cache), Some((1, 3))).unwrap();
    assert_eq!(again.report.cache.as_ref().unwrap().hits, 2);
    assert_eq!(again.report.cache.as_ref().unwrap().parsed, 0);
    // more shards than units: the last ones have nothing to do
    let empty = build(&root, &db, 2, Some(&cache), Some((7, 8))).unwrap();
    assert_eq!(empty.report.translation_units, 0);

    let warm = build(&root, &db, 1, Some(&cache), None).unwrap();
    let stats = warm.report.cache.as_ref().unwrap();
    assert_eq!((stats.hits, stats.parsed), (FILES.len(), 0));
    let warm_json = serde_json::to_string(&warm.atlas).unwrap();
    assert!(
        warm_json == baseline_json,
        "the atlas of the warmed cache differs"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_wrong_shard_or_one_without_a_cache_is_refused() {
    let (root, db) = project("invalid");
    let cache = Cache::open(&root.join("cache")).unwrap();
    let why = |cache: Option<&Cache>, shard| {
        build(&root, &db, 1, cache, Some(shard))
            .err()
            .map(|e| e.to_string())
            .expect("refused")
    };
    assert!(why(Some(&cache), (3, 3)).contains("--shard 3/3"));
    assert!(why(Some(&cache), (0, 0)).contains("--shard 0/0"));
    assert!(why(None, (0, 2)).contains("--cache-dir"));
    // nothing was parsed for them
    assert!(fs::read_dir(root.join("cache")).unwrap().next().is_none());
    fs::remove_dir_all(root).unwrap();
}
