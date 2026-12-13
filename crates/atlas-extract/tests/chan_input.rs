//! The fixed case fixtures/extract-chan, shared by tests/chan.rs and examples/chan-index.rs.
#![allow(dead_code)]
use atlas_common::config::Config;
use atlas_extract::{BuildReport, Input, index::Index, workspace::Workspace};
use atlas_model::schema::{Atlas, BaseCommit, Repo};
use std::path::PathBuf;

pub fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/extract-chan")
}

pub fn build(index: &Index, workspace: &Workspace) -> (Atlas, BuildReport) {
    let root = dir();
    let config =
        Config::from_toml(&std::fs::read_to_string(root.join("atlas.toml")).expect("atlas.toml"))
            .expect("config");
    let read = move |rel: &str| std::fs::read_to_string(root.join(rel)).ok();
    atlas_extract::extract(&Input {
        index,
        workspace,
        read: &read,
        repo: Repo {
            name: "extract-chan".into(),
            badge: Some("채널 고정 사례".into()),
            example: Some(true),
            version: None,
            lang: None,
            library: None,
        },
        commit: BaseCommit {
            sha: "0000000".into(),
            title: Some("채널 고정 사례".into()),
            pr: None,
            merged_at: None,
        },
        config: &config,
    })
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
