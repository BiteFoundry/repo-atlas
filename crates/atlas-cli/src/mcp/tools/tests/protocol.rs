use super::*;

use super::super::metrics::weights;
use pretty_assertions::assert_eq;

#[test]
fn definitions_list_eleven_tools_and_annotate_only_2025_03_26() {
    for version in [ProtocolVersion::V2024_11_05, ProtocolVersion::V2025_03_26] {
        let tools = definitions(version);
        let tools = tools.as_array().expect("array");
        let names: Vec<&Value> = tools.iter().map(|t| &t["name"]).collect();
        assert_eq!(
            names,
            [
                "atlas_search",
                "atlas_trace",
                "atlas_path",
                "atlas_symbol",
                "atlas_graph_diff",
                "atlas_coverage",
                "atlas_impact",
                "atlas_tests_for",
                "atlas_hotspots",
                "atlas_refs",
                "atlas_smells"
            ]
        );
        for t in tools {
            assert_eq!(t["inputSchema"]["type"], "object");
            assert_eq!(t["inputSchema"]["properties"]["snapshot"]["type"], "string");
            assert!(t["description"].as_str().is_some_and(|d| !d.is_empty()));
            assert!(t.get("outputSchema").is_none() && t.get("_meta").is_none());
            let annotations =
                (version == ProtocolVersion::V2025_03_26).then(|| json!({"readOnlyHint": true}));
            assert_eq!(t.get("annotations"), annotations.as_ref());
        }
    }
}

#[test]
fn search_follows_the_strata_golden_order() {
    let raw = read("strata/atlas-data.json");
    let last_sha = raw["commits"]
        .as_array()
        .and_then(|c| c.last())
        .expect("commits")["sha"]
        .clone();
    let atlas = Atlas::from_value(raw).expect("strata");
    let golden = read("strata/golden/search.json");
    with_view(&atlas, |view| {
        for g in golden.as_array().expect("golden") {
            let out = ok(dispatch(
                &Session::default(),
                &atlas,
                view,
                None,
                "atlas_search",
                json!({"query": g["q"]}),
            ));
            let got: Vec<Value> = out["hits"]
                .as_array()
                .expect("hits")
                .iter()
                .map(|h| json!([h["id"], h["score"]]))
                .collect();
            assert_eq!(Value::Array(got), g["results"], "{}", g["q"]);
            assert_eq!(
                (&out["project"], &out["lang"], &out["commit"], &out["query"]),
                (&json!("strata"), &json!("rust"), &last_sha, &g["q"])
            );
        }
        let out = ok(dispatch(
            &Session::default(),
            &atlas,
            view,
            None,
            "atlas_search",
            json!({"query": "객체를 삭제하면 디스크에서 실제로 지워지는 곳이 어디야?"}),
        ));
        let first = &out["hits"][0];
        let f = view.snapshot.functions["purge"];
        assert_eq!(
            first,
            &json!({"id": "purge", "name": f.name, "file": f.file, "line": f.line, "crate": f.krate,
                        "score": 1774, "summary": f.summary})
        );
    });
}

#[test]
fn limit_starts_at_one_and_offset_at_zero() {
    let atlas = small(&["app::a"], json!([]), &[]);
    with_view(&atlas, |view| {
        let call = |name: &str, args| dispatch(&Session::default(), &atlas, view, None, name, args);
        let mut paged = 0;
        for tool in definitions(ProtocolVersion::V2025_03_26)
            .as_array()
            .unwrap()
        {
            let props = &tool["inputSchema"]["properties"];
            if props["limit"].is_null() {
                continue;
            }
            paged += 1;
            assert_eq!(
                (&props["limit"]["minimum"], &props["offset"]["minimum"]),
                (&json!(1), &json!(0))
            );
            let mut args = json!({"limit": 0});
            for key in ["target", "change"] {
                if !props[key].is_null() {
                    args[key] = if key == "target" { "app::a" } else { "body" }.into();
                }
            }
            if !props["basePath"].is_null() {
                args["basePath"] = "x".into();
            }
            let name = tool["name"].as_str().unwrap();
            assert_eq!(
                call(name, args),
                ToolCallResult::InvalidParams("`limit` must be at least 1".into()),
                "{name}"
            );
        }
        assert_eq!(paged, 8);
        let args = json!({"target": "app::a", "limit": 1, "offset": 0});
        assert_eq!(ok(call("atlas_trace", args))["inbound"]["limit"], 1);
        ok(call("atlas_hotspots", json!({"min_lines": 0, "limit": 1})));
    });
}

