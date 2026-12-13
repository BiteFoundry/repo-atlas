use atlas_common::config::Config;
use atlas_cpp::{Built, Extra, Options, build, build_with, cache::Cache};
use atlas_model::schema::{BaseCommit, Confidence, EdgeKind, Repo};
use serde_json::json;
use std::path::{Path, PathBuf};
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

/// Writes `files` into a fresh folder, with a compile command for each `.cpp` given `args`.
fn setup(test: &str, files: &[(&str, &str)], args: &[&str]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("atlas-member-ptr-{test}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let mut entries = Vec::new();
    for (name, source) in files {
        let file = dir.join(name);
        fs::write(&file, source).unwrap();
        if name.ends_with(".cpp") {
            let mut arguments = vec![json!("clang++"), json!("-std=c++20")];
            arguments.extend(args.iter().map(|a| json!(a)));
            arguments.extend([json!("-c"), json!(file)]);
            entries.push(json!({"directory": dir, "file": file, "arguments": arguments}));
        }
    }
    fs::write(
        dir.join("compile_commands.json"),
        serde_json::to_vec(&entries).unwrap(),
    )
    .unwrap();
    dir
}

fn build_in(dir: &Path, cache: Option<&Cache>) -> Built {
    let built = build_with(
        &Options {
            dir: dir.into(),
            compile_commands: Some(dir.join("compile_commands.json")),
            jobs: 1,
            worker: None,
            repo: Repo {
                name: "props".into(),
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
            cache,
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

/// A cold build of `dir` with a parse cache, then a warm one that parses nothing.
fn cold_warm(dir: &Path) -> [Built; 2] {
    let cache = Cache::open(&dir.join("cache")).unwrap();
    let cold = build_in(dir, Some(&cache));
    let warm = build_in(dir, Some(&cache));
    let (c, w) = (
        cold.report.cache.as_ref().unwrap(),
        warm.report.cache.as_ref().unwrap(),
    );
    assert!(c.parsed > 0);
    assert_eq!((w.hits, w.parsed), (c.parsed, 0));
    [cold, warm]
}

/// The functions a caller's calls through values reach.
fn reached(built: &Built, caller: &str) -> BTreeSet<String> {
    built
        .atlas
        .base
        .edges
        .iter()
        .filter(|e| e.from == format!("props::{caller}") && e.kind == EdgeKind::Dyn)
        .map(|e| e.to.trim_start_matches("props::").to_string())
        .collect()
}

/// Each caller reaches exactly these methods of `H`.
fn check(built: &Built, cases: &[(&str, &[&str])]) {
    for (caller, want) in cases {
        let want: BTreeSet<String> = want.iter().map(|m| format!("H::{m}")).collect();
        assert_eq!(reached(built, caller), want, "{caller}");
    }
}

const ALL: &[&str] = &["a", "b", "c", "d"];

const ROWS_H: &str = r#"
#include <cstdint>
struct H { int a(); int b(); int c(); int d(); };
using Fn = int (H::*)();
enum class K { A, B, C };
enum class Big : std::uint64_t { Lo = 0, Max = UINT64_MAX };
enum class Neg : int { Minus = -1, Zero = 0 };
struct Row { K k; int n; Fn h; };
struct Wide { Big big; Neg neg; Fn h; };
struct Byte { unsigned char c; Fn h; };
struct Sign { int i; unsigned u; Fn h; };
"#;

const ROWS_CPP: &str = r#"
#include "rows.h"
int H::a() { return 1; }
int H::b() { return 2; }
int H::c() { return 3; }
int H::d() { return 4; }
extern int runtime();
const Row rows[] = {
    {K::A, 1, &H::a},
    {K::B, 2, &H::b},
    {K::C, -1, &H::c},
    {static_cast<K>(runtime()), runtime(), &H::d},
};
const Wide wides[] = {{Big::Max, Neg::Minus, &H::a}, {Big::Lo, Neg::Zero, &H::b}};
const Byte bytes[] = {{static_cast<unsigned char>(257), &H::a}, {2, &H::b}};
const Sign signs[] = {{-1, 0xFFFFFFFFu, &H::a}, {1, 1, &H::b}};
"#;

#[test]
fn enum_and_integer_fields_narrow_rows_soundly() {
    let dir = setup(
        "values",
        &[
            ("rows.h", ROWS_H),
            ("rows.cpp", ROWS_CPP),
            (
                "calls.cpp",
                r#"
#include "rows.h"
int eq(H& o, const Row& r) { if (r.k == K::B) return (o.*r.h)(); return 0; }
int ne(H& o, const Row& r) { if (r.k != K::B) return (o.*r.h)(); return 0; }
int reversed(H& o, const Row& r) { if (K::C == r.k) return (o.*r.h)(); return 0; }
int else_eq(H& o, const Row& r) { if (r.k == K::B) return 0; else return (o.*r.h)(); }
int early_or(H& o, const Row& r, bool other) {
    if (r.k != K::A || other) return 0;
    return (o.*r.h)();
}
int true_or(H& o, const Row& r, bool other) {
    if (r.k == K::A || other) return (o.*r.h)();
    return 0;
}
int false_and(H& o, const Row& r, bool other) {
    if (r.k != K::A && other) return 0;
    return (o.*r.h)();
}
int minus_one(H& o, const Row& r) { if (r.n == -1) return (o.*r.h)(); return 0; }
int early_ne(H& o, const Row& r) { if (r.n != 1) return 0; return (o.*r.h)(); }
int other_row(H& o, const Row& r, const Row& s) { if (s.k == K::A) return (o.*r.h)(); return 0; }
int uint64_max(H& o, const Wide& w) { if (w.big == Big::Max) return (o.*w.h)(); return 0; }
int signed_minus(H& o, const Wide& w) { if (w.neg != Neg::Minus) return 0; return (o.*w.h)(); }
int byte_cast(H& o, const Byte& x) { if (x.c == 1) return (o.*x.h)(); return 0; }
int byte_wide(H& o, const Byte& x) { if (x.c == 257) return (o.*x.h)(); return 0; }
int sign_mix(H& o, const Sign& s) { if (s.i == 0xFFFFFFFFu) return (o.*s.h)(); return 0; }
int unsigned_minus(H& o, const Sign& s) { if (s.u == -1) return (o.*s.h)(); return 0; }
"#,
            ),
        ],
        &[],
    );
    for built in cold_warm(&dir) {
        check(
            &built,
            &[
                ("eq", &["b", "d"]),
                ("ne", &["a", "c", "d"]),
                ("reversed", &["c", "d"]),
                ("else_eq", &["a", "c", "d"]),
                ("early_or", &["a", "d"]),
                ("true_or", ALL),
                ("false_and", ALL),
                ("minus_one", &["c", "d"]),
                ("early_ne", &["a", "d"]),
                ("other_row", ALL),
                ("uint64_max", &["a"]),
                ("signed_minus", &["a"]),
                ("byte_cast", &["a"]),
                ("byte_wide", &[]),
                // int(-1) == UINT_MAX holds: the signed field keeps every row.
                ("sign_mix", &["a", "b"]),
                ("unsigned_minus", &["a"]),
            ],
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn switch_cases_narrow_only_where_no_other_case_runs_in() {
    let dir = setup(
        "switch",
        &[
            ("rows.h", ROWS_H),
            ("rows.cpp", ROWS_CPP),
            (
                "calls.cpp",
                r#"
#include "rows.h"
#include <cassert>
int stacked_first(H& o, const Row& r) {
    switch (r.k) {
    case K::A:
    case K::B: return (o.*r.h)();
    default: return 0;
    }
}
int stacked_sibling(H& o, const Row& r, bool t) {
    int x = 0;
    switch (r.k) {
    case K::A:
    case K::B:
        x = 1;
        x += (o.*r.h)();
        if (t) break;
        x += 2;
        break;
    case K::C:
        x = 3;
        break;
    }
    return x;
}
int conditional_break(H& o, const Row& r, bool t) {
    int x = 0;
    switch (r.k) {
    case K::A:
        x = 1;
        if (t) break;
    case K::B:
        x += (o.*r.h)();
        break;
    default:
        break;
    }
    return x;
}
int loop_break(H& o, const Row& r, int m) {
    int x = 0;
    switch (r.k) {
    case K::A:
        for (int i = 0; i < m; ++i) break;
    case K::B:
        x += (o.*r.h)();
        break;
    default:
        break;
    }
    return x;
}
int fallthrough(H& o, const Row& r) {
    int x = 0;
    switch (r.k) {
    case K::A:
        x = 1;
        [[fallthrough]];
    case K::B:
        x += (o.*r.h)();
        break;
    default:
        break;
    }
    return x;
}
int in_default(H& o, const Row& r) {
    switch (r.k) {
    case K::A: return 0;
    default: return (o.*r.h)();
    }
}
int stacked_default(H& o, const Row& r) {
    switch (r.k) {
    case K::A: return 0;
    case K::B:
    default: return (o.*r.h)();
    }
}
int after_default(H& o, const Row& r) {
    switch (r.k) {
    default: break;
    case K::C: return (o.*r.h)();
    }
    return 0;
}
int assert_stays(H& o, const Row& r) {
    switch (r.k) {
    case K::A:
        assert(r.n == 1);
        break;
    case K::C:
        return (o.*r.h)();
    default:
        break;
    }
    return 0;
}
int return_stays(H& o, const Row& r) {
    switch (r.k) {
    case K::A:
    case K::B:
        if (r.n != 2) return 0;
        break;
    case K::C:
        return (o.*r.h)();
    default:
        break;
    }
    return 0;
}
int in_case(H& o, const Row& r) {
    switch (r.k) {
    case K::A:
    case K::C:
        if (r.n != -1) return 0;
        return (o.*r.h)();
    default:
        return 0;
    }
}
int integer(H& o, const Row& r) {
    switch (r.n) {
    case -1: return (o.*r.h)();
    case 1:
    case 2: return 0;
    }
    return 0;
}
"#,
            ),
        ],
        &[],
    );
    for built in cold_warm(&dir) {
        check(
            &built,
            &[
                ("stacked_first", &["a", "b", "d"]),
                ("stacked_sibling", &["a", "b", "d"]),
                ("conditional_break", ALL),
                ("loop_break", ALL),
                ("fallthrough", ALL),
                ("in_default", ALL),
                ("stacked_default", ALL),
                ("after_default", &["c", "d"]),
                ("assert_stays", &["c", "d"]),
                ("return_stays", &["c", "d"]),
                ("in_case", &["c", "d"]),
                ("integer", &["c", "d"]),
            ],
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn assert_guards_only_while_asserts_are_compiled() {
    let calls = r#"
#include "rows.h"
#include <cassert>
int asserted(H& o, const Row& r) {
    assert(r.k == K::B);
    return (o.*r.h)();
}
int asserted_or(H& o, const Row& r, bool other) {
    assert(r.k == K::B || other);
    return (o.*r.h)();
}
"#;
    for (test, args, want) in [
        ("assert", &[][..], &["b", "d"][..]),
        ("ndebug", &["-DNDEBUG"], ALL),
    ] {
        let dir = setup(
            test,
            &[
                ("rows.h", ROWS_H),
                ("rows.cpp", ROWS_CPP),
                ("calls.cpp", calls),
            ],
            args,
        );
        check(
            &build_in(&dir, None),
            &[("asserted", want), ("asserted_or", ALL)],
        );
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn virtual_handlers_keep_their_guard_through_the_cache() {
    let dir = setup(
        "virtual",
        &[
            (
                "v.h",
                r#"
struct V { virtual ~V(); virtual int on(); virtual int off(); int plain(); };
struct D : V { int on() override; int off() override; };
using VFn = int (V::*)();
enum class Mode { On, Off, Plain };
struct VRow { Mode mode; VFn h; };
"#,
            ),
            (
                "v.cpp",
                r#"
#include "v.h"
V::~V() {}
int V::on() { return 1; }
int V::off() { return 2; }
int V::plain() { return 3; }
int D::on() { return 4; }
int D::off() { return 5; }
const VRow vrows[] = {{Mode::On, &V::on}, {Mode::Off, &V::off}, {Mode::Plain, &V::plain}};
"#,
            ),
            (
                "pick.cpp",
                r#"
#include "v.h"
int pick(V& v, const VRow& r) {
    switch (r.mode) {
    case Mode::On:
    case Mode::Plain: return (v.*r.h)();
    default: return 0;
    }
}
"#,
            ),
        ],
        &[],
    );
    let [cold, warm] = cold_warm(&dir);
    let got = reached(&cold, "pick");
    // Guard-selected virtual handler (`V::on`) expands to its override (`D::on`); non-virtual
    // `V::plain` stays exact; guard-rejected `V::off` and its override `D::off` are excluded.
    let want: BTreeSet<String> = ["D::on", "V::on", "V::plain"]
        .into_iter()
        .map(String::from)
        .collect();
    assert_eq!(got, want);
    assert_eq!(reached(&warm, "pick"), want);
    fs::remove_dir_all(dir).unwrap();
}
