//! Context-specific channel and trait paths in a real rust-analyzer index.
use atlas_common::config::Config;
use atlas_extract::{Input, index::Index, workspace::Workspace};
use atlas_model::schema::{Atlas, BaseCommit, Repo};
use std::path::Path;

#[path = "context/channels.rs"]
mod channels;
#[path = "context/dispatch.rs"]
mod dispatch;
#[path = "context/driver.rs"]
mod driver;

fn fixture() -> Atlas {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/extract-context");
    let index = Index::from_bytes(&std::fs::read(dir.join("index.scip")).unwrap()).unwrap();
    let workspace: Workspace =
        serde_json::from_slice(&std::fs::read(dir.join("workspace.json")).unwrap()).unwrap();
    let read = |rel: &str| std::fs::read_to_string(dir.join(rel)).ok();
    atlas_extract::extract(&Input {
        index: &index,
        workspace: &workspace,
        read: &read,
        config: &Config::default(),
        repo: Repo {
            name: "extract-context".into(),
            badge: None,
            example: None,
            version: None,
            lang: None,
            library: None,
        },
        commit: BaseCommit {
            sha: "0000001".into(),
            title: None,
            pr: None,
            merged_at: None,
        },
    })
    .0
}
