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
    let root = atlas_cpp::paths::simplify(std::fs::canonicalize(dir).expect("canonical dir"));
    let inc = format!("-I{}", root.display());
    let mut entries = Vec::new();
    for (rel, content) in files {
        let p = root.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).expect("mkdir");
        }
        std::fs::write(&p, content).expect("write source");
        if rel.ends_with(".cpp") || rel.ends_with(".cc") {
            let abs =
                atlas_cpp::paths::simplify(std::fs::canonicalize(&p).expect("canonical file"));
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
    assert_eq!(
        built.report.units_with_errors, 0,
        "{:?}",
        built.report.errors
    );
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
    let f = graph
        .node(from)
        .unwrap_or_else(|| panic!("missing node {from}"));
    let t = graph
        .node(to)
        .unwrap_or_else(|| panic!("missing node {to}"));
    graph.bfs(f).has(t)
}

#[test]
fn implicit_scope_dtors_distinguish_owned_borrowed_explicit_and_throwing_ctors() {
    let dir = temp("matrix");
    let main_cpp = r#"extern "C" int puts(const char*);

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

struct OutOfLineThrowsGuard {
    OutOfLineThrowsGuard();
    ~OutOfLineThrowsGuard() { puts("ool-throws-drop"); }
};

OutOfLineThrowsGuard::OutOfLineThrowsGuard() {
    throw 2;
}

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

void heap_only() {
    Guard* p = new Guard();
    delete p;
}

void explicit_destroy(Guard* p) {
    p->~Guard();
}

void owned_and_explicit(Guard* other) {
    Guard g;
    other->~Guard();
}

void always_throws_ctor() {
    AlwaysThrowsGuard g;
    puts("unreachable");
}

void out_of_line_throws_ctor() {
    OutOfLineThrowsGuard g;
    puts("unreachable");
}

void maybe_throws_ctor(bool fail) {
    MaybeThrowsGuard g(fail);
    puts("maybe-ok");
}

void post_construction_throw() {
    Guard g;
    throw 1;
}

void guard_before_failing_ctor() {
    Guard g;
    AlwaysThrowsGuard bad;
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
    heap_only();
    explicit_destroy(&g);
    owned_and_explicit(&g);
    maybe_throws_ctor(false);
    alias_and_array();
    by_value_param(Guard{});
    templated_raii();
    return 0;
}
"#;

    let built = build_fixture(&dir, &[("main.cpp", main_cpp)]);
    let _ = std::fs::remove_dir_all(&dir);

    let edges = &built.atlas.base.edges;
    let guard_dtor = "dtor-fixture::Guard::~Guard";
    let fail_ctor = "dtor-fixture::AlwaysThrowsGuard::AlwaysThrowsGuard";
    let fail_dtor = "dtor-fixture::AlwaysThrowsGuard::~AlwaysThrowsGuard";
    let ool_ctor = "dtor-fixture::OutOfLineThrowsGuard::OutOfLineThrowsGuard";
    let ool_dtor = "dtor-fixture::OutOfLineThrowsGuard::~OutOfLineThrowsGuard";
    let maybe_dtor = "dtor-fixture::MaybeThrowsGuard::~MaybeThrowsGuard";

    // 1. Owned automatic locals (and aliases/arrays/by-value params/post-construction throw):
    // inferred `implicit dtor` edge representing possible scope-exit cleanup.
    for caller in [
        "dtor-fixture::owned",
        "dtor-fixture::post_construction_throw",
        "dtor-fixture::guard_before_failing_ctor",
        "dtor-fixture::alias_and_array",
        "dtor-fixture::by_value_param",
    ] {
        let e = find_edge(edges, caller, guard_dtor)
            .unwrap_or_else(|| panic!("{caller} -> Guard::~Guard must exist"));
        assert_eq!(e.kind, EdgeKind::Call);
        assert_eq!(e.conf, Some(Confidence::Inferred));
        assert_eq!(e.via.as_deref(), Some("implicit dtor"));
        assert_eq!(e.cond, None);
        assert!(reaches(&built.atlas, caller, guard_dtor));
    }

    // 2. Borrowed references/pointers, no-destructor types, and static locals:
    // 0 destructor edges.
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

    // `delete p` in `heap_only` is not an automatic scope-exit destructor (`implicit dtor`);
    // when Clang Mono-IR is available it is recorded as a direct call edge.
    if let Some(e) = find_edge(edges, "dtor-fixture::heap_only", guard_dtor) {
        assert_eq!(e.kind, EdgeKind::Call);
        assert_eq!(e.conf, None);
        assert_eq!(e.via, None);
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

    // Explicit call + owned local in the same function: deduplicated to 1 direct edge.
    let both_matches: Vec<&Edge> = edges
        .iter()
        .filter(|e| e.from == "dtor-fixture::owned_and_explicit" && e.to == guard_dtor)
        .collect();
    assert_eq!(both_matches.len(), 1);
    assert_eq!(both_matches[0].conf, None);
    assert_eq!(both_matches[0].via, None);

    // 4. Local constructors that ALWAYS throw (inline or out-of-line in the same TU):
    // constructor IS called, destructor NEVER runs.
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
    assert!(find_edge(edges, "dtor-fixture::guard_before_failing_ctor", fail_dtor).is_none());

    assert!(find_edge(edges, "dtor-fixture::out_of_line_throws_ctor", ool_ctor).is_some());
    assert!(
        find_edge(edges, "dtor-fixture::out_of_line_throws_ctor", ool_dtor).is_none(),
        "OutOfLineThrowsGuard::~OutOfLineThrowsGuard must not run when ctor always throws"
    );

    // 5. Constructor that only conditionally throws: construction can complete, so dtor edge exists.
    let e_maybe = find_edge(edges, "dtor-fixture::maybe_throws_ctor", maybe_dtor)
        .expect("maybe_throws_ctor -> MaybeThrowsGuard::~MaybeThrowsGuard must exist");
    assert_eq!(e_maybe.conf, Some(Confidence::Inferred));
    assert_eq!(e_maybe.via.as_deref(), Some("implicit dtor"));

    // 6. Templated RAII class `Scoped<int>` connects to `Scoped::~Scoped`.
    let scoped_dtor = "dtor-fixture::Scoped::~Scoped";
    let e_scoped = find_edge(edges, "dtor-fixture::templated_raii", scoped_dtor)
        .expect("templated_raii -> Scoped::~Scoped must exist");
    assert_eq!(e_scoped.conf, Some(Confidence::Inferred));
    assert_eq!(e_scoped.via.as_deref(), Some("implicit dtor"));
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

    assert_eq!(
        built.report.units_with_errors, 0,
        "{:?}",
        built.report.errors
    );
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
    if let Some(e) = find_edge(&built.atlas.base.edges, &drop_fn, &guard_dtor) {
        assert_eq!(e.kind, EdgeKind::Call);
        assert_eq!(e.conf, None);
        assert_eq!(
            e.via, None,
            "precise::drop(Guard*) must not emit an automatic scope destructor edge"
        );
    }
}

#[test]
fn nrvo_return_slot_preserves_competing_objects_and_exception_cleanups() {
    let dir = temp("nrvo");
    let built = build_fixture(
        &dir,
        &[(
            "nrvo.cpp",
            r#"
extern void observe();
extern void drop() noexcept;
struct G { G() {} ~G() { drop(); } };
G plain() { G result; return result; }
G competing() { G result; G extra; return result; }
G exceptional() { G result; observe(); return result; }
G param(G moved) { G result; return result; }
int call(int (*cb)()) { return cb(); }
int main() { plain(); competing(); exceptional(); param(G{}); }
"#,
        )],
    );
    assert_eq!(
        built.report.units_with_ir, 1,
        "{:?}",
        built.report.ir_errors
    );
    for (name, live) in [
        ("plain", false),
        ("competing", true),
        ("exceptional", true),
        ("param", true),
    ] {
        let from = format!("dtor-fixture::{name}");
        assert_eq!(
            find_edge(&built.atlas.base.edges, &from, "dtor-fixture::G::~G").is_some(),
            live,
            "{name}"
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn named_register_return_requires_private_flag_and_unique_cleanup_entry() {
    use atlas_extract::mono_ir::{DebugIndex, Lang, contract_units, parse_unit_ir};
    let ir = r#"define i32 @make() !dbg !1 {
entry:
  %retval = alloca %struct.G, align 4
  %nrvo = alloca i1, align 1
  store i1 false, ptr %nrvo, align 1
  store i1 true, ptr %nrvo, align 1
  %v = load i1, ptr %nrvo, align 1
  br i1 %v, label %done, label %cleanup

cleanup: ; preds = %entry
  call void @_ZN1GD1Ev(ptr %retval)
  br label %done

done:
  %p = getelementptr inbounds %struct.G, ptr %retval, i32 0, i32 0
  %r = load i32, ptr %p, align 4
  ret i32 %r
}
define void @_ZN1GD1Ev(ptr %this) !dbg !2 {
  ret void
}
!1 = distinct !DISubprogram(name: "make", file: !10, line: 1)
!2 = distinct !DISubprogram(name: "~G", file: !10, line: 2)
!10 = !DIFile(filename: "a.cc", directory: "")
"#;
    let ix = DebugIndex::new_cpp([
        ("a.cc", 1, "make", "make", ""),
        ("a.cc", 2, "dtor", "G::~G", ""),
    ]);
    let dead = |source: &str| {
        let unit = parse_unit_ir(source.as_bytes(), Path::new("."), Lang::Cpp).unwrap();
        contract_units(&[unit], &ix, Lang::Cpp)
            .dead_nrvo
            .get("make")
            .is_some_and(|set| set.contains("dtor"))
    };
    assert!(dead(ir));
    for different in [
        ir.replace(
            "store i1 true,",
            "call void @escape(ptr %nrvo)\n  store i1 true,",
        ),
        ir.replace(
            "store i1 true,",
            "br i1 %other, label %set, label %cleanup\nset:\n  store i1 true,",
        ),
        ir.replace("ret i32 %r", "ret i32 0"),
        ir.replace("store i1 true,", "store i1 false,"),
    ] {
        assert!(!dead(&different));
    }
}
