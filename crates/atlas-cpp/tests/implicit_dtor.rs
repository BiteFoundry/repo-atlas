//! Implicit scope-exit destructor edges (RCA 4) verified with actual libclang,
//! `atlas_engine::Graph` reachability, and `atlas_model::validate`.
use atlas_engine::Graph;
use atlas_extract::config::Config;
use atlas_model::History;
use atlas_model::schema::{BaseCommit, Confidence, Edge, EdgeKind, Repo};
use serde_json::json;
use std::path::{Path, PathBuf};

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("atlas-cpp-dtor-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).expect("temp dir");
    d
}

fn build_fixture(dir: &Path, files: &[(&str, &str)]) -> atlas_cpp::Built {
    atlas_cpp::libclang_available().expect("libclang must be available for C++ dtor tests");
    let mut entries = Vec::new();
    let root = atlas_cpp::paths::simplify(std::fs::canonicalize(dir).expect("canonical dir"));
    let inc = format!("-I{}", root.display());
    for (rel, content) in files {
        let p = root.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).expect("mkdir");
        }
        std::fs::write(&p, content).expect("write source");
        if rel.ends_with(".cpp") || rel.ends_with(".cc") {
            let abs = atlas_cpp::paths::simplify(std::fs::canonicalize(&p).expect("canonical file"));
            let abs_s = abs.display().to_string();
            entries.push(json!({
                "directory": root.display().to_string(),
                "file": abs_s,
                "arguments": ["clang++", "-std=c++17", "-fexceptions", &inc, "-c", abs_s],
            }));
        }
    }
    let cc = root.join("compile_commands.json");
    std::fs::write(&cc, serde_json::Value::Array(entries).to_string()).expect("write compdb");
    let built = atlas_cpp::build(&atlas_cpp::Options {
        dir: root,
        compile_commands: Some(cc),
        jobs: 1,
        worker: None,
        repo: Repo {
            name: "dtor-fixture".into(),
            badge: None,
            example: None,
            version: None,
            lang: None,
        },
        commit: BaseCommit {
            sha: "0000000".into(),
            title: None,
            pr: None,
            merged_at: None,
        },
        config: &Config::default(),
    })
    .expect("atlas_cpp::build");
    assert_eq!(built.report.units_with_errors, 0, "{:?}", built.report.errors);
    let data = serde_json::to_value(&built.atlas).expect("serialize atlas");
    let report = atlas_model::validate(&data);
    assert!(report.ok(), "validation errors: {:?}", report.errors);
    built
}

fn find_edge<'a>(edges: &'a [Edge], from: &str, to: &str) -> Option<&'a Edge> {
    edges.iter().find(|e| e.from == from && e.to == to)
}

fn reaches(atlas: &atlas_model::Atlas, from: &str, to: &str) -> bool {
    let history = History::new(atlas);
    let snap = history.snapshot(0);
    let graph = Graph::new(&snap);
    let f = graph.node(from).unwrap_or_else(|| panic!("missing node {from}"));
    let t = graph.node(to).unwrap_or_else(|| panic!("missing node {to}"));
    graph.bfs(f).has(t)
}

