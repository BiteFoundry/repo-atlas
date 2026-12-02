use atlas_extract::config::Config;
use atlas_model::schema::{BaseCommit, EdgeKind, Repo};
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

fn check(name: &str, use_sites: &str, expected: &[&str]) {
    let dir =
        std::env::temp_dir().join(format!("atlas-cpp-tpl-inst-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("fixture directory");
    let dir = atlas_cpp::paths::simplify(dir.canonicalize().expect("canonical directory"));
    std::fs::write(dir.join("map.hpp"), HEADER).expect("write map.hpp");
    let db: Vec<_> = [("definitions.cpp", ""), ("use.cpp", use_sites)]
        .into_iter()
        .map(|(file, uses)| {
            let path = dir.join(file);
            std::fs::write(&path, format!("#include \"map.hpp\"\n{uses}")).expect("write TU");
            json!({
                "directory": dir,
                "file": path,
                "arguments": ["clang++", "-std=c++17", "-c", path],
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
    let base = built.atlas.base;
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