#[test]
fn bad_arguments_are_invalid_params() {
    let atlas = small(&["app::a"], json!([]), &[]);
    with_view(&atlas, |view| {
        for (name, args) in [
            ("atlas_search", json!({})),
            ("atlas_search", json!({"query": 1})),
            ("atlas_search", json!(["q"])),
            ("atlas_trace", json!({})),
            ("atlas_trace", json!({"target": ""})),
            ("atlas_trace", json!({"target": "a", "command": 1})),
            ("atlas_trace", json!({"target": "a", "offset": -1})),
            ("atlas_trace", json!({"target": "a", "limit": 1.5})),
            ("atlas_search", json!({"query": "a", "file_prefix": 1})),
            ("atlas_trace", json!({"target": "a", "direct_only": "yes"})),
            ("atlas_trace", json!({"targets": []})),
            ("atlas_trace", json!({"targets": "a"})),
            ("atlas_trace", json!({"targets": ["a", ""]})),
            ("atlas_trace", json!({"targets": [1]})),
            ("atlas_trace", json!({"target": "a", "targets": ["a"]})),
            ("atlas_trace", json!({"target": "a", "direction": "up"})),
            (
                "atlas_trace",
                json!({"target": "a", "command": "bin:a", "direction": "inbound"}),
            ),
            ("atlas_trace", json!({"targets": ["a"], "command": "bin:a"})),
            ("atlas_trace", json!({"target": "a", "file_prefix": 1})),
            ("atlas_trace", json!({"target": "a", "compact": "yes"})),
            ("atlas_path", json!({})),
            ("atlas_path", json!({"from": "a"})),
            ("atlas_path", json!({"from": "", "to": "a"})),
            (
                "atlas_path",
                json!({"from": "a", "to": "a", "direct_only": 1}),
            ),
            (
                "atlas_path",
                json!({"from": "a", "to": "a", "compact": "no"}),
            ),
            ("atlas_symbol", json!({})),
            ("atlas_graph_diff", json!({})),
            (
                "atlas_graph_diff",
                json!({"basePath": "x", "expect": "rename"}),
            ),
            (
                "atlas_graph_diff",
                json!({"basePath": "x", "renames": {"a": 1}}),
            ),
            ("atlas_coverage", json!({"section": "all"})),
            ("atlas_coverage", json!({"offset": "1"})),
            ("atlas_impact", json!({"change": "body"})),
            ("atlas_impact", json!({"target": "a"})),
            ("atlas_impact", json!({"target": "a", "change": "edit"})),
            (
                "atlas_impact",
                json!({"target": "a", "change": "body", "depth": 11}),
            ),
            (
                "atlas_impact",
                json!({"target": "a", "change": "body", "depth": -1}),
            ),
            (
                "atlas_impact",
                json!({"target": "a", "change": "body", "section": "all"}),
            ),
            (
                "atlas_impact",
                json!({"target": "a", "change": "body", "direct_only": 1}),
            ),
            ("atlas_tests_for", json!({})),
            ("atlas_tests_for", json!({"target": "a", "limit": "1"})),
            ("atlas_hotspots", json!({"sort_by": "size"})),
            ("atlas_hotspots", json!({"sort_by": 1})),
            ("atlas_hotspots", json!({"min_lines": -1})),
            ("atlas_hotspots", json!({"scope_prefix": 1})),
            ("atlas_hotspots", json!({"crate": false})),
            ("atlas_hotspots", json!({"weights": [1]})),
            ("atlas_hotspots", json!({"weights": {"complexity": -0.1}})),
            ("atlas_hotspots", json!({"weights": {"churn": "1"}})),
            ("atlas_hotspots", json!({"weights": {"fanIn": 1}})),
            ("atlas_hotspots", json!({"offset": 1.5})),
            ("atlas_refs", json!({})),
            ("atlas_refs", json!({"target": "g", "kind": "function"})),
            ("atlas_refs", json!({"target": "g", "access": "rw"})),
            ("atlas_refs", json!({"target": "g", "file_prefix": 1})),
            ("atlas_refs", json!({"target": "g", "limit": -1})),
            ("atlas_smells", json!({"kind": "god"})),
            ("atlas_smells", json!({"kind": 1})),
            ("atlas_smells", json!({"scope_prefix": 1})),
            ("atlas_smells", json!({"crate": false})),
            ("atlas_smells", json!({"offset": -1})),
            ("atlas_smells", json!({"limit": "20"})),
            ("atlas_graph_diff", json!({})),
            (
                "atlas_graph_diff",
                json!({"basePath": "a.json", "baseSnapshot": "a"}),
            ),
            (
                "atlas_graph_diff",
                json!({"basePath": "a.json", "headPath": "b.json", "headSnapshot": "b"}),
            ),
            ("atlas_graph_diff", json!({"baseSnapshot": "a"})),
        ] {
            let r = dispatch(&Session::default(), &atlas, view, None, name, args.clone());
            assert!(
                matches!(r, ToolCallResult::InvalidParams(_)),
                "{name} {args}: {r:?}"
            );
        }
        assert_eq!(
            dispatch(
                &Session::default(),
                &atlas,
                view,
                None,
                "atlas_nope",
                json!({})
            ),
            ToolCallResult::InvalidParams("unknown tool: atlas_nope".into())
        );
        // no upper bound on limit
        let all = ok(dispatch(
            &Session::default(),
            &atlas,
            view,
            None,
            "atlas_trace",
            json!({"target": "a", "limit": u64::MAX}),
        ));
        assert_eq!(all["inbound"]["limit"], u64::MAX);
    });
}

