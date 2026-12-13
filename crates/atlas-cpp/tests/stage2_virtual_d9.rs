//! Stage 2A regression: the four D9 virtual call shapes, `Edge.candidates` (A4) and callbacks
//! handed to a function declared outside the repository (A7), read with libclang from a
//! hand-written `compile_commands.json`.
use atlas_common::config::Config;
use atlas_cpp::Built;
use atlas_model::schema::{BaseCommit, Confidence, Edge, EdgeKind, Repo};
use serde_json::{Value, json};
use std::{fs, path::PathBuf};

/// A temporary folder with the repository in `repo` (headers outside it go next to it).
fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("atlas-s2-d9-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(d.join("repo")).unwrap();
    atlas_cpp::paths::simplify(d.canonicalize().unwrap())
}

/// Writes `files` (relative to the temporary folder) and builds `repo` with one compile command
/// for each `(file, extra arguments)` of `units`, in that order. The atlas is always valid.
fn build(name: &str, files: &[(&str, &str)], units: &[(&str, &[&str])]) -> Built {
    atlas_cpp::libclang_available().expect("libclang");
    let tmp = temp(name);
    for (rel, code) in files {
        let p = tmp.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, code).unwrap();
    }
    let root = tmp.join("repo");
    let commands: Vec<Value> = units
        .iter()
        .map(|(rel, extra)| {
            let file = tmp.join(rel);
            let (cc, std) = if rel.ends_with(".c") {
                ("clang", "-std=c11")
            } else {
                ("clang++", "-std=c++20")
            };
            let mut args = vec![json!(cc)];
            if !extra.iter().any(|a| a.starts_with("-std=")) {
                args.push(json!(std));
            }
            args.extend(
                extra
                    .iter()
                    .map(|a| json!(a.replace("@TMP", &tmp.to_string_lossy()))),
            );
            args.extend([json!("-c"), json!(file)]);
            json!({"directory": root, "file": file, "arguments": args})
        })
        .collect();
    let db = tmp.join("compile_commands.json");
    fs::write(&db, serde_json::to_vec(&commands).unwrap()).unwrap();
    let built = atlas_cpp::build(&atlas_cpp::Options {
        dir: root,
        compile_commands: Some(db),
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
    .unwrap();
    let report = atlas_model::validate(&serde_json::to_value(&built.atlas).unwrap());
    assert!(report.ok(), "{name}: {:?}", report.errors);
    fs::remove_dir_all(tmp).unwrap();
    built
}

fn name_of<'a>(b: &'a Built, id: &str) -> &'a str {
    let f = b.atlas.base.functions.iter().find(|f| f.id == id);
    f.map_or("?", |f| f.name.as_str())
}

/// Every edge, for a failed assertion's message.
fn dump(b: &Built) -> String {
    let line = |e: &Edge| {
        format!(
            "{} -> {} {} via={:?} conf={:?} candidates={:?} sites={}\n",
            name_of(b, &e.from),
            name_of(b, &e.to),
            e.kind.as_str(),
            e.via,
            e.conf,
            e.candidates,
            e.sites.as_ref().map_or(0, Vec::len),
        )
    };
    b.atlas.base.edges.iter().map(line).collect()
}

/// The edges between the functions named `from` and `to`.
fn edges<'a>(b: &'a Built, from: &str, to: &str) -> Vec<&'a Edge> {
    let all = b.atlas.base.edges.iter();
    all.filter(|e| name_of(b, &e.from) == from && name_of(b, &e.to) == to)
        .collect()
}

/// The only edge between the functions named `from` and `to`.
fn edge<'a>(b: &'a Built, from: &str, to: &str) -> &'a Edge {
    let found = edges(b, from, to);
    assert_eq!(found.len(), 1, "{from} -> {to}:\n{}", dump(b));
    found[0]
}

const SHAPES: &str = r#"
struct Base { virtual ~Base() = default; virtual void work() = 0; };
struct A : Base { void work() override {} };
struct B : Base { void work() override {} };
void member(Base* p) { p->work(); }

struct Circle; struct Square;
struct Visitor {
    virtual ~Visitor() = default;
    virtual void visit(Circle&) = 0;
    virtual void visit(Square&) = 0;
};
struct Elem { virtual ~Elem() = default; virtual void accept(Visitor& v) = 0; };
struct Circle : Elem { void accept(Visitor& v) override { v.visit(*this); } };
struct Square : Elem { void accept(Visitor& v) override { v.visit(*this); } };
struct Printer : Visitor { void visit(Circle&) override {} void visit(Square&) override {} };
struct Sizer : Visitor { void visit(Circle&) override {} void visit(Square&) override {} };
void walk(Elem* elem, Visitor& v) { elem->accept(v); }

