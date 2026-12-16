use super::super::impact::caller;
use super::*;

use pretty_assertions::assert_eq;

#[test]
fn direct_only_leaves_inferred_edges_out_of_neighbors_and_command_paths() {
    let atlas = context_atlas();
    with_view(&atlas, |view| {
        let session = Session::default();
        let trace = |args: Value| ok(dispatch(&session, &atlas, view, None, "atlas_trace", args));
        let nested = trace(json!({"target": "app::nested", "direct_only": true}));
        assert_eq!(
            nested["outbound"],
            json!({"direct": 0, "inferred": 2, "total": 0, "completeness": "unknown", "offset": 0,
                       "limit": 50, "hasMore": false, "nextOffset": null, "edges": []})
        );
        assert_eq!(
            pick(&nested["inbound"], "direct inferred total"),
            json!([1, 0, 1])
        );
        assert_eq!(
            trace(json!({"target": "app::nested"}))["outbound"]["total"],
            2
        );

        assert!(session.direct.get().is_none());
        let path = |target: &str| {
            trace(json!({"target": target, "command": "bin:prod", "direct_only": true}))
        };
        let bg = path("app::BgImpl::run");
        assert_eq!(
            pick(&bg, "reachable reachableWithInferred steps"),
            json!([false, true, []])
        );
        assert!(session.direct.get().is_some());
        let inline = path("app::InlineImpl::run");
        assert_eq!(
            pick(&inline, "reachable reachableWithInferred"),
            json!([false, false])
        );
        let direct = path("app::nested");
        assert_eq!(
            pick(&direct, "reachable reachableWithInferred"),
            json!([true, null])
        );
        assert_eq!(direct["steps"].as_array().map(Vec::len), Some(3));
    });
}

#[test]
fn symbol_shows_the_record_its_overriders_and_declared_only_methods() {
    let atlas = override_atlas();
    with_view(&atlas, |view| {
        let symbol = |target: &str| {
            dispatch(
                &Session::default(),
                &atlas,
                view,
                None,
                "atlas_symbol",
                json!({"target": target}),
            )
        };
        let envelope = |mut v: Value| {
            for (k, x) in [
                ("project", json!("t")),
                ("lang", json!("rust")),
                ("commit", json!("abc")),
                ("snapshot", json!({"commit": "abc"})),
                ("scope", json!({"crates": ["app"]})),
            ] {
                v[k] = x;
            }
            v
        };
        // by USR; the signature is the code before the body on one line
        assert_eq!(
            ok(symbol("c:@S@Impl@F@run#")),
            envelope(json!({
                "found": true,
                "function": {
                    "id": "Impl::run()", "symbol": "c:@S@Impl@F@run#", "crate": "app", "name": "Impl::run",
                    "file": "src/a.cc", "line": 3, "endLine": 5, "unresolvedCalls": 0, "indirectCalls": 0, "unindexedCalls": 0,
                    "meta": {"access": "public", "qualifiers": ["virtual", "const"],
                             "overrides": [{"symbol": "c:@S@Base@F@run#", "name": "Base::run"}]},
                    "signature": "void Impl::run() const override",
                },
                "overriddenBy": [],
                "outboundCompleteness": "exact_within_scope",
            }))
        );
        let leaf = json!({"id": "Leaf::run()", "symbol": "c:@S@Leaf@F@run#", "name": "Leaf::run", "file": "src/a.cc", "line": 3});
        let mid = ok(symbol("Mid::run"));
        assert_eq!(
            pick(&mid, "overriddenBy outboundCompleteness"),
            json!([[leaf], "unknown"])
        );
        assert_eq!(
            ok(symbol("Leaf::run()"))["outboundCompleteness"],
            "lower_bound"
        );
        // Base::run has no record: found through the overrides that name it, by name or USR
        for target in ["Base::run", "c:@S@Base@F@run#"] {
            assert_eq!(
                ok(symbol(target)),
                envelope(json!({
                    "found": true, "declaredOnly": true, "symbol": "c:@S@Base@F@run#", "name": "Base::run",
                    "overriddenBy": [
                        {"id": "Impl::run()", "symbol": "c:@S@Impl@F@run#", "name": "Impl::run", "file": "src/a.cc", "line": 3},
                        {"id": "Mid::run()", "symbol": "c:@S@Mid@F@run#", "name": "Mid::run", "file": "src/a.cc", "line": 3},
                    ],
                })),
                "{target}"
            );
        }
        assert_eq!(
            ok(symbol("Nope::run")),
            envelope(json!({"found": false, "reason": "not_in_index", "target": "Nope::run"}))
        );
        // overloads: each candidate with its signature
        let all = tool_error(symbol("over"));
        for line in [
            "over(int) (app, src/a.cc:3) int over(int a)",
            "over(double) (app, src/a.cc:3) int over(double a)",
        ] {
            assert!(all.contains(line), "{all}");
        }
        let by_usr = dispatch(
            &Session::default(),
            &atlas,
            view,
            None,
            "atlas_trace",
            json!({"target": "c:@F@over#2"}),
        );
        assert_eq!(ok(by_usr)["target"]["id"], "over(double)");
    });
}