#[test]
fn target_resolves_by_id_then_unique_name_and_lists_every_namesake() {
    let mut ids = vec!["app::solo".to_string()];
    ids.extend((0..12).map(|i| format!("m{i}::dup")));
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    let atlas = small(&ids, json!([]), &[]);
    with_view(&atlas, |view| {
        let trace = |target: &str| {
            dispatch(
                &Session::default(),
                &atlas,
                view,
                None,
                "atlas_trace",
                json!({"target": target}),
            )
        };
        assert_eq!(ok(trace("m3::dup"))["target"]["id"], "m3::dup");
        assert_eq!(ok(trace("solo"))["target"]["id"], "app::solo");
        let all = tool_error(trace("dup"));
        assert!(all.contains("12개"), "{all}");
        for i in 0..12 {
            assert!(
                all.contains(&format!("m{i}::dup (app, src/lib.rs:1)")),
                "{all}"
            );
        }
        assert_eq!(
            ok(trace("nope")),
            json!({"project": "t", "lang": "rust", "commit": "abc", "snapshot": {"commit": "abc"},
                       "scope": {"crates": ["app"]}, "found": false, "reason": "not_in_index", "target": "nope"})
        );
    });
}

#[test]
fn every_answer_names_its_snapshot_and_scope() {
    let mut atlas = small(&["app::a"], json!([]), &[]);
    atlas.snapshot = Some(atlas_model::schema::SnapshotMeta {
        id: "P4:14679153".into(),
        label: Some("post-fix".into()),
        tool_version: Some("0.2.0".into()),
    });
    with_view(&atlas, |view| {
        let session = Session {
            loaded_at: Some(1_700_000_000),
            ..Session::default()
        };
        for (tool, args) in [
            ("atlas_search", json!({"query": "a"})),
            ("atlas_trace", json!({"target": "a"})),
            ("atlas_trace", json!({"target": "nope"})),
            ("atlas_symbol", json!({"target": "a"})),
            ("atlas_coverage", json!({})),
            ("atlas_hotspots", json!({})),
        ] {
            let out = ok(dispatch(&session, &atlas, view, None, tool, args));
            assert_eq!(
                (&out["snapshot"], &out["scope"]),
                (
                    &json!({"id": "P4:14679153", "label": "post-fix", "toolVersion": "0.2.0", "commit": "abc",
                                "loadedAt": 1_700_000_000}),
                    &json!({"crates": ["app"]})
                ),
                "{tool}"
            );
        }
    });
}

#[test]
fn search_keeps_only_files_under_the_prefix() {
    let mut functions: Vec<Value> = (0..30)
        .map(|i| record(&format!("flush{i}()"), &format!("s{i}"), ""))
        .collect();
    for f in &mut functions {
        f["name"] = json!("flush");
    }
    let mut lib = record("flush_all_of_the_pending_buffers()", "lib", "");
    lib["file"] = json!("lib/b.cc");
    functions.push(lib);
    let atlas = records(Value::Array(functions), json!([]));
    with_view(&atlas, |view| {
        let files = |args: Value| -> Vec<Value> {
            let out = ok(dispatch(
                &Session::default(),
                &atlas,
                view,
                None,
                "atlas_search",
                args,
            ));
            out["hits"]
                .as_array()
                .expect("hits")
                .iter()
                .map(|h| h["file"].clone())
                .collect()
        };
        assert_eq!(files(json!({"query": "flush"})), vec![json!("src/a.cc"); 6]);
        assert_eq!(
            files(json!({"query": "flush", "file_prefix": "lib/"})),
            [json!("lib/b.cc")]
        );
        assert_eq!(
            files(json!({"query": "flush", "file_prefix": "nowhere/"})),
            [] as [Value; 0]
        );
    });
}