#[test]
fn implicit_scope_dtors_distinguish_owned_borrowed_explicit_and_throwing_ctors() {
    let dir = temp("matrix");
    let header = r#"#pragma once
extern "C" int puts(const char*);

struct Guard {
    ~Guard() { puts("guard-drop"); }
};

struct Plain {
    int x = 0;
};

struct AlwaysThrowsGuard {
    AlwaysThrowsGuard() { throw 1; }
    ~AlwaysThrowsGuard() { puts("always-throws-drop"); }
};

struct CrossFailGuard {
    CrossFailGuard();
    ~CrossFailGuard();
};

void cross_always_throws();

struct TransitiveFailGuard {
    TransitiveFailGuard() { cross_always_throws(); }
    ~TransitiveFailGuard() { puts("transitive-fail-drop"); }
};

struct MaybeThrowsGuard {
    explicit MaybeThrowsGuard(bool fail) {
        if (fail) throw 1;
    }
    ~MaybeThrowsGuard() { puts("maybe-throws-drop"); }
};

template <typename T>
struct Scoped {
    T value;
    ~Scoped() { puts("scoped-drop"); }
};

using GuardAlias = Guard;
"#;

    let impl_cpp = r#"#include "types.hpp"

void cross_always_throws() {
    throw 42;
}

CrossFailGuard::CrossFailGuard() {
    throw 7;
}

CrossFailGuard::~CrossFailGuard() {
    puts("cross-fail-drop");
}
"#;

    let main_cpp = r#"#include "types.hpp"

void owned() {
    Guard g;
    puts("owned");
}

void borrowed_ref(Guard& g) {
    (void)g;
    puts("borrowed-ref");
}

void borrowed_const_ref(const Guard& g) {
    (void)g;
    puts("borrowed-const-ref");
}

void borrowed_ptr(Guard* p) {
    (void)p;
    puts("borrowed-ptr");
}

void no_dtor() {
    Plain p;
    (void)p;
}

void static_local() {
    static Guard s;
    (void)s;
}

void explicit_destroy(Guard* p) {
    p->~Guard();
}

void always_throws_ctor() {
    AlwaysThrowsGuard g;
    puts("unreachable");
}

void cross_throws_ctor() {
    CrossFailGuard g;
    puts("unreachable");
}

void transitive_throws_ctor() {
    TransitiveFailGuard g;
    puts("unreachable");
}

void maybe_throws_ctor(bool fail) {
    MaybeThrowsGuard g(fail);
    puts("maybe-ok");
}

void unwind_only_throw() {
    Guard g;
    throw 1;
}

void unwind_only_after_failing_ctor() {
    Guard g;
    AlwaysThrowsGuard bad;
    puts("unreachable");
}

void unwind_only_after_cross_throw() {
    Guard g;
    cross_always_throws();
}

void normal_with_early_return(bool early) {
    Guard g;
    if (early) {
        return;
    }
    throw 1;
}

void normal_try_catch_absorbs() {
    Guard g;
    try {
        throw 1;
    } catch (...) {
        puts("caught");
    }
}

void owned_and_explicit(Guard* other) {
    Guard g;
    other->~Guard();
}

void alias_and_array() {
    GuardAlias a;
    Guard arr[2];
    (void)a;
    (void)arr;
}

void by_value_param(Guard g) {
    (void)g;
    puts("by-value");
}

void by_value_param_throws(Guard g) {
    (void)g;
    throw 1;
}

void heap_only() {
    Guard* p = new Guard();
    delete p;
}

void inner_block_exits_before_throw() {
    {
        Guard inner;
        puts("inner");
    }
    throw 1;
}

void templated_raii() {
    Scoped<int> s{1};
    (void)s;
}

int main() {
    owned();
    Guard g;
    borrowed_ref(g);
    borrowed_const_ref(g);
    borrowed_ptr(&g);
    no_dtor();
    static_local();
    explicit_destroy(&g);
    maybe_throws_ctor(false);
    normal_with_early_return(true);
    normal_try_catch_absorbs();
    owned_and_explicit(&g);
    alias_and_array();
    by_value_param(Guard{});
    heap_only();
    templated_raii();
    return 0;
}
"#;

    let built = build_fixture(
        &dir,
        &[
            ("types.hpp", header),
            ("impl.cpp", impl_cpp),
            ("main.cpp", main_cpp),
        ],
    );
    let _ = std::fs::remove_dir_all(&dir);

    let edges = &built.atlas.base.edges;
    let guard_dtor = "dtor-fixture::Guard::~Guard";
    let fail_ctor = "dtor-fixture::AlwaysThrowsGuard::AlwaysThrowsGuard";
    let fail_dtor = "dtor-fixture::AlwaysThrowsGuard::~AlwaysThrowsGuard";
    let cross_fail_ctor = "dtor-fixture::CrossFailGuard::CrossFailGuard";
    let cross_fail_dtor = "dtor-fixture::CrossFailGuard::~CrossFailGuard";
    let trans_fail_dtor = "dtor-fixture::TransitiveFailGuard::~TransitiveFailGuard";
    let maybe_dtor = "dtor-fixture::MaybeThrowsGuard::~MaybeThrowsGuard";

    // 1. Owned automatic local: inferred call edge on normal exit (`cond: None`).
    let e_owned = find_edge(edges, "dtor-fixture::owned", guard_dtor)
        .expect("owned -> Guard::~Guard must exist");
    assert_eq!(e_owned.kind, EdgeKind::Call);
    assert_eq!(e_owned.conf, Some(Confidence::Inferred));
    assert_eq!(e_owned.via.as_deref(), Some("implicit dtor"));
    assert_eq!(e_owned.cond, None);
    assert!(reaches(&built.atlas, "dtor-fixture::owned", guard_dtor));

    // 2. Borrowed references/pointers, no-destructor types, and static locals: 0 dtor edges.
    for caller in [
        "dtor-fixture::borrowed_ref",
        "dtor-fixture::borrowed_const_ref",
        "dtor-fixture::borrowed_ptr",
        "dtor-fixture::no_dtor",
        "dtor-fixture::static_local",
    ] {
        assert!(
            find_edge(edges, caller, guard_dtor).is_none(),
            "unexpected dtor edge from {caller}"
        );
        assert!(
            !reaches(&built.atlas, caller, guard_dtor),
            "{caller} must not reach Guard::~Guard"
        );
    }

    // 3. Explicit destructor call: direct, non-inferred call edge, count == 1.
    let explicit_matches: Vec<&Edge> = edges
        .iter()
        .filter(|e| e.from == "dtor-fixture::explicit_destroy" && e.to == guard_dtor)
        .collect();
    assert_eq!(explicit_matches.len(), 1);
    assert_eq!(explicit_matches[0].kind, EdgeKind::Call);
    assert_eq!(explicit_matches[0].conf, None);
    assert_eq!(explicit_matches[0].via, None);
    assert_eq!(explicit_matches[0].cond, None);

    // Explicit call + owned local in the same function: deduplicated to 1 direct edge.
    let both_matches: Vec<&Edge> = edges
        .iter()
        .filter(|e| e.from == "dtor-fixture::owned_and_explicit" && e.to == guard_dtor)
        .collect();
    assert_eq!(both_matches.len(), 1);
    assert_eq!(both_matches[0].conf, None);
    assert_eq!(both_matches[0].via, None);
    assert_eq!(both_matches[0].cond, None);

    // 4. Constructors that ALWAYS throw: constructor IS called, destructor NEVER runs.
    assert!(find_edge(edges, "dtor-fixture::always_throws_ctor", fail_ctor).is_some());
    assert!(
        find_edge(edges, "dtor-fixture::always_throws_ctor", fail_dtor).is_none(),
        "AlwaysThrowsGuard::~AlwaysThrowsGuard must not run when ctor always throws"
    );
    assert!(!reaches(
        &built.atlas,
        "dtor-fixture::always_throws_ctor",
        fail_dtor
    ));

    assert!(find_edge(edges, "dtor-fixture::cross_throws_ctor", cross_fail_ctor).is_some());
    assert!(
        find_edge(edges, "dtor-fixture::cross_throws_ctor", cross_fail_dtor).is_none(),
        "CrossFailGuard::~CrossFailGuard must not run when cross-TU ctor always throws"
    );

    assert!(
        find_edge(edges, "dtor-fixture::transitive_throws_ctor", trans_fail_dtor).is_none(),
        "TransitiveFailGuard::~TransitiveFailGuard must not run when ctor transitively always throws"
    );

    // 5. Constructor that only conditionally throws: destructor CAN run on normal exit.
    let e_maybe = find_edge(edges, "dtor-fixture::maybe_throws_ctor", maybe_dtor)
        .expect("maybe_throws_ctor -> MaybeThrowsGuard::~MaybeThrowsGuard must exist");
    assert_eq!(e_maybe.conf, Some(Confidence::Inferred));
    assert_eq!(e_maybe.via.as_deref(), Some("implicit dtor"));
    assert_eq!(e_maybe.cond, None);

    // 6. Normal vs exception-unwind cleanup distinctions.
    for unwind_caller in [
        "dtor-fixture::unwind_only_throw",
        "dtor-fixture::unwind_only_after_failing_ctor",
        "dtor-fixture::unwind_only_after_cross_throw",
    ] {
        let e = find_edge(edges, unwind_caller, guard_dtor)
            .unwrap_or_else(|| panic!("{unwind_caller} -> Guard::~Guard must exist"));
        assert_eq!(e.kind, EdgeKind::Call);
        assert_eq!(e.conf, Some(Confidence::Inferred));
        assert_eq!(e.via.as_deref(), Some("implicit dtor"));
        assert_eq!(
            e.cond.as_deref(),
            Some("unwind"),
            "{unwind_caller} cleanup must be marked unwind-only"
        );
    }
    // In `unwind_only_after_failing_ctor`, `Guard g` unwinds, while `AlwaysThrowsGuard bad` never
    // finishes construction and must NOT emit `~AlwaysThrowsGuard`.
    assert!(
        find_edge(
            edges,
            "dtor-fixture::unwind_only_after_failing_ctor",
            fail_dtor
        )
        .is_none()
    );

    // Early return, absorbed try/catch, inner block before throw, alias/array, and by-value param
    // all have reachable normal scope exits (`cond: None`).
    for normal_caller in [
        "dtor-fixture::normal_with_early_return",
        "dtor-fixture::normal_try_catch_absorbs",
        "dtor-fixture::alias_and_array",
        "dtor-fixture::by_value_param",
        "dtor-fixture::inner_block_exits_before_throw",
    ] {
        let e = find_edge(edges, normal_caller, guard_dtor)
            .unwrap_or_else(|| panic!("{normal_caller} -> Guard::~Guard must exist"));
        assert_eq!(e.conf, Some(Confidence::Inferred));
        assert_eq!(e.cond, None, "{normal_caller} has reachable normal exit");
    }

    let e_val_throw = find_edge(edges, "dtor-fixture::by_value_param_throws", guard_dtor)
        .expect("by_value_param_throws -> Guard::~Guard must exist");
    assert_eq!(e_val_throw.conf, Some(Confidence::Inferred));
    assert_eq!(e_val_throw.cond.as_deref(), Some("unwind"));

    // Heap new/delete does not create an automatic scope-exit destructor edge.
    assert!(find_edge(edges, "dtor-fixture::heap_only", guard_dtor).is_none());

    // Templated RAII class `Scoped<int>` connects to `Scoped::~Scoped`.
    let scoped_dtor = "dtor-fixture::Scoped::~Scoped";
    let e_scoped = find_edge(edges, "dtor-fixture::templated_raii", scoped_dtor)
        .expect("templated_raii -> Scoped::~Scoped must exist");
    assert_eq!(e_scoped.conf, Some(Confidence::Inferred));
    assert_eq!(e_scoped.via.as_deref(), Some("implicit dtor"));
    assert_eq!(e_scoped.cond, None);
}

