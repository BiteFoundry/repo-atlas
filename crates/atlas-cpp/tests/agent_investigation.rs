//! v0.3.12 agent investigation (PrimeTime letter): the static branch guards around C/C++ calls,
//! the calls a function makes outside the graph, write vs may-write references, and the file
//! digests of the build. Real libclang on temporary sources.
use atlas_common::config::Config;
use atlas_cpp::{Built, Extra, Options, build_with, cache::Cache};
use atlas_model::schema::{BaseCommit, Edge, Repo};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};

/// Writes \`files\` under a fresh directory (the repository is its \`repo/\`) and returns it.
fn fixture(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let tmp = std::env::temp_dir().join(format!("atlas-inv-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    for (rel, code) in files {
        let p = tmp.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, code).unwrap();
    }
    atlas_cpp::paths::simplify(tmp.canonicalize().unwrap())
}

/// Builds the repository of \`base\` from \`units\`: (source, extra arguments), in that order.
fn build(base: &Path, units: &[(&str, &[&str])], toml: &str, extra: Extra) -> Built {
    atlas_cpp::libclang_available().expect("libclang");
    let dir = base.join("repo");
    let commands: Vec<_> = (units.iter())
        .map(|(src, args)| {
            let file = dir.join(src);
            let mut a = vec!["clang++".to_string(), "-std=c++17".into()];
            a.extend(
                args.iter()
                    .map(|s| s.replace("{base}", &base.display().to_string())),
            );
            a.extend(["-c".into(), file.display().to_string()]);
            json!({"directory": dir, "file": file, "arguments": a})
        })
        .collect();
    fs::write(
        dir.join("compile_commands.json"),
        json!(commands).to_string(),
    )
    .unwrap();
    let config = Config::from_toml(toml).unwrap();
    let options = Options {
        dir: dir.clone(),
        compile_commands: Some(dir.join("compile_commands.json")),
        jobs: 1,
        worker: None,
        repo: Repo {
            name: "inv".into(),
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
    let built = build_with(&options, &extra).unwrap();
    assert_eq!(
        built.report.units_with_errors, 0,
        "{:?}",
        built.report.errors
    );
    built
}

fn edge<'a>(b: &'a Built, from: &str, to: &str) -> &'a Edge {
    let is = |id: &str, name: &str| id.rsplit("::").next() == Some(name);
    (b.atlas.base.edges.iter())
        .find(|e| is(&e.from, from) && is(&e.to, to))
        .unwrap_or_else(|| panic!("no edge {from} -> {to}"))
}

/// An edge's guard and its sites' guards.
fn conds<'a>(b: &'a Built, from: &str, to: &str) -> (Option<&'a str>, Vec<Option<&'a str>>) {
    let e = edge(b, from, to);
    let sites = e
        .sites
        .iter()
        .flatten()
        .map(|s| s.cond.as_deref())
        .collect();
    (e.cond.as_deref(), sites)
}

/// \`(unindexedCalls, externalCalls)\` of a function.
fn outside(b: &Built, name: &str) -> (Option<u32>, Option<u32>) {
    let f = b
        .atlas
        .base
        .functions
        .iter()
        .find(|f| f.name == name)
        .unwrap();
    (f.unindexed_calls, f.external_calls)
}

const MODEL_CPP: &str = r#"#include <stdlib.h>
#define IF_ON(x) if (x) a(); else b();
#define IF_ONLY(x) if (x) a();
#define IF_AND2(x) if ((x) && ready) a();
#define unlikely(x) __builtin_expect(!!(x), 0)
#define GUARD if (ready) a();
void a() {} void b() {} void c() {} void d() {} void e() {} void f() {}
void t() {} void o() {} void inner() {} void twice() {} void cb() {}
int init() { return 1; }
int log_debug(const char* m) { return m != nullptr; }
int phydb_lookup(int v) { return v + 1; }
int calc_vfp(int v) { return v * 2; }
int lite_model() { return 0; }
int user_model() { return 1; }
int get_vfp(int v) { log_debug("vfp"); return v; }
int get_tall_diff(int v) { return calc_vfp(phydb_lookup(v)); }
int by_value(const void* x, const void* y) { return x < y; }
int get_model_change(bool is_lite, bool has_user_param, bool override_on, bool phydb_valid,
                     int x, int k, bool ready) {
    if (is_lite) lite_model();
    else if (has_user_param && !override_on) user_model();
    else if (phydb_valid) calc_vfp(x);
    if (int i = init(); x > 0) t();
    if (int i = init(); auto y = init()) t(); else o();
    IF_ON(x == 3)
    switch (k) {
    case 1:
    case 2: c();
    case 3: d(); break;
    case 4 ... 6: e(); break;
    default: f();
    }
    int r = x ? init() : lite_model();
    twice();
    if (k == 9) twice();
    if (x > 1) { inner(); if (k > 2) inner(); }
    void (*fp)() = cb;
    if (k == 7) fp();
    int v[2] = {k, x};
    if (k == 8) qsort(v, 2, sizeof(int), by_value);
    if (unlikely(x > 5)) b();
    IF_ONLY(x == 4)
    IF_AND2(x == 6)
    GUARD
    return r;
}
"#;

