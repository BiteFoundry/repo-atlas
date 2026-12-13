//! D-4: a source file compiled with other macros by other targets is one unit for each (prod_a
//! \`-DA\`, prod_b \`-DB\`, unit_tests \`-DC\`; two programs with and without \`-DFOO_DLL\`), while a
//! CMake static and shared library pair that differs only in the shared library's export macros
//! is parsed once and owned by both. The File API reply and CTestTestfile.cmake are written by hand
//! next to the compile commands; the units are parsed by the real libclang.
use atlas_common::config::Config;
use atlas_cpp::{Built, Extra, Options, build_with, cache::Cache};
use atlas_model::schema::{BaseCommit, Repo};
use serde_json::json;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

const SHARED_CPP: &str = r#"#ifdef A
int a_only(int x) { return x + 1; }
#endif
#ifdef B
int b_only(int x) { return x + 2; }
#endif
#ifdef C
int test_only(int x) { return x + 3; }
#endif
int entry(int x) {
#if defined(A)
    return a_only(x);
#elif defined(B)
    return b_only(x);
#else
    return test_only(x);
#endif
}
"#;

const MAIN_CPP: &str = "int entry(int x);\nint main() { return entry(1); }\n";

const DLL_CPP: &str = r#"#ifdef FOO_DLL
int dll_branch() { return 1; }
int pick() { return dll_branch(); }
#else
int static_branch() { return 2; }
int pick() { return static_branch(); }
#endif
"#;

const FOO_HPP: &str = r#"#pragma once
#if defined(FOO_DLL) && defined(FOO_LIBRARY_EXPORTS)
#  ifdef _WIN32
#    define FOO_API __declspec(dllexport)
#  else
#    define FOO_API __attribute__((visibility("default")))
#  endif
#elif defined(FOO_DLL) && defined(_WIN32)
#  define FOO_API __declspec(dllimport)
#else
#  define FOO_API
#endif
FOO_API int foo_api(int x);
"#;

const LIB_CPP: &str = r#"#include "foo.hpp"
static int lib_helper(int x) { return x * 2; }
FOO_API int foo_api(int x) { return lib_helper(x); }
"#;

/// target, CMake type, its sources, the macros it compiles them with
const TARGETS: &[(&str, &str, &[&str], &[&str])] = &[
    ("prod_a", "STATIC_LIBRARY", &["src/shared.cpp"], &["A"]),
    ("prod_b", "SHARED_LIBRARY", &["src/shared.cpp"], &["B"]),
    (
        "unit_tests",
        "EXECUTABLE",
        &["src/shared.cpp", "tests/main.cpp"],
        &["C"],
    ),
    ("app1", "EXECUTABLE", &["src/dll.cpp"], &["FOO_DLL"]),
    ("app2", "EXECUTABLE", &["src/dll.cpp"], &[]),
    ("foo", "STATIC_LIBRARY", &["src/lib.cpp"], &[]),
    (
        "foo-shared",
        "SHARED_LIBRARY",
        &["src/lib.cpp"],
        &["FOO_DLL", "FOO_LIBRARY_EXPORTS", "foo_shared_EXPORTS"],
    ),
];

