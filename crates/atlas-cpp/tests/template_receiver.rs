//! Specialized template receiver bindings with per-caller contexts (RCA 6), verified with actual
//! libclang, `atlas_engine::Graph` context-aware traversal, `atlas_model::validate`, binary
//! packing round-trip, and LLVM IR cross-checks.
use atlas_common::config::Config;
use atlas_engine::Graph;
use atlas_model::History;
use atlas_model::packed;
use atlas_model::schema::{BaseCommit, Confidence, Edge, EdgeKind, Repo};
use serde_json::json;
use std::path::{Path, PathBuf};

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("atlas-cpp-tpl-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).expect("temp dir");
    d
}

fn build_fixture(dir: &Path, name: &str, files: &[(&str, &str)]) -> atlas_cpp::Built {
    atlas_cpp::libclang_available().expect("libclang must be available for C++ template tests");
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
            name: name.into(),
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

fn clangxx_path() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("LIBCLANG_PATH") {
        let dir = PathBuf::from(p);
        let exe = if cfg!(windows) {
            "clang++.exe"
        } else {
            "clang++"
        };
        let cand = dir.join(exe);
        if cand.is_file() {
            return Some(cand);
        }
    }
    if std::process::Command::new("clang++")
        .arg("--version")
        .output()
        .is_ok()
    {
        return Some(PathBuf::from("clang++"));
    }
    None
}

fn emit_llvm_ir(src_file: &Path, include_dir: &Path, opt: &str) -> Option<String> {
    let clangxx = clangxx_path()?;
    let out = std::process::Command::new(clangxx)
        .arg("-std=c++17")
        .arg("-S")
        .arg("-emit-llvm")
        .arg(opt)
        .arg(format!("-I{}", include_dir.display()))
        .arg(src_file)
        .arg("-o")
        .arg("-")
        .output()
        .ok()?;
    assert!(
        out.status.success(),
        "clang++ -emit-llvm failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Extract the IR body of the first `define` whose header line contains `needle`.
fn ir_fn_body<'a>(ir: &'a str, needle: &str) -> Option<&'a str> {
    let start = ir
        .lines()
        .position(|l| l.starts_with("define ") && l.contains(needle))?;
    let mut offset = 0usize;
    for l in ir.lines().take(start) {
        offset += l.len() + 1;
    }
    let rest = &ir[offset..];
    let end = rest.find("\n}\n").map(|i| i + 3).unwrap_or(rest.len());
    Some(&rest[..end])
}