#[test]
fn vfp_and_model_change_calls_carry_their_branch_guards() {
    let base = fixture("model", &[("repo/model.cpp", MODEL_CPP)]);
    let b = build(&base, &[("model.cpp", &[])], "", Extra::default());
    // 1. get_vfp only logs; get_tall_diff reaches phydb and calc_vfp, unguarded
    let targets = |from: &str| -> Vec<&str> {
        let from = format!("inv::{from}");
        let e = b.atlas.base.edges.iter().filter(|e| e.from == from);
        e.map(|e| e.to.trim_start_matches("inv::")).collect()
    };
    assert_eq!(targets("get_vfp"), ["log_debug"]);
    assert_eq!(targets("get_tall_diff"), ["calc_vfp", "phydb_lookup"]);
    assert_eq!(conds(&b, "get_tall_diff", "calc_vfp"), (None, vec![None]));
    // 2. an else-if chain, C++17 init statements, a macro's if/else, switch, ?:
    let g = "get_model_change";
    let chain = "[!(is_lite)] && [!(has_user_param && !override_on)] && [phydb_valid]";
    assert_eq!(conds(&b, g, "calc_vfp"), (Some(chain), vec![Some(chain)]));
    let user = "[!(is_lite)] && [has_user_param && !override_on]";
    assert_eq!(conds(&b, g, "user_model").0, Some(user));
    assert_eq!(
        conds(&b, g, "t"),
        (None, vec![Some("[x > 0]"), Some("[auto y = init()]")])
    );
    assert_eq!(conds(&b, g, "o").0, Some("[!(auto y = init())]"));
    assert_eq!(
        conds(&b, g, "init").0,
        None,
        "init statements are unguarded"
    );
    // pre-LLVM 19 libclang collapses macro-body `Stmt` spelling locations onto the invocation,
    // so `if`/`else` inside `IF_ON` cannot be separated from `if (init; cond)` and stays unguarded
    let clang_major: u32 = atlas_cpp::libclang_version()
        .unwrap()
        .split_whitespace()
        .find_map(|w| {
            w.split('.')
                .next()?
                .parse::<u32>()
                .ok()
                .filter(|_| w.contains('.'))
        })
        .unwrap();
    let (want_on, want_off) = if clang_major >= 19 {
        (Some("[x == 3]"), Some("[!(x == 3)]"))
    } else {
        (None, None)
    };
    let a = conds(&b, g, "a");
    assert_eq!(
        a.1,
        [want_on, Some("[x == 4]"), None, None],
        "IF_AND2 and GUARD's own conditions are left out"
    );
    assert_eq!(conds(&b, g, "b").1, [want_off, Some("[unlikely(x > 5)]")]);
    assert_eq!(conds(&b, g, "c").0, Some("[k in {1, 2}]"));
    assert_eq!(
        conds(&b, g, "d").0,
        Some("[k in {1, 2, 3}]"),
        "case 2 falls through"
    );
    assert_eq!(conds(&b, g, "e").0, Some("[k == 4..6]"));
    assert_eq!(conds(&b, g, "f").0, Some("[k: default]"));
    // the same callee on two sites: the edge keeps what both share
    assert_eq!(conds(&b, g, "twice"), (None, vec![None, Some("[k == 9]")]));
    let nested = (
        Some("[x > 1]"),
        vec![Some("[x > 1]"), Some("[x > 1] && [k > 2]")],
    );
    assert_eq!(conds(&b, g, "inner"), nested);
    // calls through a pointer and a callback the standard library makes
    assert_eq!(conds(&b, g, "cb").1, [Some("[k == 7]")]);
    assert_eq!(conds(&b, g, "by_value").1, [Some("[k == 8]")]);
    // qsort; `__builtin_expect` is the compiler's, in neither count
    assert_eq!(outside(&b, g), (Some(0), Some(1)));
    let _ = fs::remove_dir_all(base);
}

