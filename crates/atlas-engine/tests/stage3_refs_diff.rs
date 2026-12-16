//! Non-call references (C1: `refs`) and the semantic and dependency hashes in `graph_diff` (C5)
//! over small hand-made atlases.

use atlas_engine::{
    Engine, GraphDiffOptions, RefAccessFilter, RefsOptions, RefsResult, build_refs_index,
    graph_diff, refs,
};
use atlas_model::Atlas;
use atlas_model::schema::{REF_MAY_WRITE, REF_READ, RefIndex, RefKind, RefSymbol, RefUse};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

/// Functions `(id, file, line, hash, semHash, depHash)` of crate `core`.
type Fn6<'a> = (
    &'a str,
    &'a str,
    u32,
    &'a str,
    Option<&'a str>,
    Option<&'a str>,
);

fn atlas(functions: &[Fn6]) -> Atlas {
    let functions: Vec<Value> = (functions.iter())
        .map(|(id, file, line, hash, sem, dep)| {
            let mut f = json!({"id": id, "symbol": format!("usr:{id}"), "crate": "core", "name": id,
                "file": file, "line": line, "code": "void f() {}", "hash": hash});
            if let Some(s) = sem {
                f["semHash"] = json!(s);
            }
            if let Some(d) = dep {
                f["depHash"] = json!(d);
            }
            f
        })
        .collect();
    Atlas::from_value(json!({
        "schema": atlas_model::SCHEMA, "repo": {"name": "t"}, "crates": [{"id": "core", "name": "core"}],
        "base": {"commit": {"sha": "c0"}, "functions": functions, "edges": [], "commands": []},
    }))
    .expect("atlas")
}

fn sym(symbol: &str, name: &str, kind: RefKind) -> RefSymbol {
    RefSymbol {
        symbol: symbol.into(),
        name: name.into(),
        kind,
        file: "inc/s.h".into(),
        line: 1,
    }
}

/// Symbols: 0 field `Conn::state`, 1 global `g_flag`, 2 type `Conn`, 3 field `Peer::state`,
/// 4 macro `state`, 5 enumerator `Mode::Fast`. Functions `zed` (b.cc:5), `mid` (a.cc:30),
/// `top` and `same` (both a.cc:10, so only their ids order them).
fn sample() -> Atlas {
    let mut a = atlas(&[
        ("zed", "src/b.cc", 5, "h", None, None),
        ("mid", "src/a.cc", 30, "h", None, None),
        ("top", "src/a.cc", 10, "h", None, None),
        ("same", "src/a.cc", 10, "h", None, None),
    ]);
    let u = |sym, access, lines: &[u32]| RefUse {
        sym,
        access,
        lines: lines.to_vec(),
    };
    a.refs = Some(RefIndex {
        symbols: vec![
            sym("c:@S@Conn@FI@state", "Conn::state", RefKind::Field),
            sym("c:@g_flag", "g_flag", RefKind::Global),
            sym("c:@S@Conn", "Conn", RefKind::Type),
            sym("c:@S@Peer@FI@state", "Peer::state", RefKind::Field),
            sym("macro:inc/s.h:9:state", "state", RefKind::Macro),
            sym("c:@E@Mode@Fast", "Mode::Fast", RefKind::Enumerator),
        ],
        by_fn: [
            ("gone", vec![u(0, 1, &[1])]),
            ("mid", vec![u(0, 2, &[31, 33]), u(2, 0, &[30])]),
            ("same", vec![u(0, 3, &[12])]),
            ("top", vec![u(0, 1, &[11]), u(1, 1, &[12]), u(9, 1, &[1])]),
            ("zed", vec![u(0, 1, &[6]), u(3, 2, &[7]), u(5, 0, &[8])]),
        ]
        .into_iter()
        .map(|(id, uses)| (id.to_string(), uses))
        .collect(),
    });
    a
}

