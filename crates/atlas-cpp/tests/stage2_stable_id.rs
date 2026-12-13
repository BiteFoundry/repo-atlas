//! A7: a function's id does not depend on which translation units were built. A header outside
//! every target's sources belongs to its own top folder, a header next to a target's sources to
//! that target, and what still moves between targets (a source two targets compile) is matched by
//! `graph_diff` through its symbol and file. The File API reply is written by hand next to the
//! compile commands; the units are parsed by the real libclang.
use atlas_common::config::Config;
use atlas_cpp::{Options, build};
use atlas_engine::{GraphDiffOptions, graph_diff};
use atlas_model::schema::{Atlas, BaseCommit, Function, Repo};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

const COMMON_H: &str = r#"#pragma once
inline int helper(int x) { return x + 1; }
struct Counter {
    int n = 0;
    int bump() { return n = helper(n); }
};
template <class T> T twice(T x) { return x + x; }
"#;
const A_CPP: &str = r#"#include "common.h"
int main() { Counter c; return twice(c.bump()); }
"#;
const B_CPP: &str = r#"#include "common.h"
int main() { Counter c; return twice(helper(c.bump())); }
"#;

const PUB_H: &str = "#pragma once\ninline int pub_helper(int x) { return x + 1; }\n";
const LOCAL_H: &str = "#pragma once\ninline int local_helper(int x) { return x * 2; }\n";
const SHARED_CPP: &str = r#"#include "pub.h"
#include "alpha/local.h"
int shared_step(int x) { return local_helper(x); }
int shared_entry(int x) { return shared_step(pub_helper(x)); }
"#;
const ALPHA_CPP: &str = r#"#include "pub.h"
#include "alpha/local.h"
int shared_entry(int x);
int main() { return shared_entry(local_helper(pub_helper(1))); }
"#;
const BETA_CPP: &str = r#"#include "pub.h"
#include "alpha/local.h"
int shared_entry(int x);
int main() { return shared_entry(local_helper(pub_helper(2))); }
"#;

/// target, its own source; both also compile src/shared/s.cpp
const TARGETS: [(&str, &str); 2] = [("alpha", "src/alpha/a.cpp"), ("beta", "src/beta/b.cpp")];
const SHARED: &str = "src/shared/s.cpp";

fn write(p: &Path, s: &str) {
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, s).unwrap();
}

