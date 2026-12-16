#![forbid(unsafe_code)]

mod entries;
mod parse;
mod resolve;

use atlas_common::config::Config;
use atlas_model::{
    Atlas,
    schema::{Base, BaseCommit, Crate, Repo},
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
    let config = Config {
        exclude: options.exclude.clone(),
        ..Config::default()
    };
    let project = parse::Project::load(&options.dir, &config)?;
    let mut graph = resolve::extract(&project);
    let crates: Vec<Crate> = parse::packages(&project)
        .into_keys()
        .map(|id| Crate {
            name: id.clone(),
            id,
        })
        .collect();
    graph
        .entries
        .export
        .functions
        .extend(graph.functions.keys().map(|id| (id.clone(), id.clone())));
    let tests = (!graph.entries.tests.is_empty()).then_some(graph.entries.tests);
    Ok(Built {
        atlas: Atlas {
            schema: atlas_model::SCHEMA.into(),
            repo: Repo {
                lang: Some("go".into()),
                ..options.repo.clone()
            },
            index: None,
            snapshot: None,
            compile_config: None,
            surfaces: None,
            refs: None,
            file_hashes: None,
            no_code: None,
            crates,
            base: Base {
                test_coverage: None,
                commit: options.commit.clone(),
                functions: graph.functions.into_values().collect(),
                edges: graph.edges.into_values().collect(),
                commands: graph.entries.commands,
                tests: None,
            },
            commits: None,
            tests,
            couplings: None,
            policy: None,
            ui: None,
            statechart: None,
        },
        export: graph.entries.export,
        files: project.files.len(),
    })
}
