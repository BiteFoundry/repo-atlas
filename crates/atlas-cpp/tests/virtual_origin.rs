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
struct Named { virtual int name() { return 0; } virtual ~Named() {} };
struct Table : Named { ~Table() override {} };
struct Block final : Table { int name() override { return 1; } ~Block() override {} };
struct Plain : Table { int name() override { return 2; } ~Plain() override {} };
struct Merge : Named { int name() override { return 3; } ~Merge() override {} };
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
int names(std::shared_ptr<Table> t) { return t->name(); }
struct SubBlock : Plain {};
int inherited_override(SubBlock& s) { return s.name(); }
template<class Key> struct IteratorBase { virtual int seek() = 0; };
using Iterator = IteratorBase<int>;
struct FinalIterator final : Iterator { int seek() override { return 1; } };
struct OtherIterator : Iterator { int seek() override { return 2; } };
struct DefaultRoot { virtual ~DefaultRoot() = default; };
struct Resource final : DefaultRoot { ~Resource() override {} };
void destroy_default(DefaultRoot* p) { delete p; }
template<int N> struct Layer : Layer<N-1> {};
template<> struct Layer<0> { virtual int id() { return 0; } };
int layered(Layer<2>* p) { return p->id(); }
struct Reader {
    Table* make() const { return new Block; }
    Iterator* NewIterator() const { return new FinalIterator; }
    int seek() { std::unique_ptr<Iterator> iter{NewIterator()}; return iter->seek(); }
};
int shared_seek(Reader& r) { std::shared_ptr<Iterator> it{r.NewIterator()}; return it.get()->seek(); }
Table* outside();
Table* mixed_factory(bool b) { if (b) return new Block; return outside(); }
int shared_mixed(bool b) { std::shared_ptr<Table> it{mixed_factory(b)}; return it.get()->name(); }
void destroy_array(Table* p) { delete[] p; }
void destroy_table(Table* p) { delete p; }
void destroy_block(Block* p) { delete p; }
void destroy_known(Reader& r) { Table* p = r.make(); delete p; }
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
struct VA { virtual int f() { return 0; } };
struct VB : virtual VA { int f() override { return 1; } };
struct VC : virtual VA {};
struct VD : VB, VC {};
int virtual_diamond() { VD d; VA* p = &d; return p->f(); }
struct NA { virtual int f() { return 0; } };
struct NB : NA { int f() override { return 1; } };
struct NC : NA {};
struct ND : NB, NC {};
int plain_diamond() { ND d; NA* p = static_cast<NC*>(&d); return p->f(); }
struct MA { virtual int f() { return 0; } };
struct MB : MA { int f() override { return 1; } };
struct MC : MA {};
struct MD : virtual MB, virtual MC {};
int mixed_diamond() { MD d; MA* p = static_cast<MC*>(&d); return p->f(); }
template<class T> struct TVA { virtual int f() { return 0; } };
template<class T> struct TVB : virtual TVA<T> { int f() override { return 1; } };
template<class T> struct TVC : virtual TVA<T> {};
template<class T> struct TVD : TVB<T>, TVC<T> {};
int template_virtual_diamond() { TVD<int> d; TVA<int>* p = &d; return p->f(); }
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
        ("shared_seek", &["FinalIterator::seek"][..]),
        ("Reader::seek", &["FinalIterator::seek"][..]),
        ("names", &["Named::name", "Block::name", "Plain::name"][..]),
        (
            "shared_mixed",
            &["Named::name", "Block::name", "Plain::name"][..],
        ),
        (
            "destroy_table",
            &["Table::~Table", "Block::~Block", "Plain::~Plain"][..],
        ),
        ("destroy_default", &["Resource::~Resource"][..]),
        ("destroy_known", &["Block::~Block"][..]),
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
        // One shared VA: VB::f is the final overrider (concrete and class template).
        ("virtual_diamond", &["VB::f"][..]),
        ("template_virtual_diamond", &["TVB::f"][..]),
        // Two NA (or MA) subobjects: the NC (MC) one runs the base method.
        ("plain_diamond", &["NA::f", "NB::f"][..]),
        ("mixed_diamond", &["MA::f", "MB::f"][..]),
    ] {
        let got: BTreeSet<_> = edges
            .iter()
            .filter(|e| e.from.ends_with(&format!("::{caller}")) && e.kind == EdgeKind::Dyn)
            .filter_map(|e| e.to.split_once("::").map(|(_, name)| name))
            .collect();
        assert_eq!(got, want.iter().copied().collect(), "{caller}");
    }
    for (caller, target) in [
        ("destroy_block", "Block::~Block"),
        ("destroy_array", "Table::~Table"),
        ("layered", "Layer::id"),
        ("inherited_override", "Plain::name"),
    ] {
        let got: Vec<_> = edges
            .iter()
            .filter(|e| e.from.ends_with(&format!("::{caller}")))
            .map(|e| e.to.split_once("::").unwrap().1)
            .collect();
        assert_eq!(got, [target], "{caller}");
    }
}

#[test]
fn receiver_facts_round_trip_on_the_call() {
    let mut site =
        json!({"usr": "name", "dynamic": true, "inferred": false, "at": {"line": 1, "col": 1}});
    for fact in [
        json!({}),
        json!({"recv_slot": "Top"}),
        json!({"recv_class": "Table"}),
    ] {
        site.as_object_mut()
            .unwrap()
            .extend(fact.as_object().unwrap().clone());
        let call: atlas_cpp::parse::Call = serde_json::from_value(site.clone()).unwrap();
        assert_eq!(serde_json::to_value(call).unwrap(), site);
    }
}