#[test]
fn alpha_only_reaches_alpha_process_without_beta_leak() {
    let dir = temp("alpha-only");
    let src = r#"extern "C" int puts(const char*);

struct Alpha {
    void process() { puts("alpha"); }
};

struct Beta {
    void process() { puts("beta"); }
};

template <class Handler>
void handle(Handler& h) {
    h.process();
}

void call_explicit() {
    Alpha a;
    handle<Alpha>(a);
}

int main() {
    Alpha a;
    handle(a);
    call_explicit();
    return 0;
}
"#;
    let built = build_fixture(&dir, "alpha-only", &[("main.cpp", src)]);

    // Cross-check with actual LLVM IR when clang++ is available.
    if let Some(ir) = emit_llvm_ir(&dir.join("main.cpp"), &dir, "-O0") {
        let handle_alpha =
            ir_fn_body(&ir, "handle").expect("LLVM IR must contain handle<Alpha> specialization");
        assert!(
            handle_alpha.contains("process") && handle_alpha.contains("Alpha"),
            "handle<Alpha> IR must call Alpha::process:\n{handle_alpha}"
        );
        assert!(
            !handle_alpha.contains("Beta"),
            "handle<Alpha> IR must not mention Beta:\n{handle_alpha}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);

    let edges = &built.atlas.base.edges;
    let e = find_edge(edges, "alpha-only::handle", "alpha-only::Alpha::process")
        .expect("handle -> Alpha::process must exist");
    assert_eq!(e.kind, EdgeKind::Call);
    assert_eq!(e.conf, Some(Confidence::Inferred));
    assert_eq!(e.via.as_deref(), Some("template receiver"));
    assert_eq!(
        e.ctx, None,
        "single concrete specialization needs no ctx rules"
    );

    assert!(
        find_edge(edges, "alpha-only::handle", "alpha-only::Beta::process").is_none(),
        "unused Beta::process must not be connected"
    );

    assert!(reaches(
        &built.atlas,
        "alpha-only::main",
        "alpha-only::Alpha::process"
    ));
    assert!(!reaches(
        &built.atlas,
        "alpha-only::main",
        "alpha-only::Beta::process"
    ));
    assert!(reaches(
        &built.atlas,
        "alpha-only::call_explicit",
        "alpha-only::Alpha::process"
    ));
    assert!(!reaches(
        &built.atlas,
        "alpha-only::call_explicit",
        "alpha-only::Beta::process"
    ));
}

#[test]
fn alpha_and_beta_preserve_per_caller_contexts_across_direct_forwarded_ptr_and_class_templates() {
    let dir = temp("alpha-beta-ctx");
    let header = r#"#pragma once
extern "C" int puts(const char*);

inline void shared_log() { puts("log"); }

struct Alpha {
    void process() { puts("alpha"); }
    int tag() { return 1; }
    int tag() const { return 2; }
};

struct Beta {
    void process() { puts("beta"); }
    int tag() { return 3; }
    int tag() const { return 4; }
};

struct Unmatched {
    void process(); // declared only, not defined in repo
};

template <class Handler>
void handle(Handler& h) {
    shared_log();
    h.process();
}

template <class Handler>
void handle_ptr(Handler* h) {
    h->process();
}

template <class Handler>
void inner(Handler& h) {
    h.process();
}

template <class Handler>
void outer(Handler& h) {
    inner(h);
}

template <class Handler>
struct Runner {
    Handler& h;
    void run() {
        h.process();
    }
};

template <class Handler>
int read_tag(const Handler& h) {
    return h.tag();
}

void run_alpha();
void run_beta();
void run_both();
void run_unmatched();
void fwd_alpha();
void fwd_beta();
void ptr_alpha();
void ptr_beta();
void runner_alpha();
void runner_beta();
int const_alpha();
"#;

    let alpha_cpp = r#"#include "common.hpp"

void run_alpha() {
    Alpha a;
    handle(a);
}

void fwd_alpha() {
    Alpha a;
    outer(a);
}

void ptr_alpha() {
    Alpha a;
    handle_ptr(&a);
}

void runner_alpha() {
    Alpha a;
    Runner<Alpha> r{a};
    r.run();
}

int const_alpha() {
    Alpha a;
    return read_tag(a);
}
"#;

    let beta_cpp = r#"#include "common.hpp"

void run_beta() {
    Beta b;
    handle(b);
}

void run_both() {
    Alpha a;
    Beta b;
    handle(a);
    handle(b);
}

void run_unmatched() {
    Unmatched u;
    handle(u);
}

void fwd_beta() {
    Beta b;
    outer(b);
}

void ptr_beta() {
    Beta b;
    handle_ptr(&b);
}

void runner_beta() {
    Beta b;
    Runner<Beta> r{b};
    r.run();
}

int main() {
    run_alpha();
    run_beta();
    run_both();
    fwd_alpha();
    fwd_beta();
    ptr_alpha();
    ptr_beta();
    runner_alpha();
    runner_beta();
    return const_alpha();
}
"#;

    let built = build_fixture(
        &dir,
        "ctx-tpl",
        &[
            ("common.hpp", header),
            ("alpha.cpp", alpha_cpp),
            ("beta.cpp", beta_cpp),
        ],
    );

    // LLVM IR cross-check on alpha.cpp and beta.cpp!
    if let Some(ir_alpha) = emit_llvm_ir(&dir.join("alpha.cpp"), &dir, "-O0") {
        let h_alpha = ir_fn_body(&ir_alpha, "handle").expect("handle<Alpha> in alpha.cpp IR");
        assert!(h_alpha.contains("Alpha") && h_alpha.contains("process"));
        assert!(!h_alpha.contains("Beta"));
    }
    if let Some(ir_beta) = emit_llvm_ir(&dir.join("beta.cpp"), &dir, "-O0") {
        let h_beta = ir_fn_body(&ir_beta, "Beta").expect("Beta specialization in beta.cpp IR");
        assert!(h_beta.contains("Beta"));
    }
    let _ = std::fs::remove_dir_all(&dir);

    let alpha_proc = "ctx-tpl::Alpha::process";
    let beta_proc = "ctx-tpl::Beta::process";
    let shared_log = "ctx-tpl::shared_log";

    // Verify context-aware reachability both on the live Atlas and after packed binary round-trip!
    let (packed_meta, _packed_code) = packed::encode(&built.atlas);
    let (unpacked, _) = packed::decode(&packed_meta).expect("unpack");

    for atlas in [&built.atlas, &unpacked] {
        // Direct function template `handle`:
        assert!(reaches(atlas, "ctx-tpl::run_alpha", alpha_proc));
        assert!(!reaches(atlas, "ctx-tpl::run_alpha", beta_proc));
        assert!(reaches(atlas, "ctx-tpl::run_alpha", shared_log));

        assert!(reaches(atlas, "ctx-tpl::run_beta", beta_proc));
        assert!(!reaches(atlas, "ctx-tpl::run_beta", alpha_proc));
        assert!(reaches(atlas, "ctx-tpl::run_beta", shared_log));

        // Caller passing both Alpha and Beta reaches both:
        assert!(reaches(atlas, "ctx-tpl::run_both", alpha_proc));
        assert!(reaches(atlas, "ctx-tpl::run_both", beta_proc));

        // Caller passing an unmatched type reaches `handle` & `shared_log`, NOT Alpha or Beta:
        assert!(reaches(atlas, "ctx-tpl::run_unmatched", "ctx-tpl::handle"));
        assert!(reaches(atlas, "ctx-tpl::run_unmatched", shared_log));
        assert!(!reaches(atlas, "ctx-tpl::run_unmatched", alpha_proc));
        assert!(!reaches(atlas, "ctx-tpl::run_unmatched", beta_proc));

        // Chained template forwarding `outer -> inner`:
        assert!(reaches(atlas, "ctx-tpl::fwd_alpha", alpha_proc));
        assert!(!reaches(atlas, "ctx-tpl::fwd_alpha", beta_proc));
        assert!(reaches(atlas, "ctx-tpl::fwd_beta", beta_proc));
        assert!(!reaches(atlas, "ctx-tpl::fwd_beta", alpha_proc));

        // Pointer receiver template `handle_ptr`:
        assert!(reaches(atlas, "ctx-tpl::ptr_alpha", alpha_proc));
        assert!(!reaches(atlas, "ctx-tpl::ptr_alpha", beta_proc));
        assert!(reaches(atlas, "ctx-tpl::ptr_beta", beta_proc));
        assert!(!reaches(atlas, "ctx-tpl::ptr_beta", alpha_proc));

        // Class template method `Runner<Handler>::run`:
        assert!(reaches(atlas, "ctx-tpl::runner_alpha", alpha_proc));
        assert!(!reaches(atlas, "ctx-tpl::runner_alpha", beta_proc));
        assert!(reaches(atlas, "ctx-tpl::runner_beta", beta_proc));
        assert!(!reaches(atlas, "ctx-tpl::runner_beta", alpha_proc));

        // Const receiver picks ONLY the `const` overload `Alpha::tag() const`:
        assert!(reaches(
            atlas,
            "ctx-tpl::const_alpha",
            "ctx-tpl::Alpha::tag() const"
        ));
        assert!(!reaches(
            atlas,
            "ctx-tpl::const_alpha",
            "ctx-tpl::Alpha::tag()"
        ));
        assert!(!reaches(
            atlas,
            "ctx-tpl::const_alpha",
            "ctx-tpl::Beta::tag() const"
        ));
    }

    // Check explicit `ctx` rules exist on `run_alpha -> handle`, `run_beta -> handle`,
    // `handle -> Alpha::process`, and `handle -> Beta::process`.
    let edges = &built.atlas.base.edges;
    assert!(
        find_edge(edges, "ctx-tpl::run_alpha", "ctx-tpl::handle")
            .and_then(|e| e.ctx.as_ref())
            .is_some()
    );
    assert!(
        find_edge(edges, "ctx-tpl::run_beta", "ctx-tpl::handle")
            .and_then(|e| e.ctx.as_ref())
            .is_some()
    );
    assert!(
        find_edge(edges, "ctx-tpl::handle", alpha_proc)
            .and_then(|e| e.ctx.as_ref())
            .is_some()
    );
    assert!(
        find_edge(edges, "ctx-tpl::handle", beta_proc)
            .and_then(|e| e.ctx.as_ref())
            .is_some()
    );
}

#[test]
fn cpp_precise_fixture_resolves_visit_printer_on_item_without_cmake() {
    atlas_cpp::libclang_available().expect("libclang must be available");
    let fx = atlas_cpp::paths::simplify(
        std::fs::canonicalize(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/cpp-precise"),
        )
        .expect("cpp-precise fixture"),
    );
    let dir = temp("precise-tpl");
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
            library: None,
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

    let text_demo = built
        .atlas
        .base
        .functions
        .iter()
        .find(|f| f.name == "text_demo")
        .expect("text_demo")
        .id
        .clone();
    let visit = built
        .atlas
        .base
        .functions
        .iter()
        .find(|f| f.name == "visit")
        .expect("visit")
        .id
        .clone();
    let on_item = built
        .atlas
        .base
        .functions
        .iter()
        .find(|f| f.name == "Printer::on_item")
        .expect("Printer::on_item")
        .id
        .clone();

    let e = find_edge(&built.atlas.base.edges, &visit, &on_item)
        .expect("precise::visit -> Printer::on_item must exist");
    assert_eq!(e.kind, EdgeKind::Call);
    assert_eq!(e.conf, Some(Confidence::Inferred));
    assert_eq!(e.via.as_deref(), Some("template receiver"));
    assert!(reaches(&built.atlas, &text_demo, &on_item));
}

#[test]
fn combined_dtors_and_templates_verify_ir_and_context_traversal() {
    let dir = temp("combined");
    let src = r#"extern "C" int puts(const char*);

struct Guard {
    ~Guard() { puts("guard-drop"); }
};

struct NoDtor {
    int value = 0;
};

struct AlwaysThrowsGuard {
    AlwaysThrowsGuard() { throw 1; }
    ~AlwaysThrowsGuard() { puts("never-called"); }
};

struct Alpha {
    void process() { puts("alpha"); }
};

struct Beta {
    void process() { puts("beta"); }
};

template <class Handler>
void handle(Handler& h) {
    Guard g;
    h.process();
}

void owned() {
    Guard g;
    puts("owned");
}

void borrowed(Guard& g) {
    (void)g;
}

void no_dtor() {
    NoDtor n;
    (void)n;
}

void explicit_destroy(Guard* p) {
    p->~Guard();
}

void failing_ctor() {
    AlwaysThrowsGuard bad;
    puts("unreachable");
}

void unwind_only() {
    Guard g;
    throw 1;
}

void run_alpha() {
    Alpha a;
    handle(a);
}

void run_beta() {
    Beta b;
    handle(b);
}

int main() {
    owned();
    Guard g;
    borrowed(g);
    no_dtor();
    explicit_destroy(&g);
    run_alpha();
    run_beta();
    return 0;
}
"#;
    let built = build_fixture(&dir, "combined", &[("main.cpp", src)]);

    // Cross-check LLVM IR directly (must run when clang++ is alongside libclang).
    let ir_o0 = emit_llvm_ir(&dir.join("main.cpp"), &dir, "-O0")
        .expect("clang++ must be available alongside LIBCLANG_PATH for LLVM IR cross-check");
    let ir_owned = ir_fn_body(&ir_o0, "owned").expect("IR for owned");
    assert!(
        ir_owned.contains("Guard"),
        "owned IR must invoke ~Guard:\n{ir_owned}"
    );
    let ir_unwind = ir_fn_body(&ir_o0, "unwind_only").expect("IR for unwind_only");
    assert!(
        ir_unwind.contains("Guard")
            && (ir_unwind.contains("cleanup") || ir_unwind.contains("landingpad")),
        "unwind_only IR must destroy Guard on exception unwind:\n{ir_unwind}"
    );
    // At -O1, LLVM proves AlwaysThrowsGuard::AlwaysThrowsGuard always throws and eliminates
    // ~AlwaysThrowsGuard as dead code in failing_ctor.
    let ir_o1 = emit_llvm_ir(&dir.join("main.cpp"), &dir, "-O1").expect("clang++ -O1 LLVM IR");
    let ir_failing = ir_fn_body(&ir_o1, "failing_ctor").expect("IR for failing_ctor");
    assert!(
        !ir_failing.contains("~AlwaysThrowsGuard") && !ir_failing.contains("??1AlwaysThrowsGuard"),
        "failing_ctor -O1 IR must not invoke ~AlwaysThrowsGuard:\n{ir_failing}"
    );
    let _ = std::fs::remove_dir_all(&dir);

    let atlas = &built.atlas;
    let edges = &atlas.base.edges;
    let guard_dtor = "combined::Guard::~Guard";
    let fail_dtor = "combined::AlwaysThrowsGuard::~AlwaysThrowsGuard";
    let alpha_proc = "combined::Alpha::process";
    let beta_proc = "combined::Beta::process";

    // Context-aware reachability per caller:
    assert!(reaches(atlas, "combined::run_alpha", alpha_proc));
    assert!(!reaches(atlas, "combined::run_alpha", beta_proc));
    assert!(reaches(atlas, "combined::run_alpha", guard_dtor));

    assert!(reaches(atlas, "combined::run_beta", beta_proc));
    assert!(!reaches(atlas, "combined::run_beta", alpha_proc));
    assert!(reaches(atlas, "combined::run_beta", guard_dtor));

    assert!(reaches(atlas, "combined::owned", guard_dtor));
    assert!(!reaches(atlas, "combined::borrowed", guard_dtor));
    assert!(!reaches(atlas, "combined::no_dtor", guard_dtor));
    assert!(!reaches(atlas, "combined::failing_ctor", fail_dtor));
    assert!(reaches(atlas, "combined::unwind_only", guard_dtor));
    assert!(reaches(atlas, "combined::explicit_destroy", guard_dtor));

    // Explicit dtor vs post-construction implicit dtor (both normal and post-throw cleanup)
    // vs failed construction (`failing_ctor` has 0 dtor edges):
    let e_exp = find_edge(edges, "combined::explicit_destroy", guard_dtor).expect("explicit");
    assert_eq!(
        (e_exp.conf, e_exp.via.as_deref(), e_exp.cond.as_deref()),
        (None, None, None)
    );

    let e_own = find_edge(edges, "combined::owned", guard_dtor).expect("owned");
    assert_eq!(
        (e_own.conf, e_own.via.as_deref(), e_own.cond.as_deref()),
        (Some(Confidence::Inferred), Some("implicit dtor"), None)
    );

    let e_unw = find_edge(edges, "combined::unwind_only", guard_dtor).expect("unwind_only");
    assert_eq!(
        (e_unw.conf, e_unw.via.as_deref(), e_unw.cond.as_deref()),
        (Some(Confidence::Inferred), Some("implicit dtor"), None)
    );
}

#[test]
fn dependent_negation_and_typed_lambda_shards() {
    let dir = temp("lambda-shards");
    let src = r#"
#include <functional>
enum class Flags { yes };
bool operator!(Flags f) { return f == Flags::yes; }
#define CHECK(x) (!!(x))
template<class T> struct Entry;
template<class T> struct Entry { bool ok() const { return true; } };
template<class T> struct Guard {
    T* ptr;
    bool checked(Entry<T>* e) { return CHECK(ptr && e) && CHECK(e->ok()) && CHECK(e != nullptr); }
    bool empty() { return !ptr; }
    bool unknown(T t) { return !t; }
};
struct Lru { void resize(int) {} };
template<class Table> struct Clock { void resize(int) {} };
template<class Shard> struct Cache {
    virtual void resize(int n) { each([=](Shard* s) { s->resize(n); }); }
    void each(const std::function<void(Shard*)>& fn) {}
    void each(const std::function<void(const Shard*)>& fn) const {}
};
struct LruCache : Cache<Lru> {};
template<class T> struct ClockCache : Cache<Clock<T>> {};
int main() { return 0; }
"#;
    let built = build_fixture(&dir, "shards", &[("main.cpp", src)]);
    let edges = &built.atlas.base.edges;
    let _ = std::fs::remove_dir_all(&dir);
    assert!(find_edge(edges, "shards::Guard::checked", "shards::operator!").is_none());
    assert!(find_edge(edges, "shards::Guard::empty", "shards::operator!").is_none());
    assert!(find_edge(edges, "shards::Guard::unknown", "shards::operator!").is_some());
    let targets: Vec<_> = edges
        .iter()
        .filter(|e| e.from == "shards::Cache::resize")
        .map(|e| e.to.as_str())
        .collect();
    assert!(targets.contains(&"shards::Lru::resize"), "{targets:?}");
    assert!(targets.contains(&"shards::Clock::resize"), "{targets:?}");
    assert_eq!(
        targets.iter().filter(|t| t.contains("::each")).count(),
        1,
        "{targets:?}"
    );
    assert!(
        targets
            .iter()
            .any(|t| t.contains("::each") && !t.ends_with(" const")),
        "{targets:?}"
    );
}

#[test]
fn callable_static_and_smart_pointer_template_calls_keep_per_caller_contexts() {
    let dir = temp("callable-static-smart");
    let src = r#"#include <memory>
extern "C" int puts(const char*);
struct Alpha {
    void operator()(int) const { puts("alpha call"); }
    static int make() { return 1; }
    virtual ~Alpha() {}
    virtual void work() { puts("alpha work"); }
};
struct AlphaKid : Alpha {
    void work() override { puts("kid work"); }
};
struct Beta {
    void operator()(int) const { puts("beta call"); }
    static int make() { return 2; }
    void work() { puts("beta work"); }
};
template <class F> void apply(const F& f) { f(1); }
template <class T> int build() { return T::make(); }
template <class T> void run(std::unique_ptr<T> p) { p->work(); }
void use_alpha() { apply(Alpha{}); build<Alpha>(); run(std::make_unique<Alpha>()); }
void use_beta() { apply(Beta{}); build<Beta>(); run(std::make_unique<Beta>()); }
int main() { use_alpha(); use_beta(); }
"#;
    let built = build_fixture(&dir, "tpl", &[("main.cpp", src)]);
    let _ = std::fs::remove_dir_all(&dir);
    let atlas = &built.atlas;
    let edges = &atlas.base.edges;
    for (template, method) in [("apply", "operator()"), ("build", "make"), ("run", "work")] {
        let (from, alpha, beta) = (
            format!("tpl::{template}"),
            format!("tpl::Alpha::{method}"),
            format!("tpl::Beta::{method}"),
        );
        for (to, caller, other) in [
            (&alpha, "tpl::use_alpha", &beta),
            (&beta, "tpl::use_beta", &alpha),
        ] {
            let e =
                find_edge(edges, &from, to).unwrap_or_else(|| panic!("{from} -> {to}: {edges:#?}"));
            assert_eq!(e.via.as_deref(), Some("template receiver"), "{e:?}");
            assert!(
                e.ctx.is_some(),
                "two specializations need per-caller rules: {e:?}"
            );
            assert!(reaches(atlas, caller, to), "{caller} -> {to}");
            assert!(!reaches(atlas, caller, other), "{caller} -/-> {other}");
        }
    }
    // a virtual method through a held `T` dispatches to its overrides too
    for to in ["tpl::Alpha::work", "tpl::AlphaKid::work"] {
        let e = find_edge(edges, "tpl::run", to).unwrap_or_else(|| panic!("run -> {to}"));
        assert_eq!(e.kind, EdgeKind::Dyn, "{e:?}");
    }
    assert!(!reaches(atlas, "tpl::use_beta", "tpl::AlphaKid::work"));
}
