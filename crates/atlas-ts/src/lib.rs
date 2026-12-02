#![forbid(unsafe_code)]

use atlas_model::{
    Atlas,
    schema::{Base, BaseCommit, Repo},
};
use oxc_allocator::Allocator;
use oxc_parser::Parser;
use oxc_span::SourceType;
use serde::Serialize;
use std::{collections::HashMap, path::PathBuf};

pub struct Options {
    pub dir: PathBuf,
    pub repo: Repo,
    pub commit: BaseCommit,
    pub exclude: Vec<String>,
}

pub struct Built {
    pub atlas: Atlas,
    pub export: TsExport,
    pub files: usize,
}

#[derive(Debug, Default, Serialize)]
pub struct TsExport {
    pub functions: HashMap<String, String>,
    pub http_calls: Vec<HttpClientCall>,
    pub tauri_invokes: Vec<TauriInvoke>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HttpClientCall {
    pub from_id: String,
    pub method: String,
    pub path: String,
    pub file: String,
    pub line: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct TauriInvoke {
    pub from_id: String,
    pub command: String,
    pub file: String,
    pub line: u32,
}

pub fn build(options: &Options) -> anyhow::Result<Built> {
    let allocator = Allocator::default();
    let _ = Parser::new(&allocator, "", SourceType::ts()).parse();
    Ok(Built {
        atlas: Atlas {
            schema: atlas_model::SCHEMA.into(),
            repo: Repo {
                lang: Some("typescript".into()),
                ..options.repo.clone()
            },
            crates: Vec::new(),
            index: None,
            base: Base {
                commit: options.commit.clone(),
                functions: Vec::new(),
                edges: Vec::new(),
                commands: Vec::new(),
                test_coverage: None,
                tests: None,
            },
            tests: None,
            commits: None,
            couplings: None,
            policy: None,
            ui: None,
            statechart: None,
        },
        export: TsExport::default(),
        files: 0,
    })
}
