#![forbid(unsafe_code)]
mod parse;
mod resolve;

use anyhow::Context;
use atlas_common::config::Config;
use atlas_model::{
    Atlas,
    schema::{Base, BaseCommit, Crate, Repo},
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
};
type Scripts = BTreeMap<String, String>;

pub struct Options {
    pub dir: PathBuf,
    pub repo: Repo,
    pub commit: BaseCommit,
    pub exclude: Vec<String>,
    /// Glob patterns matching Tcl test scripts whose command calls populate `Test.entry` (C7).
    pub test_globs: Vec<String>,
}
pub struct Built {
    pub atlas: Atlas,
    pub export: TclExport,
    pub files: usize,
}

#[derive(Debug, Default, Serialize)]
pub struct TclExport {
    pub procs: HashMap<String, String>,
    pub scripts: HashMap<String, String>,
    pub unresolved_calls: Vec<UnresolvedCall>,
    pub unresolved_ui_commands: Vec<UnresolvedUiCommand>,
    /// Tcl test scripts matched by `Options.test_globs`, excluded from graph nodes (C7).
    pub test_scripts: Vec<TclTestScript>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TclTestScript {
    pub file: String,
    pub name: String,
    /// Invoked `(command_name, optional_first_arg)` pairs extracted statically from the script.
    pub commands: Vec<(String, Option<String>)>,
}
#[derive(Debug, Serialize)]
pub struct UnresolvedCall {
    pub from_id: String,
    pub cmd_name: String,
    pub first_arg: Option<String>,
    pub file: String,
    pub line: u32,
}
#[derive(Debug, Serialize)]
pub struct UnresolvedUiCommand {
    pub id: String,
    pub group: String,
    pub verb: String,
    pub label: String,
    pub cmd_name: String,
    pub first_arg: Option<String>,
    pub reg: String,
}

pub fn build(options: &Options) -> anyhow::Result<Built> {
    let config = Config {
        exclude: options.exclude.clone(),
        ..Config::default()
    };
    let mut paths = Vec::new();
    list_scripts(&options.dir, Path::new(""), &config, &mut paths)?;
    let files = read_scripts(paths);
    let graph = resolve::extract(&files, &options.test_globs);
    let krate = Crate {
        id: "tcl".into(),
        name: "Tcl".into(),
    };
    let repo = Repo {
        lang: Some("tcl".into()),
        ..options.repo.clone()
    };
    Ok(Built {
        atlas: Atlas {
            schema: atlas_model::SCHEMA.into(),
            repo,
            index: None,
            snapshot: None,
            compile_config: None,
            surfaces: None,
            refs: None,
            file_hashes: None,
            no_code: None,
            crates: vec![krate],
            base: Base {
                test_coverage: None,
                commit: options.commit.clone(),
                functions: graph.functions.into_values().collect(),
                edges: graph.edges.into_values().collect(),
                commands: graph.commands,
                tests: None,
            },
            commits: None,
            tests: None,
            policy: None,
            couplings: None,
            ui: None,
            statechart: None,
        },
        export: graph.export,
        files: files.len(),
    })
}

pub use resolve::extract_snippet_commands;

fn list_scripts(
    root: &Path,
    dir: &Path,
    config: &Config,
    paths: &mut Vec<(PathBuf, String)>,
) -> anyhow::Result<()> {
    let path = root.join(dir);
    for entry in fs::read_dir(&path).with_context(|| format!("reading {}", path.display()))? {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                eprintln!("WARN: {} 항목 건너뜀: {err}", path.display());
                continue;
            }
        };
        let file = dir.join(entry.file_name());
        let rel = file.to_string_lossy().replace('\\', "/");
        if entry.file_name() == ".git" || config.excluded(&rel) {
            continue;
        }
        let kind = match entry.file_type() {
            Ok(kind) => kind,
            Err(err) => {
                eprintln!("WARN: {rel} 건너뜀: {err}");
                continue;
            }
        };
        if kind.is_dir() {
            if let Err(err) = list_scripts(root, &file, config, paths) {
                eprintln!("WARN: {rel} 건너뜀: {err:#}");
            }
        } else if kind.is_file() && (rel.ends_with(".tcl") || rel.ends_with(".tk")) {
            paths.push((entry.path(), rel));
        }
    }
    Ok(())
}

/// The scripts read on the machine's threads, warning (in listing order) about the unreadable.
fn read_scripts(paths: Vec<(PathBuf, String)>) -> Scripts {
    let read = atlas_common::par::map(
        paths.len(),
        |_| 1,
        |i| {
            fs::read(&paths[i].0).map(|bytes| {
                String::from_utf8(bytes)
                    .unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned())
            })
        },
    );
    let mut files = Scripts::new();
    for ((_, rel), text) in paths.into_iter().zip(read) {
        match text {
            Ok(text) => {
                files.insert(rel, text);
            }
            Err(err) => eprintln!("WARN: {rel} 읽기 건너뜀: {err}"),
        }
    }
    files
}