fn ask(a: &Atlas, target: &str, kind: Option<RefKind>, access: RefAccessFilter) -> RefsResult {
    let opts = RefsOptions {
        kind,
        access,
        file_prefix: None,
    };
    ask_with(a, target, &opts)
}

fn ask_with(a: &Atlas, target: &str, opts: &RefsOptions) -> RefsResult {
    let engine = Engine::new(a).expect("engine");
    refs(a, &engine.view(0), &build_refs_index(a), target, opts)
}

fn rows(r: &RefsResult) -> Vec<&str> {
    r.rows.iter().map(|row| row.id.as_str()).collect()
}

#[test]
fn a_symbol_key_a_qualified_name_and_a_unique_bare_name_find_the_symbol() {
    let a = sample();
    for target in ["c:@g_flag", "g_flag"] {
        let r = ask(&a, target, None, RefAccessFilter::All);
        assert_eq!(
            (r.has_refs, r.found, rows(&r)),
            (true, true, vec!["top"]),
            "{target}"
        );
        assert_eq!(
            r.target.as_ref().map(|s| s.symbol.as_str()),
            Some("c:@g_flag")
        );
    }
    // the bare name of a nested one, when only one has it
    let r = ask(&a, "Fast", None, RefAccessFilter::All);
    assert_eq!((r.found, rows(&r)), (true, vec!["zed"]));
    assert_eq!(r.target.map(|s| s.name), Some("Mode::Fast".to_string()));
    // a function outside the snapshot (`gone`) and a symbol number outside the table are left out;
    // rows come by (file, line, id)
    let r = ask(&a, "Conn::state", None, RefAccessFilter::All);
    assert_eq!(rows(&r), ["same", "top", "mid", "zed"]);
    assert_eq!(
        serde_json::to_value(&r).expect("json"),
        json!({
            "hasRefs": true, "found": true,
            "target": {"symbol": "c:@S@Conn@FI@state", "name": "Conn::state", "kind": "field", "file": "inc/s.h", "line": 1},
            "counts": {"total": 4, "reads": 3, "writes": 2, "mayWrites": 0},
            "rows": [
                {"id": "same", "name": "same", "file": "src/a.cc", "line": 10, "crate": "core", "access": ["read", "write"], "sites": [12]},
                {"id": "top", "name": "top", "file": "src/a.cc", "line": 10, "crate": "core", "access": ["read"], "sites": [11]},
                {"id": "mid", "name": "mid", "file": "src/a.cc", "line": 30, "crate": "core", "access": ["write"], "sites": [31, 33]},
                {"id": "zed", "name": "zed", "file": "src/b.cc", "line": 5, "crate": "core", "access": ["read"], "sites": [6]},
            ],
        })
    );
    // a type has no access
    let r = ask(&a, "Conn", None, RefAccessFilter::All);
    assert_eq!((rows(&r), r.rows[0].access.is_empty()), (vec!["mid"], true));
    assert_eq!((r.counts.total, r.counts.reads, r.counts.writes), (1, 0, 0));
}

#[test]
fn an_ambiguous_bare_name_lists_its_symbols_and_a_kind_picks_one() {
    let a = sample();
    // the exact name `state` is the macro: a name comes before a tail
    let r = ask(&a, "state", None, RefAccessFilter::All);
    assert_eq!(r.target.map(|s| s.kind), Some(RefKind::Macro));
    // among the fields the tail names two
    let r = ask(&a, "state", Some(RefKind::Field), RefAccessFilter::All);
    assert_eq!(
        (r.has_refs, r.found, r.target.is_none(), r.rows.len()),
        (true, false, true, 0)
    );
    let names: Vec<&str> = r.ambiguous.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["Conn::state", "Peer::state"]);
    // a kind no symbol of that key, name or tail has
    for (target, kind) in [
        ("c:@g_flag", RefKind::Type),
        ("state", RefKind::Global),
        ("nothing", RefKind::Field),
    ] {
        let r = ask(&a, target, Some(kind), RefAccessFilter::All);
        assert_eq!(
            (r.has_refs, r.found, r.ambiguous.len()),
            (true, false, 0),
            "{target}"
        );
    }
    // the kind tells `Conn` the type from a field of that tail
    let mut b = sample();
    let all = b.refs.as_mut().expect("refs");
    all.symbols
        .push(sym("c:@S@Box@FI@Conn", "Box::Conn", RefKind::Field));
    all.by_fn.insert(
        "zed".into(),
        vec![RefUse {
            sym: 6,
            access: 1,
            lines: vec![9],
        }],
    );
    let r = ask(&b, "Conn", Some(RefKind::Field), RefAccessFilter::All);
    assert_eq!((r.found, rows(&r)), (true, vec!["zed"]));
    assert_eq!(r.target.map(|s| s.name), Some("Box::Conn".to_string()));
}

