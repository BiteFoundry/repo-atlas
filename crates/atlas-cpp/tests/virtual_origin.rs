use atlas_common::config::Config;
use atlas_cpp::{Built, Extra, Options, build_with, cache::Cache};
use atlas_model::schema::{BaseCommit, EdgeKind, Repo};
use serde_json::json;
use std::collections::BTreeSet;
use std::path::Path;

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
    let edges = &built.atlas.base.edges;
    for (caller, want) in [
        ("shared_seek", &["FinalIterator::seek"][..]),
        ("Reader::seek", &["FinalIterator::seek"][..]),
        ("names", &["Named::name", "Block::name", "Plain::name"][..]),
        (
            "shared_mixed",
            // `it` destroys a `Table` at its end: `~Table` and its overrides, not `~Named` (run
            // after `~Table` as its base) nor `Merge::~Merge` (no `Table`)
            &[
                "Named::name",
                "Block::name",
                "Plain::name",
                "Table::~Table",
                "Block::~Block",
                "Plain::~Plain",
            ][..],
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

const API_H: &str = r#"#pragma once
struct Dep { virtual int run() = 0; virtual ~Dep() {} };
struct DA : Dep { int run() override; };
struct DB : Dep { int run() override; };
struct Api { virtual int use(Dep* d) = 0; virtual int line(Dep* d); virtual ~Api() {} };
struct PubImpl : Api { int use(Dep* d) override; };
"#;

const INTERNAL_H: &str = r#"#pragma once
#include "include/api.h"
struct Tool { virtual int go(Dep* d) = 0; virtual ~Tool() {} };
struct ToolImpl : Tool { int go(Dep* d) override; };
struct Node { virtual int m() { return 0; } virtual ~Node() {} };
struct Mid : Node { virtual int go(); };
struct Leaf : Mid { int m() override; };
struct Side : Node { int m() override; };
struct __attribute__((visibility("default"))) Shown { virtual int use(Dep* d) = 0; virtual ~Shown() {} };
struct ShownImpl : Shown { int use(Dep* d) override; };
"#;

const IMPL_CPP: &str = r#"#include "internal.h"
#include <memory>
int DA::run() { return 1; }
int DB::run() { return 2; }
int Api::line(Dep* d) { return d->run(); }
int PubImpl::use(Dep* d) { return d->run(); }
struct Impl : Api { int use(Dep* d) override { return d->run(); } };
class Hidden : public Api { int use(Dep* d) override { return d->run(); } };
int ToolImpl::go(Dep* d) { return d->run(); }
int helper(Node* n) { return n->m(); }
int Mid::go() { return helper(this); }
int Leaf::m() { return 1; }
int Side::m() { return 2; }
int ShownImpl::use(Dep* d) { return d->run(); }
int callers() {
    PubImpl p; Impl i; Hidden h; ToolImpl t; ShownImpl s;
    Api* a = &i; Api* b = &h; Tool* tool = &t; Shown* shown = &s;
    return p.use(new DA) + a->use(new DA) + b->use(new DA) + tool->go(new DA)
        + shown->use(new DA) + a->line(new DA);
}

struct Res { virtual int k() = 0; virtual ~Res() {} };
struct R1 : Res { int k() override { return 1; } };
struct R2 : Res { int k() override { return 2; } };
struct R3 : Res { int k() override { return 3; } };
struct Maker {
    virtual void make(Res** out) = 0;
    virtual void hold(std::unique_ptr<Res>* out) = 0;
    virtual ~Maker() {}
};
struct M1 : Maker {
    void make(Res** out) override { *out = new R1; }
    void hold(std::unique_ptr<Res>* out) override { out->reset(new R1); }
};
struct M2 : Maker {
    void make(Res** out) override { *out = new R2; }
    void hold(std::unique_ptr<Res>* out) override { *out = std::make_unique<R2>(); }
};
// Writes nothing: adds no class.
struct M3 : Maker { void make(Res**) override {} void hold(std::unique_ptr<Res>*) override {} };
int out_virtual(Maker* m) { Res* r = nullptr; m->make(&r); return r->k(); }
int written_virtual(Maker* m) { std::unique_ptr<Res> r; m->hold(&r); return r->k(); }
struct Lazy { virtual void make(Res** out) = 0; virtual ~Lazy() {} };
struct L1 : Lazy { void make(Res** out) override { *out = new R1; } };
struct L2 : Lazy { void make(Res** out) override; };
int out_undefined(Lazy* l) { Res* r = nullptr; l->make(&r); return r->k(); }
void fill(Res** out);
struct Opaque { virtual void make(Res** out) = 0; virtual ~Opaque() {} };
struct P1 : Opaque { void make(Res** out) override { *out = new R1; } };
struct P2 : Opaque { void make(Res** out) override { fill(out); } };
int out_unmodeled(Opaque* o) { Res* r = nullptr; o->make(&r); return r->k(); }
"#;

const ITERS_CPP: &str = r#"#include <new>
struct It { virtual int key() = 0; virtual ~It() {} };
template <int Mode> struct ModeIt : It { int key() override { return Mode; } };
struct OtherIt : It { int key() override { return 9; } };
template <int Mode> It* NewModeIt() { return new ModeIt<Mode>; }
int dep_new() { It* it = NewModeIt<1>(); return it->key(); }
template <int Mode> struct SpecIt : It { int key() override { return Mode; } };
template <> struct SpecIt<2> : It { int key() override { return 20; } };
template <int Mode> It* NewSpecIt() { return new SpecIt<Mode>; }
int spec_new() { It* it = NewSpecIt<2>(); return it->key(); }
struct Adapter : It {
    explicit Adapter(It* in) : in_(in) {}
    int key() override { return in_->key(); }
    It* in_;
};
It* Adapt(It* in, void* mem) { return mem ? new (mem) Adapter(in) : new Adapter(in); }
int adapted() {
    alignas(Adapter) unsigned char buf[sizeof(Adapter)];
    It* it = Adapt(NewModeIt<3>(), buf);
    return it->key();
}
"#;

const ANIMALS_H: &str = r#"#pragma once
#include <memory>
#include <vector>
struct Animal { virtual int s() = 0; virtual ~Animal() {} };
struct Dog : Animal { int s() override { return 1; } };
struct Puppy : Dog { int s() override { return 2; } };
struct Cat : Animal { int s() override { return 3; } };
struct Cow : Animal { int s() override { return 4; } };
"#;

const EXPRS_CPP: &str = r#"#include "animals.h"
Animal* unknown_animal();
int cond(bool b) { Animal* a = b ? static_cast<Animal*>(new Dog) : new Cat; return a->s(); }
int dcast(bool b) {
    Animal* a = b ? static_cast<Animal*>(new Puppy) : new Cat;
    Dog* d = dynamic_cast<Dog*>(a);
    return d ? d->s() : 0;
}
int dcast_open() { Dog* d = dynamic_cast<Dog*>(unknown_animal()); return d->s(); }
int weak() {
    std::shared_ptr<Animal> s = std::make_shared<Cat>();
    std::weak_ptr<Animal> w = s;
    return w.lock()->s();
}
int released() { std::unique_ptr<Animal> u(new Cat); Animal* a = u.release(); return a->s(); }
int after_release() { std::unique_ptr<Animal> u(new Cow); u.release(); return u->s(); }
int spc() { std::shared_ptr<Animal> a = std::make_shared<Puppy>(); return std::static_pointer_cast<Dog>(a)->s(); }
int dpc(bool b) {
    std::shared_ptr<Animal> a = std::make_shared<Cat>();
    if (b) a = std::make_shared<Puppy>();
    return std::dynamic_pointer_cast<Dog>(a)->s();
}
int cpc() {
    std::shared_ptr<const Animal> c = std::make_shared<Cow>();
    return std::const_pointer_cast<Animal>(c)->s();
}
int rpc(bool b) {
    std::shared_ptr<Animal> a = std::make_shared<Cat>();
    if (b) a = std::make_shared<Puppy>();
    return std::reinterpret_pointer_cast<Dog>(a)->s();
}
struct BoxU { explicit BoxU(Animal* a) : a_(a) {} int s() { return a_->s(); } Animal* a_; };
struct BoxS { BoxS(Animal* a, int) : a_(a) {} int s() { return a_->s(); } Animal* a_; };
struct BoxA { explicit BoxA(Animal* a) : a_(a) {} int s() { return a_->s(); } Animal* a_; };
int boxes() {
    auto u = std::make_unique<BoxU>(new Cat);
    auto s = std::make_shared<BoxS>(new Dog, 1);
    auto a = std::allocate_shared<BoxA>(std::allocator<BoxA>(), new Cow);
    return u->s() + s->s() + a->s();
}
struct Agg { Animal* a; int s() { return a->s(); } };
int agg17() { Agg g{new Puppy}; std::unique_ptr<Agg> p(new Agg{new Puppy}); return g.s() + p->s(); }
int vec() {
    std::vector<Animal*> v{new Cat, new Puppy};
    int n = 0;
    for (Animal* a : v) n += a->s();
    return n;
}
int vec_ref() {
    std::vector<std::unique_ptr<Animal>> v;
    v.push_back(std::make_unique<Cow>());
    int n = 0;
    for (auto& a : v) n += a->s();
    return n;
}
"#;

// Parenthesized aggregate initialization through make_unique needs C++20.
const AGG20_CPP: &str = r#"#include "animals.h"
struct Agg20 { Animal* a; int s() { return a->s(); } };
int agg20() { auto p = std::make_unique<Agg20>(new Cow); return p->s(); }
"#;

// No headers, so any host parses it as a Windows unit.
const DLL_CPP: &str = r#"
struct Dep3 { virtual int run() = 0; virtual ~Dep3() {} };
struct D1 : Dep3 { int run() override { return 1; } };
struct D2 : Dep3 { int run() override { return 2; } };
struct __declspec(dllexport) Exported { virtual int use(Dep3* d); virtual ~Exported() {} };
int Exported::use(Dep3* d) { return d->run(); }
struct Internal { virtual int use(Dep3* d); virtual ~Internal() {} };
int Internal::use(Dep3* d) { return d->run(); }
int dll_callers() {
    Exported e; Internal i; Exported* pe = &e; Internal* pi = &i;
    return pe->use(new D1) + pi->use(new D1);
}
"#;

fn write_fixture(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir.join("include")).unwrap();
    for (name, source) in [
        ("include/api.h", API_H),
        ("internal.h", INTERNAL_H),
        ("animals.h", ANIMALS_H),
    ] {
        std::fs::write(dir.join(name), source).unwrap();
    }
    let mut entries = Vec::new();
    for (name, source, args) in [
        ("impl.cpp", IMPL_CPP, &["-std=c++17"][..]),
        ("iters.cpp", ITERS_CPP, &["-std=c++17"][..]),
        ("exprs.cpp", EXPRS_CPP, &["-std=c++17"][..]),
        ("agg20.cpp", AGG20_CPP, &["-std=c++20"][..]),
        (
            "dll.cpp",
            DLL_CPP,
            &["-std=c++17", "--target=x86_64-pc-windows-msvc"][..],
        ),
    ] {
        let file = dir.join(name);
        std::fs::write(&file, source).unwrap();
        let mut arguments = vec![json!("clang++")];
        arguments.extend(args.iter().map(|a| json!(a)));
        arguments.extend([json!("-c"), json!(file)]);
        entries.push(json!({"directory": dir, "file": file, "arguments": arguments}));
    }
    std::fs::write(
        dir.join("compile_commands.json"),
        serde_json::to_vec(&entries).unwrap(),
    )
    .unwrap();
}

fn build_cached(dir: &Path, cache: &Cache) -> Built {
    let built = build_with(
        &Options {
            dir: dir.into(),
            compile_commands: Some(dir.join("compile_commands.json")),
            jobs: 1,
            worker: None,
            repo: Repo {
                name: "c2".into(),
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
        },
        &Extra {
            cache: Some(cache),
            ..Extra::default()
        },
    )
    .unwrap();
    assert_eq!(
        built.report.units_with_errors, 0,
        "{:?}",
        built.report.errors
    );
    built
}

fn dyn_targets(built: &Built, caller: &str) -> BTreeSet<String> {
    built
        .atlas
        .base
        .edges
        .iter()
        .filter(|e| e.from.ends_with(&format!("::{caller}")) && e.kind == EdgeKind::Dyn)
        .filter_map(|e| e.to.split_once("::").map(|(_, name)| name.to_owned()))
        .collect()
}

/// Public declarations keep what outside callers pass; internal virtual methods and the
/// expression forms narrow to the classes the repository makes. A warm build from the parse
/// cache gives the same edges.
#[test]
fn public_declarations_stay_open_and_internal_receivers_narrow() {
    atlas_cpp::libclang_available().expect("libclang");
    let dir = std::env::temp_dir().join(format!("atlas-c2-origins-{}", std::process::id()));
    write_fixture(&dir);
    let cache = Cache::open(&dir.join("cache")).unwrap();
    let cold = build_cached(&dir, &cache);
    let warm = build_cached(&dir, &cache);
    let (c, w) = (
        cold.report.cache.as_ref().unwrap(),
        warm.report.cache.as_ref().unwrap(),
    );
    assert_eq!((c.hits, c.parsed), (0, 5));
    assert_eq!((w.hits, w.parsed), (5, 0));
    let open = &["DA::run", "DB::run"][..];
    let res = &["R1::k", "R2::k", "R3::k"][..];
    for built in [&cold, &warm] {
        for (caller, want) in [
            // A public pure-virtual or out-of-line declaration, a public override, an internal
            // or private override of a public base, an exported class: callers outside pass
            // any Dep.
            ("Api::line", open),
            ("PubImpl::use", open),
            ("Impl::use", open),
            ("Hidden::use", open),
            ("ShownImpl::use", open),
            ("Exported::use", &["D1::run", "D2::run"][..]),
            // Internal virtual methods: what the repository passes; `this` in one is an object of
            // its class or a repository subclass (Mid or Leaf, never Side).
            ("ToolImpl::go", &["DA::run"][..]),
            ("Internal::use", &["D1::run"][..]),
            ("helper", &["Leaf::m", "Node::m"][..]),
            // A dependent `new ModeIt<Mode>`, through an adapter and placement new.
            ("dep_new", &["ModeIt::key"][..]),
            ("adapted", &["Adapter::key"][..]),
            ("Adapter::key", &["ModeIt::key"][..]),
            ("cond", &["Cat::s", "Dog::s"][..]),
            ("dcast", &["Puppy::s"][..]),
            ("dcast_open", &["Dog::s", "Puppy::s"][..]),
            ("weak", &["Cat::s"][..]),
            ("released", &["Cat::s"][..]),
            ("after_release", &["Cow::s"][..]),
            ("spc", &["Puppy::s"][..]),
            ("dpc", &["Puppy::s"][..]),
            ("cpc", &["Cow::s"][..]),
            // A reinterpreting cast does not narrow by inheritance.
            ("rpc", &["Dog::s", "Puppy::s"][..]),
            ("BoxU::s", &["Cat::s"][..]),
            ("BoxS::s", &["Dog::s"][..]),
            ("BoxA::s", &["Cow::s"][..]),
            ("Agg::s", &["Puppy::s"][..]),
            ("Agg20::s", &["Cow::s"][..]),
            ("vec", &["Cat::s", "Puppy::s"][..]),
            ("vec_ref", &["Cow::s"][..]),
        ] {
            let want: BTreeSet<_> = want.iter().map(|s| s.to_string()).collect();
            assert_eq!(dyn_targets(built, caller), want, "{caller}");
        }
        // Virtual out-parameters: each override's write; an undefined or unmodeled writer stays
        // open.
        for (caller, want) in [
            ("out_virtual", &["R1::k", "R2::k"][..]),
            ("written_virtual", &["R1::k", "R2::k"][..]),
            ("out_undefined", res),
            ("out_unmodeled", res),
        ] {
            let mut got = dyn_targets(built, caller);
            got.retain(|t| t.ends_with("::k"));
            let want: BTreeSet<_> = want.iter().map(|s| s.to_string()).collect();
            assert_eq!(got, want, "{caller}");
        }
        // An explicit specialization with methods of its own keeps every override.
        let spec = dyn_targets(built, "spec_new");
        assert!(spec.contains("OtherIt::key"), "{spec:?}");
    }
    assert_eq!(cold.atlas.base.edges, warm.atlas.base.edges);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn receiver_facts_round_trip_on_the_call() {
    let mut site =
        json!({"usr": "name", "dynamic": true, "inferred": false, "at": {"line": 1, "col": 1}});
    for (fact, expected_recv) in [
        (json!({}), json!(null)),
        (
            json!({"recv_slot": {"recv_slot": "Top"}}),
            json!({"recv_slot": "Top", "recv_class": null}),
        ),
        (
            json!({"recv_slot": {"recv_slot": "Top", "recv_class": "Table"}}),
            json!({"recv_slot": "Top", "recv_class": "Table"}),
        ),
    ] {
        site.as_object_mut()
            .unwrap()
            .extend(fact.as_object().unwrap().clone());
        let call: atlas_cpp::parse::Call = serde_json::from_value(site.clone()).unwrap();
        let encoded = serde_json::to_value(&call).unwrap();
        assert_eq!(encoded["recv_slot"], expected_recv);
        let decoded: atlas_cpp::parse::Call = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, call);
    }
}
