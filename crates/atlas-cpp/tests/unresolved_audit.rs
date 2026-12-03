//! Which dependent calls the report lists as unresolved: a member call on a standard library
//! class template is outside, a repository template's or a type parameter's stays unresolved, a
//! line the compiled IR resolved to a repository function is neither counted unresolved nor
//! listed, and a builtin operator on pointers (an `assert`'s included) is a conversion.
use atlas_extract::config::Config;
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
    assert_eq!(
        (sites.unresolved, sites.dependent, sites.conversions),
        (1, 0, 5)
    );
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
