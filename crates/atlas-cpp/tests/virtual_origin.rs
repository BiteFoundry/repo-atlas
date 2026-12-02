use atlas_extract::config::Config;
use atlas_model::schema::{BaseCommit, EdgeKind, Repo};
use serde_json::json;
use std::collections::BTreeSet;

#[test]
fn virtual_receivers_follow_concrete_origins() {
    atlas_cpp::libclang_available().expect("libclang");
    let dir = std::env::temp_dir().join(format!("atlas-virtual-origin-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("include")).unwrap();
    std::fs::write(
        dir.join("include/origins.h"),
        r#"
struct Base { virtual int m() = 0; int via_this() { return this->m(); } };
struct A : Base { int m() override; };
struct B : Base { int m() override; };
struct C : B {};
Base* NewA();
Base* NewB();
int public_api(Base* p);
"#,
    )
    .unwrap();
    let files = [
        (
            "factories.cpp",
            r#"
#include "include/origins.h"
int A::m() { return 1; }
int B::m() { return 2; }
Base* NewA() { return new A; }
Base* NewB() { return new B; }
"#,
        ),
        (
            "callers.cpp",
            r#"
#include "include/origins.h"
#include <memory>
int factory() { Base* p = NewA(); return p->m(); }
struct Wrapper {
    explicit Wrapper(Base* p) : inner_(p) {}
    int run() { return inner_->m(); }
private:
    Base* inner_;
};
int wrapper() { Wrapper w(NewA()); return w.run(); }
int inherited() { C c; Base& r = c; return r.m(); }
int stack() { A a; Base* p = &a; return p->m(); }
int smart() {
    std::unique_ptr<Base> p = std::make_unique<A>();
    std::shared_ptr<Base> q = std::make_shared<A>();
    return p->m() + q.get()->m();
}
Base* outer_return() {
    auto other = [] { return NewB(); };
    return NewA();
}
int after_lambda() { return outer_return()->m(); }
int direct_smart() {
    std::unique_ptr<Base> p(new A());
    return p->m();
}
struct Maker { virtual Base* make() = 0; };
struct MakeA : Maker { Base* make() override { return NewA(); } };
int via_return(Maker* maker) { return maker->make()->m(); }
void assign_out(Base*& p) { p = NewB(); }
int via_out() {
    Base* p = nullptr;
    assign_out(p);
    return p->m();
}
struct Holder {
    Base* ptr = nullptr;
    void assign() { [this] { ptr = NewB(); }(); }
    int invoke() { return ptr->m(); }
};
int public_api(Base* p) { return p->m(); }
int caller() { return public_api(NewA()); }
extern "C" int c_api(Base* p) { return p->m(); }
int c_caller() { return c_api(NewA()); }
int uncalled(Base* p) { return p->m(); }
Base* external_factory();
int mixed(bool b) {
    Base* p = NewA();
    if (b) p = external_factory();
    return p->m();
}
void external_write(Base**);
int out_param() {
    Base* p = NewA();
    external_write(&p);
    return p->m();
}
"#,
        ),
    ];
    let mut entries = Vec::new();
    for (name, source) in files {
        let file = dir.join(name);
        std::fs::write(&file, source).unwrap();
        entries.push(json!({
            "directory": dir,
            "file": file,
            "arguments": ["clang++", "-std=c++17", "-c", file],
        }));
    }
    let cc = dir.join("compile_commands.json");
    std::fs::write(&cc, serde_json::to_vec(&entries).unwrap()).unwrap();
    let built = atlas_cpp::build(&atlas_cpp::Options {
        dir,
        compile_commands: Some(cc),
        jobs: 1,
        worker: None,
        repo: Repo {
            name: "origins".into(),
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
    let edges = &built.atlas.base.edges;
    for (caller, want) in [
        ("factory", &["A::m"][..]),
        ("Wrapper::run", &["A::m"][..]),
        ("inherited", &["B::m"][..]),
        ("stack", &["A::m"][..]),
        ("smart", &["A::m"][..]),
        ("after_lambda", &["A::m"][..]),
        ("via_return", &["A::m", "MakeA::make"][..]),
        ("via_out", &["B::m"][..]),
        ("direct_smart", &["A::m"][..]),
        ("Holder::invoke", &["B::m"][..]),
        ("Base::via_this", &["A::m", "B::m"][..]),
        ("public_api", &["A::m", "B::m"][..]),
        ("c_api", &["A::m", "B::m"][..]),
        ("uncalled", &["A::m", "B::m"][..]),
        ("mixed", &["A::m", "B::m"][..]),
        ("out_param", &["A::m", "B::m"][..]),
    ] {
        let got: BTreeSet<_> = edges
            .iter()
            .filter(|e| e.from.ends_with(&format!("::{caller}")) && e.kind == EdgeKind::Dyn)
            .filter_map(|e| e.to.split_once("::").map(|(_, name)| name))
            .collect();
        assert_eq!(got, want.iter().copied().collect(), "{caller}");
    }
}