const SHARED_H: &str = r#"#pragma once
#include <stdio.h>
#include <ext.h>
#include "gvar.h"
inline void shared_log(int x) {
#ifdef UNIT_TEST
    puts("test");
#endif
    (void)x;
}
inline void shared_both() { puts("both"); }
struct Mine : ExtBase { void run() override; };
"#;

const PROD_CPP: &str = r#"#include "shared.h"
struct Plain { int a; };
void Mine::run() {}
void set_all(int v) { gvar_set_var(v); puts("set"); shared_log(v); shared_both(); }
int countdown(int n) { Plain p; Plain q = p; q = p; return n ? countdown(n - 1) : 0; }
void drive(ExtBase* e) { e->run(); e->stop(); }
int main() { Mine m; drive(&m); set_all(1); return countdown(2); }
"#;

const TEST_CPP: &str = r#"#include "shared.h"
struct Registrar { Registrar(const char*, void (*)()) {} };
#define MY_TEST(name) \
  static void name(); \
  static const Registrar name##_reg(#name, &name); \
  static void name()
MY_TEST(logs) { shared_log(1); shared_both(); }
"#;

#[test]
fn outside_calls_count_production_units_only() {
    let base = fixture(
        "outside",
        &[
            ("repo/shared.h", SHARED_H),
            ("repo/gvar.h", "void gvar_set_var(int v);\n"),
            (
                "repo/gvar.cc",
                "#include \"gvar.h\"\nvoid gvar_set_var(int) {}\n",
            ),
            ("repo/prod.cpp", PROD_CPP),
            ("repo/unit_test.cpp", TEST_CPP),
            (
                "sys/ext.h",
                "struct ExtBase { virtual ~ExtBase() {} virtual void run() {} virtual void stop() {} };\n",
            ),
        ],
    );
    let sys: &[&str] = &["-isystem", "{base}/sys"];
    let test: &[&str] = &["-isystem", "{base}/sys", "-DUNIT_TEST"];
    let toml = "[cpp]\ntest_macros = [\"MY_TEST\"]";
    // gvar.cc is not in the compile commands: gvar_set_var is declared, never defined
    for units in [
        [("prod.cpp", sys), ("unit_test.cpp", test)],
        [("unit_test.cpp", test), ("prod.cpp", sys)],
    ] {
        let b = build(&base, &units, toml, Extra::default());
        assert_eq!(
            outside(&b, "set_all"),
            (Some(1), Some(1)),
            "gvar_set_var; puts"
        );
        // a self-call and the compiler's special members of Plain reach nothing to index
        assert_eq!(outside(&b, "countdown"), (Some(0), Some(0)));
        // ExtBase::run reaches Mine::run; ExtBase::stop has no override in the repository
        assert_eq!(outside(&b, "drive"), (Some(0), Some(1)));
        // only the test unit's copy of shared_log calls puts; shared_both's call is in both units
        assert_eq!(outside(&b, "shared_log"), (Some(0), Some(0)));
        assert_eq!(outside(&b, "shared_both"), (Some(0), Some(1)));
    }
    let _ = fs::remove_dir_all(base);
}

const REFS_CPP: &str = r#"int g_eq, g_add, g_poke, g_mut, g_peek, g_cc;
struct Acc { Acc& operator=(int); Acc& operator+=(int); Acc& operator++(); };
Acc acc_a, acc_b, acc_c;
void poke(int* p);
void mutate(int& v);
void peek(const int* p);
void assign() { g_eq = 1; }
void add() { g_add += 2; }
void lend() { poke(&g_poke); mutate(g_mut); }
void show() { peek(&g_peek); }
void cast() { poke(const_cast<int*>(&g_cc)); }
void ops() { acc_a = 1; acc_b += 2; ++acc_c; }
"#;