struct Task { virtual ~Task() = default; virtual void run() = 0; };
struct Fast : Task { void run() override {} };
struct Slow : Task { void run() override {} };
struct Entry { int k; Task* v; };
void each(Entry (&items)[2]) {
    for (auto& [k, v] : items) { v->run(); }
}

struct Res { virtual ~Res() = default; virtual void close() = 0; };
struct File : Res { void close() override {} };
struct Sock : Res { void close() override {} };
struct Owner { Res* item_; ~Owner() { item_->close(); } };

struct Wide { virtual ~Wide() = default; virtual void go() {} };
struct Mid : Wide { void go() override {} };
struct Leaf : Mid { void go() override {} };
struct Side : Wide { void go() override {} };
void multi(Wide* w, Mid* m) { w->go(); m->go(); }

int main() {
    A a; B b; member(&a); member(&b);
    Circle c; Square s; Printer p; Sizer z; walk(&c, p); walk(&s, z);
    Fast f; Slow l; Entry items[2] = {{0, &f}, {1, &l}}; each(items);
    File file; Sock sock; Owner o1{&file}; Owner o2{&sock};
    Wide w; Mid m; Leaf leaf; Side side; multi(&w, &m); multi(&leaf, &leaf); multi(&side, &m);
}
"#;

const HANDLES: &str = r#"#include <memory>
struct Guard { virtual ~Guard() {} };
struct Loud : Guard { ~Loud() override {} };
struct Quiet : Guard { ~Quiet() override {} };
void sink(std::unique_ptr<Guard> p) { (void)p; }
int main() { sink(std::make_unique<Loud>()); sink(std::make_unique<Quiet>()); }
"#;

fn dyn_to<'a>(b: &'a Built, from: &str, to: &str) -> &'a Edge {
    let e = edge(b, from, to);
    assert_eq!(e.kind, EdgeKind::Dyn, "{from} -> {to}:\n{}", dump(b));
    e
}

#[test]
fn d9_virtual_call_shapes_have_dyn_edges_and_candidates() {
    let b = build(
        "shapes",
        &[("repo/shapes.cpp", SHAPES)],
        &[("repo/shapes.cpp", &[])],
    );
    assert_eq!(b.report.units_with_errors, 0, "{:?}", b.report.errors);
    // 1. a member call through a base-class pointer
    for to in ["A::work", "B::work"] {
        assert_eq!(dyn_to(&b, "member", to).candidates, Some(2), "{}", dump(&b));
    }
    // 2. a visitor's double dispatch: `accept`, then `visit` of every visitor
    for to in ["Circle::accept", "Square::accept"] {
        assert_eq!(dyn_to(&b, "walk", to).candidates, Some(2), "{}", dump(&b));
    }
    for (from, to) in [
        ("Circle::accept", "Printer::visit(Circle &)"),
        ("Circle::accept", "Sizer::visit(Circle &)"),
        ("Square::accept", "Printer::visit(Square &)"),
        ("Square::accept", "Sizer::visit(Square &)"),
    ] {
        assert_eq!(dyn_to(&b, from, to).candidates, Some(2), "{}", dump(&b));
    }
    // 3. the value of a structured binding in a range-for
    for to in ["Fast::run", "Slow::run"] {
        assert_eq!(dyn_to(&b, "each", to).candidates, Some(2), "{}", dump(&b));
    }
    // 4. a virtual call in a destructor's body
    for to in ["File::close", "Sock::close"] {
        assert_eq!(
            dyn_to(&b, "Owner::~Owner", to).candidates,
            Some(2),
            "{}",
            dump(&b)
        );
    }
}

