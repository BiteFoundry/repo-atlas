//! Call-site return types bound virtual receivers, and a program's RTA denies concrete
//! subclasses no unit constructs.
use atlas_common::config::Config;
use atlas_engine::View;
use atlas_model::{
    Atlas, History,
    schema::{BaseCommit, EdgeKind, Repo},
};
use serde_json::json;
use std::{collections::BTreeSet, fs};

fn build(name: &str, sources: &[(&str, &str)]) -> Atlas {
    atlas_cpp::libclang_available().expect("libclang");
    let dir = std::env::temp_dir().join(format!("atlas-poly-rta-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("include")).unwrap();
    let dir = atlas_cpp::paths::simplify(dir.canonicalize().unwrap());
    let mut entries = Vec::new();
    for &(file, code) in sources {
        let path = dir.join(file);
        fs::write(&path, code).unwrap();
        if file.ends_with(".cpp") {
            entries.push(
                json!({"directory":dir,"file":path,"arguments":["clang++","-std=c++17","-c",path]}),
            );
        }
    }
    let cc = dir.join("compile_commands.json");
    fs::write(&cc, serde_json::to_vec(&entries).unwrap()).unwrap();
    let built = atlas_cpp::build(&atlas_cpp::Options {
        dir: dir.clone(),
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
    .unwrap();
    assert_eq!(
        built.report.units_with_errors, 0,
        "{:?}",
        built.report.errors
    );
    let report = atlas_model::validate(&serde_json::to_value(&built.atlas).unwrap());
    assert!(report.ok(), "{:?}", report.errors);
    fs::remove_dir_all(dir).unwrap();
    built.atlas
}

#[test]
fn template_factories_bound_receivers_by_the_call_return_type() {
    let atlas = build(
        "narrow",
        &[
            (
                "iter.h",
                r#"#pragma once
#include <memory>
struct Iter { virtual ~Iter() {} virtual int key() = 0; };
struct LeafIter final : Iter { int key() override; };
struct OpenIter : Iter { int key() override; };
struct MidIter : Iter { int key() override; };
struct SubIter : MidIter { int key() override; };
struct Other : Iter { int key() override; };
template <class T> T* MakeIter() { return new T; }
template <class T> T* Pick();
template <> MidIter* Pick<MidIter>();
template <> Other* Pick<Other>();
struct Table { template <class T> T* NewIter() const { return new T; } };
"#,
            ),
            (
                "include/pub.h",
                r#"#pragma once
struct PubIter : Iter { int key() override; };
"#,
            ),
            (
                "lib.cpp",
                r#"#include "iter.h"
#include "include/pub.h"
int LeafIter::key() { return 1; } int OpenIter::key() { return 2; } int MidIter::key() { return 3; }
int SubIter::key() { return 4; } int Other::key() { return 5; } int PubIter::key() { return 6; }
template <> MidIter* Pick<MidIter>() { return new SubIter; }
template <> Other* Pick<Other>() { return new Other; }
"#,
            ),
            (
                "callers.cpp",
                r#"#include "iter.h"
#include "include/pub.h"
int final_leaf() { std::unique_ptr<Iter> it; it.reset(MakeIter<LeafIter>()); return it->key(); }
int member_leaf(const Table& t) { std::unique_ptr<Iter> it(t.NewIter<LeafIter>()); return it->key(); }
int internal_leaf() { std::unique_ptr<Iter> it; it.reset(MakeIter<OpenIter>()); return it->key(); }
int sibling() { std::unique_ptr<Iter> it(Pick<MidIter>()); return it->key(); }
int public_leaf() { std::unique_ptr<Iter> it; it.reset(MakeIter<PubIter>()); return it->key(); }
int open_parent() { std::unique_ptr<Iter> it; it.reset(MakeIter<MidIter>()); return it->key(); }
int main() {
    return final_leaf() + member_leaf(Table()) + internal_leaf() + sibling() + public_leaf()
        + open_parent();
}
"#,
            ),
        ],
    );
    let all = &[
        "LeafIter::key",
        "MidIter::key",
        "OpenIter::key",
        "Other::key",
        "PubIter::key",
        "SubIter::key",
    ][..];
    for (caller, want) in [
        ("final_leaf", &["LeafIter::key"][..]),
        ("member_leaf", &["LeafIter::key"][..]),
        ("internal_leaf", &["OpenIter::key"][..]),
        // Pick's summary merges both specializations; the call's type keeps its own.
        ("sibling", &["SubIter::key"][..]),
        // Library users may derive from a public class, and MidIter has a subclass.
        ("public_leaf", all),
        ("open_parent", all),
    ] {
        let got: BTreeSet<_> = atlas
            .base
            .edges
            .iter()
            .filter(|e| e.from.ends_with(&format!("::{caller}")) && e.kind == EdgeKind::Dyn)
            .filter_map(|e| e.to.split_once("::").map(|(_, name)| name))
            .collect();
        assert_eq!(got, want.iter().copied().collect(), "{caller}");
    }
}

#[test]
fn programs_deny_concrete_subclasses_no_unit_constructs() {
    let atlas = build(
        "rta",
        &[
            (
                "sink.h",
                r#"#pragma once
#include <memory>
#include <new>
#include <vector>
struct Sink { virtual ~Sink() {} virtual int put() = 0; };
struct FileSink : Sink { int put() override; };
struct StringSink : Sink { int put() override; };
struct TplSink : Sink { int put() override; };
struct MemberTplSink : Sink { int put() override; };
struct HeldSink : Sink { int put() override; };
struct FieldSink : Sink { int put() override; };
struct PlacedSink : Sink { int put() override; };
struct VecSink : Sink { int put() override; };
template <class T> struct Wrapped : Sink { int put() override { return sizeof(T); } };
struct BaseSink : Sink { int put() override; };
template <class T> struct Tagged : BaseSink {};
struct Keeper { Tagged<int> tagged; };
struct ClassTplSink : Sink { int put() override; };
struct CastSink : Sink { int put() override; };
template <class T> struct Maker { static Sink* Create() { return new T; } };
template <class D, class S> D* checked_cast(S* s) { return static_cast<D*>(s); }
struct Root { virtual ~Root() {} virtual int id(); };
struct LonelyRoot : Root { int id() override; };
template <class T> Sink* Make() { return new T; }
struct Factory { template <class T> Sink* Make() { return new T; } };
template <class T> struct Holder { T value; };
template <class T> Sink* Wrap() { return new Wrapped<T>; }
struct Owner { std::unique_ptr<Sink> sink = std::make_unique<FieldSink>(); };
Sink* unknown();
Root* unknown_root();
int use(Sink* s);
int use_root(Root* r);
"#,
            ),
            (
                "lib.cpp",
                r#"#include "sink.h"
int FileSink::put() { return 1; } int StringSink::put() { return 2; } int TplSink::put() { return 3; }
int MemberTplSink::put() { return 4; } int HeldSink::put() { return 5; } int FieldSink::put() { return 6; }
int PlacedSink::put() { return 7; } int VecSink::put() { return 8; } int BaseSink::put() { return 9; }
int ClassTplSink::put() { return 10; } int CastSink::put() { return 11; }
int Root::id() { return 0; } int LonelyRoot::id() { return 1; }
int use(Sink* s) { return s->put(); }
int use_root(Root* r) { return r->id(); }
"#,
            ),
            (
                "app.cpp",
                r#"#include "sink.h"
int main() {
    FileSink file;
    std::unique_ptr<Sink> tpl(Make<TplSink>());
    std::unique_ptr<Sink> member(Factory().Make<MemberTplSink>());
    Holder<HeldSink> held;
    Owner owner;
    alignas(PlacedSink) unsigned char buf[sizeof(PlacedSink)];
    new (buf) PlacedSink;
    std::vector<VecSink> sinks;
    sinks.emplace_back();
    std::unique_ptr<Sink> wrapped(Wrap<int>());
    Keeper keeper;
    std::unique_ptr<Sink> class_tpl(Maker<ClassTplSink>::Create());
    // A cast names a class without constructing it.
    checked_cast<CastSink>(unknown());
    return use(unknown()) + use_root(unknown_root());
}
"#,
            ),
        ],
    );
    let history = History::new(&atlas);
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
    let program = view.shortest("bin:app").unwrap();
    for made in [
        "FileSink::put",
        "TplSink::put",
        "MemberTplSink::put",
        "HeldSink::put",
        "FieldSink::put",
        "PlacedSink::put",
        "VecSink::put",
        "Wrapped::put",
        // Constructed only as the base of a held instantiation.
        "BaseSink::put",
        "ClassTplSink::put",
        // A root class is not a concrete subclass; it stays open when no unit constructs it.
        "Root::id",
    ] {
        assert!(program.has(node(made)), "bin:app -> {made}");
    }
    for never in ["StringSink::put", "CastSink::put", "LonelyRoot::id"] {
        assert!(!program.has(node(never)), "bin:app -> {never}");
    }
    // Library callers keep every override.
    assert!(view.graph.bfs(node("use")).has(node("StringSink::put")));
    assert!(view.graph.bfs(node("use_root")).has(node("LonelyRoot::id")));
}

/// A receiver narrows to as many as 64 classes; with 65 it keeps every override.
#[test]
fn a_receiver_narrows_to_set_max_classes() {
    let mut src = String::from(
        "struct Wide { virtual ~Wide() {} virtual int id() = 0; };\n\
         struct Wider { virtual ~Wider() {} virtual int id() = 0; };\n",
    );
    // W64 and X65 are never made.
    for i in 0..=64 {
        src += &format!("struct W{i} : Wide {{ int id() override {{ return {i}; }} }};\n");
    }
    for i in 0..=65 {
        src += &format!("struct X{i} : Wider {{ int id() override {{ return {i}; }} }};\n");
    }
    for (name, class, made) in [("wide", "W", 64), ("wider", "X", 65)] {
        let base = if class == "W" { "Wide" } else { "Wider" };
        src += &format!("{base}* {name}(int i) {{ switch (i) {{\n");
        for i in 0..made {
            src += &format!("case {i}: return new {class}{i};\n");
        }
        src += &format!(
            "}} return nullptr; }}\nint use_{name}(int i) {{ return {name}(i)->id(); }}\n"
        );
    }
    src += "int main() { return use_wide(0) + use_wider(0); }\n";
    let atlas = build("set-max", &[("set.cpp", &src)]);
    let wide = dyn_targets(&atlas, "use_wide");
    assert_eq!(wide.len(), 64);
    assert!(!wide.contains("W64::id"));
    let wider = dyn_targets(&atlas, "use_wider");
    assert_eq!(wider.len(), 66);
    assert!(wider.contains("X65::id"));
}

fn dyn_targets(atlas: &Atlas, caller: &str) -> BTreeSet<String> {
    atlas
        .base
        .edges
        .iter()
        .filter(|e| e.from.ends_with(&format!("::{caller}")) && e.kind == EdgeKind::Dyn)
        .filter_map(|e| e.to.split_once("::").map(|(_, name)| name.to_owned()))
        .collect()
}

#[test]
fn out_parameter_resets_narrow_the_callers_handle() {
    let atlas = build(
        "out-reset",
        &[
            (
                "iter.h",
                r#"#pragma once
#include <memory>
struct Base { virtual ~Base() {} virtual int f() = 0; };
struct Leaf final : Base { int f() override; };
struct Other final : Base { int f() override; };
struct Block { Base* NewIter(); };
Base* outside();
void make_out(std::unique_ptr<Base>* out);
void read_meta(std::unique_ptr<Block>* block, std::unique_ptr<Base>* iter);
void shared_out(std::shared_ptr<Base>* out);
void swap_out(std::unique_ptr<Base>* out);
int verify(Base* it);
"#,
            ),
            (
                "lib.cpp",
                r#"#include "iter.h"
int Leaf::f() { return 1; } int Other::f() { return 2; }
Base* Block::NewIter() { return new Leaf(); }
void make_out(std::unique_ptr<Base>* out) { out->reset(); out->reset(new Leaf()); }
void read_meta(std::unique_ptr<Block>* block, std::unique_ptr<Base>* iter) {
    block->reset(new Block());
    iter->reset(block->get()->NewIter());
}
void shared_out(std::shared_ptr<Base>* out) { out->operator=(std::make_shared<Leaf>()); }
void swap_out(std::unique_ptr<Base>* out) { std::unique_ptr<Base> o(outside()); out->swap(o); }
int verify(Base* it) { return it->f(); }
"#,
            ),
            (
                "callers.cpp",
                r#"#include "iter.h"
int direct() { std::unique_ptr<Base> p; make_out(&p); return p->f(); }
int shared() { std::shared_ptr<Base> p; shared_out(&p); return p->f(); }
int checksum() {
    std::unique_ptr<Block> b; std::unique_ptr<Base> it; read_meta(&b, &it); return verify(it.get());
}
int swapped() { std::unique_ptr<Base> p; swap_out(&p); return p->f(); }
int main() { return direct() + shared() + checksum() + swapped(); }
"#,
            ),
        ],
    );
    let leaf = BTreeSet::from(["Leaf::f".to_owned()]);
    for caller in ["direct", "shared", "verify"] {
        assert_eq!(dyn_targets(&atlas, caller), leaf, "{caller}");
    }
    // Any other mutation through the pointer still writes an unknown handle.
    assert_eq!(
        dyn_targets(&atlas, "swapped"),
        BTreeSet::from(["Leaf::f".to_owned(), "Other::f".to_owned()])
    );
}

#[test]
fn std_handle_writes_and_local_aliases_reach_the_written_handle() {
    let atlas = build(
        "aliases",
        &[
            (
                "iter.h",
                r#"#pragma once
#include <memory>
#include <utility>
#include <vector>
struct Base { virtual ~Base() {} virtual int f() = 0; };
struct Leaf final : Base { int f() override; };
struct Other final : Base { int f() override; };
struct Third final : Base { int f() override; };
void write_out(Base** out);
"#,
            ),
            (
                "lib.cpp",
                r#"#include "iter.h"
int Leaf::f() { return 1; } int Other::f() { return 2; } int Third::f() { return 3; }
void write_out(Base** out) { Base*& r = *out; r = new Other(); }
"#,
            ),
            (
                "callers.cpp",
                r#"#include "iter.h"
int reset_deleter() {
    std::shared_ptr<Base> p; p.reset(new Leaf(), std::default_delete<Base>()); return p->f();
}
int emplace_pair() {
    std::vector<std::unique_ptr<Base>> v; v.emplace_back(new Leaf(), std::default_delete<Base>());
    return v[0]->f();
}
int swap_left() { std::unique_ptr<Base> p(new Leaf()), q(new Other()); p.swap(q); return p->f(); }
int swap_right() { std::unique_ptr<Base> p(new Leaf()), q(new Other()); p.swap(q); return q->f(); }
int std_swap_left() { Base* p = new Leaf(); Base* q = new Other(); std::swap(p, q); return p->f(); }
int std_swap_right() { Base* p = new Leaf(); Base* q = new Other(); std::swap(p, q); return q->f(); }
int exchange_old() { Base* p = new Leaf(); Base* old = std::exchange(p, new Other()); return old->f(); }
int exchange_new() { Base* p = new Leaf(); std::exchange(p, new Other()); return p->f(); }
int ref_alias() { Base* p = new Leaf(); Base*& ref = p; ref = new Other(); return p->f(); }
int addr_first() {
    Base* p = new Leaf(); Base* q = nullptr; Base** pp = &p; pp = &q; *pp = new Other(); return p->f();
}
int addr_second() {
    Base* p = new Leaf(); Base* q = nullptr; Base** pp = &p; pp = &q; *pp = new Other(); return q->f();
}
int out_alias() { Base* p = nullptr; write_out(&p); return p->f(); }
int main() { return out_alias(); }
"#,
            ),
        ],
    );
    let both = &["Leaf::f", "Other::f"][..];
    for (caller, want) in [
        ("reset_deleter", &["Leaf::f"][..]),
        // Two arguments construct the element in place: the vector stays unknown.
        ("emplace_pair", &["Leaf::f", "Other::f", "Third::f"][..]),
        ("swap_left", both),
        ("swap_right", both),
        ("std_swap_left", both),
        ("std_swap_right", both),
        ("exchange_old", both),
        ("exchange_new", both),
        ("ref_alias", both),
        ("addr_first", both),
        ("addr_second", both),
        ("out_alias", &["Other::f"][..]),
    ] {
        let want: BTreeSet<_> = want.iter().map(|s| s.to_string()).collect();
        assert_eq!(dyn_targets(&atlas, caller), want, "{caller}");
    }
}

#[test]
fn programs_deny_unmade_subclasses_a_callback_reaches() {
    let atlas = build(
        "callback-rta",
        &[
            (
                "fs.h",
                r#"#pragma once
#include <functional>
struct FS { virtual ~FS() {} virtual int size() = 0; };
struct LiveFS : FS { int size() override; };
struct DeadFS : FS { int size() override; };
int run(const std::function<int()>& cb);
int run_fp(int (*cb)());
int plain_cb();
int backup(FS* fs);
FS* outside_fs();
"#,
            ),
            (
                "lib.cpp",
                r#"#include "fs.h"
int LiveFS::size() { return 1; } int DeadFS::size() { return 2; }
int run(const std::function<int()>& cb) { return cb(); }
int run_fp(int (*cb)()) { return cb(); }
int plain_cb() { return 3; }
int backup(FS* fs) { return run([fs]() { return fs->size(); }) + run_fp(plain_cb); }
"#,
            ),
            (
                "app.cpp",
                r#"#include "fs.h"
int main() { LiveFS live; return backup(outside_fs()); }
"#,
            ),
        ],
    );
    let history = History::new(&atlas);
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
    let program = view.shortest("bin:app").unwrap();
    assert!(!program.has(node("DeadFS::size")));
    // A made subclass and a plain function pointer stay reachable through their callbacks.
    for kept in ["LiveFS::size", "plain_cb"] {
        assert!(program.has(node(kept)), "bin:app -> {kept}");
    }
    // Library callers keep every override.
    assert!(view.graph.bfs(node("backup")).has(node("DeadFS::size")));
}
