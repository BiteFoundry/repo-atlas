use super::*;
use pretty_assertions::assert_eq;

/// A scratch folder of its own for each test.
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("atlas-ingest-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch folder");
    dir
}

/// Writes `text` to `dir/rel`, making its folders.
fn put(dir: &Path, rel: &str, text: &str) -> PathBuf {
    let path = dir.join(rel);
    std::fs::create_dir_all(path.parent().expect("parent")).expect("folder");
    std::fs::write(&path, text).expect("write");
    path
}

/// A C++ atlas in `dir`: two `Store::put` overloads, `main` without an end line, a C helper.
fn atlas(dir: &Path) -> PathBuf {
    let f = |id: &str, name: &str, file: &str, line: u32, end: u32| {
        let mut f = json!({"id": id, "crate": "app", "name": name, "file": file, "line": line,
                           "code": "", "hash": atlas_model::hash::body_hash("")});
        if end > 0 {
            f["endLine"] = end.into();
        }
        f
    };
    let mut get = f(
        "app::kv::Store::get(const std::string &)",
        "Store::get",
        "src/store.cpp",
        10,
        20,
    );
    get["symbol"] = "cxx app kv::Store::get".into();
    let functions = json!([
        get,
        f(
            "app::kv::Store::put(int)",
            "Store::put",
            "src/store.cpp",
            22,
            30
        ),
        f(
            "app::kv::Store::put(double)",
            "Store::put",
            "src/store.cpp",
            32,
            40
        ),
        f("app::kv::Cache::get()", "Cache::get", "src/cache.cpp", 5, 9),
        f("app::main", "main", "src/main.cpp", 3, 0),
        f("app::helper", "helper", "lib/util/helper.c", 7, 12),
    ]);
    let data = json!({
        "schema": atlas_model::SCHEMA,
        "repo": {"name": "t"},
        "crates": [{"id": "app", "name": "app"}],
        "base": {"commit": {"sha": "abc"}, "functions": functions, "edges": [],
                 "commands": [{"id": "app", "group": "bin", "verb": "RUN", "label": "app", "root": "app::main"}]},
    });
    put(dir, "atlas-data.json", &data.to_string())
}

/// A Rust atlas in `dir`: `run`, the recursive `walk` and two `MemStore` methods of crate `svc`.
fn rust_atlas(dir: &Path) -> PathBuf {
    let f = |id: &str, name: &str, file: &str, line: u32, end: u32| {
        json!({"id": id, "crate": "svc", "name": name, "file": file, "line": line, "endLine": end,
               "code": "", "hash": atlas_model::hash::body_hash("")})
    };
    let functions = json!([
        f("svc::run", "run", "crates/svc/src/lib.rs", 10, 20),
        f("svc::walk", "walk", "crates/svc/src/lib.rs", 22, 30),
        f(
            "svc::store::MemStore::get",
            "MemStore::get",
            "crates/svc/src/store.rs",
            5,
            9
        ),
        f(
            "svc::store::MemStore::put",
            "MemStore::put",
            "crates/svc/src/store.rs",
            11,
            16
        ),
        f(
            "svc::store::DiskStore::get",
            "DiskStore::get",
            "crates/svc/src/store.rs",
            40,
            44
        ),
    ]);
    let data = json!({
        "schema": atlas_model::SCHEMA,
        "repo": {"name": "t"},
        "crates": [{"id": "svc", "name": "svc"}],
        "base": {"commit": {"sha": "abc"}, "functions": functions, "edges": [],
                 "commands": [{"id": "svc", "group": "bin", "verb": "RUN", "label": "svc", "root": "svc::run"}]},
    });
    put(dir, "atlas-data.json", &data.to_string())
}

fn done(result: Result<String, Failure>) -> Value {
    match result {
        Ok(summary) => serde_json::from_str(&summary).expect("summary JSON"),
        Err(Failure::Data) => panic!("the atlas has data errors"),
        Err(Failure::Other(e)) => panic!("{e:#}"),
    }
}

