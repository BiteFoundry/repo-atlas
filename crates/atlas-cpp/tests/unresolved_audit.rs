//! Which dependent calls the report lists as unresolved: a member call on a standard library
//! class template is outside, a repository template's or a type parameter's stays unresolved, a
//! line the compiled IR resolved to a repository function is neither counted unresolved nor
//! listed, and a builtin operator on pointers (an `assert`'s included) is a conversion.
use atlas_common::config::Config;
use atlas_model::schema::{BaseCommit, Repo};
use serde_json::json;
use std::{env, fs, path::Path, process::Command};

const SOURCE: &str = r#"#include <array>
#include <memory>
#include <vector>

template <typename T> struct Box {
    int Run() { return 1; }
};

struct Alpha {
    static int kName() { return 1; }
    static std::unique_ptr<int> Make() { return nullptr; }
};

template <typename T>
int stl(void* addr, std::weak_ptr<T> w) {
    auto* shared = static_cast<std::shared_ptr<T>*>(addr);
    shared->reset();
    auto unique = std::unique_ptr<T>();
    auto raw = unique.get();
    auto locked = w;
    locked.lock();
    auto vec = std::vector<T>();
    auto cap = vec.capacity();
    auto arr = std::array<T, 3>();
    return int(cap + arr.size()) + (raw != nullptr);
}

template <typename T>
int repo(void* addr, T& t) {
    auto* box = static_cast<Box<T>*>(addr);
    return box->Run() + t.Missing();
}

template <typename T>
int named() {
    auto held = T::Make();
    held.get();
    return T::kName();
}

int main() { return named<Alpha>(); }
"#;

