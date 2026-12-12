use super::*;

use pretty_assertions::assert_eq;

#[test]
fn coverage_summary_counts_the_graph() {
    let atlas = context_atlas();
    let out = with_view(&atlas, |view| {
        ok(dispatch(
            &Session::default(),
            &atlas,
            view,
            None,
            "atlas_coverage",
            json!({}),
        ))
    });
    assert_eq!(
        out,
        json!({
            "project": "t", "lang": "rust", "commit": "abc", "snapshot": {"commit": "abc"}, "scope": {"crates": ["app"]}, "section": "summary",
            "graph": {
                "functions": 6, "edges": 5,
                "edgesByKind": {"call": 2, "mw": 0, "dyn": 2, "chan": 0, "spawn": 1, "net": 0},
                "inferredEdges": 2, "inferredEdgeRatio": 0.4, "ctxEdges": 5, "commands": 1,
                "unreached": {"command": 4, "library": 0, "underLibrary": 0, "nowhere": 2, "traits": []},
            },
            "report": {"status": "not_provided"},
        })
    );
}

fn temp_report(name: &str, text: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "atlas-mcp-tools-{}-{name}.json",
        std::process::id()
    ));
    std::fs::write(&p, text).expect("write report");
    p
}

fn cpp_report() -> PathBuf {
    temp_report(
        "cpp",
        &json!({
            "sourceInput": {"gitState": "clean", "filesRead": 3},
            "lang": "cpp", "translationUnits": 4, "failedUnits": [], "unitsWithErrors": 0,
            "unitsWithIr": 4, "irComplete": true,
            "callSites": {"total": 50000, "unresolved": 8143, "unresolvedTypeParam": 1841},
            "unresolvedCallRatio": 0.1629,
            "unresolvedCallSites": ["a.cc:1 f", "a.cc:2 g", "a.cc:3 h"],
            "unreached": 12,
            "indirect": {"unresolved": 94, "unresolvedAt": ["b.cc:7 cb", "b.cc:9 fp"]},
        })
        .to_string(),
    )
}

#[test]
fn coverage_projects_each_report_kind_without_inventing_numbers() {
    let atlas = small(&["app::a"], json!([]), &[]);
    let cpp = cpp_report();
    let rust_report = |unresolved: u64| {
        json!({
            "callSites": {"total": 900, "workspace": 700},
            "unresolvedCalls": unresolved, "unresolvedCallRatio": 0.0033,
            "unresolvedCallSites": ["src/a.rs:1 f", "src/a.rs:2 g", "src/a.rs:3 h"],
            "unreached": {"total": 5, "library": 1, "underLibrary": 0, "nowhere": 4},
        })
        .to_string()
    };
    let rust = temp_report("rust", &rust_report(3));
    let chart = temp_report("chart", &json!({"statechart": {"actions": 2}}).to_string());
    let corrupt = temp_report("corrupt", "{\"callSites\": ");
    let missing = std::env::temp_dir().join(format!(
        "atlas-mcp-tools-{}-missing.json",
        std::process::id()
    ));
    let shown = |p: &Path| json!(p.display().to_string());
    with_view(&atlas, |view| {
        let cov = |report: Option<&Path>, args: Value| {
            ok(dispatch(
                &Session::default(),
                &atlas,
                view,
                report,
                "atlas_coverage",
                args,
            ))
        };
        let summary = |p: &Path| cov(Some(p), json!({}))["report"].clone();
        assert_eq!(
            summary(&cpp),
            json!({
                "status": "ok", "path": shown(&cpp), "kind": "cpp", "gitState": "clean",
                "callSitesTotal": 50000, "unresolvedCalls": 8143, "unresolvedTypeParam": 1841,
                "unresolvedCallRatio": 0.1629, "unresolvedCallSitesStored": 3,
                "indirectUnresolved": 94, "indirectUnresolvedStored": 2, "failedUnits": [],
                "unitsWithErrors": 0, "unitsWithIr": 4, "irComplete": true, "unreached": 12,
            })
        );
        assert_eq!(
            summary(&rust),
            json!({
                "status": "ok", "path": shown(&rust), "kind": "rust", "callSitesTotal": 900,
                "unresolvedCalls": 3, "unresolvedCallRatio": 0.0033, "unresolvedCallSitesStored": 3,
                "unreached": {"total": 5, "library": 1, "underLibrary": 0, "nowhere": 4},
            })
        );
        assert_eq!(
            summary(&chart),
            json!({"status": "ok", "path": shown(&chart), "kind": "other", "statechart": {"actions": 2}})
        );
        for bad in [&corrupt, &missing] {
            let r = summary(bad);
            assert_eq!((&r["status"], &r["path"]), (&json!("error"), &shown(bad)));
            assert!(r["message"].as_str().is_some_and(|m| !m.is_empty()), "{r}");
        }
        assert_eq!(
            cov(None, json!({}))["report"],
            json!({"status": "not_provided"})
        );
        // read again on each call
        std::fs::write(&rust, rust_report(4)).expect("rewrite report");
        assert_eq!(summary(&rust)["unresolvedCalls"], 4);

        // unresolved: the report's full count apart from the samples it kept, call sites apart
        // from indirect calls
        let cpp_page = cov(
            Some(&cpp),
            json!({"section": "unresolved", "offset": 1, "limit": 1}),
        );
        assert_eq!(
            cpp_page["report"],
            json!({"status": "ok", "path": shown(&cpp), "kind": "cpp"})
        );
        assert_eq!(
            cpp_page["callSites"],
            json!({"total": 8143, "storedSamples": 3, "offset": 1, "limit": 1, "hasMore": true,
                       "nextOffset": 2, "items": ["a.cc:2 g"]})
        );
        assert_eq!(
            cpp_page["indirect"],
            json!({"total": 94, "storedSamples": 2, "offset": 1, "limit": 1, "hasMore": false,
                       "nextOffset": null, "items": ["b.cc:9 fp"]})
        );
        let rust_page = cov(Some(&rust), json!({"section": "unresolved"}));
        assert_eq!(
            rust_page["callSites"],
            json!({"total": 4, "storedSamples": 3, "offset": 0, "limit": 50, "hasMore": false,
                       "nextOffset": null, "items": ["src/a.rs:1 f", "src/a.rs:2 g", "src/a.rs:3 h"]})
        );
        assert!(rust_page.get("indirect").is_none());
        for p in [&chart, &corrupt] {
            let out = cov(Some(p), json!({"section": "unresolved"}));
            assert!(
                out.get("callSites").is_none() && out.get("indirect").is_none(),
                "{out}"
            );
        }
        assert_eq!(
            cov(None, json!({"section": "unresolved"})),
            json!({"project": "t", "lang": "rust", "commit": "abc", "snapshot": {"commit": "abc"}, "scope": {"crates": ["app"]}, "section": "unresolved",
                       "report": {"status": "not_provided"}})
        );
    });
    for p in [cpp, rust, chart, corrupt] {
        let _ = std::fs::remove_file(p);
    }
}
