//! A class template's overrides of a dependent base's virtual methods, and the destructors a smart
//! pointer runs for an object whose exact class is written.
use atlas_common::config::Config;
use atlas_model::schema::{BaseCommit, Edge, EdgeKind, Repo};
use serde_json::json;
use std::collections::BTreeSet;

fn build(name: &str, source: &str) -> Vec<Edge> {
    atlas_cpp::libclang_available().expect("libclang must be available");
    let dir =
        std::env::temp_dir().join(format!("atlas-cpp-tpl-dtor-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = atlas_cpp::paths::simplify(std::fs::canonicalize(&dir).unwrap());
    let file = root.join("main.cpp");
    std::fs::write(&file, source).unwrap();
    let db = root.join("compile_commands.json");
    std::fs::write(
        &db,
        json!([{
            "directory": root,
            "file": file,
            "arguments": ["clang++", "-std=c++17", "-c", file],
        }])
        .to_string(),
    )
    .unwrap();
    let built = atlas_cpp::build(&atlas_cpp::Options {
        dir: root.clone(),
        compile_commands: Some(db),
        worker: None,
        jobs: 1,
        repo: Repo {
            name: "r".into(),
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
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(
        built.report.units_with_errors, 0,
        "{:?}",
        built.report.errors
    );
    built.atlas.base.edges
}

fn targets(edges: &[Edge], from: &str, kind: Option<EdgeKind>) -> BTreeSet<String> {
    edges
        .iter()
        .filter(|e| e.from == format!("r::{from}") && kind.is_none_or(|k| e.kind == k))
        .map(|e| e.to.trim_start_matches("r::").to_string())
        .collect()
}

const OVERRIDES: &str = r#"extern "C" int puts(const char*);

template <class T> struct Base {
    virtual ~Base() {}
    virtual bool Valid() const = 0;
    virtual void Seek(const T& t) = 0;
    virtual void Skip(int n) { (void)n; }
};

template <class T> struct Mid : public Base<T> {
    ~Mid() override { puts("mid"); }
    bool Valid() const override { return true; }
    void Seek(const T& t) override { (void)t; }
    // another arity: hides `Base::Skip`, overrides nothing
    virtual void Skip(int n, int m) { (void)n; (void)m; }
};

struct Leaf final : public Mid<int> {};

struct Other : public Base<int> {
    bool Valid() const override { return false; }
    void Seek(const int&) override {}
};

bool check(Base<int>* b) {
    b->Seek(1);
    b->Skip(2);
    return b->Valid();
}

void destroy(Base<int>* b) { delete b; }

int main() {
    Leaf l;
    Other o;
    return l.Valid() + o.Valid();
}
"#;

#[test]
fn class_template_methods_override_a_dependent_base() {
    let edges = build("overrides", OVERRIDES);
    let check = targets(&edges, "check", Some(EdgeKind::Dyn));
    for want in ["Mid::Valid", "Other::Valid", "Mid::Seek", "Other::Seek"] {
        assert!(check.contains(want), "{want}: {check:?}");
    }
    assert!(!targets(&edges, "check", None).contains("Mid::Skip"));
    let destroy = targets(&edges, "destroy", None);
    assert!(destroy.contains("Mid::~Mid"), "{destroy:?}");
}

const SMART: &str = r#"#include <memory>
extern "C" int puts(const char*);

struct Iface {
    virtual ~Iface() {}
    virtual int f() = 0;
};
struct Impl : Iface {
    ~Impl() override { puts("impl"); }
    int f() override { return 1; }
};
struct Other : Iface {
    ~Other() override { puts("other"); }
    int f() override { return 2; }
};
struct Sealed final : Iface {
    ~Sealed() override { puts("sealed"); }
    int f() override { return 3; }
};
struct Plain {
    ~Plain() { puts("plain"); }
};
struct Wrapper : Plain {};

void made_shared() { auto p = std::make_shared<Impl>(); }
void made_unique() { auto p = std::make_unique<Wrapper>(); }
std::shared_ptr<Iface> adopted() { return std::shared_ptr<Iface>(new Impl()); }
void reset_new(std::unique_ptr<Iface>& p) { p.reset(new Other()); }
void plain_param(std::unique_ptr<Plain> p) { (void)p; }
void sealed_local() { std::shared_ptr<Sealed> s; }
int held(std::shared_ptr<Iface> p) { return p->f(); }
void borrowed(const std::unique_ptr<Plain>& p) { (void)p; }

int main() { return 0; }
"#;

#[test]
fn smart_pointers_run_the_destructor_of_the_class_written() {
    let edges = build("smart", SMART);
    let dtors = |from: &str| -> BTreeSet<String> {
        targets(&edges, from, None)
            .into_iter()
            .filter(|t| t.contains("::~"))
            .collect()
    };
    let set = |list: &[&str]| -> BTreeSet<String> { list.iter().map(|s| s.to_string()).collect() };
    for (from, want) in [
        ("made_shared", &["Impl::~Impl"][..]),
        ("made_unique", &["Plain::~Plain"][..]),
        ("adopted", &["Impl::~Impl"][..]),
        ("reset_new", &["Other::~Other"][..]),
        ("plain_param", &["Plain::~Plain"][..]),
        ("sealed_local", &["Sealed::~Sealed"][..]),
        // a `Iface` the pointer only holds: which destructor runs is not written
        ("held", &[][..]),
        ("borrowed", &[][..]),
    ] {
        assert_eq!(dtors(from), set(want), "{from}");
    }
}

const GRANDCHILD: &str = r#"#include <memory>

template <class T> struct Base {
    virtual ~Base() {}
    virtual bool Valid() const = 0;
    virtual int Value() const = 0;
};

template <class T> struct Mid : public Base<T> {
    bool Valid() const override { return true; }
    int Value() const override { return 1; }
};

struct Leaf final : public Mid<int> {
    int Value() const override { return 2; }
};

struct OtherInt : public Base<int> {
    bool Valid() const override { return false; }
    int Value() const override { return 3; }
};

struct OtherDouble : public Base<double> {
    bool Valid() const override { return false; }
    int Value() const override { return 4; }
};

template <class Iter> Iter* make_iter() { return new Iter(); }

int narrowed() {
    std::unique_ptr<Base<int>> it;
    it.reset(make_iter<Leaf>());
    return it->Valid() ? it->Value() : 0;
}

int open_int(Base<int>* b) {
    return b->Valid() ? b->Value() : 0;
}

int main() {
    Leaf l;
    OtherInt oi;
    OtherDouble od;
    return narrowed() + l.Value() + oi.Value() + od.Value();
}
"#;

#[test]
fn grandchild_override_through_class_template_narrows_to_exact_targets() {
    let edges = build("grandchild", GRANDCHILD);
    let narrowed = targets(&edges, "narrowed", Some(EdgeKind::Dyn));
    assert_eq!(
        narrowed,
        BTreeSet::from(["Leaf::Value".to_string(), "Mid::Valid".to_string()]),
        "narrowed should hit only Mid::Valid and Leaf::Value, not siblings: {narrowed:?}"
    );
    let open = targets(&edges, "open_int", Some(EdgeKind::Dyn));
    for want in [
        "Mid::Valid",
        "OtherInt::Valid",
        "Leaf::Value",
        "OtherInt::Value",
    ] {
        assert!(open.contains(want), "open_int missing {want}: {open:?}");
    }
    assert!(
        !open.contains("OtherDouble::Valid") && !open.contains("OtherDouble::Value"),
        "open_int leaked double specialization: {open:?}"
    );
}

const MEMBERS: &str = r#"#include <memory>
extern "C" int puts(const char*);

struct Mutex {
    ~Mutex() { puts("mutex"); }
};
struct Owned final {
    ~Owned() { puts("owned"); }
};
struct Iface {
    virtual ~Iface() { puts("iface"); }
};
struct Borrowed {
    ~Borrowed() { puts("borrowed"); }
};
struct Plain {
    ~Plain() { puts("plain"); }
};
// no destructor of its own: its members' and its base's run
struct Holder : Plain {
    Mutex mu_;
    Mutex locks_[2];
    std::unique_ptr<Owned> owned_;
    std::unique_ptr<Iface> iface_;
    Borrowed* raw_ = nullptr;
    static Borrowed shared_;
};
// its own destructor's body runs first, then its members' and its base's
struct Outer : Plain {
    Mutex mu_;
    std::unique_ptr<Owned> owned_;
    Holder holder_;
    Borrowed* raw_ = nullptr;
    ~Outer() { puts("outer"); }
};
struct Late {
    Mutex mu_;
    ~Late();
};
Late::~Late() { puts("late"); }

void local_holder() { Holder h; }

int main() { return 0; }
"#;

#[test]
fn destroying_a_class_runs_its_members_destructors() {
    let edges = build("members", MEMBERS);
    let dtors = |from: &str| -> BTreeSet<String> {
        targets(&edges, from, None)
            .into_iter()
            .filter(|t| t.contains("::~"))
            .collect()
    };
    let set = |list: &[&str]| -> BTreeSet<String> { list.iter().map(|s| s.to_string()).collect() };
    // an implicit destructor: value, array, exact and polymorphic `unique_ptr` members, the base;
    // not a raw pointer's or a static member's
    assert_eq!(
        dtors("local_holder"),
        set(&[
            "Iface::~Iface",
            "Mutex::~Mutex",
            "Owned::~Owned",
            "Plain::~Plain",
        ])
    );
    // a user-written destructor, in the class or out of it, and through a member whose
    // destructor is implicit
    assert_eq!(
        dtors("Outer::~Outer"),
        set(&[
            "Iface::~Iface",
            "Mutex::~Mutex",
            "Owned::~Owned",
            "Plain::~Plain",
        ])
    );
    assert_eq!(dtors("Late::~Late"), set(&["Mutex::~Mutex"]));
}