#[test]
fn the_access_filter_keeps_readers_or_writers_and_the_counts_stay() {
    let a = sample();
    let read = ask(&a, "Conn::state", None, RefAccessFilter::Read);
    assert_eq!(rows(&read), ["same", "top", "zed"]);
    let write = ask(&a, "Conn::state", None, RefAccessFilter::Write);
    assert_eq!(rows(&write), ["same", "mid"]);
    for (r, total) in [(&read, 3), (&write, 2)] {
        assert_eq!(
            (r.counts.total, r.counts.reads, r.counts.writes),
            (total, 3, 2)
        );
    }
}

#[test]
fn may_write_is_its_own_access_and_no_confirmed_write() {
    let mut a = sample();
    // `top` passes `g_flag`'s address on to a non-const pointer; `zed` reads it and does the same
    let uses = &mut a.refs.as_mut().expect("refs").by_fn;
    uses.get_mut("top").expect("top")[1].access = REF_MAY_WRITE;
    uses.get_mut("zed").expect("zed").push(RefUse {
        sym: 1,
        access: REF_READ | REF_MAY_WRITE,
        lines: vec![9],
    });
    let all = ask(&a, "g_flag", None, RefAccessFilter::All);
    assert_eq!(rows(&all), ["top", "zed"]);
    let access: Vec<&[&str]> = all.rows.iter().map(|r| r.access.as_slice()).collect();
    assert_eq!(access, [&["may_write"][..], &["read", "may_write"]]);
    assert_eq!(
        serde_json::to_value(&all.counts).expect("json"),
        json!({"total": 2, "reads": 1, "writes": 0, "mayWrites": 2})
    );
    let may = ask(&a, "g_flag", None, RefAccessFilter::MayWrite);
    assert_eq!((rows(&may), may.counts.may_writes), (vec!["top", "zed"], 2));
    assert!(
        ask(&a, "g_flag", None, RefAccessFilter::Write)
            .rows
            .is_empty()
    );
    assert_eq!(
        rows(&ask(&a, "g_flag", None, RefAccessFilter::Read)),
        ["zed"]
    );
    assert_eq!(
        RefAccessFilter::parse("may_write"),
        Some(RefAccessFilter::MayWrite)
    );
    assert_eq!(RefAccessFilter::MayWrite.as_str(), "may_write");
}

#[test]
fn file_prefix_keeps_rows_and_counts_under_that_path() {
    let a = sample();
    let opts = |access, prefix: &str| RefsOptions {
        kind: None,
        access,
        file_prefix: Some(prefix.into()),
    };
    let r = ask_with(&a, "Conn::state", &opts(RefAccessFilter::All, "src/b"));
    assert_eq!(rows(&r), ["zed"]);
    assert_eq!((r.counts.total, r.counts.reads, r.counts.writes), (1, 1, 0));
    // the prefix applies before the access filter: counts are those under the prefix
    let r = ask_with(&a, "Conn::state", &opts(RefAccessFilter::Write, "src/a"));
    assert_eq!(rows(&r), ["same", "mid"]);
    assert_eq!((r.counts.total, r.counts.reads, r.counts.writes), (2, 2, 2));
    let r = ask_with(&a, "Conn::state", &opts(RefAccessFilter::All, "lib/"));
    assert_eq!((r.found, r.rows.len(), r.counts.reads), (true, 0, 0));
}

