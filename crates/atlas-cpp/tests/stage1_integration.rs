//! Cross-track Stage 1 integration tests combining Track S1 (A3/C2/C3/A8-summary/F3),
//! Track S2 (B2 symlinks/overlay/include-root/path-map + cache/17), and Track S3 (graph_diff).
use atlas_common::config::Config;
use atlas_cpp::{Extra, Options, cache};
use atlas_engine::{GraphDiffOptions, extract_signature, graph_diff};
use atlas_model::schema::{BaseCommit, Repo};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(1);

fn temp_dir(tag: &str) -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("atlas-stage1-int-{tag}-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn write_file(path: &Path, text: &str) {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).expect("mkdir parent");
    }
    fs::write(path, text).expect("write");
}

fn write_compdb(dir: &Path, entries: &[(&str, Vec<String>)]) -> PathBuf {
    let dir_s = dir.to_string_lossy().replace('\\', "/");
    let list: Vec<_> = entries
        .iter()
        .map(|(file, extra)| {
            let full = dir.join(file).to_string_lossy().replace('\\', "/");
            let mut args = vec!["clang++".to_string(), "-std=c++17".into()];
            args.extend(extra.iter().cloned());
            args.push("-c".into());
            args.push(full.clone());
            json!({
                "directory": dir_s,
                "file": full,
                "arguments": args,
            })
        })
        .collect();
    let cc = dir.join("compile_commands.json");
    fs::write(&cc, serde_json::to_string_pretty(&list).unwrap()).expect("write cc");
    cc
}

fn base_opts<'a>(dir: &Path, cc: &Path, cfg: &'a Config) -> Options<'a> {
    Options {
        dir: dir.to_path_buf(),
        compile_commands: Some(cc.to_path_buf()),
        jobs: 1,
        worker: None,
        repo: Repo {
            name: "s1int".into(),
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
        config: cfg,
    }
}

