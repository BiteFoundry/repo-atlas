//! End-to-end Go standalone builds, library fallbacks, and Go HTTP <-> TS bridge tests.
use atlas_model::schema::{Atlas, Confidence, EdgeKind};
use std::path::PathBuf;
use std::process::Command;

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_repo-atlas"))
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("atlas-cli-go-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn check_valid(atlas: &Atlas) {
    let report = atlas_model::validate(&serde_json::to_value(atlas).unwrap());
    assert!(report.ok(), "{:?}", report.errors);
}

#[test]
fn standalone_go_fixture_build_validates() {
    let dir = temp_dir("standalone");
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/go-core");
    let out = dir.join("go-atlas.json");
    let status = Command::new(bin())
        .args([
            "build",
            fixture.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ])
        .status()
        .expect("run repo-atlas");
    assert!(status.success(), "repo-atlas build fixtures/go-core failed");
    let atlas = Atlas::from_json(&std::fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(atlas.repo.lang.as_deref(), Some("go"));
    assert!(atlas.base.commands.len() >= 5);
    check_valid(&atlas);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn go_library_without_main_gets_package_commands() {
    let dir = temp_dir("lib");
    std::fs::write(dir.join("go.mod"), "module example.com/lib\n\ngo 1.22\n").unwrap();
    std::fs::create_dir_all(dir.join("calc")).unwrap();
    std::fs::write(
        dir.join("calc/add.go"),
        "package calc\n\nfunc helper(x int) int { return x }\nfunc Add(a, b int) int { return helper(a) + b }\n",
    )
    .unwrap();
    let out = dir.join("atlas.json");
    let status = Command::new(bin())
        .args([
            "build",
            dir.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ])
        .status()
        .expect("run repo-atlas");
    assert!(status.success(), "go library build failed");
    let atlas = Atlas::from_json(&std::fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(atlas.repo.lang.as_deref(), Some("go"));
    assert_eq!(atlas.base.commands.len(), 1);
    assert_eq!(atlas.base.commands[0].group, "Go");
    assert_eq!(atlas.base.commands[0].verb, "PKG");
    assert_eq!(atlas.base.commands[0].root, "calc::Add");
    check_valid(&atlas);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn mixed_go_http_and_typescript_bridge_e2e() {
    let dir = temp_dir("http-ts");
    std::fs::create_dir_all(dir.join("api")).unwrap();
    std::fs::create_dir_all(dir.join("web")).unwrap();
    std::fs::write(
        dir.join("go.mod"),
        "module example.com/fullstack\n\ngo 1.22\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("api/server.go"),
        r#"package api

import "net/http"

func GetItem(w http.ResponseWriter, r *http.Request) {}

func Routes(mux *http.ServeMux) {
	mux.HandleFunc("GET /api/items/{id}", GetItem)
}
"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("web/client.ts"),
        "export async function loadItem(id: string) {\n  return fetch(`/api/items/${id}`);\n}\n",
    )
    .unwrap();
    let out = dir.join("atlas.json");
    let status = Command::new(bin())
        .args([
            "build",
            dir.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ])
        .status()
        .expect("run repo-atlas");
    assert!(status.success(), "mixed Go+TS build failed");
    let atlas = Atlas::from_json(&std::fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(atlas.repo.lang.as_deref(), Some("go"));
    assert!(
        atlas.base.edges.iter().any(|e| {
            e.from == "web/client::loadItem"
                && e.to == "api::GetItem"
                && e.kind == EdgeKind::Net
                && e.via.as_deref() == Some("http")
                && e.conf == Some(Confidence::Inferred)
        }),
        "expected Go<->TS HTTP Net edge; got: {:?}",
        atlas.base.edges
    );
    check_valid(&atlas);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn unmatched_ts_frontend_leaves_go_backend_intact() {
    let dir = temp_dir("unmatched");
    std::fs::create_dir_all(dir.join("web")).unwrap();
    std::fs::write(dir.join("go.mod"), "module example.com/onlygo\n\ngo 1.22\n").unwrap();
    std::fs::write(
        dir.join("main.go"),
        "package main\n\nimport \"net/http\"\n\nfunc createJob(w http.ResponseWriter, r *http.Request) {}\nfunc main() {\n\thttp.HandleFunc(\"POST /jobs\", createJob)\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("web/client.ts"),
        "export function ping() { return fetch('/other'); }\n",
    )
    .unwrap();
    let out = dir.join("atlas.json");
    let status = Command::new(bin())
        .args([
            "build",
            dir.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ])
        .status()
        .expect("run repo-atlas");
    assert!(status.success());
    let atlas = Atlas::from_json(&std::fs::read_to_string(&out).unwrap()).unwrap();
    assert!(!atlas.base.functions.iter().any(|f| f.file.ends_with(".ts")));
    check_valid(&atlas);
    let _ = std::fs::remove_dir_all(&dir);
}