#[test]
fn candidates_take_the_minimum_across_sites_of_dyn_edges_only() {
    let b = build(
        "candidates",
        &[("repo/shapes.cpp", SHAPES)],
        &[("repo/shapes.cpp", &[])],
    );
    // `w` is handed a `Wide`, a `Leaf` or a `Side` and `m` a `Mid` or a `Leaf`: the edge to
    // `Leaf::go` both sites make counts the fewer
    for (to, sites, candidates) in [
        ("Wide::go", 1, 3),
        ("Side::go", 1, 3),
        ("Mid::go", 1, 2),
        ("Leaf::go", 2, 2),
    ] {
        let e = dyn_to(&b, "multi", to);
        assert_eq!(
            e.sites.as_ref().map(Vec::len),
            Some(sites),
            "{to}:\n{}",
            dump(&b)
        );
        assert_eq!(e.candidates, Some(candidates), "{to}:\n{}", dump(&b));
    }
    // only `dyn` edges carry the count
    let all = b.atlas.base.edges.iter();
    assert!(
        all.filter(|e| e.kind != EdgeKind::Dyn)
            .all(|e| e.candidates.is_none())
    );
}

#[test]
fn a_scope_exit_destructor_dispatch_has_no_site_to_count_candidates_at() {
    let b = build(
        "handles",
        &[("repo/handles.cpp", HANDLES)],
        &[("repo/handles.cpp", &[])],
    );
    assert_eq!(b.report.units_with_errors, 0, "{:?}", b.report.errors);
    for to in ["Loud::~Loud", "Quiet::~Quiet"] {
        let e = dyn_to(&b, "sink", to);
        assert_eq!(e.via.as_deref(), Some("implicit dtor"), "{}", dump(&b));
        assert_eq!((&e.sites, e.candidates), (&None, None), "{}", dump(&b));
    }
}

const MTW_H: &str = "void mtw_start_worker_thread(void (*fn)(void*), void* arg);\n\
    void qsort(void*, __SIZE_TYPE__, __SIZE_TYPE__, int (*)(const void*, const void*));\n";
const START_C: &str = r#"#include <mtw.h>
void bg_worker(void* arg);
int by_key(const void* a, const void* b);
void start(void) { mtw_start_worker_thread(bg_worker, 0); }
void sorted(int* v) { qsort(v, 4, sizeof *v, by_key); }
int main(void) { int v[4] = {0}; start(); sorted(v); }
"#;
const WORKER_C: &str = "void bg_worker(void* arg) { (void)arg; }\n\
    int by_key(const void* a, const void* b) { return a < b; }\n";
const WRAP_C: &str = r#"void bg_worker(void* arg);
void repo_spawn(void (*fn)(void*), void* arg) { fn(arg); }
void start_wrapped(void) { repo_spawn(bg_worker, 0); }
"#;

#[test]
fn callback_to_an_external_function_is_inferred_in_two_and_three_units() {
    let files = [
        ("ext/mtw.h", MTW_H),
        ("repo/start.c", START_C),
        ("repo/worker.c", WORKER_C),
        ("repo/wrap.c", WRAP_C),
    ];
    let inc: &[&str] = &["-isystem", "@TMP/ext"];
    let two = build(
        "cb2",
        &files[..3],
        &[("repo/start.c", inc), ("repo/worker.c", &[])],
    );
    let three = build(
        "cb3",
        &files,
        &[
            ("repo/start.c", inc),
            ("repo/worker.c", &[]),
            ("repo/wrap.c", &[]),
        ],
    );
    for b in [&two, &three] {
        assert_eq!(b.report.units_with_errors, 0, "{:?}", b.report.errors);
        // the function outside may or may not call what it is handed: inferred, and marked
        let e = edge(b, "start", "bg_worker");
        assert_eq!(e.kind, EdgeKind::Call, "{}", dump(b));
        assert_eq!(e.conf, Some(Confidence::Inferred), "{}", dump(b));
        assert_eq!(e.via.as_deref(), Some("callback:mtw_start_worker_thread"));
        // `qsort` is known to call its comparator: a certain direct call
        let e = edge(b, "sorted", "by_key");
        assert_eq!(
            (e.kind, e.conf, e.via.as_deref()),
            (EdgeKind::Call, None, None),
            "{}",
            dump(b)
        );
    }
    // a wrapper in the repository is read: a certain call to it, and the function pointer it
    // calls resolved where the worker is handed over, not a callback guess
    let e = edge(&three, "start_wrapped", "repo_spawn");
    assert_eq!(
        (e.kind, e.conf, e.via.as_deref()),
        (EdgeKind::Call, None, None)
    );
    let e = edge(&three, "start_wrapped", "bg_worker");
    assert_eq!(e.kind, EdgeKind::Dyn, "{}", dump(&three));
    assert!(!e.via.as_deref().is_some_and(|v| v.starts_with("callback:")));
}
