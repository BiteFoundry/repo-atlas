#![forbid(unsafe_code)]

use atlas_model::{
    Atlas,
    schema::{Base, BaseCommit, Repo},
};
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
    pub export: GoExport,
    pub files: usize,
}

#[derive(Debug, Default, Serialize)]
pub struct GoExport {
    pub functions: HashMap<String, String>,
}

pub fn build(options: &Options) -> anyhow::Result<Built> {
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&tree_sitter_go::LANGUAGE.into())?;
    Ok(Built {
        atlas: Atlas {
            schema: atlas_model::SCHEMA.into(),
            repo: Repo {
                lang: Some("go".into()),
                ..options.repo.clone()
            },
            index: None,
            crates: Vec::new(),
            base: Base {
                test_coverage: None,
                commit: options.commit.clone(),
                functions: Vec::new(),
                edges: Vec::new(),
                commands: Vec::new(),
                tests: None,
            },
            commits: None,
            tests: None,
            couplings: None,
            policy: None,
            ui: None,
            statechart: None,
        },
        export: GoExport::default(),
        files: 0,
    })
}