#[test]
fn a_page_ends_at_the_byte_budget_and_always_holds_one_item() {
    let callers: Vec<String> = (0..300)
        .map(|i| format!("app::{}::caller{i}", "m".repeat(100)))
        .collect();
    let mut ids: Vec<&str> = callers.iter().map(String::as_str).collect();
    ids.push("app::hub");
    let mut edges: Vec<Value> = callers
        .iter()
        .map(|c| json!({"from": c, "to": "app::hub", "kind": "call"}))
        .collect();
    edges.push(
        json!({"from": "app::hub", "to": callers[0], "kind": "call", "via": "v".repeat(9000)}),
    );
    edges.push(json!({"from": "app::hub", "to": callers[1], "kind": "call"}));
    let atlas = small(&ids, Value::Array(edges), &[]);
    with_view(&atlas, |view| {
        let page_at = |offset: usize| {
            let args = json!({"target": "app::hub", "offset": offset, "limit": 1000});
            ok(dispatch(
                &Session::default(),
                &atlas,
                view,
                None,
                "atlas_trace",
                args,
            ))
        };
        let (mut offset, mut seen) = (0, 0);
        loop {
            let inbound = page_at(offset)["inbound"].clone();
            let edges = inbound["edges"].as_array().expect("edges");
            let bytes: usize = edges.iter().map(|e| e.to_string().len()).sum();
            assert!(
                bytes <= PAGE_BYTES && !edges.is_empty() && edges.len() < 100,
                "{}",
                edges.len()
            );
            assert_eq!(
                (&inbound["total"], &inbound["limit"]),
                (&json!(300), &json!(1000))
            );
            seen += edges.len();
            assert_eq!(inbound["hasMore"], json!(seen < 300));
            let Some(next) = inbound["nextOffset"].as_u64() else {
                break;
            };
            assert_eq!(next as usize, seen);
            offset = seen;
        }
        assert_eq!(seen, 300);
        // an item over the budget still goes out, alone
        let outbound = page_at(0)["outbound"].clone();
        assert_eq!(
            (
                outbound["edges"].as_array().map(Vec::len),
                &outbound["hasMore"],
                &outbound["nextOffset"]
            ),
            (Some(1), &json!(true), &json!(1))
        );
    });
}

#[test]
fn hotspots_compute_static_metrics_once_and_answer_the_sort_by_its_listed_name() {
    let edges = json!([{"from": "app::a", "to": "app::b", "kind": "call"}]);
    let atlas = small(&["app::a", "app::b"], edges, &[]);
    with_view(&atlas, |view| {
        let session = Session::default();
        let call = |args: Value| {
            ok(dispatch(
                &session,
                &atlas,
                view,
                None,
                "atlas_hotspots",
                args,
            ))
        };
        assert!(session.static_metrics.get().is_none());
        let out = call(json!({}));
        assert!(session.static_metrics.get().is_some());
        assert_eq!(
            pick(&out, "sortBy hasProfile hasHistory offset limit"),
            json!(["score", false, false, 0, 20])
        );
        assert!(out.get("historyGranularity").is_none(), "{out}");
        assert!(out["totalCandidates"].is_u64(), "{out}");
        let rows = out["hotspots"].as_array().expect("hotspots").len();
        assert_eq!(out["total"].as_u64(), Some(rows as u64));
        let out = call(json!({"sort_by": "fanOut", "min_lines": 0, "limit": 1}));
        assert_eq!(pick(&out, "sortBy limit"), json!(["fan_out", 1]));
    });
}

#[test]
fn weights_replace_the_defaults_one_by_one() {
    let args = |v: Value| v.as_object().expect("object").clone();
    assert_eq!(weights(&args(json!({}))), Ok(HotspotWeights::default()));
    let w = weights(&args(json!({"weights": {"churn": 1, "profile": 0}})));
    let want = HotspotWeights {
        churn: 1.0,
        profile: 0.0,
        ..HotspotWeights::default()
    };
    assert_eq!(w, Ok(want));
    for bad in [
        json!({"weights": {"churn": -1}}),
        json!({"weights": {"lines": 1}}),
        json!({"weights": {"fan_in": null}}),
        json!({"weights": 1}),
    ] {
        let got = weights(&args(bad.clone()));
        assert!(
            matches!(got, Err(ToolCallResult::InvalidParams(_))),
            "{bad}"
        );
    }
}

