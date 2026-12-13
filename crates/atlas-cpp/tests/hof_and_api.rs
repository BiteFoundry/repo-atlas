use atlas_common::config::Config;
use atlas_cpp::{Built, Extra, Options, build, build_with, cache::Cache};
use atlas_model::schema::{BaseCommit, Repo};
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
};

fn fixture(name: &str, files: &[(&str, &str)], stage: bool) -> Built {
    let tmp = std::env::temp_dir().join(format!("atlas-step2b-{}-{name}", std::process::id()));
    let src = tmp.join("src");
    let build_dir = tmp.join("build");
    let write = |p: &Path, s: &str| {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, s).unwrap();
    };
    let mut commands = Vec::new();
    for &(path, contents) in files {
        let file = src.join(path);
        write(&file, contents);
        let compiler = match path.rsplit('.').next() {
            Some("c") => Some(("clang", "-std=c11")),
            Some("cpp") => Some(("clang++", "-std=c++20")),
            Some("cc") => Some(("clang++", "-std=c++23")),
            _ => None,
        };
        if let Some((cc, std)) = compiler {
            commands.push(
                json!({"directory":src, "file":file,"arguments":[cc,std,"-Iinclude","-c",file]}),
            );
        } else if stage && !path.contains("private") {
            write(&build_dir.join(path), contents);
        }
    }
    if stage {
        let reply = build_dir.join(".cmake/api/v1/reply");
        write(
            &reply.join("index-1.json"),
            &json!({"reply":{"codemodel-v2":{"jsonFile":"model.json"}}}).to_string(),
        );
        write(&reply.join("model.json"), &json!({"paths":{"source":src,"build":build_dir}, "configurations":[{"directories":[{"jsonFile":"dir.json"}],"targets":[]}]}).to_string());
        write(
            &reply.join("dir.json"),
            &json!({"installers":[
                {"type":"file","paths":[{"from":build_dir.join("include/pub.h")}]},
                {"type":"directory","paths":[build_dir.join("include/pub")]}
            ]})
            .to_string(),
        );
    }
    let db = build_dir.join("compile_commands.json");
    write(&db, &serde_json::to_string(&commands).unwrap());
    let b = run(name, src, db);
    fs::remove_dir_all(tmp).unwrap();
    b
}

/// A CMake build of C `files` whose targets `(name, type, sources, links)` are in a File API
/// reply next to the compile commands; a link `order:<target>` is an `add_dependencies` one.
fn cmake_fixture(
    name: &str,
    files: &[(&str, &str)],
    targets: &[(&str, &str, &[&str], &[&str])],
) -> Built {
    let tmp = std::env::temp_dir().join(format!("atlas-step2b-{}-{name}", std::process::id()));
    let reply = tmp.join(".cmake/api/v1/reply");
    fs::create_dir_all(&reply).unwrap();
    let dir = atlas_cpp::paths::simplify(tmp.canonicalize().unwrap());
    let write = |p: &Path, s: String| {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, s).unwrap();
    };
    let mut commands = Vec::new();
    for &(path, contents) in files {
        let file = dir.join(path);
        write(&file, contents.into());
        let args = if path.ends_with(".cpp") || path.ends_with(".cc") {
            json!(["clang++", "-std=c++17", "-c", file])
        } else {
            json!(["clang", "-std=c11", "-c", file])
        };
        commands.push(json!({"directory":dir,"file":file,"arguments":args}));
    }
    let mut list = Vec::new();
    for &(t, kind, sources, links) in targets {
        let deps: Vec<_> = links
            .iter()
            .map(|l| match l.strip_prefix("order:") {
                Some(id) => json!({"id":id,"backtrace":1}),
                None => json!({"id":l,"backtrace":0}),
            })
            .collect();
        let file = format!("{t}.json");
        write(
            &reply.join(&file),
            json!({"name":t,"id":t,"type":kind,"dependencies":deps,
                "sources":sources.iter().map(|s| json!({"path":s})).collect::<Vec<_>>(),
                "backtraceGraph":{"commands":["target_link_libraries","add_dependencies"],
                    "nodes":[{"command":0},{"command":1}]}})
            .to_string(),
        );
        list.push(json!({"id":t,"jsonFile":file}));
    }
    write(
        &reply.join("model.json"),
        json!({"paths":{"source":dir},"configurations":[{"targets":list}]}).to_string(),
    );
    write(
        &reply.join("index-1.json"),
        json!({"reply":{"codemodel-v2":{"jsonFile":"model.json"}}}).to_string(),
    );
    let db = dir.join("compile_commands.json");
    write(&db, serde_json::to_string(&commands).unwrap());
    let b = run(name, dir, db);
    fs::remove_dir_all(tmp).unwrap();
    assert_eq!(b.report.targets_from, "cmake");
    b
}

/// Builds the repository in `dir` with the compile commands `db`, which compile cleanly.
fn run(name: &str, dir: PathBuf, db: PathBuf) -> Built {
    let b = build(&Options {
        dir,
        compile_commands: Some(db),
        jobs: 1,
        worker: None,
        repo: Repo {
            name: name.into(),
            badge: None,
            example: None,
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
        config: &Config::default(),
    })
    .unwrap();
    assert_eq!(b.report.units_with_errors, 0, "{:?}", b.report.errors);
    assert!(
        b.report.failed_units.is_empty(),
        "{:?}",
        b.report.failed_units
    );
    b
}

/// The ids of the functions `from` reaches with edges of `kind`.
fn reached<'a>(b: &'a Built, from: &str, kind: &str) -> Vec<&'a str> {
    let mut found: Vec<_> = b
        .atlas
        .base
        .edges
        .iter()
        .filter(|e| e.from == from && e.kind.as_str() == kind)
        .map(|e| e.to.as_str())
        .collect();
    found.sort();
    found
}

fn targets<'a>(b: &'a Built, name: &str, kind: &str) -> Vec<&'a str> {
    let funcs = &b.atlas.base.functions;
    let from = &funcs.iter().find(|f| f.name == name).unwrap().id;
    let mut found: Vec<_> = b
        .atlas
        .base
        .edges
        .iter()
        .filter(|e| e.from == *from && e.kind.as_str() == kind)
        .map(|e| funcs.iter().find(|f| f.id == e.to).unwrap().name.as_str())
        .collect();
    found.sort();
    found
}

#[path = "hof_and_api/api.rs"]
mod api;
#[path = "hof_and_api/cache.rs"]
mod cache;
#[path = "hof_and_api/callbacks.rs"]
mod callbacks;
#[path = "hof_and_api/dispatch.rs"]
mod dispatch;
