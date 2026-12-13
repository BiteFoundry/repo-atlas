use atlas_common::config::Config;
use atlas_cpp::{Extra, Options, build_with, cache::Cache};
use atlas_engine::View;
use atlas_model::{
    Atlas, History, packed,
    schema::{BaseCommit, Repo},
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn fixture(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("atlas-binary-{}-{name}", std::process::id()));
    fs::create_dir_all(root.join("include")).unwrap();
    atlas_cpp::paths::simplify(root.canonicalize().unwrap())
}

fn build(dir: &Path, sources: &[(&str, &str)]) -> Atlas {
    build_config(dir, sources, &Config::default())
}

fn build_config(dir: &Path, sources: &[(&str, &str)], config: &Config) -> Atlas {
    let mut entries = Vec::new();
    for &(name, code) in sources {
        let file = dir.join(name);
        fs::write(&file, code).unwrap();
        if name.ends_with(".cpp") {
            entries.push(
                json!({"directory":dir,"file":file,"arguments":["clang++","-std=c++17","-c",file]}),
            );
        }
    }
    let cc = dir.join("compile_commands.json");
    fs::write(&cc, serde_json::to_vec(&entries).unwrap()).unwrap();
    let built = atlas_cpp::build(&atlas_cpp::Options {
        dir: dir.into(),
        compile_commands: Some(cc),
        jobs: 1,
        worker: None,
        repo: Repo {
            name: "binary".into(),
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
        config,
    })
    .unwrap();
    assert_eq!(
        built.report.units_with_errors, 0,
        "{:?}",
        built.report.errors
    );
    assert!(atlas_model::validate(&serde_json::to_value(&built.atlas).unwrap()).ok());
    fs::remove_dir_all(dir).unwrap();
    built.atlas
}

/// Each case's root is a command id, or else a function whose base state the walk starts from.
fn check(atlas: &Atlas, cases: &[(&str, &[&str], &[&str])]) {
    let unpacked = packed::decode(&packed::encode(atlas).0).unwrap().0;
    // the packed graph keeps every edge's base and specialized context rules (sites are stripped)
    let rules = |a: &Atlas| {
        let mut rules: Vec<_> = a
            .base
            .edges
            .iter()
            .map(|e| {
                format!(
                    "{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}",
                    e.from, e.to, e.kind, e.cond, e.via, e.conf, e.ctx
                )
            })
            .collect();
        rules.sort();
        rules
    };
    assert_eq!(rules(atlas), rules(&unpacked));
    for atlas in [atlas, &unpacked] {
        let history = History::new(atlas);
        let view = View::new(history.snapshot(0));
        let node = |name: &str| {
            let f = atlas
                .base
                .functions
                .iter()
                .find(|f| f.name == name)
                .unwrap_or_else(|| panic!("missing function {name}"));
            view.graph.node(&f.id).unwrap()
        };
        for &(root, yes, no) in cases {
            let walk;
            let reached = match view.shortest(root) {
                Some(reached) => reached,
                None => {
                    walk = view.graph.bfs(node(root));
                    &walk
                }
            };
            for (targets, expected) in [(yes, true), (no, false)] {
                for target in targets {
                    assert_eq!(reached.has(node(target)), expected, "{root} -> {target}");
                }
            }
        }
    }
}

#[test]
fn linked_programs_wait_for_independent_makers_and_keep_public_entries_open() {
    let dir = fixture("links");
    let reply = dir.join(".cmake/api/v1/reply");
    fs::create_dir_all(&reply).unwrap();
    let write = |file: &str, v: Value| fs::write(reply.join(file), v.to_string()).unwrap();
    let mut files = Vec::new();
    for (name, kind, src, deps) in [
        (
            "alpha",
            "EXECUTABLE",
            "alpha.cpp",
            vec![("iface", 0), ("order", 1)],
        ),
        (
            "beta",
            "EXECUTABLE",
            "beta.cpp",
            vec![("iface", 0), ("order", 1)],
        ),
        (
            "iface",
            "INTERFACE_LIBRARY",
            "",
            vec![("core", 0), ("obj", 2)],
        ),
        ("core", "STATIC_LIBRARY", "lib.cpp", vec![("extra", 2)]),
        ("extra", "STATIC_LIBRARY", "extra.cpp", vec![]),
        ("obj", "OBJECT_LIBRARY", "obj.cpp", vec![]),
        ("order", "OBJECT_LIBRARY", "order.cpp", vec![]),
        ("twin", "SHARED_LIBRARY", "lib.cpp", vec![]),
    ] {
        let file = format!("{name}.json");
        let id = format!("{name}::v1");
        write(
            &file,
            json!({"name":name,"id":id,"type":kind,
                "artifacts":[{"path":format!("lib{name}.a")}],
                "sources": if src.is_empty() {vec![]} else {vec![json!({"path":src})]},
                "dependencies":deps.iter().map(|(d,i)| json!({"id":format!("{d}::v1"),"backtrace":i})).collect::<Vec<_>>(),
                "backtraceGraph":{"commands":["target_link_libraries","add_dependencies"],"nodes":[{"command":0},{"command":1},{}]},
                "link":{"commandFragments":if name=="core" {vec![json!({"role":"libraries","fragment":"libextra.a"})]} else {vec![]}}
            }),
        );
        files.insert(0, json!({"id":id,"jsonFile":file})); // the shared twin owns lib.cpp first
    }
    write(
        "model.json",
        json!({"paths":{"source":dir},"configurations":[{"targets":files}]}),
    );
    write(
        "index-fixture.json",
        json!({"reply":{"codemodel-v2":{"jsonFile":"model.json"}}}),
    );
    let atlas = build(
        &dir,
        &[
            (
                "include/api.h",
                r#"#pragma once
#include <memory>
struct Base { virtual int run() = 0; virtual int common(); };
struct A : Base { int run() override; };
struct B : Base { int run() override; };
struct OnlyBeta : Base { int run() override; int common() override; };
struct Released : Base { int run() override; };
struct Final : Base { int run() override; };
struct Plain : Base { int run() override; };
struct Callback { virtual int event(); };
struct Global : Base { int run() override; };
struct Alien : Base { int run() override; };
struct OrderOnly : Base { int run() override; };
struct SelfOnly : Base { int run() override; };
struct Middle { std::unique_ptr<OnlyBeta> child; };
struct Outer { Middle array[2]; };
Base* unknown();
int dispatch(Base*);
int obj();
int extra();
int callback();
inline int forward() { return dispatch(unknown()) + obj() + extra() + callback(); }
struct AlphaHook { int step() { return forward(); } };
struct BetaHook { int step() { Outer o; return forward(); } };
template<class H> int invoke(H& h) { return h.step(); }
"#,
            ),
            (
                "lib.cpp",
                r#"#include "include/api.h"
int Base::common() { return 1; }
int A::run() { return 1; } int B::run() { return 2; }
int OnlyBeta::run() { Released child; return 3; }
int Released::run() { Final child; return 4; } int Final::run() { return 5; }
int Callback::event() { return 1; }
void unused() { Plain p; Callback cb; } int Plain::run() { return 6; } int OnlyBeta::common() { return 4; }
int Global::run() { return 5; } int Alien::run() { return 6; }
int SelfOnly::run() { SelfOnly s; return 7; }
int dispatch(Base* b) { return b->run() + b->common() + static_cast<Plain*>(b)->Plain::run(); }
"#,
            ),
            (
                "alpha.cpp",
                r#"#include "include/api.h"
int main() { A a; AlphaHook h; return invoke(h) + unknown()->run(); }"#,
            ),
            (
                "beta.cpp",
                r#"#include "include/api.h"
int main() { B b; BetaHook h; return invoke(h) + dispatch(unknown()); }"#,
            ),
            (
                "obj.cpp",
                r#"#include "include/api.h"
#include <functional>
Callback* get_callback();
int callback() { std::function<int()> action = std::bind(&Callback::event, get_callback()); return action(); }
Base* global = new Global; int obj() { return 3; }"#,
            ),
            ("extra.cpp", "int extra() { return 4; }"),
            (
                "order.cpp",
                r#"#include "include/api.h"
Alien alien; int OrderOnly::run() { return 42; }"#,
            ),
        ],
    );
    assert!(
        atlas
            .base
            .edges
            .iter()
            .any(|e| e.from.ends_with("::callback")
                && e.to.ends_with("::Callback::event")
                && e.kind == atlas_model::schema::EdgeKind::Dyn
                && e.via.is_some())
    );
    check(
        &atlas,
        &[
            (
                "bin:alpha",
                &[
                    "A::run",
                    "obj",
                    "extra",
                    "forward",
                    "Base::common",
                    "Global::run",
                    "Plain::run",
                    "AlphaHook::step",
                    "Callback::event",
                ],
                &[
                    "B::run",
                    "Released::run",
                    "Final::run",
                    "OnlyBeta::run",
                    "OnlyBeta::common",
                    "OrderOnly::run",
                    "Alien::run",
                    "SelfOnly::run",
                    "BetaHook::step",
                ],
            ),
            (
                "bin:beta",
                &[
                    "B::run",
                    "OnlyBeta::run",
                    "OnlyBeta::common",
                    "obj",
                    "extra",
                    "forward",
                    "Global::run",
                    "Plain::run",
                    "Final::run",
                    "BetaHook::step",
                ],
                &[
                    "A::run",
                    "OrderOnly::run",
                    "Alien::run",
                    "SelfOnly::run",
                    "AlphaHook::step",
                ],
            ),
            (
                "dispatch",
                &[
                    "A::run",
                    "B::run",
                    "OnlyBeta::run",
                    "OrderOnly::run",
                    "Alien::run",
                    "SelfOnly::run",
                ],
                &[],
            ),
        ],
    );
}

/// A test of a CMake test target enters that target's program: it keeps the library's own
/// override and loses the one only `bench` defines, which `bin:bench` still reaches.
#[test]
fn a_test_enters_its_targets_program_and_loses_another_executables_override() {
    let dir = fixture("tests");
    let reply = dir.join(".cmake/api/v1/reply");
    fs::create_dir_all(&reply).unwrap();
    let write = |file: &str, v: Value| fs::write(reply.join(file), v.to_string()).unwrap();
    let mut files = Vec::new();
    for (name, kind, src, deps) in [
        ("core", "STATIC_LIBRARY", "lib.cpp", vec![]),
        ("bench", "EXECUTABLE", "bench.cpp", vec!["core"]),
        ("unit_tests", "EXECUTABLE", "unit_test.cpp", vec!["core"]),
    ] {
        let file = format!("{name}.json");
        let id = format!("{name}::v1");
        write(
            &file,
            json!({"name":name,"id":id,"type":kind,
                "artifacts":[{"path":format!("lib{name}.a")}],
                "sources":[{"path":src}],
                "dependencies":deps.iter().map(|d| json!({"id":format!("{d}::v1"),"backtrace":0})).collect::<Vec<_>>(),
                "backtraceGraph":{"commands":["target_link_libraries"],"nodes":[{"command":0}]},
                "link":{"commandFragments":[]}
            }),
        );
        files.push(json!({"id":id,"jsonFile":file}));
    }
    write(
        "model.json",
        json!({"paths":{"source":dir},"configurations":[{"targets":files}]}),
    );
    write(
        "index-fixture.json",
        json!({"reply":{"codemodel-v2":{"jsonFile":"model.json"}}}),
    );
    let config = Config::from_toml("[cpp]\ntest_macros = [\"MY_TEST\"]").unwrap();
    let atlas = build_config(
        &dir,
        &[
            (
                "include/api.h",
                r#"#pragma once
struct Base { virtual int run() = 0; };
struct LibImpl : Base { int run() override; };
int inner(Base*);
int core_fn();
"#,
            ),
            (
                "lib.cpp",
                r#"#include "include/api.h"
int LibImpl::run() { return 1; }
int inner(Base* b) { return b->run(); }
int core_fn() { LibImpl l; return inner(&l); }
"#,
            ),
            (
                "bench.cpp",
                r#"#include "include/api.h"
struct BenchSub : Base { int run() override; };
int BenchSub::run() { return 2; }
int main() { BenchSub s; return inner(&s); }"#,
            ),
            (
                "unit_test.cpp",
                r#"#include "include/api.h"
struct Registrar { Registrar(const char*, void (*)()) {} };
#define MY_TEST(name) \
  static void name(); \
  static const Registrar name##_reg(#name, &name); \
  static void name()
MY_TEST(runs_core) { core_fn(); }"#,
            ),
        ],
        &config,
    );
    check(&atlas, &[("bin:bench", &["BenchSub::run"], &[])]);
    let id = |name: &str| {
        let f = atlas.base.functions.iter().find(|f| f.name == name);
        f.unwrap_or_else(|| panic!("missing function {name}"))
            .id
            .as_str()
    };
    let tests = atlas.tests.as_deref().unwrap();
    let [test] = tests else { panic!("{tests:?}") };
    assert_eq!(test.krate.as_deref(), Some("unit_tests"));
    let [entered] = test.entry_ctx.as_deref().expect("entry_ctx") else {
        panic!("{test:?}")
    };
    assert_eq!(entered.entry, id("core_fn"));
    let mut seen = std::collections::HashSet::new();
    let mut queue = vec![(entered.entry.as_str(), Some(entered.ctx[0].as_str()))];
    while let Some((u, ctx)) = queue.pop() {
        if seen.insert((u, ctx)) {
            for e in atlas.base.edges.iter().filter(|e| e.from == u) {
                queue.extend(e.step_ctx(ctx).into_iter().map(|to| (e.to.as_str(), to)));
            }
        }
    }
    let reached = |name: &str| seen.iter().any(|&(u, _)| u == id(name));
    assert!(reached("LibImpl::run"));
    assert!(!reached("BenchSub::run"));
}

#[test]
fn public_formals_this_and_mutable_factory_outputs() {
    let dir = fixture("receivers");
    let atlas = build(
        &dir,
        &[
            (
                "include/api.h",
                r#"#include <memory>
struct Base { virtual int run() = 0; int method() { return run(); } };
struct A : Base { int run() override { return 1; } };
struct B : Base { int run() override { return 2; } };
int helper(Base*);
int reassigned(Base*);
void Open(std::unique_ptr<Base>*);
void Open(Base**);
void Relay(Base**);
void Open(std::shared_ptr<Base>*);
void external(std::unique_ptr<Base>*);
"#,
            ),
            (
                "receivers.cpp",
                r#"#include "include/api.h"
int helper(Base* x) { return x->run(); }
int first() { A x; return helper(&x) + x.method(); }
int reassigned(Base* x) { B b; x = &b; return x->run(); }
int writes_formal() { A a; return reassigned(&a); }
int second() { B x; return helper(&x) + x.method(); }
void Open(std::unique_ptr<Base>* out) { *out = nullptr; *out = std::make_unique<A>(); }
void Open(Base** out) { *out = nullptr; *out = new A; }
void Relay(Base** p) { Open(p); }
void Open(std::shared_ptr<Base>* out) { *out = {}; *out = std::make_shared<A>(); }
int shared() { std::shared_ptr<Base> x; Open(&x); return x->run(); }
int smart() { std::unique_ptr<Base> x; Open(&x); return x->run(); }
int raw() { Base* x = nullptr; Relay(&x); return x->run(); }
int unseen() { std::unique_ptr<Base> x; external(&x); return x->run(); }
int main() { return first() + second() + raw() + smart(); }
"#,
            ),
        ],
    );
    check(
        &atlas,
        &[
            ("first", &["helper", "Base::method", "A::run"], &["B::run"]),
            ("second", &["helper", "Base::method", "B::run"], &["A::run"]),
            ("helper", &["A::run", "B::run"], &[]),
            ("Base::method", &["A::run", "B::run"], &[]),
            ("smart", &["A::run"], &["B::run"]),
            ("raw", &["A::run"], &["B::run"]),
            ("shared", &["A::run"], &["B::run"]),
            ("unseen", &["A::run", "B::run"], &[]),
            ("writes_formal", &["B::run"], &[]),
        ],
    );
}

#[test]
fn receivers_follow_local_aliases_two_hops_every_call_site_and_recursion() {
    let dir = fixture("multihop");
    let atlas = build(
        &dir,
        &[
            (
                "include/api.h",
                r#"#include <memory>
struct Base { virtual int run() = 0; int method() { return run(); } int twice() { return method(); } };
struct A : Base { int run() override { return 1; } };
struct B : Base { int run() override { return 2; } };
struct C : Base { int run() override { return 3; } };
"#,
            ),
            (
                "multihop.cpp",
                r#"#include "include/api.h"
int copied(Base* p) { Base* q = p; return q->run(); }
int mixed(Base* p, bool c) { Base* q = p; if (c) q = new B; return q->run(); }
void make_b(Base** out) { *out = new B; }
int written(Base* p) { Base* q = p; make_b(&q); return q->run(); }
int resets(Base* p) { std::unique_ptr<Base> q(p); q.reset(new B); return q->run(); }
int inner(Base* x) { return x->run(); }
int outer(Base* y) { return inner(y); }
int helper(Base* x) { return x->run(); }
int wrapper(Base* p) { return helper(new A) + helper(p); }
int destroy(Base* p, int depth) { return depth ? destroy(new B, depth - 1) : p->run(); }
int copy_a() { A a; return copied(&a); }
int copy_c() { C c; return copied(&c); }
int mixed_a(bool c) { A a; return mixed(&a, c); }
int mixed_c(bool c) { C x; return mixed(&x, c); }
int written_a() { A a; return written(&a); }
int written_c() { C c; return written(&c); }
int resets_a() { return resets(new A); }
int resets_c() { return resets(new C); }
int two_a() { A a; return outer(&a); }
int two_b() { B b; return outer(&b); }
int this_a() { A a; return a.twice(); }
int this_b() { B b; return b.twice(); }
int wrapper_c() { C c; return wrapper(&c); }
int wrapper_b() { B b; return wrapper(&b); }
int destroy_a() { A a; return destroy(&a, 1); }
int destroy_c() { C c; return destroy(&c, 1); }
int same_1() { A a; return helper(&a); }
int same_2() { A a; return helper(&a); }
int main() {
  return copy_a() + copy_c() + mixed_a(true) + mixed_c(true) + written_a() + written_c()
    + resets_a() + resets_c() + two_a() + two_b() + this_a() + this_b() + wrapper_c()
    + wrapper_b() + destroy_a() + destroy_c() + same_1() + same_2();
}
"#,
            ),
        ],
    );
    let all: &[&str] = &["A::run", "B::run", "C::run"];
    check(
        &atlas,
        &[
            ("copy_a", &["A::run"], &["B::run", "C::run"]),
            ("mixed_a", &["A::run", "B::run"], &["C::run"]),
            ("written_a", &["A::run", "B::run"], &["C::run"]),
            ("resets_a", &["A::run", "B::run"], &["C::run"]),
            ("two_a", &["inner", "A::run"], &["B::run", "C::run"]),
            ("two_b", &["inner", "B::run"], &["A::run", "C::run"]),
            ("this_a", &["Base::method", "A::run"], &["B::run", "C::run"]),
            ("wrapper_c", &["A::run", "C::run"], &["B::run"]),
            ("destroy_a", &["A::run", "B::run"], &["C::run"]),
            ("same_1", &["A::run"], &["B::run", "C::run"]),
            ("copied", &["A::run", "C::run"], &[]),
            ("mixed", all, &[]),
            ("inner", &["A::run", "B::run"], &[]),
            ("Base::method", &["A::run", "B::run"], &[]),
            ("helper", all, &[]),
            ("destroy", all, &[]),
            ("bin:multihop", all, &[]),
        ],
    );
    // callers passing the same classes enter one receiver state
    let id = |name: &str| {
        let f = atlas.base.functions.iter().find(|f| f.name == name);
        f.unwrap().id.clone()
    };
    let entered = |caller: &str| {
        let (from, to) = (id(caller), id("helper"));
        let e = atlas
            .base
            .edges
            .iter()
            .find(|e| e.from == from && e.to == to);
        e.unwrap().ctx.clone().unwrap()
    };
    assert_eq!(entered("same_1"), entered("same_2"));
}

/// Builds a fixture twice with a real `/15` parse cache, checking cold miss -> warm hit and
/// identical edges between the two builds.
fn build_cached(dir: &Path, sources: &[(&str, &str)]) -> (Atlas, Atlas) {
    let mut entries = Vec::new();
    for &(name, code) in sources {
        let file = dir.join(name);
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&file, code).unwrap();
        if name.ends_with(".cpp") {
            entries.push(
                json!({"directory":dir,"file":file,"arguments":["clang++","-std=c++17","-c",file]}),
            );
        }
    }
    let cc = dir.join("compile_commands.json");
    fs::write(&cc, serde_json::to_vec(&entries).unwrap()).unwrap();
    let cache = Cache::open(&dir.join("cache")).unwrap();
    let config = Config::default();
    let opts = Options {
        dir: dir.into(),
        compile_commands: Some(cc),
        jobs: 1,
        worker: None,
        repo: Repo {
            name: "binary".into(),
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
    let extra = Extra {
        cache: Some(&cache),
        ..Extra::default()
    };
    let cold = build_with(&opts, &extra).unwrap();
    let warm = build_with(&opts, &extra).unwrap();
    assert_eq!(cold.report.units_with_errors, 0, "{:?}", cold.report.errors);
    assert_eq!(warm.report.units_with_errors, 0, "{:?}", warm.report.errors);
    let n = entries.len();
    let c = cold.report.cache.as_ref().unwrap();
    let w = warm.report.cache.as_ref().unwrap();
    assert_eq!((c.hits, c.parsed, c.stored), (0, n, n));
    assert_eq!((w.hits, w.parsed), (n, 0));
    assert_eq!(cold.atlas.base.edges, warm.atlas.base.edges);
    assert!(atlas_model::validate(&serde_json::to_value(&cold.atlas).unwrap()).ok());
    fs::remove_dir_all(dir).unwrap();
    (cold.atlas, warm.atlas)
}

#[test]
fn global_initializers_and_constructors_seed_bin_and_cli_handlers_through_cache() {
    let dir = fixture("c2c3-init");
    let reply = dir.join(".cmake/api/v1/reply");
    fs::create_dir_all(&reply).unwrap();
    let write = |file: &str, v: Value| fs::write(reply.join(file), v.to_string()).unwrap();
    let mut files = Vec::new();
    for (name, kind, src, deps) in [
        ("app", "EXECUTABLE", "app.cpp", vec!["core", "reg"]),
        ("other", "EXECUTABLE", "other.cpp", vec!["core"]),
        ("core", "STATIC_LIBRARY", "core.cpp", vec![]),
        ("reg", "STATIC_LIBRARY", "reg.cpp", vec!["core"]),
    ] {
        let file = format!("{name}.json");
        let id = format!("{name}::v1");
        write(
            &file,
            json!({
                "name": name, "id": id, "type": kind,
                "artifacts": [{"path": format!("lib{name}.a")}],
                "sources": [{"path": src}],
                "dependencies": deps.iter().map(|d| json!({"id": format!("{d}::v1"), "backtrace": 0})).collect::<Vec<_>>(),
                "backtraceGraph": {"commands": ["target_link_libraries"], "nodes": [{"command": 0}]}
            }),
        );
        files.push(json!({"id": id, "jsonFile": file}));
    }
    write(
        "model.json",
        json!({"paths":{"source":dir,"build":dir},"configurations":[{"targets":files}]}),
    );
    write(
        "index-1.json",
        json!({"reply":{"codemodel-v2":{"jsonFile":"model.json"}}}),
    );

    let hdr = r#"#pragma once
struct Plugin { virtual ~Plugin() {} virtual int run() = 0; };
struct MainImpl : Plugin { int run() override; };
struct RegImpl : Plugin { int run() override; };
struct BootImpl : Plugin { int run() override; };
struct DormantImpl : Plugin { int run() override; };
struct OtherImpl : Plugin { int run() override; };
Plugin* current_plugin();
int dispatch();
"#;
    let core = r#"#include "plugin.hpp"
int MainImpl::run() { return 1; }
int RegImpl::run() { return 2; }
int BootImpl::run() { return 3; }
int DormantImpl::run() { return 4; }
int OtherImpl::run() { return 5; }
int dispatch() { return current_plugin()->run(); }
"#;
    let reg = r#"#include "plugin.hpp"
static Plugin* register_factory() { return new RegImpl(); }
static Plugin* register_dormant() { return new DormantImpl(); }
static Plugin* reg_ok = register_factory();
__attribute__((constructor)) void boot_ctor() { (void)new BootImpl(); }
static auto dormant_lambda = []() { return register_dormant(); };
"#;
    let app = r#"#include <cstring>
#include "plugin.hpp"
int run_serve() { return dispatch(); }
int main(int argc, char** argv) {
    (void)new MainImpl();
    if (argc > 1 && std::strcmp(argv[1], "serve") == 0) return run_serve();
    return dispatch();
}
"#;
    let other = r#"#include "plugin.hpp"
int main() {
    (void)new OtherImpl();
    return dispatch();
}
"#;

    let (cold, warm) = build_cached(
        &dir,
        &[
            ("plugin.hpp", hdr),
            ("core.cpp", core),
            ("reg.cpp", reg),
            ("app.cpp", app),
            ("other.cpp", other),
        ],
    );
    for atlas in [&cold, &warm] {
        let cli_cmd = atlas
            .base
            .commands
            .iter()
            .find(|c| c.group == "CLI" && c.label.contains("serve"))
            .unwrap_or_else(|| panic!("missing CLI serve command in {:?}", atlas.base.commands));
        check(
            atlas,
            &[
                (
                    "bin:app",
                    &["MainImpl::run", "RegImpl::run", "BootImpl::run"],
                    &["DormantImpl::run", "OtherImpl::run"],
                ),
                (
                    cli_cmd.id.as_str(),
                    &["MainImpl::run", "RegImpl::run", "BootImpl::run"],
                    &["DormantImpl::run", "OtherImpl::run"],
                ),
                (
                    "bin:other",
                    &["OtherImpl::run"],
                    &[
                        "MainImpl::run",
                        "RegImpl::run",
                        "BootImpl::run",
                        "DormantImpl::run",
                    ],
                ),
            ],
        );
    }
}

#[test]
fn internal_virtual_this_flows_through_two_hop_receiver_plan_and_cache() {
    let dir = fixture("c2c4-virtual-this");
    let hdr = r#"#pragma once
struct Base {
    virtual ~Base() {}
    virtual int work() = 0;
    int helper();
    virtual int run() = 0;
};
struct Derived : Base {
    int work() override;
    int run() override { return helper(); }
};
struct Other : Base {
    int work() override;
    int run() override { return helper(); }
};
struct CastBase { virtual ~CastBase() {} virtual int hit() = 0; };
struct CastSub : CastBase { int hit() override; };
struct CastAlt : CastBase { int hit() override; };
int dispatch(Base* p);
int cast_dispatch(CastBase* p);
int static_cache(Base* p);
"#;
    let src = r#"#include "work.hpp"
int Derived::work() { return 1; }
int Other::work() { return 2; }
int CastSub::hit() { return 3; }
int CastAlt::hit() { return 4; }
int dispatch(Base* p) {
    auto* q = p;
    return q->work();
}
int Base::helper() { return dispatch(this); }
int cast_dispatch(CastBase* p) {
    if (auto* s = dynamic_cast<CastSub*>(p)) return s->hit();
    return 0;
}
int static_cache(Base* p) {
    static Base* cached = nullptr;
    if (!cached) cached = p;
    return cached->work();
}
int call_sub() { return cast_dispatch(new CastSub()); }
int call_alt() { return cast_dispatch(new CastAlt()); }
int cache_a() { return static_cache(new Derived()); }
int cache_b() { return static_cache(new Other()); }
int main() {
    Derived d;
    Other o;
    return d.run() + o.run() + call_sub() + call_alt() + cache_a() + cache_b();
}
"#;
    let (cold, warm) = build_cached(&dir, &[("work.hpp", hdr), ("work.cpp", src)]);
    for atlas in [&cold, &warm] {
        check(
            atlas,
            &[
                (
                    "Derived::run",
                    &["Base::helper", "dispatch", "Derived::work"],
                    &["Other::work"],
                ),
                (
                    "Other::run",
                    &["Base::helper", "dispatch", "Other::work"],
                    &["Derived::work"],
                ),
                ("dispatch", &["Derived::work", "Other::work"], &[]),
                ("call_sub", &["CastSub::hit"], &["CastAlt::hit"]),
                ("cache_a", &["Derived::work", "Other::work"], &[]),
                ("cache_b", &["Derived::work", "Other::work"], &[]),
            ],
        );
    }
}