#[test]
fn cpp_precise_fixture_emits_scoped_guard_dtor_without_cmake() {
    atlas_cpp::libclang_available().expect("libclang must be available");
    let fx = atlas_cpp::paths::simplify(
        std::fs::canonicalize(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/cpp-precise"),
        )
        .expect("cpp-precise fixture"),
    );
    let dir = temp("precise-dtor");
    let include = format!("-I{}", fx.join("include").display());
    let entries: Vec<serde_json::Value> = [
        "src/env.cpp",
        "src/precise.cpp",
        "src/scope.cpp",
        "src/text.cpp",
    ]
    .iter()
    .map(|f| {
        let abs = fx.join(f).display().to_string();
        json!({
            "directory": dir.display().to_string(),
            "file": abs,
            "arguments": ["clang++", "-std=c++17", &include, "-c", abs],
        })
    })
    .collect();
    let cc = dir.join("compile_commands.json");
    std::fs::write(&cc, serde_json::Value::Array(entries).to_string()).expect("write compdb");
    let built = atlas_cpp::build(&atlas_cpp::Options {
        dir: fx,
        compile_commands: Some(cc),
        jobs: 1,
        worker: None,
        repo: Repo {
            name: "cpp-precise".into(),
            badge: None,
            example: None,
            version: None,
            lang: None,
        },
        commit: BaseCommit {
            sha: "0000000".into(),
            title: None,
            pr: None,
            merged_at: None,
        },
        config: &Config::default(),
    })
    .expect("build cpp-precise");
    let _ = std::fs::remove_dir_all(&dir);

    assert_eq!(built.report.units_with_errors, 0, "{:?}", built.report.errors);
    let data = serde_json::to_value(&built.atlas).expect("json");
    let report = atlas_model::validate(&data);
    assert!(report.ok(), "{:?}", report.errors);

    let scoped = built
        .atlas
        .base
        .functions
        .iter()
        .find(|f| f.name == "scoped")
        .expect("scoped")
        .id
        .clone();
    let drop_fn = built
        .atlas
        .base
        .functions
        .iter()
        .find(|f| f.name == "drop")
        .expect("drop")
        .id
        .clone();
    let guard_dtor = built
        .atlas
        .base
        .functions
        .iter()
        .find(|f| f.name == "Guard::~Guard")
        .expect("Guard::~Guard")
        .id
        .clone();

    let e = find_edge(&built.atlas.base.edges, &scoped, &guard_dtor)
        .expect("precise::scoped -> Guard::~Guard must exist");
    assert_eq!(e.kind, EdgeKind::Call);
    assert_eq!(e.conf, Some(Confidence::Inferred));
    assert_eq!(e.via.as_deref(), Some("implicit dtor"));
    assert_eq!(e.cond, None);
    assert!(
        find_edge(&built.atlas.base.edges, &drop_fn, &guard_dtor).is_none(),
        "precise::drop(Guard*) must not emit an automatic scope destructor edge"
    );
}