/// Writes the sources, the File API reply and the compile commands (in CMake's order, or
/// reversed) into a new folder.
fn fixture(name: &str) -> PathBuf {
    let tmp = std::env::temp_dir().join(format!("atlas-d4-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();
    let dir = atlas_cpp::paths::simplify(tmp.canonicalize().unwrap());
    for (path, text) in [
        ("src/shared.cpp", SHARED_CPP),
        ("tests/main.cpp", MAIN_CPP),
        ("src/dll.cpp", DLL_CPP),
        ("include/foo.hpp", FOO_HPP),
        ("src/lib.cpp", LIB_CPP),
    ] {
        write(&dir.join(path), text);
    }
    let reply = dir.join(".cmake/api/v1/reply");
    let mut list = Vec::new();
    for &(t, kind, sources, defines) in TARGETS {
        let mut target = json!({
            "name": t, "id": t, "type": kind,
            "sources": sources.iter().map(|s| json!({"path": s, "compileGroupIndex": 0})).collect::<Vec<_>>(),
            "compileGroups": [{"language": "CXX", "defines": defines.iter().map(|d| json!({"define": d})).collect::<Vec<_>>()}],
        });
        if kind == "EXECUTABLE" {
            let program = dir.join("bin").join(format!("{t}.exe"));
            write(&program, "");
            target["artifacts"] = json!([{"path": program}]);
        }
        write(&reply.join(format!("{t}.json")), &target.to_string());
        list.push(json!({"id": t, "jsonFile": format!("{t}.json")}));
    }
    let model =
        json!({"paths": {"source": dir, "build": dir}, "configurations": [{"targets": list}]});
    write(&reply.join("model.json"), &model.to_string());
    let index = json!({"reply": {"codemodel-v2": {"jsonFile": "model.json"}}});
    write(&reply.join("index-1.json"), &index.to_string());
    let program = dir.join("bin/unit_tests.exe").display().to_string();
    write(
        &dir.join("CTestTestfile.cmake"),
        &format!("add_test(unit_tests \"{}\")\n", program.replace('\\', "/")),
    );
    dir
}

fn write(p: &Path, s: &str) {
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, s).unwrap();
}

/// The compile commands CMake's Ninja generator would write for TARGETS, in its order or reversed.
fn commands(dir: &Path, reversed: bool) -> PathBuf {
    let include = format!("-I{}", dir.join("include").display());
    let mut db = Vec::new();
    for &(t, _, sources, defines) in TARGETS {
        for s in sources {
            let output = format!("CMakeFiles/{t}.dir/{s}.obj");
            let mut args = vec![json!("clang++")];
            args.extend(defines.iter().map(|d| json!(format!("-D{d}"))));
            args.extend([
                json!(include),
                json!("-std=c++20"),
                json!("-o"),
                json!(output),
            ]);
            args.extend([json!("-c"), json!(dir.join(s))]);
            db.push(
                json!({"directory": dir, "file": dir.join(s), "arguments": args, "output": output}),
            );
        }
    }
    if reversed {
        db.reverse();
    }
    let path = dir.join("compile_commands.json");
    write(&path, &serde_json::to_string(&db).unwrap());
    path
}

fn run(dir: &Path, jobs: usize, reversed: bool, cache: Option<&Cache>) -> Built {
    let config = Config::default();
    let b = build_with(
        &Options {
            dir: dir.to_path_buf(),
            compile_commands: Some(commands(dir, reversed)),
            jobs,
            worker: None,
            repo: Repo {
                name: "variants".into(),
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
        },
        &Extra {
            cache,
            ..Extra::default()
        },
    )
    .unwrap();
    assert_eq!(b.report.units_with_errors, 0, "{:?}", b.report.errors);
    assert!(
        b.report.failed_units.is_empty(),
        "{:?}",
        b.report.failed_units
    );
    assert_eq!(b.report.targets_from, "cmake");
    b
}

/// The units of the compile commands, by file and arguments: each variant's macros and outputs.
fn units(dir: &Path, reversed: bool) -> Vec<(String, Vec<String>, Vec<String>)> {
    let mut out: Vec<_> = atlas_cpp::compdb::read(&commands(dir, reversed))
        .unwrap()
        .into_iter()
        .map(|u| {
            let file = atlas_cpp::paths::relative_to(dir, &u.file).unwrap();
            let macros = (u.args.iter())
                .filter_map(|a| a.strip_prefix("-D").map(str::to_string))
                .collect();
            let outputs = (u.outputs.iter())
                .map(|o| o.display().to_string())
                .collect();
            (file, macros, outputs)
        })
        .collect();
    out.sort();
    out
}

#[test]
fn macro_variants_stay_apart_and_an_export_pair_is_one_unit() {
    let dir = fixture("units");
    let forward = units(&dir, false);
    let reversed = units(&dir, true);
    let _ = fs::remove_dir_all(&dir);
    let row = |file: &str, macros: &[&str], outputs: &[&str]| {
        (
            file.to_string(),
            macros.iter().map(|m| m.to_string()).collect::<Vec<_>>(),
            outputs.iter().map(|o| o.to_string()).collect::<Vec<_>>(),
        )
    };
    let want = vec![
        // two programs, one with FOO_DLL: not an export pair, so both branches
        row("src/dll.cpp", &[], &["CMakeFiles/app2.dir/src/dll.cpp.obj"]),
        row(
            "src/dll.cpp",
            &["FOO_DLL"],
            &["CMakeFiles/app1.dir/src/dll.cpp.obj"],
        ),
        // the static library's command, owned by both libraries
        row(
            "src/lib.cpp",
            &[],
            &[
                "CMakeFiles/foo-shared.dir/src/lib.cpp.obj",
                "CMakeFiles/foo.dir/src/lib.cpp.obj",
            ],
        ),
        // a static and a shared library differing in A and B (no export macros) stay two
        row(
            "src/shared.cpp",
            &["A"],
            &["CMakeFiles/prod_a.dir/src/shared.cpp.obj"],
        ),
        row(
            "src/shared.cpp",
            &["B"],
            &["CMakeFiles/prod_b.dir/src/shared.cpp.obj"],
        ),
        row(
            "src/shared.cpp",
            &["C"],
            &["CMakeFiles/unit_tests.dir/src/shared.cpp.obj"],
        ),
        row(
            "tests/main.cpp",
            &["C"],
            &["CMakeFiles/unit_tests.dir/tests/main.cpp.obj"],
        ),
    ];
    assert_eq!(forward, want);
    assert_eq!(reversed, want);
}

/// The edges between the functions, by name.
fn edges(b: &Built) -> BTreeSet<(String, String)> {
    (b.atlas.base.edges.iter())
        .map(|e| (e.from.clone(), e.to.clone()))
        .collect()
}

#[test]
fn variant_graphs_are_the_same_in_any_order_with_any_jobs_and_from_the_cache() {
    let dir = fixture("graph");
    let cache = Cache::open(&dir.join("cache")).unwrap();
    let base = run(&dir, 1, false, None);
    let json = |b: &Built| serde_json::to_string(&b.atlas).unwrap();
    let others = [
        run(&dir, 4, false, None),
        run(&dir, 1, true, None),
        run(&dir, 4, true, None),
    ];
    let cold = run(&dir, 4, true, Some(&cache));
    let warm = run(&dir, 1, false, Some(&cache));
    let warm_reversed = run(&dir, 4, true, Some(&cache));
    let _ = fs::remove_dir_all(&dir);

    // seven units: shared.cpp three times, dll.cpp twice, lib.cpp once for both libraries
    assert_eq!(base.report.translation_units, 7);
    let stats = |b: &Built| {
        let s = b.report.cache.as_ref().unwrap();
        (s.hits, s.parsed)
    };
    assert_eq!(stats(&cold), (0, 7));
    assert_eq!(stats(&warm), (7, 0));
    assert_eq!(stats(&warm_reversed), (7, 0));
    for b in others.iter().chain([&cold, &warm, &warm_reversed]) {
        assert_eq!(json(b), json(&base));
    }

    let names: BTreeSet<&str> = (base.atlas.base.functions.iter())
        .map(|f| f.id.as_str())
        .collect();
    let want_names = BTreeSet::from([
        "app1::dll_branch",
        "app1::pick",
        "app2::pick",
        "app2::static_branch",
        "foo::foo_api",
        "foo::lib_helper",
        "prod_a::a_only",
        "prod_a::entry",
        "prod_b::b_only",
        "prod_b::entry",
    ]);
    // the test's variant (test_only, its entry) stays out of production
    assert_eq!(names, want_names);
    let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
    let want_edges = BTreeSet::from([
        pair("app1::pick", "app1::dll_branch"),
        pair("app2::pick", "app2::static_branch"),
        pair("foo::foo_api", "foo::lib_helper"),
        pair("prod_a::entry", "prod_a::a_only"),
        pair("prod_b::entry", "prod_b::b_only"),
    ]);
    assert_eq!(edges(&base), want_edges);
    // the test program calls its own entry (-DC), no production one
    let tests = base.atlas.tests.as_ref().unwrap();
    assert_eq!(tests.len(), 1);
    assert_eq!(tests[0].name, "unit_tests");
    assert_eq!(tests[0].entry.as_deref(), Some(&[][..]));
}
