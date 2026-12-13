use atlas_common::config::Config;
use atlas_model::schema::{Base, BaseCommit, EdgeKind, Repo};
use serde_json::json;

const HEADER: &str = r#"
#pragma once
#include <string>
#include <type_traits>
#include <utility>

struct MyKey {};
template<class K, class V> struct Map {
    using Entry = std::pair<K, V>;
    static int stamp() { return 0; }
    template<class U, std::enable_if_t<std::is_integral_v<U>, int> = 0>
    int hash_key(U) const { return 11; }
    template<class U, class = typename std::enable_if<std::is_same<U, std::string>::value>::type>
    int hash_key(const U&) const { return 22; }
    template<class U, std::enable_if_t<!std::is_integral_v<U> && !std::is_same_v<U, std::string>, int> = 0>
    int hash_key(const U&) const { return 33; }
    int do_insert(const Entry& v) const { return hash_key(v.first); }

    template<class U, class Guard = std::enable_if_t<std::is_integral_v<U>>>
    int deduced_default(U, Guard) const { return 44; }
    template<class U, int = 0>
    int deduced_default(const U&, const char*) const { return 55; }
    int bypass_default(K k) const { return deduced_default(k, 1); }
};
"#;

/// The graph of `header` (as map.hpp) read by a unit without and a unit with `use_sites`.
fn build(name: &str, header: &str, std: &str, use_sites: &str) -> Base {
    let dir =
        std::env::temp_dir().join(format!("atlas-cpp-tpl-inst-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("fixture directory");
    let dir = atlas_cpp::paths::simplify(dir.canonicalize().expect("canonical directory"));
    std::fs::write(dir.join("map.hpp"), header).expect("write map.hpp");
    let db: Vec<_> = [("definitions.cpp", ""), ("use.cpp", use_sites)]
        .into_iter()
        .map(|(file, uses)| {
            let path = dir.join(file);
            std::fs::write(&path, format!("#include \"map.hpp\"\n{uses}")).expect("write TU");
            json!({
                "directory": dir,
                "file": path,
                "arguments": ["clang++", std, "-c", path],
            })
        })
        .collect();
    let cc = dir.join("compile_commands.json");
    std::fs::write(&cc, serde_json::to_vec(&db).unwrap()).expect("write compdb");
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
    .expect("build fixture");
    std::fs::remove_dir_all(dir).expect("remove fixture");

    assert_eq!(
        built.report.units_with_errors, 0,
        "{:?}",
        built.report.errors
    );
    built.atlas.base
}

fn check(name: &str, use_sites: &str, expected: &[&str]) {
    let base = build(name, HEADER, "-std=c++17", use_sites);
    let insert = base
        .functions
        .iter()
        .find(|f| f.name == "Map::do_insert")
        .expect("do_insert");
    for marker in ["return 11;", "return 22;", "return 33;"] {
        let overload = base
            .functions
            .iter()
            .find(|f| f.name.starts_with("Map::hash_key") && f.code.contains(marker))
            .unwrap_or_else(|| panic!("missing overload with {marker}"));
        let edge = base
            .edges
            .iter()
            .any(|e| e.from == insert.id && e.to == overload.id && e.kind == EdgeKind::Call);
        assert_eq!(edge, expected.contains(&marker), "edge to {}", overload.id);
    }
    let to = base
        .functions
        .iter()
        .find(|f| f.name.starts_with("Map::deduced_default") && f.code.contains("return 44;"))
        .expect("deduced_default");
    let from = base
        .functions
        .iter()
        .find(|f| f.name == "Map::bypass_default")
        .expect("bypass_default");
    assert!(
        base.edges
            .iter()
            .any(|e| e.from == from.id && e.to == to.id)
    );
}

#[test]
fn narrows_an_uninstantiated_member_using_another_tu() {
    check("cross-tu", "Map<MyKey, int> product;", &["return 33;"]);
}

#[test]
fn keeps_candidates_selected_by_any_observed_instantiation() {
    check(
        "union",
        "Map<MyKey, int> product; int numeric = Map<int, int>::stamp();",
        &["return 11;", "return 33;"],
    );
}

#[test]
fn keeps_all_candidates_when_no_instantiation_is_seen() {
    check("no-inst", "", &["return 11;", "return 22;", "return 33;"]);
}

#[test]
fn keeps_the_string_overload_for_the_canonical_string_type() {
    check("string", "Map<std::string, int> product;", &["return 22;"]);
}

/// C++20 constraints on the overloads a class template member calls: those the observed
/// instantiations cannot satisfy go, and those that cannot be evaluated stay.
const CONCEPTS: &str = r#"
#pragma once
#include <concepts>
#include <string>
#include <type_traits>
#include <utility>

struct MyKey {};
template<class T> concept Custom = sizeof(T) > 0;
template<class K, class V> struct Table {
    using Entry = std::pair<K, V>;
    static int stamp() { return 0; }
    template<std::integral U>
    int pick(U) const { return 101; }
    template<class U> requires std::same_as<U, std::string>
    int pick(const U&, unsigned = 0) const { return 102; }
    template<class U>
    int pick(const U&) const requires (!std::integral<U> && !std::same_as<U, std::string>) { return 103; }
    template<class U> requires std::floating_point<U> || std::is_pointer_v<U>
    int pick(const U&, int = 0) const { return 104; }
    template<class U> requires std::is_enum_v<U> && Custom<U>
    int pick(const U&, long = 0) const { return 105; }
    template<class U> requires std::same_as<U, int>
    int pick(const U&, char = 0) const { return 106; }

    template<std::signed_integral U>
    int keep(U) const { return 201; }
    template<std::unsigned_integral U>
    int keep(const U&, int = 0) const { return 202; }
    template<class U> requires std::same_as<U, const int>
    int keep(const U&, long = 0) const { return 203; }
    template<Custom U>
    int keep(const U&, char = 0) const { return 204; }
    template<class U> requires requires(U u) { u.size(); }
    int keep(const U&, short = 0) const { return 205; }

    int do_insert(const Entry& v) const { return pick(v.first) + keep(v.first); }
};
"#;

const PRUNABLE: [&str; 6] = [
    "return 101;",
    "return 102;",
    "return 103;",
    "return 104;",
    "return 105;",
    "return 106;",
];

const UNDECIDED: [&str; 5] = [
    "return 201;",
    "return 202;",
    "return 203;",
    "return 204;",
    "return 205;",
];

fn concepts(name: &str, use_sites: &str, picked: &[&str]) {
    let base = build(name, CONCEPTS, "-std=c++20", use_sites);
    let insert = (base.functions.iter())
        .find(|f| f.name == "Table::do_insert")
        .expect("do_insert");
    for marker in PRUNABLE.into_iter().chain(UNDECIDED) {
        let overload = (base.functions.iter())
            .find(|f| f.name.starts_with("Table::") && f.code.contains(marker))
            .unwrap_or_else(|| panic!("missing overload with {marker}"));
        let edge = (base.edges.iter())
            .any(|e| e.from == insert.id && e.to == overload.id && e.kind == EdgeKind::Call);
        let want = picked.contains(&marker) || UNDECIDED.contains(&marker);
        assert_eq!(edge, want, "{name}: edge to {marker}");
    }
}

#[test]
fn concepts_prune_overloads_no_class_instantiation_satisfies() {
    concepts("c20-class", "Table<MyKey, int> product;", &["return 103;"]);
    concepts(
        "c20-int",
        "Table<int, int> numbers;",
        &["return 101;", "return 106;"],
    );
    concepts(
        "c20-double",
        "Table<double, int> reals;",
        &["return 103;", "return 104;"],
    );
    concepts(
        "c20-string",
        "Table<std::string, int> names;",
        &["return 102;"],
    );
    concepts(
        "c20-union",
        "Table<MyKey, int> product; int numeric = Table<int, int>::stamp();",
        &["return 101;", "return 103;", "return 106;"],
    );
}

#[test]
fn concepts_keep_every_overload_when_no_instantiation_is_seen() {
    concepts("c20-none", "", &PRUNABLE);
}