#[test]
fn an_atlas_without_refs_says_so() {
    let a = atlas(&[("f", "src/a.cc", 1, "h", None, None)]);
    let r = ask(&a, "anything", None, RefAccessFilter::All);
    assert_eq!(r, RefsResult::default());
    assert_eq!(
        serde_json::to_value(&r).expect("json"),
        json!({"hasRefs": false, "found": false, "counts": {"total": 0, "reads": 0, "writes": 0, "mayWrites": 0}, "rows": []})
    );
    assert!(build_refs_index(&a).by_sym.is_empty());
}

fn ids(v: &Value) -> Vec<&str> {
    (v.as_array().expect("array").iter())
        .map(|x| x["id"].as_str().expect("id"))
        .collect()
}

#[test]
fn cosmetic_semantic_and_dependency_changes_are_told_apart() {
    let f = "src/a.cc";
    let base = atlas(&[
        ("cosmetic", f, 1, "h1", Some("s1"), Some("d1")),
        ("semantic", f, 2, "h1", Some("s1"), Some("d1")),
        ("dependency", f, 3, "h1", Some("s1"), Some("d1")),
        ("both", f, 4, "h1", Some("s1"), Some("d1")),
        ("no_dep", f, 5, "h1", Some("s1"), None),
        ("no_sem", f, 6, "h1", None, None),
        ("same", f, 7, "h1", Some("s1"), Some("d1")),
    ]);
    let head = atlas(&[
        ("cosmetic", f, 1, "h2", Some("s1"), Some("d1")),
        ("semantic", f, 2, "h2", Some("s2"), Some("d1")),
        ("dependency", f, 3, "h1", Some("s1"), Some("d2")),
        ("both", f, 4, "h2", Some("s1"), Some("d2")),
        ("no_dep", f, 5, "h2", Some("s1"), Some("d2")),
        ("no_sem", f, 6, "h2", Some("s2"), Some("d2")),
        ("same", f, 7, "h1", Some("s1"), Some("d1")),
    ]);
    let d = graph_diff(&base, &head, &GraphDiffOptions::default());
    assert_eq!(d["hasSemHash"], true);
    let fns = &d["functions"];
    assert_eq!(
        ids(&fns["bodyChanged"]),
        ["cosmetic", "semantic", "both", "no_dep", "no_sem"]
    );
    assert_eq!(ids(&fns["semChanged"]), ["semantic"]);
    assert_eq!(ids(&fns["depChanged"]), ["dependency", "both"]);
    // a hash one side lacks is no change: `no_dep` is cosmetic, `no_sem` is not known to be
    assert_eq!(ids(&fns["cosmeticOnly"]), ["cosmetic", "no_dep"]);
    assert_eq!(fns["semanticOnly"], json!([]));
    assert_eq!(
        fns["cosmeticOnly"][0],
        json!({"id": "cosmetic", "name": "cosmetic", "file": f, "line": 1})
    );
}

#[test]
fn atlases_without_sem_hash_keep_the_old_shape() {
    let f = "src/a.cc";
    let base = atlas(&[
        ("a", f, 1, "h1", None, None),
        ("b", f, 2, "h1", Some("s1"), Some("d1")),
    ]);
    // b has the hashes on one side only
    let head = atlas(&[("a", f, 1, "h2", None, None), ("b", f, 2, "h1", None, None)]);
    let d = graph_diff(&base, &head, &GraphDiffOptions::default());
    assert_eq!(d["hasSemHash"], false);
    assert_eq!(
        d["functions"],
        json!({"added": [], "removed": [], "semanticOnly": [],
            "bodyChanged": [{"id": "a", "name": "a", "file": f, "line": 1}]})
    );
}