/// A new folder holding `files`.
fn fixture(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let tmp = std::env::temp_dir().join(format!("atlas-a7-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();
    let dir = atlas_cpp::paths::simplify(tmp.canonicalize().unwrap());
    for (path, text) in files {
        write(&dir.join(path), text);
    }
    dir
}

/// Builds `dir` from the compile commands `db`; the result is valid data.
fn built(dir: &Path, db: &[serde_json::Value], targets_from: &str) -> Atlas {
    let path = dir.join("compile_commands.json");
    write(&path, &serde_json::to_string(db).unwrap());
    let config = Config::default();
    let b = build(&Options {
        dir: dir.to_path_buf(),
        compile_commands: Some(path),
        jobs: 1,
        worker: None,
        repo: Repo {
            name: "stable".into(),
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
        config: &config,
    })
    .unwrap();
    assert_eq!(b.report.units_with_errors, 0, "{:?}", b.report.errors);
    assert_eq!(b.report.targets_from, targets_from);
    let report = atlas_model::validate(&serde_json::to_value(&b.atlas).unwrap());
    assert!(report.ok(), "{:?}", report.errors);
    b.atlas
}

/// symbol → id of the functions of `file`.
fn ids_in(a: &Atlas, file: &str) -> BTreeMap<String, String> {
    (a.base.functions.iter())
        .filter(|f| f.file == file)
        .map(|f| (f.symbol.clone().expect("a symbol"), f.id.clone()))
        .collect()
}

#[test]
fn a_header_of_no_folder_target_keeps_its_ids_in_every_subset_of_units() {
    let dir = fixture(
        "folders",
        &[
            ("include/common.h", COMMON_H),
            ("app/a.cpp", A_CPP),
            ("lib/b.cpp", B_CPP),
        ],
    );
    let include = format!("-I{}", dir.join("include").display());
    let command = |s: &str| {
        let file = dir.join(s);
        json!({"directory": dir, "file": file, "arguments": ["clang++", "-std=c++20", include, "-c", file]})
    };
    let (a, b) = (command("app/a.cpp"), command("lib/b.cpp"));
    let subsets = [
        vec![a.clone()],
        vec![b.clone()],
        vec![a.clone(), b.clone()],
        vec![b, a],
    ];
    let ids: Vec<_> = (subsets.iter())
        .map(|db| ids_in(&built(&dir, db, "folders"), "include/common.h"))
        .collect();
    let _ = fs::remove_dir_all(&dir);
    let names: Vec<&str> = ids[0].values().map(String::as_str).collect();
    for want in [
        "include::helper",
        "include::Counter::bump",
        "include::twice",
    ] {
        assert!(names.contains(&want), "{want} is not in {names:?}");
    }
    assert!(
        names.iter().all(|id| id.starts_with("include::")),
        "{names:?}"
    );
    for other in &ids[1..] {
        assert_eq!(other, &ids[0]);
    }
}

/// The CMake build of TARGETS, and the compile commands of the targets `of`.
fn cmake(name: &str) -> (PathBuf, impl Fn(&[&str]) -> Vec<serde_json::Value>) {
    let dir = fixture(
        name,
        &[
            ("include/pub.h", PUB_H),
            ("src/alpha/local.h", LOCAL_H),
            ("src/alpha/a.cpp", ALPHA_CPP),
            ("src/beta/b.cpp", BETA_CPP),
            (SHARED, SHARED_CPP),
        ],
    );
    let reply = dir.join(".cmake/api/v1/reply");
    let mut list = Vec::new();
    for (t, own) in TARGETS {
        let target = json!({
            "name": t, "id": t, "type": "STATIC_LIBRARY",
            "sources": [{"path": own, "compileGroupIndex": 0}, {"path": SHARED, "compileGroupIndex": 0}],
            "compileGroups": [{"language": "CXX", "defines": [{"define": t.to_uppercase()}]}],
        });
        write(&reply.join(format!("{t}.json")), &target.to_string());
        list.push(json!({"id": t, "jsonFile": format!("{t}.json")}));
    }
    let model =
        json!({"paths": {"source": dir, "build": dir}, "configurations": [{"targets": list}]});
    write(&reply.join("model.json"), &model.to_string());
    let index = json!({"reply": {"codemodel-v2": {"jsonFile": "model.json"}}});
    write(&reply.join("index-1.json"), &index.to_string());
    let root = dir.clone();
    let commands = move |of: &[&str]| {
        let mut db = Vec::new();
        for (t, own) in TARGETS.iter().filter(|(t, _)| of.contains(t)) {
            for s in [own, SHARED] {
                let (file, output) = (root.join(s), format!("CMakeFiles/{t}.dir/{s}.obj"));
                let args = json!([
                    "clang++",
                    format!("-D{}", t.to_uppercase()),
                    format!("-I{}", root.join("include").display()),
                    format!("-I{}", root.join("src").display()),
                    "-std=c++20",
                    "-o",
                    output,
                    "-c",
                    file
                ]);
                db.push(
                    json!({"directory": root, "file": file, "arguments": args, "output": output}),
                );
            }
        }
        db
    };
    (dir, commands)
}

#[test]
fn cmake_headers_keep_their_ids_in_every_subset_of_targets() {
    let (dir, commands) = cmake("cmake");
    let builds: Vec<Atlas> = [&["alpha"][..], &["beta"], &["alpha", "beta"]]
        .iter()
        .map(|of| built(&dir, &commands(of), "cmake"))
        .collect();
    let _ = fs::remove_dir_all(&dir);
    for (file, id) in [
        ("include/pub.h", "include::pub_helper"),
        ("src/alpha/local.h", "alpha::local_helper"),
    ] {
        let ids: Vec<_> = builds.iter().map(|a| ids_in(a, file)).collect();
        assert_eq!(ids[0].values().collect::<Vec<_>>(), [id], "{file}");
        assert_eq!((&ids[1], &ids[2]), (&ids[0], &ids[0]), "{file}");
    }
}

#[test]
fn two_slices_match_every_function_they_share_by_symbol_and_file() {
    let (dir, commands) = cmake("slices");
    let (one, two) = (
        built(&dir, &commands(&["alpha"]), "cmake"),
        built(&dir, &commands(&["beta"]), "cmake"),
    );
    let _ = fs::remove_dir_all(&dir);
    let keys = |a: &Atlas| -> BTreeMap<(String, String), Function> {
        (a.base.functions.iter())
            .map(|f| {
                (
                    (f.symbol.clone().expect("a symbol"), f.file.clone()),
                    f.clone(),
                )
            })
            .collect()
    };
    let (k1, k2) = (keys(&one), keys(&two));
    let shared: Vec<_> = k1.keys().filter(|k| k2.contains_key(*k)).collect();
    // the headers keep their ids, the source both targets compile goes with the slice's target
    let crates = |file: &str| -> BTreeSet<(&str, &str)> {
        (shared.iter().filter(|k| k.1 == file))
            .map(|k| (k1[*k].krate.as_str(), k2[*k].krate.as_str()))
            .collect()
    };
    assert_eq!(crates("include/pub.h"), [("include", "include")].into());
    assert_eq!(crates("src/alpha/local.h"), [("alpha", "alpha")].into());
    assert_eq!(crates(SHARED), [("alpha", "beta")].into());
    assert_eq!(shared.len(), 4, "{shared:?}");

    let d = graph_diff(&one, &two, &GraphDiffOptions::default());
    let ids = |k: &str| -> Vec<String> {
        (d["functions"][k].as_array().unwrap().iter())
            .map(|f| f["id"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(
        (ids("added"), ids("removed"), ids("bodyChanged")),
        (
            vec!["beta::main".to_string()],
            vec!["alpha::main".to_string()],
            vec![]
        )
    );
    // the calls inside the shared source are the same calls under the other target's ids
    let ends = |k: &str| -> Vec<(String, String)> {
        (d["edges"][k].as_array().unwrap().iter())
            .map(|e| {
                (
                    e["from"].as_str().unwrap().into(),
                    e["to"].as_str().unwrap().into(),
                )
            })
            .collect()
    };
    let inside = |list: Vec<(String, String)>| {
        list.into_iter()
            .filter(|(from, _)| !from.ends_with("::main"))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        (inside(ends("added")), inside(ends("removed"))),
        (vec![], vec![])
    );
}
