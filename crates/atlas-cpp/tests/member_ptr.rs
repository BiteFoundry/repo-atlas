use atlas_cpp::{Options, build};
use atlas_extract::config::Config;
use atlas_model::schema::{BaseCommit, Confidence, EdgeKind, Repo};
use serde_json::json;
use std::{collections::BTreeSet, fs};

#[test]
fn dispatch_joins_rows_across_units_by_field_and_guard() {
    let dir = std::env::temp_dir().join(format!("atlas-member-ptr-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("rows.h"),
        r#"
struct Stats {
    int locked(); int unlocked(); int mapped(); int both(); int spare();
    int lookup(const struct Row& row);
};
using Handler = int (Stats::*)();
struct Row { bool need_out_of_mutex; Handler handle_int, handle_map; };
struct Other { bool need_out_of_mutex; Handler handle_int; };
struct Named { Handler first, second; };
"#,
    )
    .unwrap();
    let files = [
        (
            "rows.cpp",
            r#"
#include "rows.h"
#include <map>
#include <unordered_map>
int Stats::locked() { return 1; } int Stats::unlocked() { return 2; }
int Stats::mapped() { return 3; } int Stats::both() { return 4; }
int Stats::spare() { return 5; }
const std::unordered_map<int, Row> table = {{1, {false, &Stats::locked, &Stats::mapped}}};
const std::map<int, Row> ordered = {{2, {true, &Stats::unlocked, nullptr}}};
const Row array[] = {{false, 0, &Stats::both}};
Other unrelated = {true, &Stats::spare};
Other standalone = {true, &Stats::both};
extern bool configured();
Other nonliteral = {configured(), &Stats::mapped};
Handler dynamic_handler = &Stats::locked;
Other aliases[] = {{false, dynamic_handler}};
void install(Other& row) { row.handle_int = &Stats::spare; }
Named designated{.second = &Stats::both};
"#,
        ),
        (
            "calls.cpp",
            r#"
#include "rows.h"
#include <cassert>
int guarded(Stats* obj, const Row* row) {
    if (row->need_out_of_mutex) return 0;
    return (obj->*(row->handle_int))();
}
int outside(Stats& obj, const Row* row) {
    if (!row->need_out_of_mutex) { return 0; }
    return (obj.*row->handle_int)();
}
int Stats::lookup(const Row& row) {
    assert(row.handle_int != nullptr && !row.need_out_of_mutex);
    return (this->*(row.handle_int))();
}
int asserted(Stats& obj, const Row& row) {
    assert(row.handle_int != nullptr && row.need_out_of_mutex);
    return (obj.*row.handle_int)();
}
int map_only(Stats* obj, const Row& row) { return (obj->*row.handle_map)(); }
int empty_branch(Stats* obj, const Row& row) {
    if (row.need_out_of_mutex) { return (obj->*row.handle_map)(); }
    return 0;
}
int else_branch(Stats& obj, const Row& row) {
    if (row.need_out_of_mutex) { return 0; } else { return (obj.*row.handle_int)(); }
}
int other_instance(Stats& obj, const Row& row, const Row& other) {
    if (other.need_out_of_mutex) return 0;
    return (obj.*row.handle_int)();
}
int mixed(Stats& obj, const Other& row) {
    if (row.need_out_of_mutex) return 0;
    return ((obj.*row.handle_int))();
}
int named(Stats& obj, const Named& row) { return (obj.*row.second)(); }
int omitted(Stats& obj, const Named& row) { return (obj.*row.first)(); }
"#,
        ),
    ];
    let mut entries = Vec::new();
    for (name, source) in files {
        let file = dir.join(name);
        fs::write(&file, source).unwrap();
        entries.push(json!({"directory": dir, "file": file, "arguments": ["clang++", "-std=c++20", "-c", file]}));
    }
    let cc = dir.join("compile_commands.json");
    fs::write(&cc, serde_json::to_vec(&entries).unwrap()).unwrap();
    let built = build(&Options {
        dir: dir.clone(),
        compile_commands: Some(cc),
        jobs: 1,
        worker: None,
        repo: Repo {
            name: "props".into(),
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
    for (caller, field, want) in [
        ("guarded", "Row.handle_int", &["locked"][..]),
        ("outside", "Row.handle_int", &["unlocked"]),
        ("Stats::lookup", "Row.handle_int", &["locked"]),
        ("asserted", "Row.handle_int", &["unlocked"]),
        ("map_only", "Row.handle_map", &["both", "mapped"]),
        ("empty_branch", "Row.handle_map", &[]),
        ("else_branch", "Row.handle_int", &["locked"]),
        ("other_instance", "Row.handle_int", &["locked", "unlocked"]),
        ("mixed", "Other.handle_int", &["locked", "mapped", "spare"]),
        ("named", "Named.second", &["both"]),
        ("omitted", "Named.first", &[]),
    ] {
        let mut got = BTreeSet::new();
        for e in
            built.atlas.base.edges.iter().filter(|e| {
                e.from == format!("props::{caller}") && e.to.starts_with("props::Stats::")
            })
        {
            assert_eq!(e.kind, EdgeKind::Dyn);
            assert_eq!(e.conf, Some(Confidence::Inferred));
            assert_eq!(e.via, Some(format!("{field} 함수 포인터")));
            got.insert(e.to.trim_start_matches("props::Stats::"));
        }
        assert_eq!(got, want.iter().copied().collect(), "{caller}");
    }
    fs::remove_dir_all(dir).unwrap();
}