#[test]
fn graph_diff_pages_one_cached_comparison_with_both_headers() {
    let write = |name: &str, atlas: &Atlas| {
        let p = std::env::temp_dir().join(format!(
            "atlas-mcp-tools-{}-{name}.json",
            std::process::id()
        ));
        std::fs::write(&p, json!(atlas).to_string()).expect("write atlas");
        p
    };
    let ids = ["app::f", "app::a", "app::b"];
    let base = small(
        &ids,
        json!([{"from": "app::f", "to": "app::a", "kind": "call"}]),
        &[],
    );
    let base_path = write("diff-base", &base);
    let other_path = write("diff-other", &small(&ids, json!([]), &[]));
    let atlas = small(
        &["app::f", "app::a", "app::b", "app::g"],
        json!([{"from": "app::f", "to": "app::b", "kind": "call"}]),
        &[],
    );
    with_view(&atlas, |view| {
        let session = Session::default();
        let diff = |args: Value| dispatch(&session, &atlas, view, None, "atlas_graph_diff", args);
        let side = |functions: u32, edges: u32| {
            json!({"snapshot": null, "commit": "abc", "functionCount": functions, "edgeCount": edges,
                       "fileCount": 1, "crates": ["app"]})
        };
        let first = ok(diff(json!({"basePath": base_path, "limit": 2})));
        assert_eq!(
            first,
            json!({
                "project": "t", "lang": "rust", "commit": "abc", "snapshot": {"commit": "abc"},
                "scope": {"crates": ["app"]},
                "base": side(3, 1), "head": side(4, 1), "commonFileCount": 1, "edgeMetadataChanged": 0,
                "hasSemHash": false,
                "counts": {"functions.added": 1, "functions.removed": 0, "functions.bodyChanged": 0,
                           "functions.semanticOnly": 3, "edges.added": 1, "edges.removed": 1,
                           "commands.added": 0, "commands.removed": 0, "commands.reachabilityChanged": 0},
                "offset": 0, "limit": 2, "hasMore": true, "nextOffset": 2,
                "items": [
                    {"section": "functions.added", "item": {"id": "app::g", "name": "g", "file": "src/lib.rs", "line": 1}},
                    {"section": "functions.semanticOnly", "item": {"id": "app::f", "name": "f", "file": "src/lib.rs", "line": 1}},
                ],
            })
        );
        // the next page comes from the comparison kept, not from the files again
        session.diff.borrow_mut().as_mut().expect("kept").1["commonFileCount"] = json!(999);
        let last = ok(diff(json!({"basePath": base_path, "offset": 4})));
        assert_eq!(
            pick(&last, "commonFileCount base head hasMore"),
            json!([999, side(3, 1), side(4, 1), false])
        );
        let sections: Vec<&Value> = last["items"]
            .as_array()
            .expect("items")
            .iter()
            .map(|i| &i["section"])
            .collect();
        assert_eq!(sections, ["edges.added", "edges.removed"]);
        // other options or files: compared again, and that one kept instead
        let checked = ok(diff(
            json!({"basePath": base_path, "expect": "refactor", "renames": {"app::a": "app::b"}}),
        ));
        assert_eq!(
            pick(&checked, "commonFileCount refactorCheck"),
            json!([1, {"checked": "call-graph (direct edges)", "ok": true}])
        );
        assert_eq!(checked["counts"]["refactorCheck.violations"], 0);
        let failed = ok(diff(json!({"basePath": base_path, "expect": "refactor"})));
        assert_eq!(failed["refactorCheck"]["ok"], false);
        let two = ok(diff(json!({"basePath": other_path, "headPath": base_path})));
        assert_eq!(pick(&two, "base head"), json!([side(3, 0), side(3, 1)]));
        assert_eq!(
            two["items"][2],
            json!({"section": "edges.added", "item": {"from": "app::f", "to": "app::a", "kind": "call"}})
        );

        let missing = std::env::temp_dir().join("atlas-mcp-tools-no-such-atlas.json");
        assert!(tool_error(diff(json!({"basePath": missing}))).contains("no-such-atlas.json"));
        std::fs::write(&other_path, "{").expect("rewrite");
        assert!(tool_error(diff(json!({"basePath": other_path}))).contains("diff-other"));
    });
    for p in [base_path, other_path] {
        let _ = std::fs::remove_file(p);
    }
}