#[test]
fn cpp_driver_or_config_extracts_calls_from_c_sources() {
    let dir = temp_dir("cpp-driver");
    let db = dir.join("compile_commands.json");
    write_file(
        &dir.join("a.c"),
        "class Foo { public: int get() { return 7; } };\nint use() { Foo f; return f.get(); }\n",
    );
    let default = Config::default();
    let forced = Config::from_toml("[cpp]\nforce_cpp = true").unwrap();
    for (arguments, config) in [
        (
            json!(["g++", "-std=c++17", "-c", "a.c", "-o", "a.o"]),
            &default,
        ),
        (
            json!(["env", "KEY=1", "ccache", "g++", "-std=c++17", "-c", "a.c"]),
            &default,
        ),
        (json!(["gcc", "-c", "a.c"]), &forced),
    ] {
        write_file(
            &db,
            &json!([{"directory":dir,"file":"a.c","arguments":arguments}]).to_string(),
        );
        let built = atlas_cpp::build(&base_opts(&dir, &db, config)).unwrap();
        let r = &built.report;
        assert!(r.failed_units.is_empty(), "{:?}", r.failed_units);
        assert_eq!(r.units_with_errors, 0, "{:?}", r.errors);
        let base = &built.atlas.base;
        let id = |name: &str| &base.functions.iter().find(|f| f.name == name).unwrap().id;
        let (caller, callee) = (id("use"), id("Foo::get"));
        assert!(
            base.edges
                .iter()
                .any(|e| &e.from == caller && &e.to == callee && e.kind.as_str() == "call")
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cl_mode_keeps_c_and_failed_units_include_the_clang_error() {
    let dir = temp_dir("clang-errors");
    let db = dir.join("compile_commands.json");
    write_file(&dir.join("util.c"), "int util(void) { return 1; }\n");
    let mut entries = vec![json!({"directory":dir, "file":"util.c",
        "command":"ccache clang++ --driver-mode=cl /std:c11 /c util.c"})];
    for file in ["a.c", "b.c", "c.c", "d.c", "e.c", "f.c"] {
        write_file(&dir.join(file), "int n;\n");
        entries.push(
            json!({"directory":dir,"file":file,"arguments":["gcc", "-std=c++17", "-c", file]}),
        );
    }
    write_file(&db, &json!(entries).to_string());
    let built = atlas_cpp::build(&base_opts(&dir, &db, &Config::default())).unwrap();
    assert_eq!(
        built.report.units_with_errors, 0,
        "{:?}",
        built.report.errors
    );
    assert!(built.atlas.base.functions.iter().any(|f| f.name == "util"));
    let report = json!(built.report);
    let failed = report["failedUnits"].as_array().unwrap();
    assert_eq!(failed.len(), 6, "{failed:?}");
    let first = failed[0].as_str().unwrap();
    assert!(
        first.contains("lang=c, driver=gcc; error: invalid argument '-std=c++17'"),
        "{first}"
    );
    let text = atlas_cpp::text(&built);
    let summary = text
        .lines()
        .find(|l| l.starts_with("파싱하지 못한 번역 단위"))
        .unwrap();
    assert!(summary.contains("6/7 (85.7%)"));
    assert!(summary.contains(failed[4].as_str().unwrap()));
    assert!(!summary.contains(failed[5].as_str().unwrap()));
    assert!(summary.ends_with("… 외 1건 (--report 참조)"));
    fs::remove_dir_all(dir).unwrap();
}

/// Test 1 (CL 14679153 simulation): `--overlay` swaps `#define mtc_printf` in a header ->
/// unmodified caller is flagged as `semanticOnly` in `graph_diff`, untouched TU hits cache/17,
/// and multi-site `Edge.sites` records both call locations.
#[test]
fn test1_cl14679153_macro_swap_overlay_semantic_only_and_cache_hit() {
    let root = temp_dir("cl14679153");
    let repo = root.join("repo");
    let overlay = root.join("overlay");
    let cache_dir = root.join("cache");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&overlay).unwrap();

    write_file(
        &repo.join("inc/log.h"),
        "#pragma once\n\
         #define mtc_printf old_log\n\
         void old_log(int x);\n\
         void new_log(int x);\n",
    );
    write_file(
        &repo.join("src/caller.cpp"),
        "#include \"log.h\"\n\
         void old_log(int x) { (void)x; }\n\
         void new_log(int x) { (void)x; }\n\
         int caller_fn() {\n\
             mtc_printf(1);\n\
             mtc_printf(2);\n\
             return 0;\n\
         }\n",
    );
    write_file(
        &repo.join("src/untouched.cpp"),
        "int helper_u() { return 7; }\n\
         int stable_entry() { return helper_u(); }\n",
    );
    write_file(
        &overlay.join("inc/log.h"),
        "#pragma once\n\
         #define mtc_printf new_log\n\
         void old_log(int x);\n\
         void new_log(int x);\n",
    );

    let inc = format!(
        "-I{}",
        repo.join("inc").to_string_lossy().replace('\\', "/")
    );
    let cc = write_compdb(
        &repo,
        &[
            ("src/caller.cpp", vec![inc.clone()]),
            ("src/untouched.cpp", vec![inc]),
        ],
    );
    let cfg = Config::default();
    let opts = base_opts(&repo, &cc, &cfg);
    let cache = cache::Cache::open(&cache_dir).expect("cache");

    let base_built = atlas_cpp::build_with(
        &opts,
        &Extra {
            cache: Some(&cache),
            snapshot_id: Some("P4:100".into()),
            snapshot_label: Some("base".into()),
            ..Extra::default()
        },
    )
    .expect("base build");
    assert_eq!(base_built.atlas.snapshot.as_ref().unwrap().id, "P4:100");

    let head_built = atlas_cpp::build_with(
        &opts,
        &Extra {
            cache: Some(&cache),
            overlay: Some(overlay.clone()),
            snapshot_id: Some("P4:101".into()),
            snapshot_label: Some("macro-swap".into()),
            ..Extra::default()
        },
    )
    .expect("overlay build");

    // Untouched TU must hit warm cache/17 while caller.cpp (which includes log.h) rebuilds.
    let stats = head_built.report.cache.as_ref().expect("cache stats");
    assert_eq!(stats.hits, 1, "untouched.cpp should hit cache: {stats:?}");
    assert_eq!(stats.parsed, 1, "caller.cpp should re-parse: {stats:?}");

    // Multi-site Edge.sites on caller_fn -> new_log captures both macro-expanded call lines (5 and 6).
    let caller_id = head_built
        .atlas
        .base
        .functions
        .iter()
        .find(|f| f.name == "caller_fn")
        .unwrap()
        .id
        .clone();
    let new_log_id = head_built
        .atlas
        .base
        .functions
        .iter()
        .find(|f| f.name == "new_log")
        .unwrap()
        .id
        .clone();
    let edge = head_built
        .atlas
        .base
        .edges
        .iter()
        .find(|e| e.from == caller_id && e.to == new_log_id)
        .expect("caller_fn -> new_log edge");
    let lines: Vec<u32> = edge
        .sites
        .as_ref()
        .expect("sites")
        .iter()
        .map(|s| s.line)
        .collect();
    assert_eq!(lines, vec![5, 6], "multi-site macro calls: {edge:?}");

    // graph_diff detects caller_fn as semanticOnly (unchanged body hash, changed direct edge).
    let diff = graph_diff(
        &base_built.atlas,
        &head_built.atlas,
        &GraphDiffOptions::default(),
    );
    let sem: Vec<&str> = diff["functions"]["semanticOnly"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["name"].as_str())
        .collect();
    assert!(sem.contains(&"caller_fn"), "semanticOnly: {diff}");
    assert!(
        diff["functions"]["bodyChanged"]
            .as_array()
            .unwrap()
            .is_empty(),
        "bodyChanged should be empty: {diff}"
    );
    assert_eq!(diff["base"]["snapshot"]["id"], "P4:100");
    assert_eq!(diff["head"]["snapshot"]["id"], "P4:101");

    let _ = fs::remove_dir_all(&root);
}

/// Test 2 (Pure virtual + overload + contraction refactor invariant):
/// C3 metadata on pure-virtual overrides and header declSite + contraction-based `--expect refactor`
/// passes on rename + extract helper, and fails on unexpected added call.
#[test]
fn test2_pure_virtual_metadata_and_contraction_refactor_invariant() {
    let root = temp_dir("refactor");
    let repo = root.join("repo");
    let ov_ok = root.join("ov_ok");
    let ov_bad = root.join("ov_bad");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&ov_ok).unwrap();
    fs::create_dir_all(&ov_bad).unwrap();

    write_file(
        &repo.join("inc/model.h"),
        "#pragma once\n\
         struct Base {\n\
             virtual ~Base() {}\n\
             virtual int predict(int x) const = 0;\n\
         };\n\
         struct ImplA : Base {\n\
             int predict(int x) const override;\n\
         };\n\
         struct ImplB : Base {\n\
             int predict(int x) const override;\n\
         };\n\
         int helper(int a);\n\
         int helper(double a);\n\
         int sink(int x);\n\
         int work(int x);\n",
    );
    write_file(
        &repo.join("src/model.cpp"),
        "#include \"model.h\"\n\
         int ImplA::predict(int x) const { return helper(x); }\n\
         int ImplB::predict(int x) const { return helper(double(x)); }\n\
         int helper(int a) { return a + 1; }\n\
         int helper(double a) { return int(a) + 2; }\n\
         int sink(int x) { return x * 3; }\n\
         int work(int x) { return helper(x); }\n\
         int main() { ImplA a; return work(1) + a.predict(2); }\n",
    );

    // Pure refactoring: rename `work` -> `work_v2` AND extract `work_step` between `work_v2` and `helper(int)`.
    write_file(
        &ov_ok.join("inc/model.h"),
        "#pragma once\n\
         struct Base {\n\
             virtual ~Base() {}\n\
             virtual int predict(int x) const = 0;\n\
         };\n\
         struct ImplA : Base {\n\
             int predict(int x) const override;\n\
         };\n\
         struct ImplB : Base {\n\
             int predict(int x) const override;\n\
         };\n\
         int helper(int a);\n\
         int helper(double a);\n\
         int sink(int x);\n\
         int work_v2(int x);\n",
    );
    write_file(
        &ov_ok.join("src/model.cpp"),
        "#include \"model.h\"\n\
         int ImplA::predict(int x) const { return helper(x); }\n\
         int ImplB::predict(int x) const { return helper(double(x)); }\n\
         int helper(int a) { return a + 1; }\n\
         int helper(double a) { return int(a) + 2; }\n\
         int sink(int x) { return x * 3; }\n\
         static int work_step(int x) { return helper(x); }\n\
         int work_v2(int x) { return work_step(x); }\n\
         int main() { ImplA a; return work_v2(1) + a.predict(2); }\n",
    );

    // Drift: unexpectedly adds a direct call to `sink(x)`.
    write_file(
        &ov_bad.join("src/model.cpp"),
        "#include \"model.h\"\n\
         int ImplA::predict(int x) const { return helper(x); }\n\
         int ImplB::predict(int x) const { return helper(double(x)); }\n\
         int helper(int a) { return a + 1; }\n\
         int helper(double a) { return int(a) + 2; }\n\
         int sink(int x) { return x * 3; }\n\
         int work(int x) { return helper(x) + sink(x); }\n\
         int main() { ImplA a; return work(1) + a.predict(2); }\n",
    );

    let inc = format!(
        "-I{}",
        repo.join("inc").to_string_lossy().replace('\\', "/")
    );
    let cc = write_compdb(&repo, &[("src/model.cpp", vec![inc])]);
    let cfg = Config::default();
    let opts = base_opts(&repo, &cc, &cfg);

    let base_built = atlas_cpp::build(&opts).expect("base");
    let ok_built = atlas_cpp::build_with(
        &opts,
        &Extra {
            overlay: Some(ov_ok),
            ..Extra::default()
        },
    )
    .expect("refactor overlay");
    let bad_built = atlas_cpp::build_with(
        &opts,
        &Extra {
            overlay: Some(ov_bad),
            ..Extra::default()
        },
    )
    .expect("bad overlay");

    // Check C3 metadata on ImplA::predict and ImplB::predict.
    for name in ["ImplA::predict", "ImplB::predict"] {
        let f = base_built
            .atlas
            .base
            .functions
            .iter()
            .find(|f| f.name == name)
            .expect(name);
        let meta = f.meta.as_ref().expect("meta");
        assert_eq!(meta.access.as_deref(), Some("public"));
        let quals = meta.qualifiers.as_ref().expect("qualifiers");
        assert!(quals.iter().any(|q| q == "virtual"));
        assert!(quals.iter().any(|q| q == "const"));
        assert!(!quals.iter().any(|q| q == "override"));
        let decl = meta.decl_site.as_ref().expect("declSite");
        assert_eq!(decl.file, "inc/model.h");
        let ovs = meta.overrides.as_ref().expect("overrides");
        assert!(
            ovs.iter().any(|o| o.name == "Base::predict"),
            "missing Base::predict override on {name}: {ovs:?}"
        );
        assert!(extract_signature(&f.code).contains("predict(int x) const"));
    }

    // Contraction refactor check passes on rename + extracted helper (0 violations!).
    let work_base = base_built
        .atlas
        .base
        .functions
        .iter()
        .find(|f| f.name == "work")
        .unwrap();
    let work_head = ok_built
        .atlas
        .base
        .functions
        .iter()
        .find(|f| f.name == "work_v2")
        .unwrap();
    let mut renames = BTreeMap::new();
    renames.insert(
        work_base.symbol.clone().unwrap(),
        work_head.symbol.clone().unwrap(),
    );
    let ok_diff = graph_diff(
        &base_built.atlas,
        &ok_built.atlas,
        &GraphDiffOptions {
            renames,
            expect_refactor: true,
        },
    );
    assert_eq!(
        ok_diff["refactorCheck"]["ok"], true,
        "pure rename+extract must pass: {ok_diff}"
    );
    assert_eq!(
        ok_diff["refactorCheck"]["checked"],
        "call-graph (direct edges)"
    );

    // Unexpected added direct call fails refactorCheck.
    let bad_diff = graph_diff(
        &base_built.atlas,
        &bad_built.atlas,
        &GraphDiffOptions {
            renames: BTreeMap::new(),
            expect_refactor: true,
        },
    );
    assert_eq!(
        bad_diff["refactorCheck"]["ok"], false,
        "unexpected call must violate refactorCheck: {bad_diff}"
    );

    let _ = fs::remove_dir_all(&root);
}

/// Test 3 (Symlink/Junction + `--include-root` + `--path-map` + A3 3-TU header + A8 banner + F3).
#[test]
fn test3_symlinks_include_root_path_map_a3_banner_and_f3() {
    let root = temp_dir("combo");
    let repo = root.join("repo");
    let linked_target = root.join("linked_src");
    let ext_inc = root.join("external_inc");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&linked_target).unwrap();
    fs::create_dir_all(&ext_inc).unwrap();

    write_file(
        &ext_inc.join("shared.h"),
        "#pragma once\n\
         /**************************************************\n\
          * ABSTRACT: Computes scaled delta for nodes.\n\
          * HISTORY: 2020-01-01 initial\n\
          **************************************************/\n\
         template <typename T>\n\
         int shared_tpl(T& obj) { return obj.missing_hook(); }\n",
    );
    write_file(
        &linked_target.join("linked.cpp"),
        "#include \"shared.h\"\n\
         struct L { int missing_hook() { return 1; } };\n\
         int linked_entry() { L x; return shared_tpl(x); }\n",
    );
    write_file(
        &repo.join("src/u1.cpp"),
        "#include \"shared.h\"\n\
         struct A { int missing_hook() { return 2; } };\n\
         int u1_entry() { A x; return shared_tpl(x); }\n",
    );
    write_file(
        &repo.join("src/u2.cpp"),
        "#include \"shared.h\"\n\
         struct B { int missing_hook() { return 3; } };\n\
         int u2_entry() { B x; return shared_tpl(x); }\n",
    );

    let link_dir = repo.join("linked");
    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link_dir)
            .arg(&linked_target)
            .status()
            .expect("mklink /J");
        assert!(status.success(), "mklink /J failed");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&linked_target, &link_dir).expect("symlink");
    }

    // Write compile_commands using a fake old prefix mapped via `--path-map`.
    let fake_prefix = if cfg!(windows) {
        "Z:/old-tree"
    } else {
        "/old-tree"
    };
    let fake_repo = format!("{fake_prefix}/repo");
    let fake_ext = format!("{fake_prefix}/external_inc");
    let entries = [
        ("linked/linked.cpp", format!("-I{fake_ext}")),
        ("src/u1.cpp", format!("-I{fake_ext}")),
        ("src/u2.cpp", format!("-I{fake_ext}")),
    ];
    let list: Vec<_> = entries
        .iter()
        .map(|(rel, inc)| {
            let full = format!("{fake_repo}/{rel}");
            json!({
                "directory": fake_repo,
                "file": full,
                "arguments": ["clang++", "-std=c++17", inc, "-c", full],
            })
        })
        .collect();
    let cc = repo.join("compile_commands.json");
    fs::write(&cc, serde_json::to_string_pretty(&list).unwrap()).unwrap();

    let cfg = Config::default();
    let opts = base_opts(&repo, &cc, &cfg);
    let built = atlas_cpp::build_with(
        &opts,
        &Extra {
            symlinks_keep: Some(true),
            include_roots: vec![format!("ext={}", ext_inc.display())],
            path_map: vec![format!(
                "{fake_prefix}={}",
                root.to_string_lossy().replace('\\', "/")
            )],
            ..Extra::default()
        },
    )
    .expect("combo build");

    assert_eq!(built.report.skipped_units, 0, "{:?}", built.report);
    // Linked TU indexed under symlink path and external header under `@ext/shared.h`.
    assert!(
        built
            .atlas
            .base
            .functions
            .iter()
            .any(|f| f.file == "linked/linked.cpp" && f.name == "linked_entry")
    );
    let shared = built
        .atlas
        .base
        .functions
        .iter()
        .find(|f| f.name == "shared_tpl")
        .expect("shared_tpl from @ext");
    assert_eq!(shared.file, "@ext/shared.h");
    // A8 banner stripped + ABSTRACT prioritized.
    assert_eq!(
        shared.summary.as_deref(),
        Some("Computes scaled delta for nodes.")
    );
    // A3 3-TU header function: unresolved calls deducted by Mono-IR recovery (0 remaining) or <= 1, never 3x!
    assert!(
        shared.unresolved_calls.expect("unresolvedCalls") <= 1,
        "header fn must never multiply across 3 TUs: {shared:?}"
    );
    // Sum across functions <= report.callSites.unresolved.
    let fn_sum: usize = built
        .atlas
        .base
        .functions
        .iter()
        .map(|f| f.unresolved_calls.unwrap_or(0) as usize)
        .sum();
    assert!(fn_sum <= built.report.call_sites.unresolved);

    #[cfg(windows)]
    {
        let _ = std::process::Command::new("cmd")
            .args(["/C", "rmdir"])
            .arg(&link_dir)
            .status();
    }
    let _ = fs::remove_dir_all(&root);
}
