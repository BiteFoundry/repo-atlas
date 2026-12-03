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

#[test]
fn mixed_python_fastapi_and_typescript_http_bridge_e2e() {
    let dir = std::env::temp_dir().join(format!("atlas-cli-py-ts-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("server")).unwrap();
    std::fs::create_dir_all(dir.join("web")).unwrap();
    std::fs::write(
        dir.join("pyproject.toml"),
        "[project]\nname = \"demo\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("server/app.py"),
        "from fastapi import FastAPI\napp = FastAPI()\n\n@app.get(\"/api/items/{item_id}\")\ndef get_item(item_id: str):\n    return {\"id\": item_id}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("web/client.ts"),
        "export async function loadItem(id: string) {\n  return fetch(`/api/items/${id}`);\n}\n",
    )
    .unwrap();
    let out = dir.join("atlas.json");
    let status = std::process::Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
        .args([
            "build",
            dir.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ])
        .status()
        .expect("run repo-atlas");
    assert!(status.success(), "repo-atlas mixed py+ts build failed");
    let text = std::fs::read_to_string(&out).unwrap();
    let atlas = Atlas::from_json(&text).unwrap();
    assert_eq!(atlas.repo.lang.as_deref(), Some("python"));
    assert!(
        atlas.base.edges.iter().any(|e| {
            e.from == "web/client::loadItem"
                && e.to == "server.app::get_item"
                && e.kind == EdgeKind::Net
                && e.via.as_deref() == Some("http")
        }),
        "expected HTTP Net edge from TS fetch to FastAPI handler; got: {:?}",
        atlas.base.edges
    );
    check_valid(&atlas);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn same_name_tests_in_two_ts_files_survive_merge_once_per_id() {
    let mut atlas = backend("python", "GET", "/jobs");
    let dir = std::env::temp_dir().join(format!("atlas-ts-same-name-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for file in ["a.spec.ts", "b.spec.ts"] {
        std::fs::write(dir.join(file), r#"it("works", () => fetch("/jobs"));"#).unwrap();
    }
    let ts = atlas_ts::build(&atlas_ts::Options {
        dir: dir.clone(),
        repo: atlas.repo.clone(),
        commit: atlas.base.commit.clone(),
        exclude: vec![],
    })
    .unwrap();
    atlas.tests = Some(vec![ts.atlas.tests.as_ref().unwrap()[0].clone()]);
    merge::merge_ts(&mut atlas, ts);
    let tests = atlas.tests.unwrap();
    assert!(tests.iter().all(|t| t.name == "works"));
    assert_eq!(
        tests.iter().map(|t| t.identity_key()).collect::<Vec<_>>(),
        ["ts:a.spec.ts:0:test", "ts:b.spec.ts:0:test"]
    );
    std::fs::remove_dir_all(dir).unwrap();
}