#[test]
fn system_template_members_are_outside_and_ir_resolved_lines_are_not_listed() {
    if !Command::new("clang++")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
    {
        eprintln!("SKIP: clang++ is unavailable");
        return;
    }
    let root = env::temp_dir().join(format!("atlas-cpp-unresolved-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let root = atlas_cpp::paths::simplify(fs::canonicalize(&root).unwrap());
    let file = root.join("main.cpp");
    fs::write(&file, SOURCE).unwrap();
    let db = root.join("compile_commands.json");
    fs::write(
        &db,
        json!([{
            "directory": root,
            "file": file,
            "arguments": ["clang++", "-std=c++17", "-c", file],
        }])
        .to_string(),
    )
    .unwrap();
    let built = build(&root, db);
    let _ = fs::remove_dir_all(&root);
    let report = &built.report;
    assert_eq!(report.units_with_errors, 0, "{:?}", report.errors);
    assert_eq!(report.units_with_ir, 1, "{:?}", report.ir_errors);
    let listed = |line: usize| {
        let at = format!("main.cpp:{line} ");
        report
            .unresolved_call_sites
            .iter()
            .filter(|s| s.starts_with(&at))
            .count()
    };
    let all = &report.unresolved_call_sites;
    // shared_ptr, unique_ptr, weak_ptr, vector and array members: outside, not unresolved
    for line in 16..=25 {
        assert_eq!(listed(line), 0, "{all:?}");
    }
    // a repository template's member and a type parameter's member stay unresolved
    assert_eq!(listed(31), 2, "{all:?}");
    assert!(report.call_sites.unresolved_type_param >= 1);
    // `T::Make()` and `T::kName()` the instantiation's IR resolved are counted, not listed; the
    // IR line that calls only outside (`held.get()`) stays listed
    let edges = &built.atlas.base.edges;
    for to in ["Alpha::Make", "Alpha::kName"] {
        assert!(
            edges
                .iter()
                .any(|e| e.from.ends_with("named") && e.to.ends_with(to)),
            "{edges:?}"
        );
    }
    assert_eq!((listed(36), listed(37), listed(38)), (0, 1, 0), "{all:?}");
    // and their calls count as dependent, not unresolved: 2 on line 31, 1 on line 37 are left,
    // and the kinds still add up to the total
    let s = &report.call_sites;
    assert_eq!(s.unresolved, 3, "{s:?}");
    assert_eq!(
        s.repo + s.external + s.indirect + s.dependent + s.unresolved + s.copies + s.conversions,
        s.total,
        "{s:?}"
    );
}

const ASSERTS: &str = r#"#include <cassert>
#include <cstddef>

namespace ns {
struct Slice { int x; };
enum class Code { kOk };
bool operator==(Code a, Code b) { return int(a) == int(b); }
bool operator!(const Slice& a) { return a.x == 0; }
bool operator||(const Slice& a, const Slice& b) { return a.x || b.x; }

template <class TAutoVector>
struct Iter {
    typedef Iter<TAutoVector> self_type;
    TAutoVector* vect_;
    size_t index_;
    bool operator==(const self_type& other) const {
        assert(vect_ == other.vect_);
        return index_ == other.index_;
    }
    bool same(const self_type& other) const { return vect_ == other.vect_; }
};

template <class T> int call(T& t) { return t.Missing(); }
}  // namespace ns

int main() { return 0; }
"#;

#[test]
fn asserts_and_pointer_comparisons_in_templates_are_not_unresolved() {
    if !Command::new("clang++")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
    {
        eprintln!("SKIP: clang++ is unavailable");
        return;
    }
    let root = env::temp_dir().join(format!("atlas-cpp-asserts-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let root = atlas_cpp::paths::simplify(fs::canonicalize(&root).unwrap());
    let file = root.join("main.cpp");
    fs::write(&file, ASSERTS).unwrap();
    let db = root.join("compile_commands.json");
    fs::write(
        &db,
        json!([{
            "directory": root,
            "file": file,
            "arguments": ["clang++", "-std=c++17", "-c", file],
        }])
        .to_string(),
    )
    .unwrap();
    let built = build(&root, db);
    let _ = fs::remove_dir_all(&root);
    let report = &built.report;
    assert_eq!(report.units_with_errors, 0, "{:?}", report.errors);
    // the pointer comparisons (one inside `assert`) and the `!` / `||` the assert expands to are
    // builtin operators, though an `operator==` / `!` / `||` of the namespace is visible: no
    // edge, not unresolved; the type parameter's member call stays unresolved
    let sites = &report.call_sites;
    assert_eq!(
        report.unresolved_call_sites,
        ["main.cpp:23 t.Missing"],
        "{sites:?}"
    );
    assert_eq!((sites.unresolved, sites.dependent, sites.repo), (1, 0, 0));
    if cfg!(target_env = "msvc") {
        assert_eq!(sites.conversions, 5);
    } else {
        assert!(matches!(sites.conversions, 2 | 3), "{sites:?}");
    }
    assert!(
        !built
            .atlas
            .base
            .edges
            .iter()
            .any(|e| e.to.contains("operator")),
        "{:?}",
        built.atlas.base.edges
    );
}

fn build(root: &Path, db: std::path::PathBuf) -> atlas_cpp::Built {
    atlas_cpp::build(&atlas_cpp::Options {
        dir: root.into(),
        compile_commands: Some(db),
        worker: None,
        jobs: 1,
        repo: Repo {
            name: "unresolved".into(),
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
    .unwrap()
}

const CLUSTERS: &str = r#"#include <atomic>
#include <set>
#include <string>
#include <vector>

template <typename T> struct Item {
    bool check() const { return true; }
    void touch() {}
};

template <typename T> struct Items {
    std::set<Item<T>> set_;
    std::vector<Item<T>> vec_;
    std::vector<std::basic_string<T>> names_;
    int count() {
        int n = 0;
        for (auto it = set_.begin(); it != set_.end(); ++it) {
            n += it->check();
        }
        auto first = set_.begin();
        auto copy = first;
        n += copy->check();
        auto v = vec_.begin();
        v->touch();
        auto name = names_.begin();
        return n + int(name->size());
    }
};

template <typename T> class RelaxedAtomic {
 public:
    T LoadRelaxed() const { return v_.load(std::memory_order_relaxed); }
 protected:
    std::atomic<T> v_;
};

template <typename T> class Atomic : public RelaxedAtomic<T> {
 public:
    using Base = RelaxedAtomic<T>;
    void Store(T d) { RelaxedAtomic<T>::v_.store(d, std::memory_order_release); }
    T Load() const { return Base::v_.load(std::memory_order_acquire); }
    T Swap(T d) { return this->v_.exchange(d); }
};

struct Counter {
    int bump() { return 1; }
};
template <typename T> struct Holder {
    Counter c_;
};
template <typename T> struct Child : Holder<T> {
    int run() { return Holder<T>::c_.bump(); }
};

template <typename B> struct Bits {
    using U = typename B::U;
    using W = typename B::W;
    static U Get(bool b, int v) { return U{1} | U{b} | U{!b} | U(v); }
    static W Wrap(const W& w) { return W{w}; }
};

int main() { return 0; }
"#;

#[test]
fn container_iterators_dependent_base_fields_and_alias_inits_are_not_unresolved() {
    if !Command::new("clang++")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
    {
        eprintln!("SKIP: clang++ is unavailable");
        return;
    }
    let root = env::temp_dir().join(format!("atlas-cpp-clusters-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let root = atlas_cpp::paths::simplify(fs::canonicalize(&root).unwrap());
    let file = root.join("main.cpp");
    fs::write(&file, CLUSTERS).unwrap();
    let db = root.join("compile_commands.json");
    fs::write(
        &db,
        json!([{
            "directory": root,
            "file": file,
            "arguments": ["clang++", "-std=c++17", "-c", file],
        }])
        .to_string(),
    )
    .unwrap();
    let built = build(&root, db);
    let _ = fs::remove_dir_all(&root);
    let report = &built.report;
    assert_eq!(report.units_with_errors, 0, "{:?}", report.errors);
    // an iterator of a set or a vector of a repository class reaches its members, through a
    // copy too; a vector of a standard class's is outside; a field of a dependent base,
    // qualified or through `this`, is of its declared class; a dependent alias made from one
    // builtin value is a conversion, from a class value it stays unresolved
    assert_eq!(
        report.unresolved_call_sites,
        ["main.cpp:59 W{w}"],
        "{:?}",
        report.call_sites
    );
    let edges = &built.atlas.base.edges;
    let calls = |from: &str, to: &str| {
        edges
            .iter()
            .filter(|e| e.from.ends_with(from) && e.to.ends_with(to))
            .count()
    };
    assert_eq!(calls("Items::count", "Item::check"), 1, "{edges:?}");
    assert_eq!(calls("Items::count", "Item::touch"), 1, "{edges:?}");
    assert_eq!(calls("Child::run", "Counter::bump"), 1, "{edges:?}");
    // the four `U` made from a builtin value and `int(name->size())`
    let s = &report.call_sites;
    assert_eq!(
        (s.dependent, s.unresolved, s.conversions),
        (4, 1, 5),
        "{s:?}"
    );
}
