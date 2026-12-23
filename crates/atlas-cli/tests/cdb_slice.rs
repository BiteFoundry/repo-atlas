//! `cdb slice` and `cdb units` on a hand-made atlas and compile commands. Nothing is parsed.
#[path = "support/workspace.rs"]
mod workspace;
use serde_json::{Value, json};
use std::path::Path;
use workspace::Workspace;

fn slash(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// run (cmd.cc) calls helper (util.h) and core (core.cc), core calls deep (deep.cc).
fn project(name: &str) -> Workspace {
    let w = Workspace::new(name);
    let functions = [
        ("run", "src/cmd.cc"),
        ("helper", "src/util.h"),
        ("core", "src/core.cc"),
        ("deep", "src/deep.cc"),
        ("lonely", "src/lonely.cc"),
    ];
    for (_, file) in functions {
        w.write(&format!("repo/{file}"), "");
    }
    w.write("repo/src/user.cc", "");
    w.write("sdk/api.cc", "");
    let functions = functions.map(|(id, file)| {
        json!({"id": id, "crate": "t", "name": id, "file": file, "line": 1,
            "code": "x", "hash": atlas_model::hash::body_hash("x"), "endLine": 1})
    });
    let edges = [("run", "helper"), ("run", "core"), ("core", "deep")]
        .map(|(from, to)| json!({"from": from, "to": to, "kind": "call"}));
    let command = |id: &str, label: &str, root: &str| json!({"id": id, "group": "CLI", "verb": "run", "label": label, "root": root});
    let atlas = json!({
        "schema": "repo-atlas/1", "repo": {"name": "t", "lang": "cpp"},
        "crates": [{"id": "t", "name": "t"}],
        "base": {"commit": {"sha": "0"}, "functions": functions, "edges": edges, "commands": [
            command("cmd:run", "run it", "run"),
            command("cmd:a", "same", "core"),
            command("cmd:b", "same", "deep"),
        ]},
    });
    w.write("atlas.json", atlas.to_string());
    let repo = slash(&w.0.join("repo"));
    let entry = |dir: &str, file: &str, flag: &str| json!({"directory": dir, "file": file, "command": format!("c++ {flag}  -c '{file}'")});
    let cdb = json!([
        entry(&repo, "src/user.cc", ""),
        entry("../repo", "src/core.cc", "-DA"),
        {"directory": repo, "file": format!("{repo}/src/cmd.cc"), "arguments": ["c++", "-c", "src/cmd.cc"]},
        entry("../repo", "src/core.cc", "-DB"),
        entry(&repo, "src/deep.cc", ""),
        entry(&repo, "src/lonely.cc", ""),
        entry(&repo, "../sdk/api.cc", ""),
    ]);
    w.write("build/full.json", cdb.to_string());
    let unit =
        |unit: &str, includes: &[&str]| json!({"unit": unit, "includes": includes, "status": "ok"});
    let report = json!({"unitCoverage": [
        unit("src/cmd.cc", &["src/util.h"]),
        unit("src/user.cc", &["src/util.h"]),
        unit("src/lonely.cc", &[]),
    ]});
    w.write("report.json", report.to_string());
    w
}

fn slice(w: &Workspace, out: &str, more: &[&str], code: i32) -> String {
    let mut args = vec!["cdb", "slice", "atlas.json", "--cdb", "build/full.json"];
    args.extend(["--out", out]);
    args.extend(more);
    w.cli(&args, code)
}

/// The place in the full file of every entry kept.
fn kept(w: &Workspace, out: &str) -> Vec<usize> {
    let full = w.json("build/full.json");
    let same = |a: &Value, b: &Value| {
        ["file", "command", "arguments"]
            .iter()
            .all(|k| a[k] == b[k])
    };
    (w.json(out).as_array().unwrap().iter())
        .map(|e| {
            let full = full.as_array().unwrap();
            full.iter().position(|f| same(e, f)).unwrap()
        })
        .collect()
}

#[test]
fn slices_by_command_depth_report_and_list() {
    let w = project("slice-select");
    let text = slice(&w, "build/all.json", &["--command", "cmd:run"], 0);
    assert!(text.contains("--report"), "{text}");
    assert_eq!(kept(&w, "build/all.json"), [1, 2, 3, 4]);

    // a unique label, and a depth in calls
    let near = ["--command", "run it", "--depth"];
    for (depth, expected) in [("0", vec![2]), ("1", vec![1, 2, 3])] {
        let out = format!("build/near{depth}.json");
        slice(&w, &out, &[&near[..], &[depth]].concat(), 0);
        assert_eq!(kept(&w, &out), expected);
    }

    let args = [
        "--command",
        "run",
        "--depth",
        "1",
        "--report",
        "report.json",
        "--format",
        "json",
    ];
    let summary: Value = serde_json::from_str(&slice(&w, "build/report.json", &args, 0)).unwrap();
    assert_eq!(kept(&w, "build/report.json"), [0, 1, 2, 3]);
    assert_eq!(summary["entries"], 4);
    assert_eq!(summary["totalEntries"], 7);
    assert_eq!(summary["unmatchedHeaders"], json!([]));

    w.write("extra.txt", "# more\n\n./src\\lonely.cc\n@sdk/api.cc\n");
    let args = ["--command", "deep", "--include-files", "extra.txt"];
    let root = format!("sdk={}", slash(&w.0.join("sdk")));
    let args = [&args[..], &["--root", "repo", "--include-root", &root]].concat();
    slice(&w, "build/list.json", &args, 0);
    assert_eq!(kept(&w, "build/list.json"), [4, 5, 6]);
}

#[test]
fn keeps_what_a_relative_directory_means() {
    let w = project("slice-relative");
    let args = ["--command", "core", "--depth", "0"];
    slice(&w, "build/near.json", &args, 0);
    assert_eq!(w.json("build/near.json")[0]["directory"], "../repo");
    w.write("other/keep", "");
    slice(&w, "other/sub.json", &args, 0);
    let sub = w.json("other/sub.json");
    assert_eq!(sub.as_array().unwrap().len(), 2);
    for (e, flag) in sub.as_array().unwrap().iter().zip(["-DA", "-DB"]) {
        let dir = Path::new(e["directory"].as_str().unwrap());
        assert!(dir.is_absolute());
        assert_eq!(
            dir.canonicalize().unwrap(),
            w.0.join("repo").canonicalize().unwrap()
        );
        assert_eq!(e["command"], format!("c++ {flag}  -c 'src/core.cc'"));
    }
    // the slice of the slice still finds its files
    let args = ["cdb", "slice", "atlas.json", "--cdb", "other/sub.json"];
    let more = ["--command", "core", "--out", "other/again.json"];
    w.cli(&[&args[..], &more].concat(), 0);
    assert_eq!(w.json("other/again.json"), sub);
}

#[test]
fn reports_what_it_cannot_resolve() {
    let w = project("slice-errors");
    for (command, why) in [("same", "cmd:a, cmd:b"), ("nothing", "nothing")] {
        let text = slice(&w, "out.json", &["--command", command], 2);
        assert!(text.contains(why), "{text}");
    }
    w.write("bad.json", "{}");
    let bad = ["cdb", "slice", "bad.json", "--cdb", "build/full.json"];
    w.cli(
        &[&bad[..], &["--command", "run", "--out", "out.json"]].concat(),
        1,
    );
    // no compiled file ends in an atlas path
    let entry = json!([{"directory": slash(&w.0), "file": "elsewhere.cc", "command": "c++"}]);
    w.write("build/full.json", entry.to_string());
    let text = slice(&w, "out.json", &["--command", "run"], 2);
    assert!(text.contains("--root"), "{text}");
    slice(&w, "out.json", &["--command", "run", "--root", "repo"], 2);
    assert!(!w.0.join("out.json").exists());
}

#[test]
fn never_overwrites_an_input() {
    let w = project("slice-guard");
    w.write("list.txt", "src/lonely.cc\n");
    let args = [
        "--command",
        "run",
        "--report",
        "report.json",
        "--include-files",
        "list.txt",
    ];
    for input in ["atlas.json", "build/full.json", "report.json", "list.txt"] {
        let before = std::fs::read(w.0.join(input)).unwrap();
        slice(&w, input, &[&args[..], &["--overwrite"]].concat(), 2);
        assert_eq!(std::fs::read(w.0.join(input)).unwrap(), before);
    }
    w.write("out.json", "old");
    assert!(slice(&w, "out.json", &args, 2).contains("--overwrite"));
    slice(&w, "out.json", &[&args[..], &["--overwrite"]].concat(), 0);
    assert_eq!(kept(&w, "out.json"), [0, 1, 2, 3, 4, 5]);
}

#[test]
fn units_lists_what_a_build_parses() {
    let w = project("cdb-units");
    let units = |more: &[&str]| -> Value {
        let cdb = w.0.join("build/full.json");
        let args = ["cdb", "units", "repo", "--compile-commands"];
        let args = [&args[..], &[cdb.to_str().unwrap()], more].concat();
        serde_json::from_str(&w.cli(&args, 0)).unwrap()
    };
    let repo = ["cmd", "core", "core", "deep", "lonely", "user"].map(|n| format!("src/{n}.cc"));
    assert_eq!(units(&[]), json!(repo));
    w.write("repo/atlas.toml", "exclude = [\"src/lonely\"]\n");
    let sdk = format!("sdk={}", slash(&w.0.join("sdk")));
    let mut expected = vec!["@sdk/api.cc".to_owned()];
    expected.extend(repo.into_iter().filter(|u| !u.contains("lonely")));
    assert_eq!(units(&["--include-root", &sdk]), json!(expected));
}

#[cfg(unix)]
#[test]
fn units_reads_symlinks_from_the_configuration() {
    let w = project("cdb-units-links");
    std::os::unix::fs::symlink("core.cc", w.0.join("repo/src/link.cc")).unwrap();
    let repo = slash(&w.0.join("repo"));
    let entry =
        json!([{"directory": repo, "file": "src/link.cc", "command": "c++ -c src/link.cc"}]);
    w.write("cdb.json", entry.to_string());
    let cdb = w.0.join("cdb.json");
    let args = [
        "cdb",
        "units",
        "repo",
        "--compile-commands",
        cdb.to_str().unwrap(),
    ];
    assert!(w.cli(&args, 0).contains("src/core.cc"));
    w.write("repo/atlas.toml", "[cpp]\nsymlinks = \"keep\"\n");
    assert!(w.cli(&args, 0).contains("src/link.cc"));
    let resolve = [&args[..], &["--symlinks", "resolve"]].concat();
    assert!(w.cli(&resolve, 0).contains("src/core.cc"));
}
