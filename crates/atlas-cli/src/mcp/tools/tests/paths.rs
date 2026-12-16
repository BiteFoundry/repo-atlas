//! `atlas_path`, `atlas_trace` over several targets, by direction, file prefix and compact, and
//! `atlas_refs` with `may_write` and `file_prefix`.

use super::*;

use atlas_model::schema::{
    REF_MAY_WRITE, REF_READ, REF_WRITE, RefIndex, RefKind, RefSymbol, RefUse,
};
use pretty_assertions::assert_eq;

/// `main` calls `route` under `argc > 1` (one of its two call sites adds `verbose`) and `log`;
/// `route` calls `save` at one guarded site and `load` by an inferred dyn edge; `save` and
/// `load` call `log`. Callees: all of `main`'s and `load`'s listed (`load` has external
/// calls), some of `route`'s missing, `save`'s unknown, `log` partial.
fn path_atlas() -> Atlas {
    let f = |id: &str, file: &str, line: u32, counts: Value| {
        let mut f = json!({"id": id, "crate": "app", "name": id.rsplit("::").next(), "file": file,
                           "line": line, "code": "", "hash": ""});
        f.as_object_mut()
            .expect("record")
            .extend(counts.as_object().expect("counts").clone());
        f
    };
    let exact = json!({"unresolvedCalls": 0, "indirectCalls": 0, "unindexedCalls": 0});
    let mut external = exact.clone();
    external["externalCalls"] = json!(3);
    records(
        json!([
            f("app::main", "src/main.cc", 1, exact),
            f(
                "app::route",
                "src/route.cc",
                10,
                json!({"unresolvedCalls": 2, "indirectCalls": 0, "unindexedCalls": 1})
            ),
            f("app::save", "src/store/save.cc", 5, json!({})),
            f("app::load", "src/store/load.cc", 5, external),
            f("app::log", "src/util/log.cc", 1, json!({"partial": true})),
        ]),
        json!([
            {"from": "app::main", "to": "app::route", "kind": "call", "cond": "argc > 1",
             "sites": [{"line": 3, "col": 5, "cond": "argc > 1"},
                       {"line": 7, "col": 9, "loopDepth": 1, "cond": "argc > 1 && verbose"}]},
            {"from": "app::main", "to": "app::log", "kind": "call", "sites": [{"line": 4, "col": 1}]},
            {"from": "app::route", "to": "app::save", "kind": "call",
             "sites": [{"line": 12, "col": 3, "cond": "mode == SAVE"}]},
            {"from": "app::route", "to": "app::load", "kind": "dyn", "conf": "inferred", "candidates": 2},
            {"from": "app::save", "to": "app::log", "kind": "call"},
            {"from": "app::load", "to": "app::log", "kind": "call"},
        ]),
    )
}

fn call(atlas: &Atlas, view: &View<'_>, name: &str, args: Value) -> ToolCallResult {
    dispatch(&Session::default(), atlas, view, None, name, args)
}

#[test]
fn path_lists_steps_edges_and_the_conditions_on_the_way() {
    let atlas = path_atlas();
    with_view(&atlas, |view| {
        let path = |args: Value| ok(call(&atlas, view, "atlas_path", args));
        let out = path(json!({"from": "app::main", "to": "app::save"}));
        assert_eq!(
            pick(&out, "project commit reachable hops conditionKind"),
            json!(["t", "abc", true, 2, "static_syntax"])
        );
        let main = json!({"id": "app::main", "name": "main", "file": "src/main.cc", "line": 1, "crate": "app"});
        assert_eq!(
            (&out["from"], &out["to"]["id"]),
            (&main, &json!("app::save"))
        );
        // a step whose callees may not all be listed says so, with its non-zero counts
        assert_eq!(
            out["steps"],
            json!([
                main,
                {"id": "app::route", "name": "route", "file": "src/route.cc", "line": 10, "crate": "app",
                 "completeness": "lower_bound", "unresolvedCalls": 2, "unindexedCalls": 1},
                {"id": "app::save", "name": "save", "file": "src/store/save.cc", "line": 5, "crate": "app",
                 "completeness": "unknown"},
            ])
        );
        // the edge's condition for all its sites, then each site's own where it differs
        assert_eq!(
            out["conditions"],
            json!([
                {"step": 0, "from": "app::main", "to": "app::route", "file": "src/main.cc", "line": 3,
                 "cond": "argc > 1", "scope": "all_sites"},
                {"step": 0, "from": "app::main", "to": "app::route", "file": "src/main.cc", "line": 7,
                 "cond": "argc > 1 && verbose", "scope": "site"},
                {"step": 1, "from": "app::route", "to": "app::save", "file": "src/route.cc", "line": 12,
                 "cond": "mode == SAVE", "scope": "site"},
            ])
        );
        assert_eq!(
            out["edges"][1]["sites"],
            json!([{"line": 12, "col": 3, "cond": "mode == SAVE"}])
        );

        // compact keeps every condition on the edges but not the conditions list
        let compact = path(json!({"from": "app::main", "to": "app::save", "compact": true}));
        for k in ["conditions", "project", "lang", "scope"] {
            assert!(compact.get(k).is_none(), "{k}");
        }
        assert_eq!(
            pick(&compact, "commit snapshot reachable hops conditionKind"),
            json!(["abc", {"commit": "abc"}, true, 2, "static_syntax"])
        );
        assert_eq!(
            compact["from"],
            json!({"id": "app::main", "name": "main", "file": "src/main.cc", "line": 1})
        );
        assert_eq!(compact["steps"][1]["completeness"], "lower_bound");
        assert_eq!(
            compact["edges"][0],
            json!({"from": "app::main", "to": "app::route", "kind": "call", "cond": "argc > 1",
                   "sites": [{"line": 3, "cond": "argc > 1"}, {"line": 7, "cond": "argc > 1 && verbose"}]})
        );
    });
}