#[test]
fn neighbors_page_both_directions_with_every_edge_field() {
    let atlas = context_atlas();
    with_view(&atlas, |view| {
        let trace = |args: Value| {
            ok(dispatch(
                &Session::default(),
                &atlas,
                view,
                None,
                "atlas_trace",
                args,
            ))
        };
        assert_eq!(
            trace(json!({"target": "app::dispatch", "limit": 1})),
            json!({
                "project": "t", "lang": "rust", "commit": "abc", "snapshot": {"commit": "abc"}, "scope": {"crates": ["app"]}, "mode": "neighbors",
                "target": {"id": "app::dispatch", "name": "dispatch", "file": "src/lib.rs", "line": 1, "crate": "app"},
                "inbound": {"direct": 2, "inferred": 0, "total": 2, "offset": 0, "limit": 1, "hasMore": true, "nextOffset": 1,
                            "edges": [{"from": "app::prod_main", "kind": "spawn", "ctx": [{"to": "c0"}]}]},
                "outbound": {"direct": 1, "inferred": 0, "total": 1, "completeness": "unknown",
                             "offset": 0, "limit": 1, "hasMore": false, "nextOffset": null,
                             "edges": [{"to": "app::nested", "kind": "call",
                                        "ctx": [{"from": "c0", "to": "c0"}, {"from": "c1", "to": "c1"}]}]},
            })
        );
        let next = trace(json!({"target": "app::dispatch", "offset": 1, "limit": 1}));
        assert_eq!(
            next["inbound"]["edges"],
            json!([{"from": "app::driver_entry", "kind": "call", "ctx": [{"to": "c1"}]}])
        );
        assert_eq!(
            (&next["inbound"]["hasMore"], &next["inbound"]["nextOffset"]),
            (&json!(false), &Value::Null)
        );
        assert_eq!(next["outbound"]["edges"], json!([]));
    });
}

#[test]
fn command_path_follows_call_contexts() {
    let atlas = context_atlas();
    with_view(&atlas, |view| {
        let trace =
            |args: Value| dispatch(&Session::default(), &atlas, view, None, "atlas_trace", args);
        let bg = ok(trace(
            json!({"target": "app::BgImpl::run", "command": "bin:prod"}),
        ));
        assert_eq!(
            (&bg["mode"], &bg["command"], &bg["reachable"]),
            (&json!("command_path"), &json!("bin:prod"), &json!(true))
        );
        let steps: Vec<&Value> = bg["steps"]
            .as_array()
            .expect("steps")
            .iter()
            .map(|s| &s["id"])
            .collect();
        assert_eq!(
            steps,
            [
                "app::prod_main",
                "app::dispatch",
                "app::nested",
                "app::BgImpl::run"
            ]
        );
        assert_eq!(
            bg["steps"][3],
            json!({"id": "app::BgImpl::run", "name": "run", "file": "src/lib.rs", "line": 1, "crate": "app",
                   "completeness": "unknown"})
        );
        assert_eq!(
            bg["edges"],
            json!([
                {"from": "app::prod_main", "to": "app::dispatch", "kind": "spawn", "ctx": [{"to": "c0"}]},
                {"from": "app::dispatch", "to": "app::nested", "kind": "call",
                 "ctx": [{"from": "c0", "to": "c0"}, {"from": "c1", "to": "c1"}]},
                {"from": "app::nested", "to": "app::BgImpl::run", "kind": "dyn", "conf": "inferred",
                 "ctx": [{"from": "c0"}]},
            ])
        );
        let inline = ok(trace(
            json!({"target": "app::InlineImpl::run", "command": "bin:prod"}),
        ));
        assert_eq!(
            (&inline["reachable"], &inline["steps"], &inline["edges"]),
            (&json!(false), &json!([]), &json!([]))
        );
        assert_eq!(
            tool_error(trace(
                json!({"target": "app::BgImpl::run", "command": "bin:nope"})
            )),
            "해당 커맨드 없음: bin:nope"
        );
    });
}

