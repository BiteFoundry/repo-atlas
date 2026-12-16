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
use std::{
    collections::{BTreeSet, HashMap},
    path::PathBuf,
};

pub struct Options {
    pub dir: PathBuf,
    pub repo: Repo,
    pub commit: BaseCommit,
    pub exclude: Vec<String>,
}

pub struct Built {
    pub atlas: Atlas,
    pub export: PyExport,
    pub files: usize,
}

#[derive(Debug, Default, Serialize)]
pub struct PyExport {
    pub functions: HashMap<String, String>,
    pub external_calls: Vec<ExternalPyCall>,
    pub ctypes_calls: Vec<CtypesCall>,
    pub unresolved_ui_commands: Vec<UnresolvedPyUiCommand>,
}

#[derive(Debug, Serialize)]
pub struct ExternalPyCall {
    pub from_id: String,
    pub module: String,
    pub attr: String,
    pub class_name: Option<String>,
    pub file: String,
    pub line: u32,
}

#[derive(Debug, Serialize)]
pub struct CtypesCall {
    pub from_id: String,
    pub symbol: String,
    pub file: String,
    pub line: u32,
}

#[derive(Debug, Serialize)]
pub struct UnresolvedPyUiCommand {
    pub id: String,
    pub group: String,
    pub verb: String,
    pub label: String,
    pub module: String,
    pub attr: String,
    pub reg: String,
}

pub fn build(options: &Options) -> anyhow::Result<Built> {
    let config = Config {
        exclude: options.exclude.clone(),
        ..Config::default()
    };
    let modules = parse::discover(&options.dir, &config)?;
    let graph = resolve::extract(&modules);
    let packages: BTreeSet<_> = modules.iter().map(parse::Module::package).collect();
    let crates = packages
        .into_iter()
        .map(|name| Crate {
            id: name.into(),
            name: name.into(),
        })
        .collect();
    Ok(Built {
        atlas: Atlas {
            schema: atlas_model::SCHEMA.into(),
            repo: Repo {
                lang: Some("python".into()),
                ..options.repo.clone()
            },
            crates,
            index: None,
            snapshot: None,
            compile_config: None,
            surfaces: None,
            refs: None,
            file_hashes: None,
            no_code: None,
            base: Base {
                commit: options.commit.clone(),
                functions: graph.functions.into_values().collect(),
                edges: graph.edges.into_values().collect(),
                commands: graph.commands,
                test_coverage: None,
                tests: None,
            },
            tests: (!graph.tests.is_empty()).then_some(graph.tests),
            commits: None,
            couplings: None,
            policy: None,
            ui: None,
            statechart: None,
        },
        export: graph.export,
        files: modules.len(),
    })
}