#[test]
fn path_over_inferred_edges_contexts_and_missing_or_ambiguous_ends() {
    let atlas = path_atlas();
    with_view(&atlas, |view| {
        let path = |args: Value| ok(call(&atlas, view, "atlas_path", args));
        let load = path(json!({"from": "app::main", "to": "app::load"}));
        assert_eq!(
            pick(&load, "reachable hops conditions"),
            json!([true, 2, [
                {"step": 0, "from": "app::main", "to": "app::route", "file": "src/main.cc", "line": 3,
                 "cond": "argc > 1", "scope": "all_sites"},
                {"step": 0, "from": "app::main", "to": "app::route", "file": "src/main.cc", "line": 7,
                 "cond": "argc > 1 && verbose", "scope": "site"},
            ]])
        );
        assert_eq!(
            load["edges"][1],
            json!({"from": "app::route", "to": "app::load", "kind": "dyn", "conf": "inferred", "candidates": 2})
        );
        // direct_only leaves the inferred edge out and says whether it would reach
        let direct = path(json!({"from": "app::main", "to": "app::load", "direct_only": true}));
        assert_eq!(
            pick(&direct, "reachable reachableWithInferred steps edges"),
            json!([false, true, [], []])
        );
        assert!(direct.get("hops").is_none() && direct.get("conditions").is_none());
        let back = path(json!({"from": "app::log", "to": "app::main", "direct_only": true}));
        assert_eq!(
            pick(&back, "reachable reachableWithInferred"),
            json!([false, false])
        );
        assert!(
            path(json!({"from": "app::log", "to": "app::main"}))
                .get("reachableWithInferred")
                .is_none()
        );
        // a function to itself
        let same = path(json!({"from": "app::save", "to": "app::save"}));
        assert_eq!(
            pick(&same, "reachable hops conditions edges"),
            json!([true, 0, [], []])
        );
        assert_eq!(same["steps"][0]["id"], "app::save");
        // an end the snapshot does not have
        for (args, end) in [
            (json!({"from": "app::nope", "to": "app::save"}), "from"),
            (json!({"from": "app::main", "to": "nope"}), "to"),
        ] {
            let out = path(args);
            assert_eq!(
                pick(&out, "found reason missingEnd"),
                json!([false, "not_in_index", end])
            );
        }
    });
    // two functions of one name
    let atlas = override_atlas();
    with_view(&atlas, |view| {
        let args = json!({"from": "over", "to": "Impl::run()"});
        assert!(tool_error(call(&atlas, view, "atlas_path", args)).contains("over(double)"));
    });
    // the call context entered on the way decides where an inferred dyn edge goes
    let atlas = context_atlas();
    with_view(&atlas, |view| {
        let reachable = |from: &str, to: &str| {
            ok(call(
                &atlas,
                view,
                "atlas_path",
                json!({"from": from, "to": to}),
            ))["reachable"]
                .clone()
        };
        assert_eq!(reachable("app::prod_main", "app::BgImpl::run"), true);
        assert_eq!(reachable("app::prod_main", "app::InlineImpl::run"), false);
        assert_eq!(reachable("app::driver_entry", "app::InlineImpl::run"), true);
        assert_eq!(reachable("app::nested", "app::InlineImpl::run"), true);
    });
}