fn failed(result: Result<String, Failure>) -> String {
    match result {
        Err(Failure::Other(e)) => format!("{e:#}"),
        _ => panic!("expected a failure"),
    }
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn coverage(
    dir: &Path,
    tests: &[String],
    input: Option<PathBuf>,
    strip: &[&str],
) -> (Value, CoverageSidecar) {
    let out = dir.join("out/coverage.json");
    let summary = done(run_ingest_coverage(IngestCoverageArgs {
        atlas: dir.join("atlas-data.json"),
        tests: tests.to_vec(),
        input,
        format: "auto".into(),
        strip_prefix: strings(strip),
        out: out.clone(),
    }));
    let sidecar = CoverageSidecar::from_json(&std::fs::read_to_string(out).expect("sidecar"))
        .expect("coverage sidecar");
    let again = serde_json::to_string(&sidecar).expect("JSON");
    assert_eq!(
        CoverageSidecar::from_json(&again).expect("round trip"),
        sidecar
    );
    (summary, sidecar)
}

/// Reads a metrics sidecar back and checks it survives a round trip.
fn metrics(path: &Path) -> MetricsSidecar {
    let sidecar = MetricsSidecar::from_json(&std::fs::read_to_string(path).expect("sidecar"))
        .expect("metrics sidecar");
    let again = serde_json::to_string(&sidecar).expect("JSON");
    assert_eq!(
        MetricsSidecar::from_json(&again).expect("round trip"),
        sidecar
    );
    sidecar
}

fn profile(
    dir: &Path,
    input: &Path,
    merge: Option<PathBuf>,
    out: &Path,
) -> (Value, MetricsSidecar) {
    let summary = done(run_ingest_profile(IngestProfileArgs {
        atlas: dir.join("atlas-data.json"),
        inputs: vec![input.into()],
        format: "auto".into(),
        root: Vec::new(),
        root_if_stacks: Vec::new(),
        strip_prefix: strings(&["/build/ws"]),
        merge,
        out: out.into(),
    }));
    (summary, metrics(out))
}

fn history(
    dir: &Path,
    input: &Path,
    format: &str,
    strip: &[&str],
    owners_root: Option<PathBuf>,
    merge: Option<PathBuf>,
) -> (Value, MetricsSidecar) {
    let out = dir.join("out/metrics.json");
    let summary = done(run_ingest_history(IngestHistoryArgs {
        atlas: dir.join("atlas-data.json"),
        input: input.into(),
        format: format.into(),
        strip_prefix: strings(strip),
        owners_root,
        merge,
        out: out.clone(),
    }));
    (summary, metrics(&out))
}

fn counts(stats: Option<MetricsIngestStats>) -> (usize, usize, usize, Vec<String>) {
    let s = stats.expect("stats");
    (
        s.total_records,
        s.mapped_records,
        s.unmapped_records,
        s.unmapped_sample,
    )
}

fn ambiguous(stats: &Option<MetricsIngestStats>) -> (usize, Vec<String>) {
    let s = stats.as_ref().expect("stats");
    (s.ambiguous_records, s.ambiguous_sample.clone())
}

fn pm(
    self_pct: f64,
    total_pct: Option<f64>,
    samples: Option<u64>,
    ambiguous: bool,
) -> ProfileMetric {
    ProfileMetric {
        self_pct,
        external_self_pct: None,
        external_callees: Vec::new(),
        total_pct,
        samples,
        ambiguous,
    }
}

fn callees(of: &[(&str, f64)]) -> Vec<ExternalCallee> {
    let callee = |&(symbol, pct): &(&str, f64)| ExternalCallee {
        symbol: symbol.into(),
        pct,
    };
    of.iter().map(callee).collect()
}

fn hm(
    commits: u32,
    lines: (u64, u64),
    authors: u32,
    last: Option<&str>,
    owners: &[&str],
) -> HistoryFileMetric {
    HistoryFileMetric {
        commits,
        lines_added: lines.0,
        lines_deleted: lines.1,
        authors,
        last_changed: last.map(Into::into),
        owners: strings(owners),
    }
}

fn test_entry(
    id: &str,
    name: Option<&str>,
    kind: Option<&str>,
    indices: &[u32],
) -> CoverageTestEntry {
    CoverageTestEntry {
        id: id.into(),
        name: name.map(Into::into),
        kind: kind.map(Into::into),
        symbol_indices: indices.to_vec(),
        mapped_files: Vec::new(),
    }
}

#[test]
fn coverage_from_llvm_cov_export_strips_prefixes_and_skips_functions_that_never_ran() {
    let dir = scratch("llvm");
    atlas(&dir);
    let region = |line: u32| json!([[line, 1, line + 5, 2, 1, 0, 0, 0]]);
    let export = json!({"type": "llvm.coverage.json.export", "version": "2.0.1", "data": [{
        "files": [],
        "functions": [
            {"name": "_ZNK2kv5Store3getERKSs", "count": 3, "regions": region(11),
             "filenames": ["/build/ws/src/store.cpp"]},
            {"name": "_ZN2kv5Store3putEi", "count": 0, "regions": region(23),
             "filenames": ["/build/ws/src/store.cpp"]},
            {"name": "main", "count": 1, "regions": region(4),
             "filenames": ["C:\\build\\ws\\src\\main.cpp"]},
            {"name": "helper", "count": 2, "regions": region(100), "filenames": ["/elsewhere/helper.c"]},
            {"name": "_ZL6unseenv", "count": 1, "regions": region(1),
             "filenames": ["/build/ws/src/gen.cpp"]},
        ],
        "totals": {},
    }]});
    let file = put(&dir, "unit_store.json", &export.to_string());
    let spec = format!("unit-store={}", file.display());
    let (summary, sidecar) = coverage(&dir, &[spec], None, &["/build/ws/", "C:\\build\\ws"]);
    assert_eq!(sidecar.source.as_deref(), Some("llvm-cov"));
    assert_eq!(
        sidecar.symbols,
        [
            "app::helper",
            "app::kv::Store::get(const std::string &)",
            "app::main"
        ]
    );
    assert_eq!(
        sidecar.tests,
        [test_entry("unit-store", None, None, &[0, 1, 2])]
    );
    let stats = sidecar.stats.expect("stats");
    assert_eq!(
        (
            stats.total_records,
            stats.mapped_records,
            stats.unmapped_records
        ),
        (4, 3, 1)
    );
    assert_eq!(
        stats.unmapped_sample,
        ["/build/ws/src/gen.cpp:1 _ZL6unseenv"]
    );
    assert_eq!(summary["tests"], 1);
}

#[test]
fn coverage_from_generic_json_files_and_a_folder_of_tests() {
    let dir = scratch("generic");
    atlas(&dir);
    let suite = json!({"tests": [
        {"id": "t-put", "name": "puts", "kind": "unit", "functions": [
            "app::kv::Store::put(int)",
            {"file": ".\\src\\cache.cpp", "line": 6},
            {"symbol": "cxx app kv::Store::get", "count": 0},
            "Store::put",
        ]},
        {"id": "t-main", "functions": [{"id": "app::main", "count": 4}, "ghost"]},
    ]});
    let suite = put(&dir, "suite.json", &suite.to_string());
    let (_, sidecar) = coverage(&dir, &[], Some(suite), &[]);
    assert_eq!(sidecar.source.as_deref(), Some("json"));
    assert_eq!(
        sidecar.symbols,
        [
            "app::kv::Cache::get()",
            "app::kv::Store::put(int)",
            "app::main"
        ]
    );
    let want = [
        test_entry("t-main", None, None, &[2]),
        test_entry("t-put", Some("puts"), Some("unit"), &[0, 1]),
    ];
    assert_eq!(sidecar.tests, want);
    // the overloads make "Store::put" name no one function
    let stats = sidecar.stats.expect("stats");
    assert_eq!((stats.total_records, stats.mapped_records), (5, 3));
    assert_eq!(stats.unmapped_sample, ["Store::put", "ghost"]);

    // a folder of tests named by file, and a test named on the command line
    let folder = dir.join("per-test");
    let renamed = json!({"id": "b-renamed", "kind": "integration",
                         "functions": [{"file": "src/store.cpp", "line": 35}]});
    put(&folder, "b.json", &renamed.to_string());
    put(
        &folder,
        "a.json",
        &json!({"functions": ["helper"]}).to_string(),
    );
    put(&folder, "notes.txt", "not coverage");
    let smoke = put(
        &dir,
        "smoke.json",
        &json!({"functions": ["app::main"]}).to_string(),
    );
    let spec = format!("smoke={}", smoke.display());
    let (summary, sidecar) = coverage(&dir, &[spec], Some(folder), &[]);
    assert_eq!(
        sidecar.symbols,
        ["app::helper", "app::kv::Store::put(double)", "app::main"]
    );
    let want = [
        test_entry("a", None, None, &[0]),
        test_entry("b-renamed", None, Some("integration"), &[1]),
        test_entry("smoke", None, None, &[2]),
    ];
    assert_eq!(sidecar.tests, want);
    assert_eq!(summary["tests"], 3);
}

#[test]
fn coverage_from_lcov_counts_functions_else_the_lines_in_their_spans() {
    let dir = scratch("lcov");
    atlas(&dir);
    // `put(int)` never ran, `ghost` is not in the atlas; the lines of a file with calls say nothing
    let trace = "\
TN:
SF:/build/ws/src/store.cpp
FN:10,kv::Store::get(std::string const&) const
FN:22,30,kv::Store::put(int)
FNDA:3,kv::Store::get(std::string const&) const
FNDA:0,kv::Store::put(int)
FNDA:1,ghost
DA:33,5
end_of_record
SF:/build/ws/src/cache.cpp
DA:6,0
DA:7,0,c2hlY2tzdW0
end_of_record
SF:/build/ws/src/main.cpp
DA:3,2
SF:/build/ws/lib/util/helper.c
DA:1,4
end_of_record
SF:/usr/include/vector
DA:1,4
end_of_record
";
    let trace = put(&dir, "per-test/a.info", trace);
    let (_, sidecar) = coverage(&dir, &[], Some(trace), &["/build/ws"]);
    assert_eq!(sidecar.source.as_deref(), Some("lcov"));
    let get = "app::kv::Store::get(const std::string &)";
    assert_eq!(sidecar.symbols, [get, "app::main"]);
    assert_eq!(sidecar.tests, [test_entry("a", None, None, &[0, 1])]);
    let zero = ["app::kv::Cache::get()", "app::kv::Store::put(int)"];
    assert_eq!(sidecar.measured_zero_symbols, zero);
    let files = [
        "lib/util/helper.c",
        "src/cache.cpp",
        "src/main.cpp",
        "src/store.cpp",
    ];
    assert_eq!(sidecar.observed_files, files);
    assert_eq!(sidecar.unmapped_files, ["src/store.cpp"]);
    let stats = sidecar.stats.expect("stats");
    assert_eq!((stats.total_records, stats.mapped_records), (3, 2));
    assert_eq!(stats.unmapped_sample, ["/build/ws/src/store.cpp:0 ghost"]);

    // a function that another input ran is not measured as zero
    let second = "TN:second\nSF:src/cache.cpp\nDA:6,1\nend_of_record\n";
    put(&dir, "per-test/b.lcov", second);
    put(&dir, "per-test/c.json", r#"{"files": ["src/main.cpp"]}"#);
    let folder = Some(dir.join("per-test"));
    let (_, sidecar) = coverage(&dir, &[], folder, &["/build/ws"]);
    assert_eq!(sidecar.source.as_deref(), Some("json+lcov"));
    let ids: Vec<_> = sidecar.tests.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, ["a", "c", "second"]);
    assert_eq!(sidecar.measured_zero_symbols, zero[1..]);
    // told by its first lines
    let spec = format!("t={}", put(&dir, "trace.txt", &second[10..]).display());
    let (_, sidecar) = coverage(&dir, &[spec], None, &[]);
    assert_eq!(sidecar.symbols, zero[..1]);
    assert_eq!(sidecar.tests, [test_entry("t", None, None, &[0])]);
}

#[test]
fn coverage_maps_files_without_naming_functions_and_keeps_unmapped_files_observed() {
    let dir = scratch("coverage-files");
    atlas(&dir);
    let doc = json!({"tests": [{"id": "t", "files": [".\\src\\cache.cpp", "gone.cpp"], "functions": [
        "app::main", {"file": "src/store.cpp", "function": "Store::put"}, "Store::put"]}]});
    let input = put(&dir, "suite.json", &doc.to_string());
    let (_, sidecar) = coverage(&dir, &[], Some(input), &[]);
    let want = CoverageTestEntry {
        mapped_files: strings(&["src/cache.cpp"]),
        ..test_entry("t", None, None, &[0])
    };
    assert_eq!(
        (&sidecar.symbols[..], sidecar.tests),
        (&strings(&["app::main"])[..], vec![want])
    );
    let files = ["src/cache.cpp", "src/main.cpp", "src/store.cpp"];
    assert_eq!(sidecar.observed_files, files);
    assert_eq!(sidecar.unmapped_files, ["src/store.cpp"]);
    let stats = sidecar.stats.expect("stats");
    assert_eq!((stats.unmapped_records, stats.ambiguous_records), (2, 2));
    assert_eq!(
        stats.ambiguous_sample,
        ["src/store.cpp:0 Store::put", "Store::put"]
    );
}

/// The files of the functions of an `llvm-cov export` without a file list are in scope, whatever
/// the other inputs observed.
#[test]
fn coverage_of_llvm_functions_and_generic_files_explains_functions_without_tests() {
    use atlas_engine::ZeroTestsReason::{MeasuredZero, NoCoverage, OutOfScope};
    let dir = scratch("coverage-combined");
    let data = Atlas::from_json(&std::fs::read_to_string(atlas(&dir)).unwrap()).unwrap();
    let function = |count: u64, file: &str, line: u32| {
        json!({"name": "_Z1fv", "count": count, "filenames": [file],
               "regions": [[line, 1, line, 9, count, 0, 0, 0]]})
    };
    let export = json!({"data": [{"files": [], "functions": [
        function(3, "/ws/src/store.cpp", 11), function(0, "/ws/src/main.cpp", 3)]}]});
    let unit = put(&dir, "unit.json", &export.to_string());
    let suite = put(&dir, "suite.json", r#"{"files": ["src/cache.cpp"]}"#);
    let specs = [("unit", unit), ("suite", suite)].map(|(id, p)| format!("{id}={}", p.display()));
    let (_, sidecar) = coverage(&dir, &specs, None, &["/ws"]);
    let files = ["src/cache.cpp", "src/main.cpp", "src/store.cpp"];
    assert_eq!(sidecar.observed_files, files);
    let engine = atlas_engine::Engine::new(&data).unwrap();
    let view = engine.view(0);
    for (id, tests, reason) in [
        ("app::kv::Store::get(const std::string &)", 1, None),
        ("app::kv::Store::put(int)", 0, Some(NoCoverage)),
        ("app::kv::Cache::get()", 1, None),
        ("app::main", 0, Some(MeasuredZero)),
        ("app::helper", 0, Some(OutOfScope)),
    ] {
        let r = atlas_engine::tests_for(&data, &view, &[id], Some(&sidecar));
        assert_eq!(
            (r.tests.len(), r.zero_tests_reason),
            (tests, reason),
            "{id}"
        );
    }
}

#[test]
fn coverage_refuses_missing_inputs_bad_specs_and_formats() {
    let dir = scratch("coverage-errors");
    atlas(&dir);
    let args = |tests: &[&str], format: &str, input: Option<PathBuf>| IngestCoverageArgs {
        atlas: dir.join("atlas-data.json"),
        tests: strings(tests),
        input,
        format: format.into(),
        strip_prefix: Vec::new(),
        out: dir.join("coverage.json"),
    };
    assert!(failed(run_ingest_coverage(args(&[], "auto", None))).contains("--test"));
    assert!(failed(run_ingest_coverage(args(&["no-equals"], "auto", None))).contains("no-equals"));
    assert!(failed(run_ingest_coverage(args(&["t=x.json"], "xml", None))).contains("xml"));
    let empty = put(&dir, "empty.info", "TN:\n");
    assert!(failed(run_ingest_coverage(args(&[], "auto", Some(empty)))).contains("SF"));
    let nothing = put(&dir, "nothing.json", "{}");
    assert!(failed(run_ingest_coverage(args(&[], "auto", Some(nothing)))).contains("files"));
    let generic = put(&dir, "generic.json", r#"{"functions": ["app::main"]}"#);
    let error = failed(run_ingest_coverage(args(&[], "llvm-cov", Some(generic))));
    assert!(error.contains("llvm-cov"), "{error}");
    assert!(!dir.join("coverage.json").exists());
}

#[test]
fn profile_from_perf_report_sums_rows_and_gives_ambiguous_overloads_nothing() {
    let dir = scratch("perf");
    atlas(&dir);
    let report = "\
# To display the perf.data header info, please use --header/--header-only options.
#
# Samples: 1K of event 'cycles'
# Overhead       Samples  Command  Shared Object  Symbol
# ........  ............  .......  .............  ......
#
    40.00%           400  app      app            [.] kv::Store::get(std::string const&) const
    25.00%           250  app      app            [.] kv::Store::put
    10.00%           100  app      libc.so.6      [.] __memmove_avx_unaligned_erms
     5.00%            50  app      app            [.] main
     2.50%            25  app      app            [.] kv::Store::get(std::string const&) const [clone .isra.0]
     1.00%            10  app      [kernel]       [k] do_syscall_64

";
    let out = dir.join("metrics.json");
    let (summary, sidecar) = profile(&dir, &put(&dir, "perf.txt", report), None, &out);
    let want = BTreeMap::from([
        (
            "app::kv::Store::get(const std::string &)".to_string(),
            pm(42.5, None, Some(425), false),
        ),
        ("app::main".to_string(), pm(5.0, None, Some(50), false)),
    ]);
    assert_eq!(sidecar.profile, want);
    assert_eq!(sidecar.profile_source.as_deref(), Some("perf"));
    let unmapped = strings(&["__memmove_avx_unaligned_erms", "do_syscall_64"]);
    let overloads = strings(&["kv::Store::put"]);
    assert_eq!(ambiguous(&sidecar.profile_stats), (1, overloads));
    assert_eq!(counts(sidecar.profile_stats), (6, 3, 2, unmapped));
    assert!(sidecar.history.is_empty() && sidecar.history_source.is_none());
    assert_eq!(summary["functions"], 2);

    // `perf report --children`: the share with callees first, then its own
    let children = "\
# Children      Self  Command  Shared Object  Symbol
    60.00%    12.00%  app      app            [.] main
    48.00%    40.00%  app      app            [.] kv::Store::get(std::string const&) const
";
    let (_, sidecar) = profile(&dir, &put(&dir, "children.txt", children), None, &out);
    let want = BTreeMap::from([
        (
            "app::kv::Store::get(const std::string &)".to_string(),
            pm(40.0, Some(48.0), None, false),
        ),
        ("app::main".to_string(), pm(12.0, Some(60.0), None, false)),
    ]);
    assert_eq!(sidecar.profile, want);
}

#[test]
fn profile_from_folded_stacks_counts_a_function_once_per_stack() {
    let dir = scratch("folded");
    rust_atlas(&dir);
    // recursion and a closure of `walk`, a trait method, a leaf outside the atlas
    let folded = "\
svc::main;svc::run;svc::walk;svc::walk;svc::walk::{{closure}}::h0123456789abcdef 30
svc::main;svc::run;<svc::store::MemStore as svc::store::Store>::get::hfedcba9876543210 50
svc::main;svc::run;core::fmt::write 20
";
    let out = dir.join("metrics.json");
    let (summary, sidecar) = profile(&dir, &put(&dir, "perf.folded", folded), None, &out);
    let want = BTreeMap::from([
        (
            "svc::run".to_string(),
            ProfileMetric {
                external_self_pct: Some(20.0),
                external_callees: callees(&[("core::fmt::write", 20.0)]),
                ..pm(0.0, Some(100.0), None, false)
            },
        ),
        (
            "svc::store::MemStore::get".to_string(),
            pm(50.0, Some(50.0), Some(50), false),
        ),
        (
            "svc::walk".to_string(),
            pm(30.0, Some(30.0), Some(30), false),
        ),
    ]);
    assert_eq!(sidecar.profile, want);
    assert_eq!(sidecar.profile_source.as_deref(), Some("folded"));
    // one record per different frame
    let unmapped = strings(&["core::fmt::write", "svc::main"]);
    assert_eq!(counts(sidecar.profile_stats), (6, 4, 2, unmapped));
    assert_eq!(summary["functions"], 3);
}

#[test]
fn profile_from_dhat_gives_the_bytes_to_the_first_atlas_function_above_the_allocator() {
    let dir = scratch("dhat");
    rust_atlas(&dir);
    let dhat = json!({
        "dhatFileVersion": 2, "mode": "rust-heap", "verb": "Allocated", "bklt": true,
        "pps": [
            {"tb": 300, "tbk": 3, "tl": 0, "mb": 300, "mbk": 3, "fs": [1, 2, 3, 4]},
            {"tb": 100, "tbk": 1, "tl": 0, "mb": 100, "mbk": 1, "fs": [1, 4]},
        ],
        "ftbl": [
            "[root]",
            "0x7ff600001000: alloc::alloc::alloc (/rustc/abc/library/alloc/src/alloc.rs:95:9)",
            "0x7ff600002000: alloc::raw_vec::RawVec<T,A>::try_allocate_in (/rustc/abc/library/alloc/src/raw_vec.rs:14:5)",
            // found by its line, inside the body, and by its name
            "0x7ff600003000: svc::store::{impl#0}::put (/build/ws/crates/svc/src/store.rs:14:9)",
            "0x7ff600004000: svc::run::h0123456789abcdef (C:\\elsewhere\\lib.rs:12:5)",
        ],
    });
    let out = dir.join("metrics.json");
    let input = put(&dir, "dhat-heap.json", &dhat.to_string());
    let (_, sidecar) = profile(&dir, &input, None, &out);
    let want = BTreeMap::from([
        (
            "svc::run".to_string(),
            pm(25.0, Some(100.0), Some(1), false),
        ),
        (
            "svc::store::MemStore::put".to_string(),
            pm(75.0, Some(75.0), Some(3), false),
        ),
    ]);
    assert_eq!(sidecar.profile, want);
    assert_eq!(sidecar.profile_source.as_deref(), Some("dhat"));
    let (total, mapped, ..) = counts(sidecar.profile_stats);
    assert_eq!((total, mapped), (4, 2));
}

#[test]
fn valgrind_dhat_climbs_allocators_and_distinguishes_cpp_overloads() {
    let dir = scratch("valgrind-dhat");
    atlas(&dir);
    let doc = json!({
        "dhatFileVersion": 2, "mode": "heap",
        "ftbl": [
            "[root]",
            "0x1: malloc (???:0)",
            "0x2: operator new(unsigned long) (in /usr/lib/libstdc++.so.6)",
            "0x3: kv::Store::put(int) (/work/my (debug)/src/store.cpp:25)",
            "0x4: kv::Store::put(double) (store.cpp:35)",
            "kv::Cache::get::{{closure}} (???:0:0)"
        ],
        "pps": [
            {"tb": 300, "tbk": 3, "gb": 80, "fs": [1, 2, 3, 5]},
            {"tb": 100, "tbk": 2, "gb": 40, "fs": [1, 4, 5]},
            {"tb": 50, "tbk": 1, "gb": 10, "fs": [2, 5]}
        ]
    });
    let input = put(&dir, "dhat.json", &doc.to_string());
    let (_, m) = profile(&dir, &input, None, &dir.join("out.json"));
    assert_eq!(m.memory.len(), 3);
    for (id, bytes, live, blocks) in [
        ("app::kv::Store::put(int)", 300, 80, 3),
        ("app::kv::Store::put(double)", 100, 40, 2),
        ("app::kv::Cache::get()", 50, 10, 1),
    ] {
        let row = &m.memory[id];
        assert_eq!(
            (row.alloc_bytes, row.peak_live_bytes, row.blocks),
            (bytes, Some(live), Some(blocks)),
            "{id}"
        );
    }
}

#[test]
fn dhat_frames_only_strip_addresses_and_recognized_locations() {
    for name in [
        "Foo::operator() (int)",
        "svc::walk",
        "0x: foo",
        "0xzz: foo",
        "label: foo",
        "f(a.cpp:12)",
        "f (a.cpp:12",
        "f (a.cpp:0)",
        "f (a.cpp:0:5)",
        "f (???:12)",
    ] {
        let at = dhat_frame(name);
        assert_eq!(at.function.as_deref(), Some(name));
        assert_eq!((at.file, at.line), (None, None));
    }
    for loc in [
        "in /lib/a.so",
        "within /lib/a.so",
        "???",
        "???:0",
        "???:0:0",
    ] {
        let at = dhat_frame(&format!("0XAb: foo ({loc})"));
        assert_eq!(at.function.as_deref(), Some("foo"));
        assert_eq!((at.file, at.line), (None, None));
    }
    let path = r"C:\Program Files (x86)\repo\src\a.cpp";
    for suffix in [":12", ":12:5"] {
        let at = dhat_frame(&format!("0x1: Foo::operator() (int) ({path}{suffix})"));
        assert_eq!(at.function.as_deref(), Some("Foo::operator() (int)"));
        assert_eq!((at.file.as_deref(), at.line), (Some(path), Some(12)));
    }
}

#[test]
fn profile_from_generic_json_replaces_the_profile_and_keeps_the_merged_history() {
    let dir = scratch("profile-json");
    atlas(&dir);
    let old = json!({
        "schema": METRICS_SCHEMA, "historySource": "git", "historyGranularity": "file",
        "history": {"src/store.cpp": {"commits": 3, "owners": ["alice"]}},
        "historyStats": {"totalRecords": 1, "mappedRecords": 1, "unmappedRecords": 0},
        "profile": {"app::main": {"selfPct": 99.0}},
    });
    let merged = put(&dir, "metrics.json", &old.to_string());
    let entries = json!({"entries": [
        {"id": "app::main", "selfPct": 5.5, "samples": 11},
        {"symbol": "cxx app kv::Store::get", "selfPct": 1.0, "totalPct": 2.0},
        {"file": "/build/ws/lib/util/helper.c", "line": 9, "selfPct": 0.5},
        {"function": "Store::put", "selfPct": 3.0},
        {"function": "ghost", "file": "src/ghost.cpp", "line": 1, "selfPct": 7.0},
    ]});
    let input = put(&dir, "profile.json", &entries.to_string());
    let (_, sidecar) = profile(&dir, &input, Some(merged.clone()), &merged);
    let want = BTreeMap::from([
        ("app::helper".to_string(), pm(0.5, None, None, false)),
        (
            "app::kv::Store::get(const std::string &)".to_string(),
            pm(1.0, Some(2.0), None, false),
        ),
        ("app::main".to_string(), pm(5.5, None, Some(11), false)),
    ]);
    assert_eq!(sidecar.profile, want);
    assert_eq!(sidecar.profile_source.as_deref(), Some("json"));
    assert_eq!(ambiguous(&sidecar.profile_stats).0, 1);
    assert_eq!(
        counts(sidecar.profile_stats),
        (5, 3, 1, strings(&["src/ghost.cpp:1 ghost"]))
    );
    let kept = BTreeMap::from([(
        "src/store.cpp".to_string(),
        hm(3, (0, 0), 0, None, &["alice"]),
    )]);
    assert_eq!(sidecar.history, kept);
    assert_eq!(sidecar.history_source.as_deref(), Some("git"));
    assert_eq!(counts(sidecar.history_stats), (1, 1, 0, Vec::new()));
}

#[test]
fn history_from_git_numstat_follows_renames_and_keeps_the_merged_profile() {
    let dir = scratch("git");
    atlas(&dir);
    let log = "\
commit 1111111111111111111111111111111111111111
Author: Alice Kim <alice@example.com>
Date:   2026-11-20 10:00:00 +0900

    tweak the store

5\t2\tsrc/store.cpp
-\t-\tassets/logo.png
3\t1\tsrc/{old_cache.cpp => cache.cpp}

commit 2222222222222222222222222222222222222222
Author: Bob Lee <bob@example.com>
Date:   2026-11-02 09:00:00 +0900

    start

10\t0\tsrc/store.cpp
4\t0\tlib/util/helper.c
1\t1\tdocs/main.cpp => src/main.cpp
";
    let old = json!({"schema": METRICS_SCHEMA, "profileSource": "perf",
                     "profile": {"app::main": {"selfPct": 9.0}},
                     "history": {"stale.c": {"commits": 1}}});
    let merge = put(&dir, "old-metrics.json", &old.to_string());
    let input = put(&dir, "git.log", log);
    let (summary, sidecar) = history(&dir, &input, "auto", &[], None, Some(merge));
    let (nov20, nov02) = (
        Some("2026-11-20 10:00:00 +0900"),
        Some("2026-11-02 09:00:00 +0900"),
    );
    let want = BTreeMap::from([
        (
            "lib/util/helper.c".to_string(),
            hm(1, (4, 0), 1, nov02, &[]),
        ),
        ("src/cache.cpp".to_string(), hm(1, (3, 1), 1, nov20, &[])),
        ("src/main.cpp".to_string(), hm(1, (1, 1), 1, nov02, &[])),
        ("src/store.cpp".to_string(), hm(2, (15, 2), 2, nov20, &[])),
    ]);
    assert_eq!(sidecar.history, want);
    assert_eq!(sidecar.history_source.as_deref(), Some("git"));
    assert_eq!(sidecar.history_granularity.as_deref(), Some("file"));
    assert_eq!(
        counts(sidecar.history_stats),
        (5, 4, 1, strings(&["assets/logo.png"]))
    );
    let kept = BTreeMap::from([("app::main".to_string(), pm(9.0, None, None, false))]);
    assert_eq!(
        (sidecar.profile, sidecar.profile_source.as_deref()),
        (kept, Some("perf"))
    );
    assert_eq!(summary["files"], 4);

    // `--format=COMMIT|%an|%ad` headers, saved as UTF-16 by Windows PowerShell
    let piped = "COMMIT|Carol|2026-12-01\n2\t0\tsrc/main.cpp\n\nCOMMIT|Dave|2026-11-28\n1\t1\tsrc/main.cpp\n";
    let utf16: Vec<u8> = [0xFF, 0xFE]
        .into_iter()
        .chain(piped.encode_utf16().flat_map(u16::to_le_bytes))
        .collect();
    let input = dir.join("piped.log");
    std::fs::write(&input, utf16).expect("write");
    let (_, sidecar) = history(&dir, &input, "git", &[], None, None);
    let want = BTreeMap::from([(
        "src/main.cpp".to_string(),
        hm(2, (3, 1), 2, Some("2026-12-01"), &[]),
    )]);
    assert_eq!(sidecar.history, want);
}

#[test]
fn history_from_p4_filelog() {
    let dir = scratch("p4");
    atlas(&dir);
    let filelog = "\
//depot/proj/src/store.cpp
... #3 change 1203 edit on 2026/11/30 by alice@alice-ws (text) 'fix get'
... #2 change 1100 edit on 2026/10/01 10:20:30 by bob@bob-ws (text) 'put'
... ... branch into //depot/rel/src/store.cpp#1
... #1 change 900 add on 2026/09/01 by alice@alice-ws (text) 'add'
//depot/proj/lib/util/helper.c
... #1 change 901 add on 2026/09/02 by carol (text) 'helper'
//depot/other/x.c
... #1 change 5 add on 2020/01/01 by dave@d (text) 'x'
";
    let input = put(&dir, "filelog.txt", filelog);
    let (summary, sidecar) = history(&dir, &input, "auto", &["//depot/proj/"], None, None);
    let want = BTreeMap::from([
        (
            "lib/util/helper.c".to_string(),
            hm(1, (0, 0), 1, Some("2026-09-02"), &[]),
        ),
        (
            "src/store.cpp".to_string(),
            hm(3, (0, 0), 2, Some("2026-11-30"), &[]),
        ),
    ]);
    assert_eq!(sidecar.history, want);
    assert_eq!(sidecar.history_source.as_deref(), Some("p4"));
    assert_eq!(
        counts(sidecar.history_stats),
        (3, 2, 1, strings(&["depot/other/x.c"]))
    );
    assert_eq!(summary["files"], 2);
}

#[test]
fn history_from_generic_json_with_owners_inherited_until_noparent() {
    let dir = scratch("owners");
    atlas(&dir);
    let repo = dir.join("repo");
    put(
        &repo,
        "OWNERS",
        "# everyone\nroot-owner@example.com\n\nper-file *.md=docs@example.com\n",
    );
    put(
        &repo,
        "src/OWNERS",
        "src-lead@example.com  # lead\nroot-owner@example.com\n",
    );
    put(
        &repo,
        "lib/util/OWNERS",
        "set noparent\nutil-owner@example.com\n",
    );
    let files = json!({"files": [
        {"file": "src/store.cpp", "commits": 4, "linesAdded": 40, "authors": 2,
         "lastChanged": "2026-12-01"},
        {"file": "vendor/zlib.c", "commits": 9},
    ]});
    let input = put(&dir, "history.json", &files.to_string());
    let (summary, sidecar) = history(&dir, &input, "auto", &[], Some(repo), None);
    let src = ["src-lead@example.com", "root-owner@example.com"];
    // files the log never touched still get their owners, without commits
    let want = BTreeMap::from([
        (
            "lib/util/helper.c".to_string(),
            hm(0, (0, 0), 0, None, &["util-owner@example.com"]),
        ),
        ("src/cache.cpp".to_string(), hm(0, (0, 0), 0, None, &src)),
        ("src/main.cpp".to_string(), hm(0, (0, 0), 0, None, &src)),
        (
            "src/store.cpp".to_string(),
            hm(4, (40, 0), 2, Some("2026-12-01"), &src),
        ),
    ]);
    assert_eq!(sidecar.history, want);
    assert_eq!(sidecar.history_source.as_deref(), Some("json"));
    assert_eq!(sidecar.history_granularity.as_deref(), Some("file"));
    assert_eq!(
        counts(sidecar.history_stats),
        (2, 1, 1, strings(&["vendor/zlib.c"]))
    );
    assert_eq!(summary["withOwners"], 4);
}

#[test]
fn skeleton_keeps_the_qualified_name_of_a_demangled_signature() {
    for (signature, want) in [
        ("void kv::Store::put(int)", "kv::Store::put"),
        ("kv::Store::get(std::string const&) const", "kv::Store::get"),
        (
            "std::vector<int, std::allocator<int> > kv::Lru<K, V>::keys() const &",
            "kv::Lru::keys",
        ),
        (
            "LruCache<std::string, std::shared_ptr<Entry>>::get(const std::string &)",
            "LruCache::get",
        ),
        (
            "kv::Less::operator()(int, int) const",
            "kv::Less::operator()",
        ),
        (
            "bool kv::operator<(kv::Key const&, kv::Key const&)",
            "kv::operator<",
        ),
        ("kv::Stream::operator<<(int)", "kv::Stream::operator<<"),
        ("kv::Ptr::operator->() const", "kv::Ptr::operator->"),
        (
            "void* kv::Pool::operator new(unsigned long)",
            "kv::Pool::operator new",
        ),
        ("kv::Flag::operator bool() const", "kv::Flag::operator bool"),
        ("(anonymous namespace)::helper(int)", "helper"),
        (
            "kv::Store::get(std::string const&) [clone .isra.0]",
            "kv::Store::get",
        ),
        ("main", "main"),
        // Rust: the hash, closures and `<T as Trait>`
        ("svc::run::h0123456789abcdef", "svc::run"),
        (
            "svc::walk::{{closure}}::{{closure}}::h0123456789abcdef",
            "svc::walk",
        ),
        ("svc::walk::{closure#0}", "svc::walk"),
        (
            "<svc::store::MemStore as svc::store::Store>::get::hfedcba9876543210",
            "svc::store::MemStore::get",
        ),
        (
            "<alloc::vec::Vec<T> as core::iter::FromIterator<T>>::from_iter",
            "alloc::vec::Vec::from_iter",
        ),
        (
            "<<svc::A as svc::Has>::Item as svc::Run>::run",
            "svc::A::Item::run",
        ),
        ("svc::hash_of", "svc::hash_of"),
    ] {
        assert_eq!(skeleton(signature), want, "{signature}");
    }
}

#[test]
fn monomorphized_frames_resolve_to_the_qualified_atlas_id() {
    let cases = [
        (
            "<grep_searcher::line_buffer::LineBuffer>::fill::<&mut encoding_rs_io::DecodeReaderBytes<std::fs::File, Vec<u8>>>",
            "grep_searcher::line_buffer::LineBuffer::fill",
        ),
        (
            "<pulldown_cmark::strings::CowStr>::from_replace_nuls::<&str>",
            "pulldown_cmark::strings::CowStr::from_replace_nuls",
        ),
        (
            "pulldown_cmark_escape::escape_html_scalar::<&mut pulldown_cmark_escape::IoWriter<Vec<u8>>>",
            "pulldown_cmark_escape::escape_html_scalar",
        ),
        ("<crate::Type<A, B>>::method::<C>", "crate::Type::method"),
        ("crate::Type::<T>::other", "crate::Type::other"),
        ("<alloc::vec::Vec<T> as Trait>::f", "alloc::vec::Vec::f"),
        ("kv::Stream::operator<<(int)", "kv::Stream::operator<<"),
        ("ns::A<int>::f", "ns::A::f"),
    ];
    let fixture = rust_atlas(&scratch("frame-ids"));
    let mut atlas = Atlas::from_json(&std::fs::read_to_string(fixture).unwrap()).unwrap();
    let template = atlas.base.functions[0].clone();
    for (i, (_, id)) in cases.iter().enumerate() {
        let name = id.rsplit("::").next().unwrap();
        // A second function with the same name makes lost qualifiers observable.
        for id in [id.to_string(), format!("other{i}::{name}")] {
            atlas.base.functions.push(Function {
                id,
                name: name.into(),
                ..template.clone()
            });
        }
    }
    let index = AtlasIndex::build(&atlas);
    for (frame, id) in cases {
        let ids: Vec<_> = index
            .resolve(frame)
            .into_iter()
            .map(|f| f.id.as_str())
            .collect();
        assert_eq!(ids, [id], "{frame}");
    }
}

#[test]
fn norm_path_strips_whole_folder_prefixes_and_leading_dots() {
    let strip = strings(&["/build/ws/", "C:\\src\\repo"]);
    for (raw, want) in [
        ("/build/ws/src/a.cpp", "src/a.cpp"),
        ("/build/ws2/src/a.cpp", "build/ws2/src/a.cpp"),
        ("C:\\src\\repo\\lib\\b.c", "lib/b.c"),
        ("./src/c.h", "src/c.h"),
        ("//depot/x.c", "depot/x.c"),
    ] {
        assert_eq!(norm_path(raw, &strip), want, "{raw}");
    }
}

#[test]
fn norm_path_collapses_paths_and_prefixes_without_crossing_roots() {
    let strip = strings(&["/tmp/../repo//.", r"C:\repo\build\.."]);
    for raw in [
        "/repo/build/../src/./store.cpp",
        r"C:\repo\build\..\src\store.cpp",
        "/../../repo///src//store.cpp",
        "C:/../../repo/src/store.cpp",
    ] {
        assert_eq!(norm_path(raw, &strip), "src/store.cpp", "{raw}");
    }
    assert_eq!(norm_path("../outside.cpp", &[]), "../outside.cpp");
    assert_eq!(norm_path("a/../../../b", &[]), "../../b");
    assert_eq!(norm_path("/repo/../repo2/a", &strip), "repo2/a");
}

#[test]
fn dhat_matches_only_unique_paths_lines_and_qualified_names() {
    let fixture = rust_atlas(&scratch("dhat-matching"));
    let mut atlas = Atlas::from_json(&std::fs::read_to_string(fixture).unwrap()).unwrap();
    let template = atlas.base.functions[0].clone();
    for (name, file) in [
        ("push", "crates/a/src/mcp/tools.rs"),
        ("other", "crates/b/src/mcp/tools.rs"),
        ("nested", "crates/svc/src/lib.rs"),
    ] {
        atlas.base.functions.push(Function {
            id: format!("svc::{name}"),
            name: name.into(),
            file: file.into(),
            ..template.clone()
        });
    }
    let ix = AtlasIndex::build(&atlas);
    let dhat = json!({
        "ftbl": [
            "0x1: ??? (svc\\src\\store.rs:13:1)",
            "0x2: ??? (src/mcp/tools.rs:12:1)",
            "0x3: alloc::vec::Vec::push (alloc/src/vec.rs:12:1)",
            "0x4: ??? (svc/src/lib.rs:12:1)",
            "0x5: svc::walk::{{closure}}::{{closure}}::h0123456789abcdef",
            "0x6: MemStore::get",
            "0x7: push",
        ],
        "pps": [
            {"tb": 10, "tbk": 1, "fs": [0, 5]},
            {"tb": 20, "tbk": 2, "fs": [1, 4]},
            {"tb": 30, "tbk": 3, "fs": [2, 4]},
            {"tb": 40, "tbk": 4, "fs": [3, 6, 5]},
        ],
    });
    let mut sidecar = MetricsSidecar::default();
    let roots = Roots::new(&atlas, &[], &[]).unwrap();
    merge_dhat(&mut sidecar, Path::new("heap.json"), &ix, &[], &roots, dhat).unwrap();
    assert_eq!(sidecar.memory.len(), 3);
    assert_eq!(sidecar.memory["svc::store::MemStore::put"].alloc_bytes, 10);
    assert_eq!(sidecar.memory["svc::walk"].alloc_bytes, 50);
    assert_eq!(sidecar.memory["svc::store::MemStore::get"].alloc_bytes, 40);
    let (total, mapped, ..) = counts(sidecar.memory_stats);
    assert_eq!((total, mapped), (7, 3));
}

#[test]
fn dhat_keeps_integer_counts_and_includes_unmapped_points_in_both_denominators() {
    let dir = scratch("dhat-precision");
    rust_atlas(&dir);
    let huge = (1u64 << 53) + 1;
    let dhat = json!({
        "dhatFileVersion": 2, "ftbl": ["svc::walk", "svc::run", "external::foo"],
        "pps": [
            {"tb": huge, "tbk": huge, "gb": huge, "fs": [0, 0, 1, 1]},
            {"tb": 2, "tbk": 1, "fs": [0, 1]},
            {"tb": (huge + 2) * 3, "tbk": 1, "gb": huge, "fs": [2]},
        ],
    });
    let input = put(&dir, "heap.json", &dhat.to_string());
    let (_, sidecar) = profile(&dir, &input, None, &dir.join("metrics.json"));
    let walk = &sidecar.memory["svc::walk"];
    assert_eq!(walk.alloc_bytes, huge + 2);
    assert_eq!(walk.blocks, Some(huge + 1));
    assert_eq!(walk.alloc_pct, 25.0);
    assert_eq!(walk.total_alloc_pct, Some(25.0));
    assert_eq!(walk.peak_live_bytes, Some(huge));
    assert_eq!(walk.peak_live_pct, Some(50.0));
    let run = &sidecar.memory["svc::run"];
    assert_eq!(run.total_alloc_pct, Some(25.0));
    assert_eq!(run.peak_live_bytes, Some(0));
    assert_eq!(
        sidecar.profile["svc::run"],
        pm(0.0, Some(25.0), None, false)
    );
    assert_eq!(sidecar.memory_stats, sidecar.profile_stats);
}

#[test]
fn dhat_distinguishes_missing_and_zero_global_peak_and_ignores_local_maxima() {
    let dir = scratch("dhat-peak");
    rust_atlas(&dir);
    for (bytes, peak, share) in [
        (0, None, 0.0),
        (150, Some(0), 100.0),
        (150, Some(12), 100.0),
    ] {
        let mut point = json!({"tb": bytes, "tbk": 1, "mb": 123, "fs": [0]});
        if let Some(n) = peak {
            point["gb"] = json!(n);
        }
        let dhat = json!({"dhatFileVersion": 2, "ftbl": ["svc::walk"], "pps": [point]});
        let input = put(&dir, "heap.json", &dhat.to_string());
        let (_, sidecar) = profile(&dir, &input, None, &dir.join("metrics.json"));
        let m = &sidecar.memory["svc::walk"];
        assert_eq!(m.alloc_pct, share);
        assert_eq!(m.total_alloc_pct, Some(share));
        assert_eq!(m.peak_live_bytes, peak);
        assert_eq!(
            m.peak_live_pct,
            peak.map(|n| if n == 0 { 0.0 } else { 100.0 })
        );
    }
}

#[test]
fn merging_dhat_and_perf_in_either_order_preserves_both_channels_and_history() {
    let dir = scratch("dhat-merge");
    rust_atlas(&dir);
    let old = json!({
        "schema": METRICS_SCHEMA, "historySource": "git", "historyGranularity": "file",
        "history": {"crates/svc/src/lib.rs": {"commits": 2}},
        "historyStats": {"totalRecords": 1, "mappedRecords": 1, "unmappedRecords": 0},
    });
    let legacy = put(&dir, "legacy.json", &old.to_string());
    let perf = put(&dir, "perf.txt", "40.00% 4 svc svc [.] svc::run");
    let dhat = json!({
        "dhatFileVersion": 2, "ftbl": ["svc::walk", "svc::run", "alloc::alloc::alloc"],
        "pps": [{"tb": 40, "tbk": 2, "gb": 10, "fs": [2, 0, 1]}],
    });
    let heap = put(&dir, "heap.json", &dhat.to_string());
    let out = dir.join("merged.json");
    let (_, cpu) = profile(&dir, &perf, Some(legacy.clone()), &out);
    assert!(!std::fs::read_to_string(&out).unwrap().contains("memory"));
    let (summary, cpu_first) = profile(&dir, &heap, Some(out.clone()), &out);
    let (_, memory) = profile(&dir, &heap, Some(legacy.clone()), &out);
    let (_, heap_first) = profile(&dir, &perf, Some(out.clone()), &out);
    assert_eq!(cpu_first, heap_first);
    assert_eq!(cpu_first.profile_source.as_deref(), Some("perf"));
    assert_eq!(cpu_first.profile, cpu.profile);
    assert_eq!(cpu_first.profile_stats, cpu.profile_stats);
    assert_eq!(cpu_first.memory_source.as_deref(), Some("dhat"));
    assert_eq!(cpu_first.memory, memory.memory);
    assert_eq!(cpu_first.memory_stats, memory.memory_stats);
    assert_eq!(summary["functions"], 2);
    assert_eq!(summary["stats"], json!(memory.memory_stats));
    assert_eq!(cpu_first.history, metrics(&legacy).history);
    assert_eq!(cpu_first.history_stats, metrics(&legacy).history_stats);
}

#[test]
fn strict_paths_prefer_exact_then_unique_suffix_and_reject_overloads() {
    let path = atlas(&scratch("strict-cpp"));
    let mut data = Atlas::from_json(&std::fs::read_to_string(path).unwrap()).unwrap();
    data.base.functions.push(Function {
        id: "app::other".into(),
        name: "other".into(),
        file: "other/src/store.cpp".into(),
        ..data.base.functions[0].clone()
    });
    let ix = AtlasIndex::build(&data);
    let find = |file: &str, line, function: &str| {
        let at = Locator {
            file: Some(file.into()),
            line: Some(line),
            function: Some(function.into()),
            ..Locator::default()
        };
        ix.find_strict(&at, &[]).map(|f| f.id.as_str())
    };
    let get = Some("app::kv::Store::get(const std::string &)");
    assert_eq!(find("src/store.cpp", 12, ""), get);
    assert_eq!(find("store.cpp", 12, ""), None);
    assert_eq!(find("util/helper.c", 8, ""), Some("app::helper"));
    assert_eq!(find("/repo/lib/util/helper.c", 8, ""), Some("app::helper"));
    assert_eq!(find("/repo/somelib/util/helper.c", 8, ""), None);
    assert_eq!(find("src/main.cpp", 4, "main"), None);
    assert_eq!(find("", 0, "kv::Store::get(std::string const&) const"), get);
    assert_eq!(find("", 0, "Store::put(int)"), None);
    assert_eq!(find("", 0, "kv::Store::put(double)"), None);
    assert_eq!(find("", 0, "helper"), None);
}

#[test]
fn strict_spans_require_a_unique_innermost_match_before_name_lookup() {
    let path = atlas(&scratch("strict-spans"));
    let mut data = Atlas::from_json(&std::fs::read_to_string(path).unwrap()).unwrap();
    data.base.functions.truncate(2);
    for (outer_end, inner_start, inner_end, line, want) in [
        (50, 20, 30, 25, Some("kv::inner")),
        (20, 10, 20, 15, None),
        (30, 25, 35, 27, None),
        (30, 25, 35, 40, Some("kv::outer")),
    ] {
        for (f, name, start, end) in [
            (0, "kv::outer", 10, outer_end),
            (1, "kv::inner", inner_start, inner_end),
        ] {
            let f = &mut data.base.functions[f];
            f.name = name.into();
            f.id = format!("app::{name}");
            f.line = start;
            f.end_line = Some(end);
        }
        let ix = AtlasIndex::build(&data);
        let at = dhat_frame(&format!("kv::outer (src/store.cpp:{line})"));
        assert_eq!(ix.find_strict(&at, &[]).map(|f| f.name.as_str()), want);
    }
}

#[test]
fn repeat_cpu_averages_missing_functions_and_sums_every_count() {
    let dir = scratch("multi-cpu");
    atlas(&dir);
    let perf = put(
        &dir,
        "perf",
        "80.0% 8 app x [.] main\n20.0% 2 app x [.] ghost",
    );
    let doc = json!({
        "nested":{"meta":{},"threads":[],"dhatFileVersion":2},
        "entries":[
            {"function":"Store::put","selfPct":10.0,"totalPct":20.0},
            {"id":"app::main","selfPct":10.0,"samples":1},
            {"function":"ghost","selfPct":10.0}
        ]
    });
    let input = put(&dir, "profile.json", &doc.to_string());
    let summary = done(run_ingest_profile(workloads(
        &dir,
        &[&perf, &input, &input],
    )));
    let m = metrics(&dir.join("out.json"));
    assert_eq!(summary["source"], "json+perf");
    assert_eq!(m.profile_source.as_deref(), Some("json+perf"));
    assert_eq!(
        m.profile["app::main"],
        pm(100.0 / 3.0, None, Some(10), false)
    );
    assert_eq!(m.profile.len(), 1);
    assert_eq!(ambiguous(&m.profile_stats), (2, strings(&["Store::put"])));
    assert_eq!(counts(m.profile_stats), (8, 3, 3, strings(&["ghost"])));
}

#[test]
fn repeat_dhat_averages_peaks_only_where_recorded_and_mirrors_after_merge() {
    let dir = scratch("multi-dhat");
    rust_atlas(&dir);
    let heap = |file, name, bytes, gb| {
        let doc = json!({
            "dhatFileVersion":2,"meta":{},"threads":[], "ftbl":[name],
            "pps":[{"tb":bytes,"tbk":2,"gb":gb,"fs":[0]}]
        });
        put(&dir, file, &doc.to_string())
    };
    let a = heap("a", "svc::walk", 100, Some(20));
    let b = heap("b", "svc::run", 10, None);
    let c = heap("c", "svc::walk", 200, Some(50));
    let d = heap("d", "std::io::write", 100, Some(30));
    let inputs = [&a as &Path, &b, &c, &d];
    let out = dir.join("out.json");
    let old = json!({"schema":METRICS_SCHEMA,"historySource":"git","history":{"crates/svc/src/lib.rs":{"commits":2}}});
    put(&dir, "out.json", &old.to_string());
    let merge = |files: &[&Path]| {
        let mut args = workloads(&dir, files);
        args.merge = Some(out.clone());
        done(run_ingest_profile(args));
        metrics(&out)
    };
    merge(&[&a]);
    let memory = merge(&inputs);
    assert_eq!(memory.memory_source.as_deref(), Some("dhat"));
    assert_eq!(memory.profile_source.as_deref(), Some("dhat"));
    let walk = &memory.memory["svc::walk"];
    assert_eq!(walk.alloc_bytes, 300);
    assert_eq!(walk.blocks, Some(4));
    assert_eq!(walk.peak_live_bytes, Some(50));
    assert_eq!(walk.peak_live_pct, Some(200.0 / 3.0));
    let run = &memory.memory["svc::run"];
    assert_eq!(
        (run.peak_live_bytes, run.peak_live_pct),
        (Some(0), Some(0.0))
    );
    assert_eq!(
        memory.profile["svc::walk"],
        pm(50.0, Some(50.0), Some(4), false)
    );
    assert_eq!(
        memory.profile["svc::run"],
        pm(25.0, Some(25.0), Some(2), false)
    );
    assert_eq!(memory.profile_stats, memory.memory_stats);
    assert_eq!(
        counts(memory.memory_stats),
        (4, 3, 1, strings(&["std::io::write"]))
    );
    let perf = put(&dir, "perf", "30% 3 app x [.] svc::run");
    let cpu = merge(&[&perf, &perf]);
    assert_eq!(cpu.profile["svc::run"], pm(30.0, None, Some(6), false));
    assert_eq!(cpu.memory, memory.memory);
    assert_eq!(cpu.history["crates/svc/src/lib.rs"].commits, 2);
    assert_eq!(merge(&inputs), cpu);
    for files in [[&perf as &Path, &a], [&a, &perf]] {
        let err = failed(run_ingest_profile(workloads(&dir, &files)));
        assert!(err.contains("dhat") && err.contains("CPU"), "{err}");
        assert_eq!(metrics(&out), cpu);
    }
}

fn gzip(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    use std::io::Write;
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder.write_all(bytes).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, encoder.finish().unwrap()).unwrap();
    path
}

fn workloads(dir: &Path, inputs: &[&Path]) -> IngestProfileArgs {
    use clap::{Args, FromArgMatches};
    let cmd = IngestProfileArgs::augment_args(clap::Command::new("ingest-profile"));
    let mut args = vec![
        dir.join("atlas-data.json"),
        "--out".into(),
        dir.join("out.json"),
    ];
    for path in inputs {
        args.extend(["--input".into(), path.to_path_buf()]);
    }
    let matches = cmd.no_binary_name(true).try_get_matches_from(args).unwrap();
    IngestProfileArgs::from_arg_matches(&matches).unwrap()
}

#[test]
fn firefox_v49_per_thread_paths_recursion_weights_and_gzip_boms() {
    let dir = scratch("firefox-v49");
    rust_atlas(&dir);
    let doc = json!({"meta":{"preprocessedProfileVersion":49}, "threads":[
        {
            "samples":{"stack":[3,0,1,2], "weight":[2,null,0,-5]},
            "stackTable":{"frame":[0,1,1,2], "prefix":[null,0,1,2]},
            "frameTable":{"func":[0,1,2],"line":[null,24,null],"address":[-1,-1,-1]},
            "funcTable":{"name":[0,1,2],"fileName":[3,3,null],"lineNumber":[10,10,null]},
            "stringArray":["entry","recursive","std::io::write","C:\\agent\\repo\\crates\\svc\\src\\lib.rs"]
        },
        {
            "samples":{"stack":[0]},
            "stackTable":{"frame":[0],"prefix":[null]},
            "frameTable":{"func":[0]},
            "funcTable":{"name":[0]},
            "stringArray":["external::work"]
        }
    ]});
    let text = doc.to_string();
    let utf16: Vec<_> = "\u{feff}"
        .encode_utf16()
        .chain(text.encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect();
    for input in [
        put(&dir, "v49.json", &text),
        gzip(&dir, "v49.json.gz", format!("\u{feff}{text}").as_bytes()),
        gzip(&dir, "utf16.dat", &utf16),
    ] {
        let (summary, m) = profile(&dir, &input, None, &dir.join("out.json"));
        assert_eq!(summary["source"], "firefox");
        assert_eq!(m.profile["svc::walk"], pm(50.0, Some(50.0), Some(1), false));
        assert_eq!(m.profile["svc::run"], pm(25.0, Some(75.0), Some(1), false));
        assert_eq!(
            counts(m.profile_stats),
            (4, 2, 2, strings(&["external::work", "std::io::write"]))
        );
    }
}

const UUID: &str = "01234567-89ab-cdef-0123-456789abcdef";

fn precog() -> Value {
    json!({
        "string_table":["std::io::write", "inlined", "/home/me/repo/crates/svc/src/lib.rs", "svc::run", "svc::store::MemStore::get"],
        "data":[{
            "debug_name":"prog", "debug_id":format!("{UUID}-10"), "code_id":"ab12",
            "known_addresses":[[64,1],[0,0],[70,0]],
            "symbol_table":[
                {"rva":0, "symbol":4},
                {"rva":60, "symbol":3, "frames":[
                    {"function":0, "file":null, "line":null},
                    {"function":1, "file":2, "line":24},
                    {"function":3}
                ]}
            ]
        }]
    })
}

fn raw_profile() -> Value {
    json!({
        "meta":{"preprocessedProfileVersion":49},
        "libs":[{"debugName":"prog","breakpadId":"0123456789ABCDEF0123456789ABCDEF10","codeId":"AB12"}],
        "threads":[{
            "samples":{"stack":[0,1]},
            "stackTable":{"frame":[0,1],"prefix":[null,null]},
            "frameTable":{"func":[0,1],"address":[64,70]},
            "funcTable":{"name":[0,1],"resource":[1,1]},
            "resourceTable":{"lib":[null,0]},
            "stringArray":["0x40","0x46"]
        }]
    })
}

#[test]
fn firefox_precog_uses_known_addresses_and_innermost_inline_frame() {
    let dir = scratch("precog");
    rust_atlas(&dir);
    let text = raw_profile().to_string();
    for (input, companion) in [
        (put(&dir, "foo.json", &text), "foo.syms.json"),
        (
            gzip(&dir, "bar.json.gz", text.as_bytes()),
            "bar.json.syms.json",
        ),
    ] {
        put(&dir, companion, &precog().to_string());
        let (_, m) = profile(&dir, &input, None, &dir.join("out.json"));
        assert_eq!(m.profile["svc::walk"], pm(50.0, Some(50.0), Some(1), false));
        assert_eq!(m.profile["svc::run"], pm(0.0, Some(50.0), None, false));
        assert_eq!(
            m.profile["svc::store::MemStore::get"],
            pm(50.0, Some(50.0), Some(1), false)
        );
    }
}

#[test]
fn firefox_precog_resolves_cpp_inline_frames_in_cmake_paths() {
    let dir = scratch("cpp-precog");
    atlas(&dir);
    let input = put(&dir, "cpp.json", &raw_profile().to_string());
    let mut syms = precog();
    syms["string_table"] = json!([
        "std::move",
        "kv::Store::put(int)",
        "/build/ws/build/../src/./store.cpp",
        "kv::Cache::get()",
        "kv::Store::get()"
    ]);
    put(&dir, "cpp.syms.json", &syms.to_string());
    let (_, m) = profile(&dir, &input, None, &dir.join("out.json"));
    assert_eq!(
        m.profile["app::kv::Store::put(int)"],
        pm(50.0, Some(50.0), Some(1), false)
    );
    assert_eq!(
        m.profile["app::kv::Cache::get()"],
        pm(0.0, Some(50.0), None, false)
    );
    assert_eq!(
        m.profile["app::kv::Store::get(const std::string &)"],
        pm(50.0, Some(50.0), Some(1), false)
    );
}

#[test]
fn firefox_table_transitions_are_independent() {
    let dir = scratch("firefox-transitions");
    rust_atlas(&dir);
    let mut doc = json!({
        "meta": {}, "libs":raw_profile()["libs"],
        "shared":{"stringArray":["entry","crates/svc/src/lib.rs","0x46"]},
        "threads":[{
            "samples":{"stack":[1]},
            "stackTable":{"frame":[0,1],"prefix":[null,0]},
            "frameTable":{"func":[0,1],"address":[-1,70]},
            "funcTable":{"name":[0,2],"fileName":[1,null],"lineNumber":[12,null],"resource":[-1,0]},
            "resourceTable":{"lib":[0]}
        }]
    });
    put(&dir, "transition.syms.json", &precog().to_string());
    for version in [56, 58, 60, 66, 70, 71] {
        doc["meta"]["preprocessedProfileVersion"] = json!(version);
        match version {
            58 => {
                doc["shared"]["sources"] = json!({"filename":[1]});
                doc["threads"][0]["funcTable"]["source"] = json!([0, null]);
                doc["threads"][0]["funcTable"]
                    .as_object_mut()
                    .unwrap()
                    .remove("fileName");
            }
            60 => {
                for key in ["stackTable", "frameTable", "funcTable", "resourceTable"] {
                    doc["shared"][key] = doc["threads"][0][key].take();
                }
            }
            66 => doc["shared"]["stackTable"] = json!({"frame":[0,1],"prefixOffset":[0,1]}),
            70 => {
                doc["shared"]["frameTable"]["lib"] = json!([-1, 0]);
                doc["shared"]["funcTable"]["resource"] = json!([-1, -1]);
            }
            71 => doc["shared"]["frameTable"]["flags"] = json!([0, 2]),
            _ => {}
        }
        let input = put(&dir, "transition.json", &doc.to_string());
        let (_, m) = profile(&dir, &input, None, &dir.join("out.json"));
        assert_eq!(
            m.profile["svc::run"],
            pm(0.0, Some(100.0), None, false),
            "v{version}"
        );
        assert_eq!(
            m.profile["svc::store::MemStore::get"],
            pm(100.0, Some(100.0), Some(1), false),
            "v{version}"
        );
    }
}

#[test]
fn firefox_v75_shared_offsets_flags_and_frame_library() {
    let dir = scratch("firefox-v75");
    rust_atlas(&dir);
    let doc = json!({
        "meta":{"preprocessedProfileVersion":75}, "libs":raw_profile()["libs"],
        "threads":[{"samples":{"stack":[3,2,4,5]}}],
        "shared":{
            "stringArray":["entry","0x40","label","/repo/crates/svc/src/lib.rs","0x0"],
            "sources":{"filename":[3]},
            "stackTable":{"frame":[0,1,2,1,3,4],"prefixOffset":[0,1,2,3,0,0]},
            "frameTable":{"func":[0,1,2,3,4], "flags":[0,2,0,16,2], "line":[0,0,0,24,0],
                          "address":[0,64,0,0,0],"lib":[0,0,0,0,null]},
            "funcTable":{"name":[0,1,2,2,4],"source":[0,0,0,0,0],"startLine":[10,0,24,10,0],
                         "resource":[0,0,0,0,0],"flags":[24,0,16,24,0]},
            "resourceTable":{"lib":[0]}
        }
    });
    let file = put(&dir, "main.json", &doc.to_string());
    put(&dir, "main.syms.json", &precog().to_string());
    let mut args = workloads(&dir, &[&file]);
    args.format = "firefox".into();
    done(run_ingest_profile(args));
    let m = metrics(&dir.join("out.json"));
    assert_eq!(m.profile.len(), 2);
    assert_eq!(m.profile["svc::walk"], pm(50.0, Some(50.0), Some(2), false));
    assert_eq!(m.profile["svc::run"], pm(25.0, Some(50.0), Some(1), false));
}

#[test]
fn firefox_unsymbolicated_or_wrong_build_needs_presymbolication() {
    let dir = scratch("precog-errors");
    rust_atlas(&dir);
    let input = put(&dir, "raw.json", &raw_profile().to_string());
    let check = || {
        let err = failed(run_ingest_profile(workloads(&dir, &[&input])));
        assert!(
            err.contains("--unstable-presymbolicate") && err.contains("--presymbolicate"),
            "{err}"
        );
    };
    check();
    for text in ["", "{}", r#"{"string_table":[],"data":[]}"#] {
        put(&dir, "raw.syms.json", text);
        check();
    }
    for id in [
        format!("{UUID}-1"),
        format!("{UUID}-0"),
        format!("{UUID}-100000000"),
        format!("{UUID}-g"),
        "bad".into(),
        String::new(),
    ] {
        let mut symbols = precog();
        symbols["data"][0]["debug_id"] = id.into();
        put(&dir, "raw.syms.json", &symbols.to_string());
        check();
    }
    assert!(!dir.join("out.json").exists());
}

#[test]
fn firefox_library_identity_requires_two_matching_ids_or_unique_name() {
    let mut doc = raw_profile();
    let mut syms = precog();
    let matched = |d: &Value, s: &Value| symbol_tables(d, s).contains_key(&0);
    doc["libs"][0]["breakpadId"] = json!("0123456789ABCDEF0123456789ABCDEF0");
    syms["data"][0]["debug_id"] = json!(UUID);
    assert!(matched(&doc, &syms));
    syms["data"][0]["debug_name"] = json!("other");
    assert!(!matched(&doc, &syms));
    syms["data"][0]["debug_name"] = json!("prog");
    for id in ["short", "0123456789ABCDEF0123456789ABCDEZ0"] {
        doc["libs"][0]["breakpadId"] = json!(id);
        syms["data"][0]["debug_id"] = json!(id);
        assert!(!matched(&doc, &syms));
    }
    doc["libs"][0]["breakpadId"] = Value::Null;
    syms["data"][0]["debug_id"] = json!(" ");
    assert!(matched(&doc, &syms));
    syms["data"][0]["code_id"] = json!("ab13");
    assert!(!matched(&doc, &syms));
    syms["data"][0]["code_id"] = Value::Null;
    assert!(!matched(&doc, &syms));
    doc["libs"][0]["codeId"] = Value::Null;
    assert!(matched(&doc, &syms));
    syms["data"][0]["code_id"] = json!(42);
    assert!(!matched(&doc, &syms));
    syms["data"][0]["code_id"] = Value::Null;
    syms["data"] = json!([syms["data"][0], syms["data"][0]]);
    assert!(!matched(&doc, &syms));
}

/// Ingests `input` with a `--format` and a `--root`, over an existing sidecar.
fn ingest(dir: &Path, input: &Path, format: &str, root: Option<&str>) -> Result<String, Failure> {
    let mut args = workloads(dir, &[input]);
    args.format = format.into();
    args.root = root.map(Into::into).into_iter().collect();
    args.merge = Some(args.out.clone());
    run_ingest_profile(args)
}

/// perf 4.18 right-aligns the command, so short ones make headers that start with spaces.
const PERF_SCRIPT: &str = "\
# ========
# captured on: Mon Dec 21 10:00:00 2026
# ========
#
             app  4242 [001]  1234.567890:     300000 cycles:u: 
\t          401136 kv::Store::get(std::string const&) const+0x1c (/build/ws/bin/app (deleted))
\t          401200 std::map<int, kv::Entry>::find(int const&) (inlined)
\t          401300 main+0x10 (/build/ws/bin/app)
\t    7f12a0b03493 __libc_start_main+0xf3 (/usr/lib64/libc-2.28.so)

long command 1.5  4243/4244  1234.600000: cpu-clock: 
\t          401400 helper+0x8 (/build/ws/bin/app)
\tffffffff810a1b2c [unknown] ([kernel.kallsyms])

             app  4242 [001]  1235.000000:     100000 cycles:u: 
\t          401136 kv::Cache::get()+0x2 (/build/ws/bin/app)
\t          401300 main+0x10 (/build/ws/bin/app)";

#[test]
fn perf_script_samples_match_the_same_folded_stacks() {
    let dir = scratch("perf-script");
    atlas(&dir);
    let folded = "\
__libc_start_main;main;std::map<int, kv::Entry>::find(int const&);kv::Store::get(std::string const&) const 300000
[unknown];helper 1
__libc_start_main;main;kv::Cache::get() 100000
";
    let stacks = perf_script(PERF_SCRIPT);
    let shape: Vec<_> = stacks
        .iter()
        .map(|(frames, period, n)| {
            let names: Vec<_> = frames.iter().map(Locator::label).collect();
            (names.join(";"), *period, *n)
        })
        .collect();
    // the last sample ends at the end of the file, without a blank line
    let want = [
        (
            "__libc_start_main;main;std::map<int, kv::Entry>::find(int const&);kv::Store::get(std::string const&) const",
            300000.0,
        ),
        ("[unknown];helper", 1.0),
        ("main;kv::Cache::get()", 100000.0),
    ];
    assert_eq!(shape, want.map(|(names, w)| (names.to_string(), w, 1)));

    let input = put(&dir, "script.txt", PERF_SCRIPT);
    let expected = put(&dir, "same.folded", folded);
    let out = dir.join("out.json");
    let shares = |m: &MetricsSidecar| -> Vec<_> {
        let share = |(id, m): (&String, &ProfileMetric)| (id.clone(), m.self_pct, m.total_pct);
        m.profile.iter().map(share).collect()
    };
    done(ingest(&dir, &expected, "folded", None));
    let want = metrics(&out);
    assert_eq!(want.profile.len(), 4);
    for format in ["auto", "perf", "perf-script"] {
        let summary = done(ingest(&dir, &input, format, None));
        assert_eq!(summary["source"], "perf-script", "{format}");
        let got = metrics(&out);
        assert_eq!(shares(&got), shares(&want), "{format}");
        assert_eq!(got.profile["app::helper"].samples, Some(1));
        assert_eq!(
            counts(got.profile_stats),
            counts(want.profile_stats.clone())
        );
    }
    // `--format perf` still reads `perf report --stdio`
    let report = put(&dir, "report.txt", "30.00% app app [.] main");
    let summary = done(ingest(&dir, &report, "perf", None));
    assert_eq!(summary["source"], "perf");
}

#[test]
fn perf_script_reads_single_line_fields() {
    let dir = scratch("perf-script-fields");
    atlas(&dir);
    let text = "\
 app 4242 10.000001:     30 cycles:ppp:           401136 kv::Cache::get()+0x4 (/build/ws/bin/app)
 app 4242 10.000002:     10 cycles:ppp:           401300 main+0x10 (/build/ws/bin/app)
";
    let input = put(&dir, "fields.txt", text);
    for format in ["auto", "perf"] {
        done(ingest(&dir, &input, format, None));
        let m = metrics(&dir.join("out.json"));
        let cache = &m.profile["app::kv::Cache::get()"];
        assert_eq!((cache.self_pct, cache.samples), (75.0, Some(1)));
        assert_eq!(m.profile["app::main"].self_pct, 25.0);
        assert_eq!(counts(m.profile_stats), (2, 2, 0, Vec::new()));
    }
    let err = failed(ingest(&dir, &input, "perf", Some("app::main")));
    assert!(
        err.contains("--root") && err.contains("perf record -g"),
        "{err}"
    );
}

#[test]
fn inputs_without_records_fail_and_keep_the_sidecar() {
    let dir = scratch("no-records");
    rust_atlas(&dir);
    let old = json!({"schema": METRICS_SCHEMA, "profile": {"svc::run": {"selfPct": 9.0}},
                     "history": {"crates/svc/src/lib.rs": {"commits": 2}}});
    let before = old.to_string();
    let out = put(&dir, "out.json", &before);
    let unchanged = || assert_eq!(std::fs::read_to_string(&out).unwrap(), before);

    for magic in ["PERFILE2", "PERFFILE"] {
        let bytes = [magic.as_bytes(), &[0xFF, 0, 0x68, 0]].concat();
        let raw = dir.join("perf.data");
        std::fs::write(&raw, &bytes).unwrap();
        for input in [raw, gzip(&dir, "perf.data.gz", &bytes)] {
            for format in ["auto", "perf", "json"] {
                let err = failed(ingest(&dir, &input, format, None));
                assert!(
                    err.contains("perf script -i perf.data")
                        && err.contains("perf report --stdio -i perf.data"),
                    "{err}"
                );
                unchanged();
            }
        }
    }

    let good = put(&dir, "good.folded", "svc::run;svc::walk 3\n");
    let dhat = r#"{"dhatFileVersion": 2, "pps": [], "ftbl": []}"#;
    let firefox = r#"{"meta": {}, "threads": []}"#;
    for (text, format) in [
        ("", "auto"),
        ("no profile here\n", "auto"),
        ("no profile here\n", "perf"),
        ("no profile here\n", "folded"),
        ("svc::run;svc::walk 0\n", "folded"),
        (r#"{"entries": []}"#, "json"),
        (dhat, "auto"),
        (firefox, "auto"),
    ] {
        let empty = put(&dir, "empty.txt", text);
        let err = failed(ingest(&dir, &empty, format, None));
        assert!(err.contains("레코드 0건"), "{format} {text}: {err}");
        unchanged();
        if format == "folded" {
            // one empty input fails the run, also after a good one
            let mut args = workloads(&dir, &[&good, &empty]);
            args.format = format.into();
            assert!(failed(run_ingest_profile(args)).contains("empty.txt"));
            unchanged();
        }
    }
    let err = failed(ingest(
        &dir,
        &good,
        "auto",
        Some("svc::store::MemStore::get"),
    ));
    assert!(err.contains("--root svc::store::MemStore::get"), "{err}");
    unchanged();

    // records that match no function are not an error
    let foreign = put(&dir, "foreign.folded", "a::b;c::d 5\n");
    done(ingest(&dir, &foreign, "auto", None));
    let m = metrics(&out);
    assert!(m.profile.is_empty());
    assert_eq!(m.history.len(), 1);
    assert_eq!(
        counts(m.profile_stats),
        (2, 0, 2, strings(&["a::b", "c::d"]))
    );
}

#[test]
fn root_names_one_function_or_command() {
    let dir = scratch("root-names");
    let mut atlas = Atlas::from_json(&std::fs::read_to_string(atlas(&dir)).unwrap()).unwrap();
    let mut command = atlas.base.commands[0].clone();
    for (id, label, root) in [
        ("cmd-help", "help", "app::helper"),
        ("cmd-dup-1", "dup", "app::helper"),
        ("cmd-dup-2", "dup", "app::main"),
        ("app::main", "shadowed", "app::helper"),
    ] {
        (command.id, command.label, command.root) = (id.into(), label.into(), root.into());
        atlas.base.commands.push(command.clone());
    }
    for (key, want) in [
        ("app::main", "app::main"),
        ("app", "app::main"),
        ("cmd-help", "app::helper"),
        ("help", "app::helper"),
        (
            "cxx app kv::Store::get",
            "app::kv::Store::get(const std::string &)",
        ),
        ("Cache::get", "app::kv::Cache::get()"),
    ] {
        assert_eq!(root_function(&atlas, key).unwrap(), want, "{key}");
    }
    for key in ["dup", "Store::put", "ghost"] {
        let err = root_function(&atlas, key).unwrap_err().to_string();
        assert!(err.contains(&format!("--root {key}")), "{err}");
    }
}

#[test]
fn root_cuts_folded_and_perf_script_stacks() {
    let dir = scratch("root-stacks");
    rust_atlas(&dir);
    let folded = "\
start;svc::run;svc::walk;svc::run;svc::store::MemStore::get 30
start;svc::run;svc::walk 10
start;svc::store::MemStore::put 60
";
    let script = "\
 svc 1 1.0: 30 cycles: 
\t10 svc::store::MemStore::get+0x1 (/svc)
\t11 svc::run+0x1 (/svc)
\t12 svc::walk+0x1 (/svc)
\t13 svc::run+0x1 (/svc)
\t14 start (/svc)

 svc 1 1.1: 10 cycles: 
\t12 svc::walk+0x1 (/svc)
\t13 svc::run+0x1 (/svc)
\t14 start (/svc)

 svc 1 1.2: 60 cycles: 
\t15 svc::store::MemStore::put+0x1 (/svc)
\t14 start (/svc)
";
    for (name, text) in [("a.folded", folded), ("a.script", script)] {
        let input = put(&dir, name, text);
        // the command id, and the function id
        for root in ["svc", "svc::run"] {
            done(ingest(&dir, &input, "auto", Some(root)));
            let m = metrics(&dir.join("out.json"));
            let share = |id: &str| (m.profile[id].self_pct, m.profile[id].total_pct);
            assert_eq!(m.profile.len(), 3, "{name}");
            assert_eq!(share("svc::run"), (0.0, Some(100.0)));
            assert_eq!(share("svc::walk"), (25.0, Some(100.0)));
            assert_eq!(share("svc::store::MemStore::get"), (75.0, Some(75.0)));
            // `start` and `put` are outside the root
            assert_eq!(counts(m.profile_stats), (3, 3, 0, Vec::new()));
        }
    }
    for (text, format) in [
        ("30% 3 app x [.] svc::run", "perf"),
        (r#"[{"id": "svc::run", "selfPct": 1.0}]"#, "json"),
    ] {
        let flat = put(&dir, "flat.txt", text);
        for format in ["auto", format] {
            let err = failed(ingest(&dir, &flat, format, Some("svc::run")));
            assert!(err.contains("--root") && err.contains("콜스택"), "{err}");
        }
    }
    let input = put(&dir, "a.folded", folded);
    let err = failed(ingest(&dir, &input, "auto", Some("ghost")));
    assert!(err.contains("--root ghost"), "{err}");
}

#[test]
fn root_cuts_firefox_samples() {
    let dir = scratch("root-firefox");
    rust_atlas(&dir);
    let doc = json!({"meta": {"preprocessedProfileVersion": 49}, "threads": [{
        // main > run > walk > run > get, main > run > walk, main > put
        "samples": {"stack": [4, 2, 5], "weight": [3, 1, 6]},
        "stackTable": {"frame": [0, 1, 2, 1, 3, 4], "prefix": [null, 0, 1, 2, 3, 0]},
        "frameTable": {"func": [0, 1, 2, 3, 4]},
        "funcTable": {"name": [0, 1, 2, 3, 4]},
        "stringArray": ["svc::main", "svc::run", "svc::walk", "svc::store::MemStore::get",
                        "svc::store::MemStore::put"],
    }]});
    let input = put(&dir, "firefox.json", &doc.to_string());
    done(ingest(&dir, &input, "auto", Some("svc::run")));
    let m = metrics(&dir.join("out.json"));
    let want = BTreeMap::from([
        ("svc::run".to_string(), pm(0.0, Some(100.0), None, false)),
        (
            "svc::store::MemStore::get".to_string(),
            pm(75.0, Some(75.0), Some(1), false),
        ),
        (
            "svc::walk".to_string(),
            pm(25.0, Some(100.0), Some(1), false),
        ),
    ]);
    assert_eq!(m.profile, want);
    assert_eq!(counts(m.profile_stats), (3, 3, 0, Vec::new()));
    let err = failed(ingest(
        &dir,
        &input,
        "auto",
        Some("svc::store::DiskStore::get"),
    ));
    assert!(err.contains("DiskStore::get에 맞는 스택 0건"), "{err}");
}

#[test]
fn dhat_v1_aps_and_root() {
    let dir = scratch("dhat-v1");
    rust_atlas(&dir);
    let doc = json!({
        "dhatFileVersion": 1, "cmd": "./svc", "pid": 7, "mi": 10, "ti": 20,
        "aps": [
            {"tb": 300, "tbk": 3, "tli": 9, "mb": 300, "mbk": 3, "gb": 200, "gbk": 2,
             "fs": [1, 2, 3, 2, 5]},
            {"tb": 100, "tbk": 1, "tli": 9, "mb": 100, "mbk": 1, "gb": 0, "gbk": 0, "fs": [1, 3, 2, 5]},
            {"tb": 600, "tbk": 6, "tli": 9, "mb": 600, "mbk": 6, "gb": 600, "gbk": 6, "fs": [1, 4, 5]},
        ],
        "ftbl": [
            "[root]",
            "0x483980B: malloc (vg_replace_malloc.c:309)",
            "0x401136: svc::run (lib.rs:12)",
            "0x401200: svc::walk (in /build/svc)",
            "0x401300: svc::store::MemStore::put (store.rs:12)",
            "0x401400: main (main.c:3)",
        ],
    });
    let input = put(&dir, "dhat.out.7", &doc.to_string());
    let memory = |root| {
        done(ingest(&dir, &input, "auto", root));
        let m = metrics(&dir.join("out.json"));
        let row = |(id, m): (&String, &atlas_engine::MemoryMetric)| {
            let live = (m.peak_live_bytes, m.peak_live_pct);
            let shares = (m.alloc_pct, m.total_alloc_pct);
            (id.clone(), m.alloc_bytes, m.blocks, live, shares)
        };
        let rows: Vec<_> = m.memory.iter().map(row).collect();
        (rows, counts(m.memory_stats))
    };
    let outside = ["main.c:3 main", "vg_replace_malloc.c:309 malloc"];
    let (rows, stats) = memory(None);
    let put_row = (
        "svc::store::MemStore::put".to_string(),
        600,
        Some(6),
        (Some(600), Some(75.0)),
        (60.0, Some(60.0)),
    );
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[1], put_row);
    assert_eq!(stats, (5, 3, 2, strings(&outside)));

    let (rows, stats) = memory(Some("svc"));
    let want = [
        (
            "svc::run".to_string(),
            300,
            Some(3),
            (Some(200), Some(100.0)),
            (75.0, Some(100.0)),
        ),
        (
            "svc::walk".to_string(),
            100,
            Some(1),
            (Some(0), Some(0.0)),
            (25.0, Some(100.0)),
        ),
    ];
    assert_eq!(rows, want);
    assert_eq!(stats, (3, 2, 1, strings(&outside[1..])));

    let err = failed(ingest(
        &dir,
        &input,
        "auto",
        Some("svc::store::DiskStore::get"),
    ));
    assert!(err.contains("DiskStore::get에 맞는 스택 0건"), "{err}");
    let bad = put(&dir, "bad.json", r#"{"dhatFileVersion": 1, "ftbl": []}"#);
    let err = failed(ingest(&dir, &bad, "auto", None));
    assert!(err.contains("'aps'") && err.contains("'pps'"), "{err}");
}

#[test]
fn history_from_git_decodes_quoted_paths_after_the_rename() {
    let log = r#"COMMIT|Alice|2026-12-01
1	0	"caf\303\251.cpp"
2	0	"src/\355\225\234\352\270\200.cpp"
3	0	old.cpp => "new\303\251.cpp"
4	0	"old\303\251.cpp" => plain.cpp
5	0	"{a\303\251.cpp" => "b}\303\251.cpp"
6	0	src/{a => b}/x.cpp
"#;
    let files = history_git(log, &[]);
    let added: Vec<_> = (files.iter())
        .map(|(path, (m, _))| (path.as_str(), m.lines_added))
        .collect();
    let want = BTreeMap::from([
        ("café.cpp", 1),
        ("src/한글.cpp", 2),
        ("newé.cpp", 3),
        ("plain.cpp", 4),
        ("b}é.cpp", 5),
        ("src/b/x.cpp", 6),
    ]);
    assert_eq!(added.into_iter().collect::<BTreeMap<_, _>>(), want);
}

#[test]
fn profile_never_overwrites_its_atlas_or_inputs() {
    let dir = scratch("protect");
    let data = atlas(&dir);
    let raw = put(&dir, "raw.folded", "main;Store::get 3\n");
    let merged = put(
        &dir,
        "m.json",
        &json!({"schema": METRICS_SCHEMA}).to_string(),
    );
    let run = |out: &Path, inputs: &[&Path], merge: Option<&Path>| {
        let mut args = workloads(&dir, inputs);
        args.out = out.into();
        args.merge = merge.map(Into::into);
        run_ingest_profile(args)
    };
    // the same file by another spelling
    let dotted = dir.join("out").join("..").join("raw.folded");
    for (out, inputs, merge) in [
        (&raw, vec![raw.as_path()], None),
        (&dotted, vec![raw.as_path()], None),
        (&data, vec![raw.as_path()], None),
        (&data, vec![raw.as_path()], Some(data.as_path())),
        (&merged, vec![&raw, &merged], Some(merged.as_path())),
    ] {
        let before = std::fs::read(out).ok();
        assert!(failed(run(out, &inputs, merge)).contains("--out"));
        assert_eq!(std::fs::read(out).ok(), before);
    }
    assert_eq!(
        std::fs::read_to_string(&raw).unwrap(),
        "main;Store::get 3\n"
    );
    done(run(&merged, &[&raw], Some(&merged)));
    assert!(metrics(&merged).profile.contains_key("app::main"));
}

#[test]
fn coverage_never_overwrites_its_atlas_or_inputs() {
    let dir = scratch("protect-coverage");
    let data = atlas(&dir);
    let trace = "SF:src/cache.cpp\nDA:6,1\nend_of_record\n";
    let tests = put(&dir, "tests.info", trace);
    let listed = put(&dir, "per-test/a.info", trace);
    let run = |out: &Path, tests: &[String], input: Option<&Path>| {
        run_ingest_coverage(IngestCoverageArgs {
            atlas: data.clone(),
            tests: tests.to_vec(),
            input: input.map(Into::into),
            format: "auto".into(),
            strip_prefix: Vec::new(),
            out: out.into(),
        })
    };
    let spec = [format!("t={}", tests.display())];
    let folder = dir.join("per-test");
    let dotted = dir.join("out").join("..").join("tests.info");
    for (out, specs, input) in [
        (&data, &spec[..], None),
        (&tests, &spec[..], None),
        (&dotted, &spec[..], None),
        (&tests, &[], Some(tests.as_path())),
        (&listed, &[], Some(folder.as_path())),
        (&listed, &spec[..], Some(folder.as_path())),
    ] {
        let before = std::fs::read(out).ok();
        assert!(failed(run(out, specs, input)).contains("--out"));
        assert_eq!(std::fs::read(out).ok(), before);
    }
    done(run(&dir.join("coverage.json"), &spec, Some(&folder)));
}

/// `init` of `b.c` is not the `init` of `a.c`, run or not.
#[test]
fn an_lcov_function_is_only_looked_for_in_its_file() {
    let dir = scratch("lcov-file");
    let data = atlas_of(
        &dir,
        &[
            ("app", "init", "a.c", 1, 9),
            ("app", "other", "b.c", 1, 9),
            ("app", "Pool::stop", "b.c", 20, 29),
            ("app", "stop", "a.c", 20, 29),
        ],
    );
    put(
        &dir,
        "atlas-data.json",
        &serde_json::to_string(&data).unwrap(),
    );
    for count in [1, 0] {
        let text = format!("SF:b.c\nFN:80,init\nFNDA:{count},init\nFNDA:1,stop\nend_of_record\n");
        let trace = put(&dir, "t.info", &text);
        let (_, sidecar) = coverage(&dir, &[], Some(trace), &[]);
        assert_eq!(sidecar.symbols, ["app::Pool::stop"]);
        assert_eq!(sidecar.measured_zero_symbols, strings(&[]));
        assert_eq!(sidecar.observed_files, ["b.c"]);
        assert_eq!(sidecar.unmapped_files, ["b.c"]);
        let stats = sidecar.stats.expect("stats");
        assert_eq!(stats.unmapped_records, count);
    }
}

/// A function of a file that the atlas does not have is none of the atlas, run or not.
#[test]
fn an_lcov_function_of_an_unknown_file_is_unmapped() {
    let dir = scratch("lcov-unknown");
    let data = atlas_of(&dir, &[("app", "init", "src/a.c", 1, 9)]);
    put(
        &dir,
        "atlas-data.json",
        &serde_json::to_string(&data).unwrap(),
    );
    for count in [1, 0] {
        let text = format!("SF:vendor/unindexed.c\nFN:80,init\nFNDA:{count},init\nend_of_record\n");
        let trace = put(&dir, "t.info", &text);
        let (_, sidecar) = coverage(&dir, &[], Some(trace), &[]);
        assert_eq!(sidecar.symbols, strings(&[]));
        assert_eq!(sidecar.measured_zero_symbols, strings(&[]));
        assert_eq!(sidecar.observed_files, strings(&[]));
        let stats = sidecar.stats.expect("stats");
        assert_eq!((stats.mapped_records, stats.unmapped_records), (0, count));
    }
}

/// The file written first, beside the output, is never one that is there: it may be an input.
#[test]
fn the_temporary_file_never_replaces_another() {
    let dir = scratch("temporary");
    let data = atlas(&dir);
    let trace = "SF:src/cache.cpp\nDA:6,1\nend_of_record\n";
    let pid = std::process::id();
    let input = put(&dir, &format!("coverage.tmp{pid}"), trace);
    let taken: Vec<PathBuf> = (0..500)
        .map(|n| put(&dir, &format!(".atlas-tmp.{pid}.{n}"), trace))
        .collect();
    let out = dir.join("coverage.json");
    let names = || {
        let entries = std::fs::read_dir(&dir).unwrap().flatten();
        entries.map(|e| e.file_name()).collect::<BTreeSet<_>>()
    };
    let mut expected = names();
    expected.insert("coverage.json".into());
    for _ in 0..2 {
        done(run_ingest_coverage(IngestCoverageArgs {
            atlas: data.clone(),
            tests: vec![
                format!("t={}", input.display()),
                format!("u={}", taken[0].display()),
            ],
            input: None,
            format: "auto".into(),
            strip_prefix: Vec::new(),
            out: out.clone(),
        }));
        for path in taken.iter().chain([&input]) {
            assert_eq!(std::fs::read_to_string(path).unwrap(), trace);
        }
        assert_eq!(names(), expected);
    }
    // nothing is left of one that fails
    std::fs::remove_file(&out).unwrap();
    std::fs::create_dir(&out).unwrap();
    assert!(write_atomic(&out, b"x").is_err());
    assert_eq!(names(), expected);
}

/// An output with the name the temporary file would get is published like any other.
#[test]
fn an_output_named_like_the_temporary_file_stays() {
    let dir = scratch("temporary-name");
    // the numbers go on, also for the tests beside this one: more than one try to meet the next
    for round in 0..50 {
        let name = |n: usize| dir.join(format!(".atlas-tmp.{}.{n}", std::process::id()));
        let next = || {
            let tmp = StagedSet::default().reserve(&dir.join("probe")).unwrap();
            let number = tmp.extension().unwrap().to_str().unwrap();
            number.parse::<usize>().unwrap() + 1
        };
        let text = format!("round {round}");
        let out = name(next());
        write_atomic(&out, text.as_bytes()).unwrap();
        assert_eq!(std::fs::read_to_string(&out).unwrap(), text);

        // nor is it the name of another output of the set
        let (first, second) = (name(next() + 1), dir.join("second"));
        let mut staged = StagedSet::default();
        staged.bytes(&first, b"first").unwrap();
        staged.bytes(&second, b"second").unwrap();
        staged.commit().unwrap();
        assert_eq!(std::fs::read(&first).unwrap(), b"first");
        assert_eq!(std::fs::read(&second).unwrap(), b"second");
        for path in [out, first, second] {
            std::fs::remove_file(path).unwrap();
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    }
}

/// An export without regions still says which files a function is in and whether it ran.
#[test]
fn an_llvm_function_without_regions_keeps_its_name_and_files() {
    let dir = scratch("llvm-regions");
    atlas(&dir);
    for more in [json!({}), json!({"regions": null}), json!({"regions": []})] {
        let function = |name: &str, count: u64, files: &[&str]| {
            let mut f = json!({"name": name, "count": count, "filenames": files});
            f.as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            f
        };
        let functions = json!([
            function("helper", 2, &["lib/util/helper.c", "src/main.cpp"]),
            function("Cache::get", 0, &["src/cache.cpp"]),
        ]);
        for doc in [
            json!({"data": [{"functions": functions}]}),
            json!({"functions": functions}),
        ] {
            let input = put(&dir, "export.json", &doc.to_string());
            let (_, sidecar) = coverage(&dir, &[], Some(input), &[]);
            assert_eq!(sidecar.symbols, ["app::helper"], "{doc}");
            assert_eq!(sidecar.measured_zero_symbols, ["app::kv::Cache::get()"]);
            let files = ["lib/util/helper.c", "src/cache.cpp", "src/main.cpp"];
            assert_eq!(sidecar.observed_files, files);
        }
    }
}

/// The shares of `perf report` and of a JSON are rounded before they are read.
#[test]
fn shares_that_inputs_rounded_do_not_exceed_the_whole() {
    let dir = scratch("mixed-overshoot");
    let names = ["a", "b", "c", "d", "e", "f"];
    atlas_of(&dir, &names.map(|name| ("app", name, "a.cpp", 1, 1)));
    let external = put(&dir, "external.folded", "a;other::leaf 5\n");
    let rows = names.map(|name| format!("16.67% 1 app x [.] {name}\n"));
    let perf = put(&dir, "perf", &rows.concat());
    let entry = |name: &str, pct: f64| json!({"function": name, "selfPct": pct});
    let rounded = json!(names.map(|name| entry(name, 16.67)));
    let rounded = put(&dir, "rounded.json", &rounded.to_string());
    // each of a whole of its own
    let threads = json!([entry("a", 100.0), entry("b", 100.0), entry("c", 40.0)]);
    let threads = put(&dir, "threads.json", &threads.to_string());
    for inputs in [
        vec![&external, &perf],
        vec![&perf],
        vec![&rounded],
        vec![&external, &rounded, &perf],
        vec![&threads],
        vec![&threads, &external],
    ] {
        let paths: Vec<&Path> = inputs.iter().map(|p| p.as_path()).collect();
        done(run_ingest_profile(workloads(&dir, &paths)));
        let m = metrics(&dir.join("out.json"));
        let whole = |m: &ProfileMetric| m.self_pct + m.external_self_pct.unwrap_or(0.0);
        let sum: f64 = m.profile.values().map(whole).sum();
        assert!(sum <= 100.0_f64.next_up(), "{sum} {inputs:?}");
        assert!(sum > 100.0 - 1e-9, "{sum} {inputs:?}");
        assert!(m.profile.values().all(|m| m.self_pct >= 0.0));
    }

    // the 240% of the one weigh as much as the 100% of the other
    done(run_ingest_profile(workloads(&dir, &[&threads, &external])));
    let m = metrics(&dir.join("out.json"));
    assert_eq!(m.profile.len(), 3);
    let own = [("a", 125.0 / 6.0), ("b", 125.0 / 6.0), ("c", 50.0 / 6.0)];
    for (name, pct) in own {
        let got = m.profile[&format!("app::{name}")].self_pct;
        assert!((got - pct).abs() < 1e-9, "{name}: {got}");
    }
    let own: f64 = m.profile.values().map(|m| m.self_pct).sum();
    assert!((own - 50.0).abs() < 1e-9, "{own}");
    let external = |name: &str| m.profile[&format!("app::{name}")].external_self_pct;
    assert!((external("a").unwrap() - 50.0).abs() < 1e-9);
    assert_eq!((external("b"), external("c")), (None, None));
}

/// An atlas of functions given as `(crate, name, file, first line, last line)`; the id is the crate
/// and the name, with `#n` for the nth function that would repeat an id.
fn atlas_of(dir: &Path, functions: &[(&str, &str, &str, u32, u32)]) -> Atlas {
    let mut data = Atlas::from_json(&std::fs::read_to_string(atlas(dir)).unwrap()).unwrap();
    let template = data.base.functions.pop().unwrap();
    let library = data.crates.pop().unwrap();
    data.base.functions.clear();
    for (krate, name, file, line, end) in functions {
        let mut id = format!("{krate}::{name}");
        let same = data
            .base
            .functions
            .iter()
            .filter(|f| f.name == *name && f.krate == *krate);
        let n = same.count();
        if n > 0 {
            id = format!("{id}#{n}");
        }
        if !data.crates.iter().any(|c| c.id == *krate) {
            let mut c = library.clone();
            (c.id, c.name) = (krate.to_string(), krate.to_string());
            data.crates.push(c);
        }
        data.base.functions.push(Function {
            id,
            krate: krate.to_string(),
            name: name.to_string(),
            file: file.to_string(),
            line: *line,
            end_line: Some(*end),
            symbol: None,
            ..template.clone()
        });
    }
    data.base.commands[0].root = data.base.functions[0].id.clone();
    std::fs::write(
        dir.join("atlas-data.json"),
        serde_json::to_string(&data).unwrap(),
    )
    .unwrap();
    data
}

fn self_sum(m: &MetricsSidecar) -> f64 {
    m.profile.values().map(|m| m.self_pct).sum()
}

#[test]
fn a_library_method_never_spreads_over_repository_methods_of_its_name() {
    let dir = scratch("find-spread");
    atlas_of(
        &dir,
        &[
            ("app", "A::find", "a.cpp", 1, 9),
            ("app", "B::find", "b.cpp", 1, 9),
            ("app", "C::find", "c.cpp", 1, 9),
            ("app", "D::lookup", "d.cpp", 1, 9),
        ],
    );
    let library = "std::_Rb_tree<int, std::pair<int const, int> >::find(int const&)";
    let folded = format!("D::lookup 100\n{library} 100\n");
    let report = format!(
        "50.00%  100  app  app             [.] D::lookup\n50.00%  100  app  libstdc++.so.6  [.] {library}\n"
    );
    for (name, text) in [("folded", folded), ("perf", report)] {
        let input = put(&dir, name, &text);
        done(ingest(&dir, &input, name, None));
        let m = metrics(&dir.join("out.json"));
        assert_eq!(m.profile.len(), 1, "{name}");
        assert_eq!(m.profile["app::D::lookup"].self_pct, 50.0);
        assert!(self_sum(&m) <= 100.0 + 1e-6);
        assert_eq!(ambiguous(&m.profile_stats).0, 0);
        assert_eq!(
            counts(m.profile_stats),
            (2, 1, 1, vec![library.to_string()])
        );
    }
    // the bare name does match all three, so it counts for none
    let input = put(&dir, "bare.folded", "D::lookup;find 100\n");
    done(ingest(&dir, &input, "auto", None));
    let m = metrics(&dir.join("out.json"));
    assert_eq!(m.profile.len(), 1);
    assert_eq!(
        m.profile["app::D::lookup"],
        pm(0.0, Some(100.0), None, false)
    );
    assert_eq!(ambiguous(&m.profile_stats), (1, strings(&["find"])));
}

#[test]
fn identical_statics_are_ambiguous_until_the_file_or_object_tells_them_apart() {
    let dir = scratch("statics");
    let files: Vec<_> = (0..6).map(|i| format!("src/{i}/util.c")).collect();
    let crates = ["app", "foo", "bar-x", "a", "b", "c"];
    let functions: Vec<_> = crates
        .iter()
        .zip(&files)
        .map(|(krate, file)| (*krate, "clamp", file.as_str(), 5, 9))
        .collect();
    let data = atlas_of(&dir, &functions);
    let input = put(&dir, "s.folded", "x::y;clamp 7\n");
    done(ingest(&dir, &input, "auto", None));
    let m = metrics(&dir.join("out.json"));
    assert!(m.profile.is_empty());
    assert_eq!(ambiguous(&m.profile_stats), (1, strings(&["clamp"])));

    let ix = AtlasIndex::build(&data);
    let find = |file: Option<&str>, object: Option<&str>| -> Vec<&str> {
        let at = Locator {
            function: Some("clamp".into()),
            file: file.map(Into::into),
            object: object.map(Into::into),
            ..Locator::default()
        };
        ix.find(&at, &[]).iter().map(|f| f.krate.as_str()).collect()
    };
    assert_eq!(find(Some("src/2/util.c"), None), ["bar-x"]);
    assert_eq!(find(Some("/build/src/1/util.c"), None), ["foo"]);
    assert_eq!(find(Some("util.c"), None).len(), 6);
    for (object, want) in [
        ("/opt/my app (x86)/libfoo.so.1", "foo"),
        ("/x/libbar_x.so (deleted)", "bar-x"),
        ("app", "app"),
        (r"C:\out\app.exe", "app"),
    ] {
        assert_eq!(find(None, Some(object)), [want], "{object}");
    }
    for object in ["[kernel]", "/lib/libc.so.6", "libother.so", "[app]"] {
        assert_eq!(find(None, Some(object)).len(), 6, "{object}");
    }
}

#[test]
fn functions_on_one_line_tie_until_the_name_or_object_decides() {
    let dir = scratch("one-line");
    let data = atlas_of(
        &dir,
        &[
            ("foo", "P::x", "p.h", 4, 4),
            ("foo", "P::y", "p.h", 4, 4),
            ("bar", "P::y", "p.h", 4, 4),
            ("foo", "P", "p.h", 1, 9),
        ],
    );
    let ix = AtlasIndex::build(&data);
    let find = |function: Option<&str>, object: Option<&str>| -> Vec<&str> {
        let at = Locator {
            file: Some("p.h".into()),
            line: Some(4),
            function: function.map(Into::into),
            object: object.map(Into::into),
            ..Locator::default()
        };
        ix.find(&at, &[]).iter().map(|f| f.id.as_str()).collect()
    };
    assert_eq!(find(None, None), ["foo::P::x", "foo::P::y", "bar::P::y"]);
    assert_eq!(find(Some("P::x() const"), None), ["foo::P::x"]);
    assert_eq!(find(Some("P::y()"), None), ["foo::P::y", "bar::P::y"]);
    assert_eq!(find(Some("P::y()"), Some("libbar.so")), ["bar::P::y"]);
    let input = json!([{"file": "p.h", "line": 4, "selfPct": 60.0}, {"file": "p.h", "line": 2, "selfPct": 40.0}]);
    let input = put(&dir, "lines.json", &input.to_string());
    done(ingest(&dir, &input, "auto", None));
    let m = metrics(&dir.join("out.json"));
    assert_eq!(m.profile.len(), 1);
    assert_eq!(m.profile["foo::P"].self_pct, 40.0);
    assert_eq!(ambiguous(&m.profile_stats), (1, strings(&["p.h:4"])));
}

#[test]
fn duplicate_symbols_are_kept_as_a_tie() {
    let dir = scratch("symbols");
    let mut data = atlas_of(&dir, &[("a", "f", "a.c", 1, 2), ("b", "g", "b.c", 1, 2)]);
    for f in &mut data.base.functions {
        f.symbol = Some("sym".into());
    }
    let ix = AtlasIndex::build(&data);
    assert_eq!(ix.resolve("sym").len(), 2);
}

#[test]
fn perf_script_objects_and_source_lines_reach_the_match() {
    let dir = scratch("perf-objects");
    atlas_of(
        &dir,
        &[
            ("foo", "init", "foo/init.c", 1, 9),
            ("bar", "init", "bar/init.c", 1, 9),
            ("bar", "Q::a", "bar/q.h", 3, 3),
            ("bar", "Q::b", "bar/q.h", 3, 3),
        ],
    );
    // one name in two libraries, whose folders have spaces and nested parentheses
    let script = "\
 app 1 1.0: 10 cycles:
\t10 init+0x1 (/opt/my (old (v1)) dir/libfoo.so.1)

 app 1 1.1: 30 cycles:
\t11 init+0x1 (/opt/my dir/libbar.so (deleted))

 app 1 1.2: 60 cycles:
\t12 Q::b+0x1 (/opt/my dir/libbar.so)
  bar/q.h:3 (discriminator 2)
\t13 init (inlined)
  ??:0
";
    let stacks = perf_script(script);
    assert_eq!(
        stacks[0].0[0].object.as_deref(),
        Some("/opt/my (old (v1)) dir/libfoo.so.1")
    );
    let q = &stacks[2].0[1];
    assert_eq!((q.file.as_deref(), q.line), (Some("bar/q.h"), Some(3)));
    let inlined = &stacks[2].0[0];
    assert_eq!((&inlined.object, &inlined.file), (&None, &None));

    let input = put(&dir, "a.script", script);
    done(ingest(&dir, &input, "auto", None));
    let m = metrics(&dir.join("out.json"));
    let own = |id: &str| m.profile[id].self_pct;
    assert_eq!(m.profile.len(), 3);
    assert_eq!(own("foo::init"), 10.0);
    assert_eq!(own("bar::init"), 30.0);
    assert_eq!(own("bar::Q::b"), 60.0);
    // the inlined frame has no object, so it stays a tie of its own
    assert_eq!(ambiguous(&m.profile_stats), (1, strings(&["init"])));
    assert_eq!(counts(m.profile_stats), (4, 3, 0, Vec::new()));
    // the cut to a root tells the two apart as well
    done(ingest(&dir, &input, "auto", Some("bar::init")));
    let m = metrics(&dir.join("out.json"));
    assert_eq!(m.profile.len(), 1);
    assert_eq!(m.profile["bar::init"].self_pct, 100.0);
    let report = "\
    70.00%  7  my app   /opt/my dir/libfoo.so.1  [.] init
    30.00%  3  my app   /opt/my dir/libbar.so    [.] init
";
    done(ingest(&dir, &put(&dir, "r.txt", report), "perf", None));
    let m = metrics(&dir.join("out.json"));
    assert_eq!(m.profile["foo::init"].self_pct, 70.0);
    assert_eq!(m.profile["bar::init"].self_pct, 30.0);
}

#[test]
fn stack_shares_divide_once_and_keep_unmatched_samples_in_the_whole() {
    let dir = scratch("single-division");
    rust_atlas(&dir);
    // 1/49 rounds, so 49 divided shares do not add up to 100 exactly
    let mut folded = "svc::run;svc::walk 1\n".repeat(49);
    let input = put(&dir, "a.folded", &folded);
    done(ingest(&dir, &input, "auto", None));
    let m = metrics(&dir.join("out.json"));
    assert_eq!(
        m.profile["svc::walk"],
        pm(100.0, Some(100.0), Some(49), false)
    );
    folded.push_str("svc::run;other::leaf 49\nsvc::run;get 98\n");
    let input = put(&dir, "b.folded", &folded);
    done(ingest(&dir, &input, "auto", None));
    let m = metrics(&dir.join("out.json"));
    assert_eq!(m.profile["svc::walk"].self_pct, 25.0);
    assert_eq!(m.profile["svc::run"].total_pct, Some(100.0));
    assert_eq!(self_sum(&m), 25.0);
    assert_eq!(ambiguous(&m.profile_stats), (1, strings(&["get"])));
}

#[test]
fn an_external_leaf_counts_for_its_nearest_caller_unless_a_frame_is_ambiguous() {
    let dir = scratch("external-leaf");
    rust_atlas(&dir);
    // two methods are named `get`
    let folded = "\
svc::run;svc::walk;ext::mid;ext::leaf 40
svc::run;get;ext::leaf 20
svc::run;get 10
svc::run;svc::walk 30
";
    let one = put(&dir, "one.folded", folded);
    done(ingest(&dir, &one, "auto", None));
    let m = metrics(&dir.join("out.json"));
    let external = |pct: f64, m: ProfileMetric| ProfileMetric {
        external_self_pct: Some(pct),
        external_callees: callees(&[("ext::leaf", pct)]),
        ..m
    };
    // the leaf under the tie is named for no caller either
    let run = pm(0.0, Some(100.0), None, false);
    assert!(run.external_callees.is_empty());
    assert_eq!(m.profile["svc::run"], run);
    let walk = pm(30.0, Some(70.0), Some(30), false);
    assert_eq!(m.profile["svc::walk"], external(40.0, walk));

    // averaged like the other shares
    let two = put(&dir, "two.folded", "svc::run;svc::walk 1\n");
    done(run_ingest_profile(workloads(&dir, &[&one, &two])));
    let m = metrics(&dir.join("out.json"));
    assert_eq!(m.profile["svc::run"], run);
    let walk = pm(65.0, Some(85.0), Some(31), false);
    assert_eq!(m.profile["svc::walk"], external(20.0, walk));
}

#[test]
fn the_three_largest_external_leaves_are_named_by_share_then_by_name() {
    let dir = scratch("external-top");
    rust_atlas(&dir);
    // weights of 128 in all, whose shares are exact
    let folded = "\
svc::run;ext::d 8
svc::run;ext::c 16
svc::run;ext::b 16
svc::run;ext::a 4
svc::run;ext::e 32
svc::run;svc::walk 52
";
    done(ingest(&dir, &put(&dir, "a.folded", folded), "auto", None));
    let m = metrics(&dir.join("out.json"));
    let run = &m.profile["svc::run"];
    assert_eq!(run.external_self_pct, Some(59.375));
    let want = callees(&[("ext::e", 25.0), ("ext::b", 12.5), ("ext::c", 12.5)]);
    assert_eq!(run.external_callees, want);

    // written under the caller only, and not at all for a function that has none
    let text = std::fs::read_to_string(dir.join("out.json")).unwrap();
    let doc: Value = serde_json::from_str(&text).unwrap();
    let leaf = json!({"symbol": "ext::e", "pct": 25.0});
    assert_eq!(doc["profile"]["svc::run"]["externalCallees"][0], leaf);
    assert_eq!(doc["profile"]["svc::walk"]["selfPct"], 40.625);
    assert_eq!(text.matches("externalCallees").count(), 1, "{text}");
}

#[test]
fn external_leaves_are_ranked_after_the_average_over_the_inputs() {
    let dir = scratch("external-average");
    rust_atlas(&dir);
    // `ext::d` is the fourth of the first input and the first of the second
    let one = "\
svc::run;ext::a 32
svc::run;ext::b 24
svc::run;ext::c 16
svc::run;ext::d 8
svc::run;svc::walk 48
";
    let two = "\
svc::run;ext::d 64
svc::run;ext::a 8
svc::run;svc::walk 56
";
    let (one, two) = (put(&dir, "one.folded", one), put(&dir, "two.folded", two));
    done(run_ingest_profile(workloads(&dir, &[&one, &two])));
    let m = metrics(&dir.join("out.json"));
    let run = &m.profile["svc::run"];
    assert_eq!(run.external_self_pct, Some(59.375));
    let want = callees(&[("ext::d", 28.125), ("ext::a", 15.625), ("ext::b", 9.375)]);
    assert_eq!(run.external_callees, want);
}

#[test]
fn an_external_leaf_goes_by_its_bare_name_of_at_most_120_bytes() {
    let named = |function: &str| {
        external_symbol(&Locator {
            function: Some(function.into()),
            ..Locator::default()
        })
    };
    for (function, want) in [
        (
            "std::vector<int, std::allocator<int> >::push_back(int const&)",
            "std::vector::push_back",
        ),
        (
            "void std::vector<kv::Entry>::push_back(kv::Entry&&) [clone .cold]",
            "std::vector::push_back",
        ),
        (
            "__memmove_avx_unaligned_erms",
            "__memmove_avx_unaligned_erms",
        ),
        ("malloc", "malloc"),
        ("core::fmt::write::h0123456789abcdef", "core::fmt::write"),
        // nothing of it is a name, so it stays as written
        ("(below main)", "(below main)"),
    ] {
        assert_eq!(named(function), want);
    }
    // cut between two characters, the dots within the limit
    assert_eq!(named(&"a".repeat(120)), "a".repeat(120));
    assert_eq!(named(&"a".repeat(121)), format!("{}...", "a".repeat(117)));
    assert_eq!(named(&"é".repeat(100)), format!("{}...", "é".repeat(58)));

    // the instantiations of one template add up
    let dir = scratch("external-names");
    rust_atlas(&dir);
    let folded = "\
svc::run;std::vector<int, std::allocator<int> >::push_back(int const&) 16
svc::run;std::vector<long, std::allocator<long> >::push_back(long&&) 16
svc::run;svc::walk 32
";
    done(ingest(&dir, &put(&dir, "a.folded", folded), "auto", None));
    let m = metrics(&dir.join("out.json"));
    let want = callees(&[("std::vector::push_back", 50.0)]);
    assert_eq!(m.profile["svc::run"].external_callees, want);
}

#[test]
fn the_source_line_of_an_external_leaf_is_not_in_its_name() {
    let dir = scratch("external-srcline");
    atlas(&dir);
    // `perf script -F +srcline`: one leaf sampled at two of its lines
    let script = "\
 app 1 1.0: 30 cycles:
\t7f00 __memmove_avx_unaligned_erms+0x1c (/usr/lib64/libc-2.28.so)
  /usr/src/glibc/memmove-vec-unaligned-erms.S:314
\t401400 helper+0x8 (/build/ws/bin/app)

 app 1 1.1: 10 cycles:
\t7f09 __memmove_avx_unaligned_erms+0x2c (/usr/lib64/libc-2.28.so)
  /usr/src/glibc/memmove-vec-unaligned-erms.S:320
\t401400 helper+0x8 (/build/ws/bin/app)

 app 1 1.2: 24 cycles:
\t401400 helper+0x8 (/build/ws/bin/app)
";
    let leaf = &perf_script(script)[1].0[1];
    assert_eq!(leaf.line, Some(320));
    assert!(leaf.label().starts_with("/usr/src/glibc/"));

    done(ingest(&dir, &put(&dir, "a.script", script), "auto", None));
    let m = metrics(&dir.join("out.json"));
    let want = ProfileMetric {
        external_self_pct: Some(62.5),
        external_callees: callees(&[("__memmove_avx_unaligned_erms", 62.5)]),
        ..pm(37.5, Some(100.0), Some(1), false)
    };
    assert_eq!(m.profile["app::helper"], want);
}

#[test]
fn own_and_external_shares_together_do_not_exceed_the_whole() {
    let dir = scratch("external-overshoot");
    let names: Vec<String> = (0..27).map(|i| format!("f{i:02}::run")).collect();
    let functions: Vec<_> = (names.iter())
        .map(|name| ("app", name.as_str(), "a.cpp", 1, 1))
        .collect();
    atlas_of(&dir, &functions);
    let folded = |a: usize, b: usize| -> String {
        let row = |(i, name): (usize, &String)| {
            format!("{name};other::leaf {}\n{name} {}\n", i * a + 3, i * b + 1)
        };
        names.iter().enumerate().map(row).collect()
    };
    let inputs: Vec<PathBuf> = (0..6)
        .map(|n| put(&dir, &format!("{n}.folded"), &folded(7 + n, 11 * n + 1)))
        .collect();
    let inputs: Vec<&Path> = inputs.iter().map(PathBuf::as_path).collect();
    for n in 1..=inputs.len() {
        done(run_ingest_profile(workloads(&dir, &inputs[..n])));
        let m = metrics(&dir.join("out.json"));
        let whole = |m: &ProfileMetric| m.self_pct + m.external_self_pct.unwrap_or(0.0);
        let sum: f64 = m.profile.values().map(whole).sum();
        assert!(sum <= 100.0_f64.next_up(), "{sum}");
        assert!((sum - 100.0).abs() < 1e-12, "{sum}");
    }
}

/// Added up plainly, a hundred weights of 0.1 and fifty of them round apart: 100.00000000000016%.
#[test]
fn shares_of_many_small_weights_do_not_exceed_the_whole() {
    let dir = scratch("compensated");
    rust_atlas(&dir);
    let data = Atlas::from_json(&std::fs::read_to_string(rust_atlas(&dir)).unwrap()).unwrap();
    let ix = AtlasIndex::build(&data);
    let limit = 100.0_f64.next_up();
    for (second, shares) in [("svc::walk", 2), ("other::leaf", 1)] {
        let stack = |name: &str| {
            let at = Locator {
                function: Some(name.into()),
                ..Locator::default()
            };
            (vec![at], 0.1, 1)
        };
        let stacks: Vec<Stack> = (0..100)
            .map(|i| stack(if i < 50 { "svc::run" } else { second }))
            .collect();
        let folded = stack_shares(&ix, &[], &stacks, &mut MetricsIngestStats::default());

        let doc = json!({"meta": {"preprocessedProfileVersion": 49}, "threads": [{
            "samples": {"stack": (0..100).map(|i| i / 50).collect::<Vec<_>>(), "weight": vec![0.1; 100]},
            "stackTable": {"frame": [0, 1], "prefix": [null, null]},
            "frameTable": {"func": [0, 1]},
            "funcTable": {"name": [0, 1]},
            "stringArray": ["svc::run", second],
        }]});
        let input = put(&dir, "small.json", &doc.to_string());
        done(ingest(&dir, &input, "firefox", None));
        for cpu in [folded, metrics(&dir.join("out.json")).profile] {
            assert_eq!(cpu.len(), shares);
            assert!(
                cpu.values()
                    .all(|m| *m == pm(50.0, Some(50.0), Some(50), false))
            );
            assert!(cpu.values().map(|m| m.self_pct).sum::<f64>() <= limit);
        }
    }
}

/// Rounded one by one the shares add up to 100.00000000000003% and more.
#[test]
fn rounded_shares_do_not_exceed_the_whole() {
    let dir = scratch("overshoot");
    let names: Vec<String> = (0..27).map(|i| format!("f{i:02}::run")).collect();
    let functions: Vec<_> = (names.iter())
        .map(|name| ("app", name.as_str(), "a.cpp", 1, 1))
        .collect();
    atlas_of(&dir, &functions);
    let firefox = |weights: &[f64]| {
        let all: Vec<usize> = (0..weights.len()).collect();
        json!({"meta": {"preprocessedProfileVersion": 49}, "threads": [{
            "samples": {"stack": all, "weight": weights},
            "stackTable": {"frame": all, "prefix": vec![Value::Null; weights.len()]},
            "frameTable": {"func": all},
            "funcTable": {"name": all},
            "stringArray": names,
        }]})
        .to_string()
    };
    let run = |inputs: &[&Path]| {
        done(run_ingest_profile(workloads(&dir, inputs)));
        metrics(&dir.join("out.json"))
    };
    let bounded = |m: &MetricsSidecar, close_to: f64| {
        let mut exact = Sum::default();
        m.profile.values().for_each(|m| exact.add(m.self_pct));
        for sum in [self_sum(m), exact.get()] {
            assert!(sum <= 100.0_f64.next_up(), "{sum}");
            assert!((sum - close_to).abs() < 1e-12, "{sum}");
        }
    };

    let two = put(&dir, "two.json", &firefox(&[0.28, 0.93]));
    let m = run(&[&two]);
    bounded(&m, 100.0);
    // the larger one is trimmed
    let small = m.profile["app::f00::run"].self_pct;
    assert_eq!(small, 0.28 / (0.28 + 0.93) * 100.0);

    let equal = put(&dir, "equal.json", &firefox(&[1.0; 27]));
    let folded: String = names
        .iter()
        .map(|name| format!("main;{name} 1\n"))
        .collect();
    let script: String = (names.iter().enumerate())
        .map(|(i, name)| format!(" app 1 1.{i}: 1 cycles:\n\t10 {name}+0x1 (/app)\n\n"))
        .collect();
    let points: Vec<Value> = (0..27)
        .map(|i| json!({"tb": 1, "tbk": 1, "fs": [i]}))
        .collect();
    let heap = json!({"dhatFileVersion": 2, "ftbl": names, "pps": points}).to_string();
    let folded = put(&dir, "equal.folded", &folded);
    for input in [
        &equal,
        &folded,
        &put(&dir, "equal.script", &script),
        &put(&dir, "heap.json", &heap),
    ] {
        let m = run(&[input]);
        assert_eq!(m.profile.len(), 27);
        bounded(&m, 100.0);
        assert_eq!(m, run(&[input]));
    }
    // the mean of several inputs rounds again
    bounded(&run(&[&two, &equal, &folded]), 100.0);

    // what matches nothing keeps its share
    let mut weights = vec![1.0; 27];
    weights.push(27.0);
    let mut unknown: Value = serde_json::from_str(&firefox(&weights)).unwrap();
    let strings = unknown["threads"][0]["stringArray"].as_array_mut().unwrap();
    strings.push(json!("std::sort"));
    let m = run(&[&put(&dir, "unknown.json", &unknown.to_string())]);
    bounded(&m, 50.0);
}

/// The `@file` in the id of a `static` does not make another crate's function a better match.
#[test]
fn a_bare_name_keeps_the_statics_until_the_file_and_object_decide() {
    let dir = scratch("static-ids");
    let mut data = atlas_of(
        &dir,
        &[
            ("app", "clamp", "a.c", 1, 9),
            ("app", "clamp", "b.c", 1, 9),
            ("tool", "clamp", "t.c", 1, 9),
        ],
    );
    data.base.functions[0].id = "app::clamp@a.c".into();
    data.base.functions[1].id = "app::clamp@b.c".into();
    data.base.commands[0].root = "app::clamp@a.c".into();
    put(
        &dir,
        "atlas-data.json",
        &serde_json::to_string(&data).unwrap(),
    );
    let ix = AtlasIndex::build(&data);
    let find = |function: &str, file: Option<&str>, object: Option<&str>| -> Vec<&str> {
        let at = Locator {
            function: Some(function.into()),
            file: file.map(Into::into),
            line: file.map(|_| 3),
            object: object.map(Into::into),
            ..Locator::default()
        };
        ix.find(&at, &[]).iter().map(|f| f.id.as_str()).collect()
    };
    let (a, b) = ("app::clamp@a.c", "app::clamp@b.c");
    assert_eq!(find("clamp", None, None), [a, b, "tool::clamp"]);
    assert_eq!(find("clamp", None, Some("libapp.so")), [a, b]);
    assert_eq!(find("clamp", Some("/build/a.c"), Some("libapp.so")), [a]);
    assert_eq!(find("clamp", None, Some("libtool.so")), ["tool::clamp"]);
    assert_eq!(find("app::clamp", None, None), [a, b]);

    let script = " x 1 1.0: 10 cycles:\n\t10 clamp+0x1 (/x/libapp.so)\n  /build/a.c:3\n";
    let input = put(&dir, "a.script", script);
    done(ingest(&dir, &input, "perf-script", None));
    let m = metrics(&dir.join("out.json"));
    assert_eq!(m.profile.keys().collect::<Vec<_>>(), [a]);
}

/// GCC writes an ABI tag after the name that has it: no part of the name in the atlas.
#[test]
fn skeleton_leaves_a_gcc_abi_tag_out() {
    for (signature, want) in [
        ("kv::Store::name[abi:cxx11]() const", "kv::Store::name"),
        ("kv::Store::name[abi:a][abi:b]()", "kv::Store::name"),
        ("ns::Box[abi:cxx11]::get[abi:v2]<int>(int)", "ns::Box::get"),
        (
            "ns::Vec::operator[][abi:cxx11](unsigned long)",
            "ns::Vec::operator[]",
        ),
        ("(anonymous namespace)::f[abi:cxx11](int)", "f"),
        // what a profiler names a frame without a symbol stays whole
        ("[unknown]", "[unknown]"),
        ("[kernel]", "[kernel]"),
    ] {
        assert_eq!(skeleton(signature), want, "{signature}");
    }
    let anonymous = scoped_skeleton("(anonymous namespace)::f[abi:cxx11](int)");
    assert_eq!(anonymous, ("f".to_string(), true));
}

/// So the function is found as the atlas's own, and is no external leaf of its caller.
#[test]
fn perf_script_matches_a_function_with_an_abi_tag() {
    let dir = scratch("perf-abi-tag");
    atlas(&dir);
    let script = "\
 app 1 1.0: 30 cycles:
\t10 kv::Store::get[abi:cxx11](std::string const&) const+0x1c (/build/ws/bin/app)
\t20 main+0x10 (/build/ws/bin/app)
";
    let input = put(&dir, "a.script", script);
    done(ingest(&dir, &input, "perf-script", None));
    let m = metrics(&dir.join("out.json"));
    let get = &m.profile["app::kv::Store::get(const std::string &)"];
    assert_eq!((get.self_pct, get.total_pct), (100.0, Some(100.0)));
    assert_eq!(m.profile["app::main"].self_pct, 0.0);
    let text = std::fs::read_to_string(dir.join("out.json")).unwrap();
    assert!(!text.contains("externalCallees"), "{text}");
    assert_eq!(counts(m.profile_stats), (2, 2, 0, Vec::new()));
}

/// The skeleton leaves an anonymous namespace out, but its function is still no method.
#[test]
fn a_function_of_an_anonymous_namespace_is_never_a_method_of_its_name() {
    let dir = scratch("anonymous");
    let find = |functions: &[(&str, &str, &str, u32, u32)], name: &str| -> Vec<String> {
        let data = atlas_of(&dir, functions);
        let ix = AtlasIndex::build(&data);
        ix.named(name).iter().map(|f| f.id.clone()).collect()
    };
    let method = ("app", "A::find", "a.cpp", 1, 9);
    for name in [
        "(anonymous namespace)::find(int)",
        "void (anonymous namespace)::find<int>(int) const",
        "::find(int)",
    ] {
        assert!(find(&[method], name).is_empty(), "{name}");
        let free = ("app", "find", "b.cpp", 1, 9);
        assert_eq!(find(&[method, free], name), ["app::find"], "{name}");
    }
    // a scope in the parameters or the return type is not the function's
    for name in ["find", "find(std::string const&)", "std::string find(int)"] {
        assert_eq!(find(&[method], name), ["app::A::find"], "{name}");
    }
    atlas_of(&dir, &[method]);
    let input = put(&dir, "a.folded", "(anonymous namespace)::find(int) 7\n");
    done(ingest(&dir, &input, "folded", None));
    let m = metrics(&dir.join("out.json"));
    assert!(m.profile.is_empty());
    let label = strings(&["(anonymous namespace)::find(int)"]);
    assert_eq!(counts(m.profile_stats), (1, 0, 1, label));
}

/// Nor is it when a file and line tie the method with another function.
#[test]
fn a_function_of_an_anonymous_namespace_is_no_method_on_a_tied_line() {
    let dir = scratch("anonymous-tie");
    let (method, other) = (
        ("app", "A::find", "p.h", 4, 4),
        ("app", "B::other", "p.h", 4, 4),
    );
    let name = "(anonymous namespace)::find(int)";
    let find = |functions: &[(&str, &str, &str, u32, u32)], name: &str| -> Vec<String> {
        let data = atlas_of(&dir, functions);
        let at = Locator {
            file: Some("p.h".into()),
            line: Some(4),
            function: Some(name.into()),
            ..Locator::default()
        };
        let ix = AtlasIndex::build(&data);
        ix.find(&at, &[]).iter().map(|f| f.id.clone()).collect()
    };
    let free = ("app", "find", "p.h", 4, 4);
    assert_eq!(find(&[method, other, free], name), ["app::find"]);
    for bare in ["find", "find(std::string const&)", "A::find(int)"] {
        assert_eq!(find(&[method, other], bare), ["app::A::find"], "{bare}");
    }
    for scoped in [name, "::find(int)"] {
        assert_eq!(
            find(&[method, other], scoped),
            ["app::A::find", "app::B::other"]
        );
    }
    let input = json!([{"file": "p.h", "line": 4, "function": name, "selfPct": 60.0}]);
    let input = put(&dir, "lines.json", &input.to_string());
    done(ingest(&dir, &input, "auto", None));
    let m = metrics(&dir.join("out.json"));
    assert!(m.profile.is_empty());
    assert_eq!(ambiguous(&m.profile_stats).0, 1);
}

#[test]
fn several_roots_cut_each_stack_once_at_its_outermost_root() {
    let dir = scratch("multi-root");
    rust_atlas(&dir);
    let run = |inputs: &[&Path], root: &[&str], if_stacks: &[&str]| {
        let mut args = workloads(&dir, inputs);
        args.root = strings(root);
        args.root_if_stacks = strings(if_stacks);
        run_ingest_profile(args)
    };
    let (get, put_id) = ("svc::store::MemStore::get", "svc::store::MemStore::put");
    let folded = format!("a;svc::run;svc::walk;{get} 30\na;svc::walk;svc::run 10\na;{put_id} 60\n");
    let folded = put(&dir, "a.folded", &folded);
    let firefox = json!({"meta": {"preprocessedProfileVersion": 49}, "threads": [{
        "samples": {"stack": [3, 5, 6], "weight": [30, 10, 60]},
        "stackTable": {"frame": [0, 1, 2, 3, 2, 1, 4], "prefix": [null, 0, 1, 2, 0, 4, 0]},
        "frameTable": {"func": [0, 1, 2, 3, 4]},
        "funcTable": {"name": [0, 1, 2, 3, 4]},
        "stringArray": ["a", "svc::run", "svc::walk", get, put_id],
    }]});
    let firefox = put(&dir, "firefox.json", &firefox.to_string());
    for input in [&folded, &firefox] {
        for (root, if_stacks) in [
            (&["svc::run", "svc::walk"][..], &[][..]),
            (&[], &["svc", "svc::walk"]),
        ] {
            done(run(&[input], root, if_stacks));
            let m = metrics(&dir.join("out.json"));
            assert_eq!(m.profile.len(), 3);
            assert_eq!(m.profile["svc::run"].total_pct, Some(100.0));
            assert_eq!(m.profile["svc::walk"].total_pct, Some(100.0));
            assert_eq!(m.profile[get].self_pct, 75.0);
            assert_eq!(m.profile["svc::run"].self_pct, 25.0);
        }
    }
    let heap = json!({"dhatFileVersion": 2, "ftbl": ["svc::run", "svc::walk", put_id],
        "pps": [{"tb": 30, "tbk": 1, "fs": [0, 1]}, {"tb": 70, "tbk": 1, "fs": [2]}]});
    let heap = put(&dir, "heap.json", &heap.to_string());
    done(run(&[&heap], &[], &["svc::run", "svc::walk"]));
    let m = metrics(&dir.join("out.json"));
    assert_eq!(m.memory.len(), 2);
    assert_eq!(m.memory["svc::run"].alloc_pct, 100.0);

    // Without stacks the names are not even looked up. An explicit root still needs stacks.
    let flat = put(&dir, "flat.txt", "30%  3  app  x  [.] svc::run");
    let entries = put(
        &dir,
        "flat.json",
        r#"[{"id": "svc::run", "selfPct": 30.0}]"#,
    );
    let single = put(
        &dir,
        "one.script",
        " app 1 1.0: 5 cycles: 10 svc::run+0x1 (/svc)\n",
    );
    for input in [&flat, &entries, &single] {
        done(run(&[input], &[], &["ghost"]));
        assert!(metrics(&dir.join("out.json")).profile["svc::run"].self_pct >= 30.0);
        assert!(failed(run(&[input], &["svc::run"], &[])).contains("콜스택"));
    }
    done(run(&[&flat, &folded], &[], &["svc::run"]));
    let err = failed(run(&[&folded], &[], &["ghost"]));
    assert!(err.contains("ghost"), "{err}");
    let err = failed(run(&[&folded], &[], &["svc::store::DiskStore::get"]));
    assert!(err.contains("스택 0건"), "{err}");
}

#[test]
fn root_flags_repeat_and_exclude_each_other() {
    #[derive(clap::Parser)]
    struct Cli {
        #[command(flatten)]
        args: IngestProfileArgs,
    }
    let parse = |extra: &[&str]| {
        let base = ["x", "atlas.json", "--input", "p", "--out", "o"];
        <Cli as clap::Parser>::try_parse_from(base.iter().chain(extra)).map(|c| c.args)
    };
    let args = parse(&["--root", "a", "--root", "b"]).unwrap();
    assert_eq!(args.root, ["a", "b"]);
    let args = parse(&["--root-if-stacks", "a", "--root-if-stacks", "b"]).unwrap();
    assert_eq!(args.root_if_stacks, ["a", "b"]);
    assert!(parse(&["--root", "a", "--root-if-stacks", "b"]).is_err());
}

#[test]
fn strict_frames_count_no_match_and_ties_apart() {
    let dir = scratch("strict-outcomes");
    atlas(&dir);
    let doc = json!({"dhatFileVersion": 2,
        "ftbl": ["kv::Store::put (???:0)", "malloc (???:0)", "kv::Cache::get (???:0)"],
        "pps": [{"tb": 10, "tbk": 1, "fs": [1, 0, 2]}]});
    let input = put(&dir, "heap.json", &doc.to_string());
    done(ingest(&dir, &input, "auto", None));
    let m = metrics(&dir.join("out.json"));
    assert_eq!(m.memory.len(), 1);
    assert_eq!(
        ambiguous(&m.memory_stats),
        (1, strings(&["kv::Store::put"]))
    );
    assert_eq!(counts(m.memory_stats), (3, 1, 1, strings(&["malloc"])));
}