/// fixtures/cpp-precise from the C/C++ extractor: `target_->Open(…)` in `Wrapper::Open` is an
/// inferred dyn edge to each definition, never to `Wrapper::Open` itself. Built from compile
/// commands of a copy without CMakeLists.txt (atlas-cpp's `folder_targets_name_a_program_after_its_file`),
/// so only libclang is needed; without it the test says so and passes, as atlas-cpp's own tests do.
#[test]
fn trace_shows_cpp_precise_open_targets_without_itself() {
    if let Err(e) = atlas_cpp::libclang_available() {
        eprintln!("SKIP: libclang 없음: {e}");
        return;
    }
    let dir = std::env::temp_dir().join(format!("atlas-mcp-tools-{}-precise", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for sub in ["include/precise", "src"] {
        std::fs::create_dir_all(dir.join(sub)).expect("dir");
        for e in std::fs::read_dir(fixture("cpp-precise").join(sub)).expect("read") {
            let p = e.expect("entry").path();
            std::fs::copy(&p, dir.join(sub).join(p.file_name().expect("name"))).expect("copy");
        }
    }
    let include = format!("-I{}", dir.join("include").display());
    let cc: Vec<Value> = [
        "src/env.cpp",
        "src/precise.cpp",
        "src/scope.cpp",
        "src/text.cpp",
    ]
    .iter()
    .map(|f| {
        let file = dir.join(f).display().to_string();
        json!({"directory": dir.display().to_string(), "file": file,
                       "arguments": ["c++", "-std=c++17", include, "-c", file]})
    })
    .collect();
    let cc_path = dir.join("compile_commands.json");
    std::fs::write(&cc_path, Value::Array(cc).to_string()).expect("write compile commands");
    let built = atlas_cpp::build(&atlas_cpp::Options {
        dir: dir.clone(),
        compile_commands: Some(cc_path),
        jobs: 2,
        worker: None,
        repo: Repo {
            name: "cpp-precise".into(),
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
        config: &atlas_common::config::Config::default(),
    });
    let _ = std::fs::remove_dir_all(&dir);
    let atlas = built.expect("cpp-precise build").atlas;
    let at = |file: &str, line: u32| {
        atlas
            .base
            .functions
            .iter()
            .find(|f| f.file == file && f.line == line)
            .map(|f| f.id.clone())
            .unwrap_or_else(|| panic!("no function at {file}:{line}"))
    };
    let (wrapper, disk, mem) = (
        at("include/precise/env.h", 21),
        at("src/env.cpp", 13),
        at("src/env.cpp", 17),
    );
    let out = with_view(&atlas, |view| {
        ok(dispatch(
            &Session::default(),
            &atlas,
            view,
            None,
            "atlas_trace",
            json!({"target": wrapper}),
        ))
    });
    assert_eq!(
        (&out["lang"], &out["target"]["id"]),
        (&json!("cpp"), &json!(wrapper))
    );
    let dyns: Vec<&Value> = out["outbound"]["edges"]
        .as_array()
        .expect("edges")
        .iter()
        .filter(|e| e["kind"] == "dyn")
        .collect();
    assert_eq!(
        dyns,
        [
            &json!({"to": disk, "kind": "dyn", "conf": "inferred", "sites": [{"line": 21, "col": 48}], "candidates": 2}),
            &json!({"to": mem, "kind": "dyn", "conf": "inferred", "sites": [{"line": 21, "col": 48}], "candidates": 2})
        ]
    );
    assert!(
        out["outbound"]["edges"]
            .as_array()
            .expect("edges")
            .iter()
            .all(|e| e["to"] != json!(wrapper)),
        "{out}"
    );
}

#[test]
fn impact_and_tests_for_answer_for_a_function_a_declaration_and_nothing() {
    let atlas = override_atlas();
    with_view(&atlas, |view| {
        let call =
            |name: &str, args: Value| dispatch(&Session::default(), &atlas, view, None, name, args);
        let overriders = json!(["Impl::run()", "Mid::run()"]);
        for (target, shown, complete) in [
            (
                "Impl::run()",
                json!({"id": "Impl::run()", "name": "Impl::run", "file": "src/a.cc", "line": 3, "crate": "app"}),
                "exact_within_scope",
            ),
            (
                "Leaf::run()",
                json!({"id": "Leaf::run()", "name": "Leaf::run", "file": "src/a.cc", "line": 3, "crate": "app"}),
                "lower_bound",
            ),
            (
                "Base::run",
                json!({"query": "Base::run", "declarationOnly": true, "expandedTo": overriders}),
                "lower_bound",
            ),
            (
                "c:@S@Base@F@run#",
                json!({"query": "c:@S@Base@F@run#", "declarationOnly": true, "expandedTo": overriders}),
                "lower_bound",
            ),
        ] {
            let out = ok(call(
                "atlas_impact",
                json!({"target": target, "change": "delete", "section": "transitive", "limit": 7}),
            ));
            assert_eq!(
                pick(
                    &out,
                    "target change depth directOnly section completeness offset limit"
                ),
                json!([shown, "delete", 3, false, "transitive", complete, 0, 7]),
                "{target}"
            );
            assert!(out["transitive"].is_array() && out["risk"]["level"].is_string());
            for k in ["direct", "transitive", "commands", "surfaces", "tests"] {
                assert!(out["counts"][k].is_u64(), "{k}: {out}");
            }
            let tests = ok(call("atlas_tests_for", json!({"target": target})));
            assert_eq!(tests["target"], shown, "{target}");
            assert_eq!(
                pick(&tests, "hasCoverageSidecar limit"),
                json!([false, 100])
            );
            assert!(tests["tests"].is_array() && tests["counts"]["total"].is_u64());
        }
        for name in ["atlas_impact", "atlas_tests_for"] {
            let missing = ok(call(name, json!({"target": "Nope::run", "change": "body"})));
            assert_eq!(
                pick(&missing, "found reason target"),
                json!([false, "not_in_index", "Nope::run"])
            );
            let ambiguous = tool_error(call(name, json!({"target": "over", "change": "body"})));
            assert!(ambiguous.contains("over(int)") && ambiguous.contains("over(double)"));
        }
    });
}

#[test]
fn refs_build_the_index_once_and_say_when_the_atlas_has_none() {
    let atlas = small(&["app::a"], json!([]), &[]);
    with_view(&atlas, |view| {
        let session = Session::default();
        assert!(session.refs_index.get().is_none());
        let args = json!({"target": "g_flag", "kind": "global", "access": "write"});
        let out = ok(dispatch(&session, &atlas, view, None, "atlas_refs", args));
        assert!(session.refs_index.get().is_some());
        assert_eq!(
            pick(
                &out,
                "hasRefs found reason target total offset limit hasMore refs"
            ),
            json!([
                false,
                false,
                "no_refs_in_atlas",
                "g_flag",
                0,
                0,
                50,
                false,
                []
            ])
        );
        assert_eq!(
            out["counts"],
            json!({"total": 0, "reads": 0, "writes": 0, "mayWrites": 0})
        );
    });
}

#[test]
fn sixty_four_direct_callers_fit_one_page() {
    let callers: Vec<ImpactCaller> = (0..64)
        .map(|i| ImpactCaller {
            id: format!("engine::Scheduler{i}::dispatch(const Task &)"),
            file: format!("src/engine/scheduler{i}.cc"),
            line: 1000 + i,
            conf: None,
            via: None,
            sites_count: 2,
            depth: 1,
        })
        .collect();
    let p = page(json!({}), &callers, 0, 100, "direct", |c| caller(c, false));
    assert_eq!(p["direct"].as_array().map(Vec::len), Some(64), "{p}");
    assert_eq!(
        p["direct"][0],
        json!({"id": "engine::Scheduler0::dispatch(const Task &)", "file": "src/engine/scheduler0.cc",
                   "line": 1000, "sitesCount": 2})
    );
    assert_eq!(caller(&callers[0], true)["depth"], 1);
}
