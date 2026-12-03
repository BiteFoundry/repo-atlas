use atlas_engine::View;
use atlas_extract::config::Config;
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
    assert_eq!(
        built.report.units_with_errors, 0,
        "{:?}",
        built.report.errors
    );
    assert!(atlas_model::validate(&serde_json::to_value(&built.atlas).unwrap()).ok());
    fs::remove_dir_all(dir).unwrap();
    built.atlas
}

fn check(atlas: &Atlas, cases: &[(&str, &[&str], &[&str])]) {
    let unpacked = packed::decode(&packed::encode(atlas).0).unwrap().0;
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
            let reached = if root.starts_with("bin:") {
                view.shortest(root).unwrap()
            } else {
                walk = view.graph.bfs(node(root));
                &walk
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
