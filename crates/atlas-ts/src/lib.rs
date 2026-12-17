#![forbid(unsafe_code)]

mod ast;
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
    let config = Config {
        exclude: options.exclude.clone(),
        ..Config::default()
    };
    let project = parse::Project::load(&options.dir, &options.repo.name, &config)?;
    let mut graph = resolve::extract(&project);
    let packages = project
        .modules
        .iter()
        .map(|m| &m.package)
        .collect::<BTreeSet<_>>();
    let crates = packages
        .into_iter()
        .map(|name| Crate {
            id: name.clone(),
            name: name.clone(),
        })
        .collect();
    if graph.entries.commands.is_empty() {
        for m in &project.modules {
            let id = format!("{}::<module>", m.id);
            if project.entries.contains(&m.id)
                || (project.entries.is_empty() && graph.functions.contains_key(&id))
            {
                graph
                    .functions
                    .entry(id.clone())
                    .or_insert_with(|| m.function(&id, &m.ast, 0));
                graph.entries.command(m, 0, ("TS", "ENTRY", &m.id), &id);
            }
        }
    }
    graph
        .entries
        .export
        .functions
        .extend(graph.functions.keys().map(|id| (id.clone(), id.clone())));
    Ok(Built {
        atlas: Atlas {
            schema: atlas_model::SCHEMA.into(),
            repo: Repo {
                lang: Some(
                    if project.typescript {
                        "typescript"
                    } else {
                        "javascript"
                    }
                    .into(),
                ),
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
                commands: graph.entries.commands,
                test_coverage: None,
                tests: None,
            },
            tests: (!graph.entries.tests.is_empty()).then_some(graph.entries.tests),
            commits: None,
            couplings: None,
            policy: None,
            ui: None,
            statechart: None,
        },
        export: graph.entries.export,
        files: project.modules.len(),
    })
}
