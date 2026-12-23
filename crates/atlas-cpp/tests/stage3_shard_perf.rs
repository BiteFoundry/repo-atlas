//! Stage 3B (B4): the phases' times and peak memory in the report, and `Extra.shard`: the shards
//! of a build fill the parse cache an unsharded build then reads whole; `Extra.shard_by` and
//! `Extra.pch_warm` (M3-D). Real libclang on temporary sources.
use atlas_common::config::Config;
use atlas_cpp::parse::Scope;
use atlas_cpp::{Built, Extra, Options, ShardBy, cache::Cache};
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
    let extra = Extra {
        cache,
        shard,
        ..Extra::default()
    };
    build_extra(root, db, jobs, &extra)
}

fn build_extra(root: &Path, db: &Path, jobs: usize, extra: &Extra) -> anyhow::Result<Built> {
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
        extra,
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
    // the scope and the build folder, then the end: [u32 len][postcard] frames
    let init = postcard::to_stdvec(&(Scope::default(), None::<PathBuf>)).unwrap();
    let mut input = u32::try_from(init.len()).unwrap().to_le_bytes().to_vec();
    input.extend_from_slice(&init);
    input.extend_from_slice(&0u32.to_le_bytes());
    let mut out = Vec::new();
    atlas_cpp::worker_lines(input.as_slice(), &mut out).unwrap();
    // it says it is ready before anything else
    let out = out.strip_prefix(b"RDY1").expect("ready");
    if cfg!(target_os = "linux") {
        // [u8 2][u32 len][postcard WorkerMeta]
        assert_eq!(out[0], 2, "{out:?}");
        let len = u32::from_le_bytes(out[1..5].try_into().unwrap()) as usize;
        assert_eq!(out.len(), 5 + len, "{out:?}");
        let peak: u64 = postcard::from_bytes(&out[5..]).unwrap();
        assert!(peak > 0, "{out:?}");
    } else {
        assert!(out.is_empty(), "{out:?}");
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

/// `--max-rss` far below what any process holds: units and cached results go one at a time and
/// each worker process parses one unit (Linux), and the data is the same.
#[test]
fn a_build_over_its_memory_limit_ends_with_the_same_atlas() {
    let (root, db) = project("max-rss");
    let baseline = build(&root, &db, 1, None, None).unwrap();
    let baseline_json = serde_json::to_string(&baseline.atlas).unwrap();
    for jobs in [1, 4] {
        let cache = Cache::open(&root.join(format!("cache-{jobs}"))).unwrap();
        let limited = |shard| Extra {
            cache: Some(&cache),
            max_rss: Some(1),
            shard,
            ..Extra::default()
        };
        let shard = build_extra(&root, &db, jobs, &limited(Some((0, 2)))).unwrap();
        assert_eq!(shard.report.cache.unwrap().stored, 3);
        for hits in [3, 6] {
            let built = build_extra(&root, &db, jobs, &limited(None)).unwrap();
            assert_eq!(built.report.cache.as_ref().unwrap().hits, hits);
            let peak = built.report.worker_peak_rss_bytes;
            assert_eq!(peak.is_some(), cfg!(target_os = "linux") && hits < 6);
            assert!(serde_json::to_string(&built.atlas).unwrap() == baseline_json);
        }
    }
    fs::remove_dir_all(root).unwrap();
}

/// A unit with a missing `#include` is read from the cache with `--cache-errors` alone.
#[test]
fn cache_errors_keeps_a_unit_with_a_missing_include() {
    let (root, db) = project("cache-errors");
    fs::write(
        root.join("f.c"),
        "#include \"gone.h\"\nint f_c(int v) { return v; }\n",
    )
    .unwrap();
    let cache = Cache::open(&root.join("cache")).unwrap();
    let run = |cache_errors, shard| {
        let extra = Extra {
            cache: Some(&cache),
            cache_errors,
            shard,
            ..Extra::default()
        };
        let built = build_extra(&root, &db, 2, &extra).unwrap();
        assert_eq!(built.report.units_with_errors, 1);
        let stats = built.report.cache.unwrap();
        let atlas = serde_json::to_string(&built.atlas).unwrap();
        ((stats.hits, stats.stored, stats.not_stored), atlas)
    };
    let all = Some((0, 1));
    let (stats, cold) = run(false, None);
    assert_eq!(stats, (0, 5, 1));
    assert_eq!(run(true, None).0, (5, 1, 0));
    let (stats, warm) = run(true, None);
    assert_eq!(stats, (6, 0, 0));
    assert!(warm == cold);
    assert_eq!(run(true, all).0, (6, 0, 0));
    assert_eq!(run(false, None).0, (5, 0, 1));
    assert_eq!(run(false, all).0, (5, 0, 1));
    fs::remove_dir_all(root).unwrap();
}

/// An initializer of 2,000 pointers parses in the worker processes, and a call through one of 65
/// that all hold one class reaches that class's method alone.
#[test]
fn a_large_initializer_parses_and_keeps_its_classes() {
    let (root, db) = project("initializer");
    let list = |n: usize, item: &dyn Fn(usize) -> String| -> String { (0..n).map(item).collect() };
    let header = "struct Base { virtual int m() = 0; };\n\
                  struct A : Base { int m() override { return 1; } };\n\
                  struct B : Base { int m() override { return 2; } };\n";
    let slots = format!(
        "{header}int slots() {{\n{}Base* all[] = {{{}}};\nreturn all[0]->m();\n}}\n",
        list(65, &|i| format!("Base* p{i} = new A;\n")),
        list(65, &|i| format!("p{i}, ")),
    );
    let large = format!(
        "{header}{}Base* table[] = {{{}}};\nint large() {{ return table[0]->m(); }}\n",
        list(2000, &|i| format!("static Base* g{i} = new A;\n")),
        list(2000, &|i| format!("g{i}, ")),
    );
    fs::write(root.join("a.cpp"), slots).unwrap();
    fs::write(root.join("b.cpp"), large).unwrap();
    let mut atlases = Vec::new();
    for jobs in [1, 4] {
        let cache = Cache::open(&root.join(format!("cache-{jobs}"))).unwrap();
        for hits in [0, FILES.len()] {
            let built = build(&root, &db, jobs, Some(&cache), None).unwrap();
            assert_eq!(built.report.failed_units, Vec::<String>::new());
            assert_eq!(built.report.cache.as_ref().unwrap().hits, hits);
            atlases.push(built.atlas);
        }
    }
    let name = |id: &str| {
        let f = atlases[0].base.functions.iter().find(|f| f.id == id);
        f.unwrap().name.clone()
    };
    let from_slots: Vec<String> = (atlases[0].base.edges.iter())
        .filter(|e| name(&e.from) == "slots")
        .map(|e| e.to.clone())
        .collect();
    assert_eq!(from_slots.len(), 1, "{from_slots:?}");
    assert!(from_slots[0].contains("A::m"), "{from_slots:?}");
    let first = serde_json::to_string(&atlases[0]).unwrap();
    for atlas in &atlases[1..] {
        assert!(serde_json::to_string(atlas).unwrap() == first);
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn the_selected_units_are_those_a_build_records() {
    let (root, db) = project("units");
    let mut entries: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&db).unwrap()).unwrap();
    let list = entries.as_array_mut().unwrap();
    // the same command again, another configuration, and a resource script
    list.push(list[0].clone());
    let mut variant = list[1].clone();
    variant["arguments"]
        .as_array_mut()
        .unwrap()
        .insert(1, json!("-DOTHER"));
    list.push(variant);
    list.push(json!({"directory": root, "file": "x.rc", "arguments": ["rc", "x.rc"]}));
    fs::write(&db, entries.to_string()).unwrap();
    let config = Config::from_toml("[cpp]\nexclude = ['e.cpp']\n").unwrap();
    let units = atlas_cpp::selected_compile_units(&root, &db, false, &[], &[], &config).unwrap();
    assert_eq!(units, ["a.cpp", "b.cpp", "b.cpp", "c.cpp", "d.cpp", "f.c"]);
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let options = Options {
        dir: root.clone(),
        compile_commands: Some(db),
        worker: Some(&worker),
        jobs: 2,
        repo: Repo {
            name: "units".into(),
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
        config: &config,
    };
    let built = atlas_cpp::build(&options).unwrap();
    assert_eq!(built.atlas.compile_config.unwrap().units, units);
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
    let pch_warm = Extra {
        pch_warm: true,
        ..Extra::default()
    };
    let why = build_extra(&root, &db, 1, &pch_warm)
        .err()
        .expect("refused");
    assert!(why.to_string().contains("--pch-warm"), "{why}");
    assert!(why.to_string().contains("--cache-dir"), "{why}");
    // nothing was parsed for them
    assert!(fs::read_dir(root.join("cache")).unwrap().next().is_none());
    fs::remove_dir_all(root).unwrap();
}

/// The files of the PCH store beside the cache in `cache_dir`, with their times.
fn pch_files(cache_dir: &Path) -> Vec<(String, std::time::SystemTime)> {
    let mut dir = cache_dir.as_os_str().to_owned();
    dir.push("-pch");
    let mut files: Vec<_> = fs::read_dir(PathBuf::from(dir))
        .unwrap()
        .map(|e| {
            let e = e.unwrap();
            let name = e.file_name().to_string_lossy().into_owned();
            (name, e.metadata().unwrap().modified().unwrap())
        })
        .collect();
    files.sort();
    files
}

#[test]
fn group_shards_part_the_units_for_an_identical_unsharded_build() {
    let (root, db) = project("group");
    let baseline = build(&root, &db, 1, None, None).unwrap();
    let baseline_json = serde_json::to_string(&baseline.atlas).unwrap();

    let cache_dir = root.join("group-cache");
    let mut counts = Vec::new();
    for k in 0..4 {
        let cache = Cache::open(&cache_dir).unwrap();
        let extra = Extra {
            cache: Some(&cache),
            shard: Some((k, 4)),
            shard_by: ShardBy::Group,
            ..Extra::default()
        };
        let shard = build_extra(&root, &db, 2, &extra).unwrap();
        let report = &shard.report;
        assert_eq!(report.units_with_errors, 0, "{:?}", report.errors);
        let stats = (report.cache.as_ref()).map_or((0, 0, 0), |s| (s.hits, s.parsed, s.stored));
        // no unit of another shard: each is parsed and stored once
        let units = report.translation_units;
        assert_eq!(stats, (0, units, units), "shard {k}");
        let phases: Vec<&str> = report.timings.iter().map(|t| t.phase.as_str()).collect();
        assert_eq!(phases, ["compdb", "parse"]);
        assert!(shard.atlas.base.functions.is_empty());
        counts.push(units);
    }
    // the six units no targets own are one group, cut into runs of a shard's share (two),
    // where `i % 4` gives 2, 2, 1, 1
    assert_eq!(counts, [2, 2, 2, 0]);

    let cache = Cache::open(&cache_dir).unwrap();
    let warm = build(&root, &db, 1, Some(&cache), None).unwrap();
    let stats = warm.report.cache.as_ref().unwrap();
    assert_eq!((stats.hits, stats.parsed), (FILES.len(), 0));
    let warm_json = serde_json::to_string(&warm.atlas).unwrap();
    assert!(
        warm_json == baseline_json,
        "the atlas of the group shards' cache differs"
    );
    fs::remove_dir_all(root).unwrap();
}

/// `project` with its header found through `-I inc`, where a prefix PCH takes it.
fn pch_project(tag: &str) -> (PathBuf, PathBuf) {
    let (root, db) = project(tag);
    for name in FILES {
        let source = fs::read_to_string(root.join(name)).unwrap();
        fs::write(
            root.join(name),
            source.replace("\"inc/api.h\"", "\"api.h\""),
        )
        .unwrap();
    }
    let mut entries: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&db).unwrap()).unwrap();
    for entry in entries.as_array_mut().unwrap() {
        let arguments = entry["arguments"].as_array_mut().unwrap();
        arguments.splice(1..1, [json!("-I"), json!(root.join("inc"))]);
    }
    fs::write(&db, entries.to_string()).unwrap();
    (root, db)
}

#[test]
fn pch_warm_builds_the_pchs_the_shards_then_take() {
    let (root, db) = pch_project("pch-warm");
    let baseline = build(&root, &db, 1, None, None).unwrap();
    let baseline_json = serde_json::to_string(&baseline.atlas).unwrap();

    let cache_dir = root.join("pch-cache");
    let cache = Cache::open(&cache_dir).unwrap();
    let extra = Extra {
        cache: Some(&cache),
        pch_warm: true,
        ..Extra::default()
    };
    let warmed = build_extra(&root, &db, 2, &extra).unwrap();
    let report = &warmed.report;
    assert_eq!(report.translation_units, FILES.len());
    let phases: Vec<&str> = report.timings.iter().map(|t| t.phase.as_str()).collect();
    assert_eq!(phases, ["compdb", "pch"]);
    assert!(warmed.atlas.base.functions.is_empty());
    let pchs = pch_files(&cache_dir);
    assert!(pchs.iter().any(|(n, _)| n.ends_with(".pch")), "{pchs:?}");

    for k in 0..3 {
        let cache = Cache::open(&cache_dir).unwrap();
        let shard = build(&root, &db, 2, Some(&cache), Some((k, 3))).unwrap();
        let stats = shard.report.cache.as_ref().unwrap();
        // the warming parsed and stored no unit
        assert_eq!(
            (stats.hits, stats.parsed, stats.stored),
            (0, 2, 2),
            "shard {k}"
        );
    }
    // the shards built no PCH: the store's files are the warming's, unchanged
    assert_eq!(pch_files(&cache_dir), pchs);

    let cache = Cache::open(&cache_dir).unwrap();
    let warm = build(&root, &db, 1, Some(&cache), None).unwrap();
    let warm_json = serde_json::to_string(&warm.atlas).unwrap();
    assert!(
        warm_json == baseline_json,
        "the atlas of the warmed cache differs"
    );
    fs::remove_dir_all(root).unwrap();
}

/// A new repository of twelve units with one command, shaped as libgit2's: six lead with the
/// prefix `pre.h` (three with `str.h` after it), each three with a large header of its own
/// after that, where clusters chain on the prefix; six include system headers, in two passes.
fn multi_pch_project(tag: &str) -> (PathBuf, PathBuf) {
    let root = env::temp_dir().join(format!("atlas-s3-shard-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("inc")).unwrap();
    let root = atlas_cpp::paths::simplify(fs::canonicalize(&root).unwrap());
    let pad = format!("// {}\n", "x".repeat(70 * 1024));
    let mut files = vec![
        (
            "inc/pre.h".into(),
            "#pragma once\nint pre_fn(int v);\n".into(),
        ),
        (
            "inc/str.h".into(),
            "#pragma once\nint str_fn(int v);\n".into(),
        ),
    ];
    for big in ["big1", "big2"] {
        let header = format!("#pragma once\nint {big}(int v);\n{pad}");
        files.push((format!("inc/{big}.hpp"), header));
    }
    for j in 0..3 {
        let text = format!(
            "#include \"pre.h\"\n#include \"str.h\"\nint u0{j}(int v);\n#include \"big1.hpp\"\n\
             int u0{j}(int v) {{ return pre_fn(v) + str_fn(v) + big1(v); }}\n"
        );
        files.push((format!("u0{j}.cpp"), text));
    }
    for j in 0..3 {
        let text = format!(
            "#include \"pre.h\"\nint u1{j}(int v);\nint u0{j}(int v);\n#include \"big2.hpp\"\n\
             int u1{j}(int v) {{ return pre_fn(v) + big2(v) + u0{j}(v); }}\n"
        );
        files.push((format!("u1{j}.cpp"), text));
    }
    for s in 0..6 {
        let (header, value) = if s < 4 {
            ("stdint.h", "(int)sizeof(int32_t)")
        } else {
            ("limits.h", "CHAR_BIT")
        };
        let text = format!(
            "#include <stddef.h>\n#include <{header}>\n\
             int s{s}(int v) {{ return v + {value} + (int)sizeof(size_t); }}\n"
        );
        files.push((format!("s{s}.cpp"), text));
    }
    let mut entries = Vec::new();
    for (name, text) in files {
        let file = root.join(&name);
        fs::write(&file, text).unwrap();
        if name.ends_with(".cpp") {
            let arguments = json!(["clang++", "-std=c++17", "-I", root.join("inc"), "-c", file]);
            entries.push(json!({"directory": root, "file": file, "arguments": arguments}));
        }
    }
    let db = root.join("compile_commands.json");
    fs::write(&db, json!(entries).to_string()).unwrap();
    (root, db)
}

const MULTI_PCH_UNITS: usize = 12;

fn fast_pch(cache: Option<&Cache>, shard: Option<(usize, usize)>, shard_by: ShardBy) -> Extra<'_> {
    Extra {
        cache,
        shard,
        shard_by,
        fast_pch: true,
        ..Extra::default()
    }
}

/// The kinds of the PCHs the store beside `cache_dir` names, in order.
fn pch_kinds(cache_dir: &Path) -> Vec<String> {
    let mut dir = cache_dir.as_os_str().to_owned();
    dir.push("-pch");
    let dir = PathBuf::from(dir);
    let mut kinds: Vec<String> = pch_files(cache_dir)
        .iter()
        .filter(|(n, _)| n.ends_with(".json"))
        .map(|(n, _)| {
            let m: serde_json::Value =
                serde_json::from_slice(&fs::read(dir.join(n)).unwrap()).unwrap();
            m["kind"].as_str().unwrap().to_owned()
        })
        .collect();
    kinds.sort();
    kinds
}

/// The atlas of `multi_pch_project` built whole, without a cache.
fn multi_pch_baseline(root: &Path, db: &Path) -> String {
    let baseline = build_extra(root, db, 1, &fast_pch(None, None, ShardBy::Mod)).unwrap();
    let report = &baseline.report;
    assert_eq!(report.units_with_errors, 0, "{:?}", report.errors);
    assert_eq!(report.translation_units, MULTI_PCH_UNITS);
    serde_json::to_string(&baseline.atlas).unwrap()
}

/// An unsharded build of `cache_dir`'s cache: every unit read from it, the atlas
/// `baseline_json`.
fn assert_whole_from_cache(root: &Path, db: &Path, cache_dir: &Path, baseline_json: &str) {
    let cache = Cache::open(cache_dir).unwrap();
    let warm = build_extra(root, db, 1, &fast_pch(Some(&cache), None, ShardBy::Mod)).unwrap();
    let stats = warm.report.cache.as_ref().unwrap();
    assert_eq!((stats.hits, stats.parsed), (MULTI_PCH_UNITS, 0));
    let warm_json = serde_json::to_string(&warm.atlas).unwrap();
    assert!(
        warm_json == baseline_json,
        "the atlas of the shards' cache differs"
    );
}

/// The shards of either kind take every PCH `--pch-warm` built, a prefix, clusters chained on it
/// and system passes, and build none.
#[test]
fn shards_of_either_kind_take_every_pch_the_warming_built() {
    let (root, db) = multi_pch_project("multi-pch");
    let baseline_json = multi_pch_baseline(&root, &db);
    for by in [ShardBy::Mod, ShardBy::Group] {
        // a cache of its own: the shards parse every unit
        let cache_dir = root.join(format!("{by:?}-cache"));
        let cache = Cache::open(&cache_dir).unwrap();
        let warming = Extra {
            pch_warm: true,
            ..fast_pch(Some(&cache), None, by)
        };
        build_extra(&root, &db, 2, &warming).unwrap();
        assert_eq!(pch_kinds(&cache_dir), ["c", "c", "p", "s", "s"]);
        let pchs = pch_files(&cache_dir);
        let mut units = 0;
        for k in 0..4 {
            let cache = Cache::open(&cache_dir).unwrap();
            let extra = fast_pch(Some(&cache), Some((k, 4)), by);
            let shard = build_extra(&root, &db, 2, &extra).unwrap();
            let report = &shard.report;
            assert_eq!(
                report.units_with_errors, 0,
                "{by:?} {k}: {:?}",
                report.errors
            );
            let stats = report.cache.as_ref().unwrap();
            assert_eq!((stats.hits, stats.parsed), (0, report.translation_units));
            units += report.translation_units;
        }
        assert_eq!(units, MULTI_PCH_UNITS);
        assert_eq!(
            pch_files(&cache_dir),
            pchs,
            "{by:?}: the shards built a PCH"
        );
        assert_whole_from_cache(&root, &db, &cache_dir, &baseline_json);
    }
    fs::remove_dir_all(root).unwrap();
}

/// A shard parsed here (`jobs` 1) whose cache has some of its units: each unit it parses takes its
/// PCH by its place among all the units, neither among the shard's nor among its misses.
#[test]
fn a_shard_parsed_here_takes_each_pch_by_the_unit_s_place_among_all() {
    let (root, db) = multi_pch_project("pch-here");
    let baseline_json = multi_pch_baseline(&root, &db);
    let cache_dir = root.join("cache");
    let cache = Cache::open(&cache_dir).unwrap();
    let warming = Extra {
        pch_warm: true,
        ..fast_pch(Some(&cache), None, ShardBy::Mod)
    };
    build_extra(&root, &db, 1, &warming).unwrap();
    let pchs = pch_files(&cache_dir);
    // units 1, 5 and 9 first; the odd units then parse 3, 7 and 11: the shard's second, fourth and
    // sixth units, its first, second and third misses
    for (shard, hits) in [((1, 4), 0), ((1, 2), 3), ((0, 2), 0)] {
        let cache = Cache::open(&cache_dir).unwrap();
        let extra = fast_pch(Some(&cache), Some(shard), ShardBy::Mod);
        let built = build_extra(&root, &db, 1, &extra).unwrap();
        let report = &built.report;
        assert_eq!(
            report.units_with_errors, 0,
            "{shard:?}: {:?}",
            report.errors
        );
        let stats = report.cache.as_ref().unwrap();
        let parsed = report.translation_units - hits;
        assert_eq!((stats.hits, stats.parsed), (hits, parsed), "{shard:?}");
    }
    assert_eq!(pch_files(&cache_dir), pchs, "the shards built a PCH");
    assert_whole_from_cache(&root, &db, &cache_dir, &baseline_json);
    fs::remove_dir_all(root).unwrap();
}