#[test]
fn one_target_by_direction_file_prefix_and_compact() {
    let atlas = path_atlas();
    with_view(&atlas, |view| {
        let trace = |args: Value| ok(call(&atlas, view, "atlas_trace", args));
        let lower = json!({"completeness": "lower_bound", "unresolvedCalls": 2, "indirectCalls": 0,
                           "unindexedCalls": 1});
        let inbound = trace(json!({"target": "app::route", "direction": "inbound"}));
        assert!(inbound.get("outbound").is_none());
        assert_eq!(inbound["target"]["outboundCompleteness"], lower);
        assert_eq!(
            pick(&inbound["inbound"], "direct inferred total"),
            json!([1, 0, 1])
        );
        let outbound = trace(json!({"target": "app::route", "direction": "outbound"}));
        assert!(
            outbound.get("inbound").is_none()
                && outbound["target"].get("outboundCompleteness").is_none()
        );
        assert_eq!(
            pick(
                &outbound["outbound"],
                "direct inferred total completeness unresolvedCalls indirectCalls unindexedCalls"
            ),
            json!([1, 1, 2, "lower_bound", 2, 0, 1])
        );
        // calls out of the repository are counted apart and leave the callees complete
        let load = trace(json!({"target": "app::load"}));
        assert_eq!(
            pick(&load["outbound"], "completeness externalCalls"),
            json!(["exact_within_scope", 3])
        );
        // file_prefix and direct_only keep edges before the page; direct and inferred count all
        let store = trace(json!({"target": "app::route", "file_prefix": "src/store/s"}));
        assert_eq!(
            pick(&store["outbound"], "direct inferred total"),
            json!([1, 1, 1])
        );
        assert_eq!(store["outbound"]["edges"][0]["to"], "app::save");
        assert_eq!(
            pick(&store["inbound"], "direct inferred total edges"),
            json!([1, 0, 0, []])
        );
        let paged = trace(json!({"target": "app::route", "file_prefix": "src/store/", "limit": 1}));
        assert_eq!(
            pick(&paged["outbound"], "total hasMore nextOffset"),
            json!([2, true, 1])
        );
        let direct = trace(json!({"target": "app::route", "direct_only": true}));
        assert_eq!(
            pick(&direct["outbound"], "direct inferred total"),
            json!([1, 1, 1])
        );
        // compact
        let main = trace(json!({"target": "app::main", "compact": true}));
        for k in ["project", "lang", "scope"] {
            assert!(main.get(k).is_none(), "{k}");
        }
        assert_eq!(
            main["target"],
            json!({"id": "app::main", "name": "main", "file": "src/main.cc", "line": 1})
        );
        assert_eq!(
            main["outbound"]["edges"],
            json!([
                {"to": "app::route", "kind": "call", "cond": "argc > 1",
                 "sites": [{"line": 3, "cond": "argc > 1"}, {"line": 7, "cond": "argc > 1 && verbose"}]},
                {"to": "app::log", "kind": "call", "sites": [{"line": 4}]},
            ])
        );
        let full = trace(json!({"target": "app::main"}));
        assert_eq!(
            full["outbound"]["edges"][0]["sites"][1],
            json!({"line": 7, "col": 9, "loopDepth": 1, "cond": "argc > 1 && verbose"})
        );
    });
}