/// A path in the temp folder with no file there yet.
fn sidecar_path(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "atlas-mcp-sidecar-{}-{name}.json",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&p);
    p
}

#[test]
fn sidecars_follow_their_file_and_keep_the_last_good_one() {
    let atlas = small(&["app::a"], json!([]), &[]);
    let (cov, met) = (sidecar_path("coverage"), sidecar_path("metrics"));
    let coverage = |tests: &[&str]| {
        let tests: Vec<Value> = (tests.iter())
            .map(|t| json!({"id": t, "symbolIndices": [0]}))
            .collect();
        json!({"schema": "repo-atlas-coverage/1", "symbols": ["app::a"], "tests": tests})
            .to_string()
    };
    with_view(&atlas, |view| {
        let session = Session {
            coverage_path: Some(cov.clone()),
            metrics_path: Some(met.clone()),
            ..Session::default()
        };
        let call = |name: &str, args: Value| dispatch(&session, &atlas, view, None, name, args);
        let a = json!({"target": "app::a"});
        let cached = || {
            let cache = session.coverage_cache.borrow();
            cache
                .as_ref()
                .map(|(_, c)| c.tests.iter().map(|t| t.id.clone()).collect::<Vec<_>>())
        };

        // no file yet: no sidecar
        assert_eq!(session.ensure_coverage(), Ok(()));
        assert_eq!(cached(), None);
        assert_eq!(
            ok(call("atlas_tests_for", a.clone()))["hasCoverageSidecar"],
            false
        );

        std::fs::write(&cov, coverage(&["t1"])).unwrap();
        let out = ok(call("atlas_tests_for", a.clone()));
        assert_eq!(
            pick(&out, "hasCoverageSidecar counts"),
            json!([true, {"total": 1, "static": 0, "coverage": 1}])
        );
        assert_eq!(cached(), Some(vec!["t1".to_string()]));
        std::fs::write(&cov, coverage(&["t1", "t22"])).unwrap();
        let out = ok(call(
            "atlas_impact",
            json!({"target": "app::a", "change": "body"}),
        ));
        assert_eq!(pick(&out, "hasCoverageSidecar"), json!([true]));
        assert_eq!(out["counts"]["tests"], 2, "{out}");

        // a broken file is an error that keeps the last good sidecar, until it is fixed
        std::fs::write(&cov, "{").unwrap();
        let err = tool_error(call("atlas_tests_for", a.clone()));
        assert!(
            err.contains("coverage JSON") && err.contains("coverage.json"),
            "{err}"
        );
        assert_eq!(cached(), Some(vec!["t1".to_string(), "t22".to_string()]));
        std::fs::write(&cov, coverage(&["t333"])).unwrap();
        assert_eq!(
            ok(call("atlas_tests_for", a.clone()))["counts"]["coverage"],
            1
        );
        assert_eq!(cached(), Some(vec!["t333".to_string()]));
        std::fs::remove_file(&cov).unwrap();
        assert_eq!(
            ok(call("atlas_tests_for", a.clone()))["hasCoverageSidecar"],
            false
        );
        assert_eq!(cached(), None);

        // the metrics sidecar the same way, through atlas_hotspots
        let shape = "hasProfile hasHistory historyGranularity";
        let full = json!({"schema": "repo-atlas-metrics/1", "historyGranularity": "file",
                              "profile": {"app::a": {"selfPct": 50.0}},
                              "history": {"src/lib.rs": {"commits": 4, "owners": ["bob"]}}});
        std::fs::write(&met, full.to_string()).unwrap();
        let out = ok(call("atlas_hotspots", json!({})));
        assert_eq!(pick(&out, shape), json!([true, true, "file"]));
        std::fs::write(&met, r#"{"schema": "repo-atlas-metrics/1", "bogus": 1}"#).unwrap();
        let err = tool_error(call("atlas_hotspots", json!({})));
        assert!(err.contains("metrics JSON"), "{err}");
        let kept = session
            .metrics_cache
            .borrow()
            .as_ref()
            .map(|(_, m)| m.history.len());
        assert_eq!(kept, Some(1));
        std::fs::write(
            &met,
            r#"{"schema": "repo-atlas-metrics/1", "profile": {"app::a": {"selfPct": 5.5}}}"#,
        )
        .unwrap();
        let out = ok(call("atlas_hotspots", json!({})));
        assert_eq!(pick(&out, shape), json!([true, false, null]));
        std::fs::remove_file(&met).unwrap();
        assert_eq!(session.ensure_metrics(), Ok(()));
        assert!(session.metrics_cache.borrow().is_none());
    });
}
