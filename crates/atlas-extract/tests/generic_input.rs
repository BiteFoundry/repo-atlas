//! The fixed case fixtures/extract-generic, shared by tests/generic.rs and examples/generic-index.rs.
#![allow(dead_code)]
use atlas_common::config::Config;
use atlas_extract::{
    BuildReport, Input, conditions::BuildEnv, implicit_drop::MirUnit, index::Index,
    workspace::Workspace,
};
use atlas_model::schema::{Atlas, BaseCommit, Repo};
use std::path::PathBuf;

pub fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/extract-generic")
}

pub fn build(index: &Index, workspace: &Workspace) -> (Atlas, BuildReport) {
    build_with_ir(index, workspace, None)
}

pub fn build_with_ir(
    index: &Index,
    workspace: &Workspace,
    ir: Option<&atlas_common::mono_ir::Input>,
) -> (Atlas, BuildReport) {
    let root = dir();
    let config =
        Config::from_toml(&std::fs::read_to_string(root.join("atlas.toml")).expect("atlas.toml"))
            .expect("config");
    let read = move |rel: &str| std::fs::read_to_string(root.join(rel)).ok();
    let input = Input {
        index,
        workspace,
        read: &read,
        repo: Repo {
            name: "extract-generic".into(),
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
    };
    let mir = MirUnit {
        package: "gen-demo".into(),
        target_name: "gen-demo".into(),
        root_file: "crates/gen-demo/src/main.rs".into(),
        text: include_str!("fixtures/convert.mir").into(),
    };
    atlas_extract::try_extract_with_compiler(&input, &BuildEnv::default(), &[mir], ir).unwrap()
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
