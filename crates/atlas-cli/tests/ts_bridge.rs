//! CLI graph tests using the public atlas-ts output contract shared with the extractor.
#[allow(dead_code)]
#[path = "../src/merge.rs"]
mod merge;

use atlas_model::schema::{Atlas, Confidence, EdgeKind};
use atlas_ts::{Built, HttpClientCall, TauriInvoke, TsExport};
use serde_json::json;

fn atlas(lang: &str, krate: &str, id: &str, file: &str) -> Atlas {
    Atlas::from_value(json!({
        "schema": atlas_model::SCHEMA,
        "repo": { "name": "bridge", "lang": lang },
        "crates": [{ "id": krate, "name": krate }],
        "base": {
            "commit": { "sha": "worktree" },
            "functions": [{
                "id": id, "name": id.rsplit("::").next().unwrap(), "symbol": id,
                "crate": krate, "file": file, "line": 1, "code": "",
                "hash": atlas_model::hash::body_hash("")
            }],
            "edges": [], "commands": []
        }
    }))
    .unwrap()
}

const FRONTEND: &str = "src/client::<module>";

fn frontend() -> Built {
    Built {
        atlas: atlas("typescript", "frontend", FRONTEND, "src/client.ts"),
        export: TsExport::default(),
        files: 1,
    }
}

fn backend(lang: &str, verb: &str, label: &str) -> Atlas {
    let mut atlas = atlas(lang, "app", "app::run_job", "backend");
    let route = json!({
        "id": "route", "group": "HTTP API", "verb": verb,
        "label": label, "root": "app::run_job"
    });
    atlas
        .base
        .commands
        .push(serde_json::from_value(route).unwrap());
    atlas
}

fn check_valid(atlas: &Atlas) {
    let report = atlas_model::validate(&serde_json::to_value(atlas).unwrap());
    assert!(report.ok(), "{:?}", report.errors);
}

fn check_bridge(atlas: &Atlas, kind: EdgeKind, via: &str) {
    assert_eq!(atlas.base.edges.len(), 1);
    let edge = &atlas.base.edges[0];
    assert_eq!((&*edge.from, &*edge.to), (FRONTEND, "app::run_job"));
    assert_eq!((edge.kind, edge.via.as_deref()), (kind, Some(via)));
    assert_eq!(edge.conf, Some(Confidence::Inferred));
    check_valid(atlas);
}

#[test]
fn standalone_ts_and_js_get_entry_commands() {
    for (lang, id, file) in [
        ("typescript", FRONTEND, "src/client.ts"),
        ("javascript", "index::main", "index.js"),
    ] {
        let mut atlas = atlas(lang, "frontend", id, file);
        merge::ensure_ts_commands(&mut atlas);
        assert_eq!(atlas.base.commands.len(), 1);
        let cmd = &atlas.base.commands[0];
        assert_eq!((&*cmd.group, &*cmd.verb, &*cmd.root), ("TS", "ENTRY", id));
        check_valid(&atlas);
    }
}

fn get(path: &str) -> HttpClientCall {
    HttpClientCall {
        from_id: FRONTEND.into(),
        method: "GET".into(),
        path: path.into(),
        file: "src/client.ts".into(),
        line: 1,
    }
}

#[test]
fn http_bridge_normalizes_routes_and_respects_methods() {
    let cases = [
        (
            "python",
            "GET",
            "/users/{id}",
            "https://host/users/${id}/?q=1",
        ),
        ("rust", "GET", "/users/:id", "/users/*"),
        ("cpp", "ANY", "/users/<int:id>/", "/users/:id?q=1"),
    ];
    for (lang, verb, route, client) in cases {
        let mut atlas = backend(lang, verb, route);
        let mut ts = frontend();
        ts.export.http_calls.push(get(client));
        merge::merge_ts(&mut atlas, ts);
        assert_eq!(atlas.repo.lang.as_deref(), Some(lang));
        check_bridge(&atlas, EdgeKind::Net, "http");
    }
}

fn invoke() -> TauriInvoke {
    TauriInvoke {
        from_id: FRONTEND.into(),
        command: "run_job".into(),
        file: "src/client.ts".into(),
        line: 1,
    }
}

#[test]
fn tauri_invoke_bridges_to_rust() {
    let mut atlas = backend("rust", "GET", "/jobs");
    let mut ts = frontend();
    ts.export.tauri_invokes.push(invoke());
    merge::merge_ts(&mut atlas, ts);
    check_bridge(&atlas, EdgeKind::Call, "tauri invoke");
}

#[test]
fn no_matching_bridges_leave_entire_backend_intact() {
    let mut atlas = backend("python", "POST", "/jobs");
    let before = atlas.clone();
    let mut ts = frontend();
    ts.export.http_calls.push(get("/jobs"));
    ts.export.tauri_invokes.push(invoke());
    merge::merge_ts(&mut atlas, ts);
    assert_eq!(atlas, before);
}
