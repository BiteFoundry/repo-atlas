//! The fixed case fixtures/extract-serde, shared by tests/serde.rs and examples/serde-index.rs.
#![allow(dead_code)]
use atlas_common::config::Config;
use atlas_extract::{BuildReport, Input, index::Index, workspace::Workspace};
use atlas_model::schema::{Atlas, BaseCommit, Repo};
use std::path::PathBuf;

pub fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/extract-serde")
}

pub fn build(index: &Index, workspace: &Workspace) -> (Atlas, BuildReport) {
    let root = dir();
    let config =
        Config::from_toml(&std::fs::read_to_string(root.join("atlas.toml")).expect("atlas.toml"))
            .expect("config");
    let read = move |rel: &str| std::fs::read_to_string(root.join(rel)).ok();
    atlas_extract::extract_with_mir(
        &Input {
            index,
            workspace,
            read: &read,
            repo: Repo {
                name: "extract-serde".into(),
                badge: None,
                example: Some(true),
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
            config: &config,
        },
        &Default::default(),
        &[atlas_extract::implicit_drop::MirUnit {
            package: "serde-demo".into(),
            target_name: "serde-demo".into(),
            root_file: "crates/serde-demo/src/main.rs".into(),
            text: include_str!("fixtures/serde-markers.mir").into(),
        }],
    )
}

pub fn load() -> (Index, Workspace) {
    let d = dir();
    let index =
        Index::from_bytes(&std::fs::read(d.join("index.scip")).expect("index.scip")).expect("SCIP");
    let ws: Workspace = serde_json::from_str(
        &std::fs::read_to_string(d.join("workspace.json")).expect("workspace.json"),
    )
    .expect("workspace");
    (index, ws)
}