#[test]
fn refs_tell_writes_from_may_writes() {
    let base = fixture("refs", &[("repo/refs.cpp", REFS_CPP)]);
    let b = build(&base, &[("refs.cpp", &[])], "", Extra::default());
    let refs = b.atlas.refs.as_ref().expect("refs");
    let access = |f: &str| -> Vec<(&str, u8)> {
        let uses = &refs.by_fn[&format!("inv::{f}")];
        let named = uses
            .iter()
            .map(|u| (refs.symbols[u.sym as usize].name.as_str(), u.access));
        let mut v: Vec<_> = named.filter(|(n, _)| *n != "Acc").collect();
        v.sort();
        v
    };
    assert_eq!(access("assign"), [("g_eq", 2)]);
    assert_eq!(access("add"), [("g_add", 3)]);
    assert_eq!(access("lend"), [("g_mut", 4), ("g_poke", 4)]);
    assert_eq!(
        access("show"),
        [("g_peek", 1)],
        "a const int* parameter only reads"
    );
    assert_eq!(access("cast"), [("g_cc", 4)]);
    assert_eq!(access("ops"), [("acc_a", 2), ("acc_b", 3), ("acc_c", 3)]);
    let _ = fs::remove_dir_all(base);
}

const HOT_H: &str = r#"#pragma once
void hot();
void warm();
inline void shared(int x) {
#ifdef VARIANT_A
    if (x)
#endif
        warm();
    if (x > 2) hot();
}
"#;

#[test]
fn file_hashes_cache_round_trip_and_unit_order() {
    let base = fixture(
        "hashes",
        &[
            ("repo/hot.h", HOT_H),
            (
                "repo/a.cpp",
                "#include \"hot.h\"\n#include <v.h>\nvoid hot() {}\nvoid a1() { hot(); vend(); }\nvoid a2() { hot(); shared(1); }\n",
            ),
            (
                "repo/@real/b.cpp",
                "#include \"../hot.h\"\nvoid warm() {}\nvoid b1() { hot(); }\nvoid b2() { hot(); }\nvoid b3() { hot(); shared(2); }\n",
            ),
            (
                "vendor/v.h",
                "#pragma once\ninline int vend() { return 1; }\n",
            ),
        ],
    );
    let a: &[&str] = &["-DVARIANT_A", "-I{base}/vendor"];
    let extra = |cache| Extra {
        cache,
        include_roots: vec![format!("vend={}", base.join("vendor").display())],
        ..Extra::default()
    };
    let cache = Cache::open(&base.join("cache")).unwrap();
    let units = [("a.cpp", a), ("@real/b.cpp", &[][..])];
    let cold = build(&base, &units, "", extra(Some(&cache)));
    let warm = build(&base, &units, "", extra(Some(&cache)));
    let reversed = build(&base, &[units[1], units[0]], "", extra(None));
    assert!(
        cold.atlas
            .base
            .functions
            .iter()
            .any(|f| f.file == "@vend/v.h")
    );
    let hashes = cold.atlas.file_hashes.as_ref().expect("fileHashes");
    let files: Vec<&str> = hashes.keys().map(String::as_str).collect();
    assert_eq!(
        files,
        ["@real/b.cpp", "a.cpp", "hot.h"],
        "no include root's files"
    );
    assert!(hashes.values().all(|h| h.len() == 32));
    assert_eq!(warm.report.cache.as_ref().map(|c| c.hits), Some(2));
    // the unit with VARIANT_A guards the call, the other does not: one site, unguarded
    assert_eq!(conds(&cold, "shared", "warm"), (None, vec![None]));
    assert_eq!(conds(&cold, "shared", "hot").0, Some("[x > 2]"));
    let view = |b: &Built| {
        let mut edges = b.atlas.base.edges.clone();
        edges.sort_by(|x, y| (&x.from, &x.to).cmp(&(&y.from, &y.to)));
        let mut fs: Vec<_> = (b.atlas.base.functions.iter())
            .map(|f| {
                (
                    f.id.clone(),
                    f.hub.as_ref().map(|h| h.callers),
                    f.unindexed_calls,
                )
            })
            .collect();
        fs.sort();
        (
            serde_json::to_value(edges).unwrap(),
            fs,
            b.atlas.file_hashes.clone(),
        )
    };
    assert_eq!(view(&cold), view(&warm));
    assert_eq!(view(&cold), view(&reversed));
    // a1, a2, b1, b2, b3 and shared
    assert_eq!(
        view(&cold).1.iter().find(|f| f.0 == "inv::hot").unwrap().1,
        Some(6)
    );
    let _ = fs::remove_dir_all(base);
}