#[test]
fn several_targets_list_each_neighbor_once_with_the_targets_it_touches() {
    let atlas = path_atlas();
    with_view(&atlas, |view| {
        let trace = |args: Value| ok(call(&atlas, view, "atlas_trace", args));
        let args =
            json!({"targets": ["app::save", "app::load", "save", "nope"], "direction": "inbound"});
        let out = trace(args);
        assert_eq!(
            pick(&out, "mode notFound hasIncomplete"),
            json!(["batch_neighbors", ["nope"], false])
        );
        assert!(out.get("outbound").is_none());
        // a target named twice is listed once
        assert_eq!(
            out["targets"],
            json!([
                {"id": "app::save", "name": "save", "file": "src/store/save.cc", "line": 5, "crate": "app",
                 "outbound": {"completeness": "unknown"}},
                {"id": "app::load", "name": "load", "file": "src/store/load.cc", "line": 5, "crate": "app",
                 "outbound": {"completeness": "exact_within_scope", "unresolvedCalls": 0, "indirectCalls": 0,
                              "unindexedCalls": 0, "externalCalls": 3}},
            ])
        );
        // each edge keeps the target's end; the neighbor's is the row's
        assert_eq!(
            out["inbound"],
            json!({"total": 1, "edgeTotal": 2, "offset": 0, "limit": 50, "hasMore": false, "nextOffset": null,
            "items": [{
                "neighbor": {"id": "app::route", "name": "route", "file": "src/route.cc", "line": 10,
                             "crate": "app", "completeness": "lower_bound", "unresolvedCalls": 2,
                             "unindexedCalls": 1},
                "viaTargets": ["app::load", "app::save"],
                "edges": [
                    {"to": "app::save", "kind": "call", "sites": [{"line": 12, "col": 3, "cond": "mode == SAVE"}]},
                    {"to": "app::load", "kind": "dyn", "conf": "inferred", "candidates": 2},
                ],
            }]})
        );
        // both directions by default; rows in (file, line, id) order
        let out = trace(json!({"targets": ["app::main", "app::route"]}));
        assert_eq!(out["hasIncomplete"], true);
        assert!(out.get("notFound").is_none());
        let neighbors = |v: &Value| -> Vec<Value> {
            (v["items"].as_array().expect("items").iter())
                .map(|row| json!([row["neighbor"]["id"], row["viaTargets"]]))
                .collect()
        };
        assert_eq!(
            neighbors(&out["outbound"]),
            [
                json!(["app::route", ["app::main"]]),
                json!(["app::load", ["app::route"]]),
                json!(["app::save", ["app::route"]]),
                json!(["app::log", ["app::main"]]),
            ]
        );
        assert_eq!(
            out["outbound"]["items"][3]["edges"],
            json!([{"from": "app::main", "kind": "call", "sites": [{"line": 4, "col": 1}]}])
        );
        assert_eq!(
            neighbors(&out["inbound"]),
            [json!(["app::main", ["app::route"]])]
        );
        // filters apply before the page; total counts rows, edgeTotal edges
        let page = trace(
            json!({"targets": ["app::main", "app::route"], "direction": "outbound",
                                "file_prefix": "src/store/", "offset": 1, "limit": 1}),
        );
        assert_eq!(
            pick(&page["outbound"], "total edgeTotal hasMore"),
            json!([2, 2, false])
        );
        assert_eq!(
            neighbors(&page["outbound"]),
            [json!(["app::save", ["app::route"]])]
        );
        let direct = trace(json!({"targets": ["app::route", "app::save", "app::load"],
                                  "direction": "outbound", "direct_only": true, "compact": true}));
        assert_eq!(pick(&direct["outbound"], "total edgeTotal"), json!([2, 3]));
        assert_eq!(
            direct["outbound"]["items"][1],
            json!({"neighbor": {"id": "app::log", "name": "log", "file": "src/util/log.cc", "line": 1,
                                "completeness": "lower_bound", "partial": true},
                   "viaTargets": ["app::load", "app::save"],
                   "edges": [{"from": "app::save", "kind": "call"}, {"from": "app::load", "kind": "call"}]})
        );
        assert!(direct["targets"][0].get("crate").is_none() && direct.get("project").is_none());
    });
}

#[test]
fn refs_keep_may_write_and_a_file_prefix() {
    let mut atlas = path_atlas();
    let uses = |pairs: &[(u8, u32)]| -> Vec<RefUse> {
        (pairs.iter())
            .map(|&(access, line)| RefUse {
                sym: 0,
                access,
                lines: vec![line],
            })
            .collect()
    };
    atlas.refs = Some(RefIndex {
        symbols: vec![RefSymbol {
            symbol: "c:@g_cfg".into(),
            name: "g_cfg".into(),
            kind: RefKind::Global,
            file: "src/cfg.h".into(),
            line: 1,
        }],
        by_fn: [
            ("app::main", uses(&[(REF_WRITE, 2)])),
            ("app::save", uses(&[(REF_READ | REF_MAY_WRITE, 6)])),
            ("app::load", uses(&[(REF_MAY_WRITE, 6)])),
            ("app::log", uses(&[(REF_READ, 2)])),
        ]
        .into_iter()
        .map(|(id, u)| (id.to_string(), u))
        .collect(),
    });
    with_view(&atlas, |view| {
        let refs = |args: Value| ok(call(&atlas, view, "atlas_refs", args));
        let ids = |v: &Value| -> Vec<Value> {
            (v["refs"].as_array().expect("refs").iter())
                .map(|r| r["id"].clone())
                .collect()
        };
        let may = refs(json!({"target": "g_cfg", "access": "may_write"}));
        assert_eq!(ids(&may), [json!("app::load"), json!("app::save")]);
        assert_eq!(
            may["counts"],
            json!({"total": 2, "reads": 2, "writes": 1, "mayWrites": 2})
        );
        assert_eq!(may["refs"][1]["access"], json!(["read", "may_write"]));
        // global_state-style confirmed writes stay apart from may_write
        let write = refs(json!({"target": "g_cfg", "access": "write"}));
        assert_eq!(ids(&write), [json!("app::main")]);
        let store = refs(json!({"target": "g_cfg", "file_prefix": "src/store/"}));
        assert_eq!(ids(&store), [json!("app::load"), json!("app::save")]);
        assert_eq!(
            store["counts"],
            json!({"total": 2, "reads": 1, "writes": 0, "mayWrites": 2})
        );
        assert!(store["refs"][0].get("freshness").is_none());
    });
}
