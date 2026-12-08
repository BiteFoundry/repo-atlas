//! `repo-atlas diff-data <base> --delta <delta.json>` through the binary: the exit codes and the
//! command line that takes a head file or a delta, not both.

use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::{Command, Output};

/// An atlas of functions f, a, b (and `extra`) with the edges `(from, to)`.
fn atlas(extra: &[&str], edges: &[(&str, &str)]) -> Value {
    let functions: Vec<Value> = (["f", "a", "b"].iter().chain(extra))
        .map(|id| {
            json!({"id": id, "crate": "app", "name": id, "file": "src/a.cc", "line": 1,
                   "code": "void x() {}", "hash": "h"})
        })
        .collect();
    let edges: Vec<Value> = (edges.iter())
        .map(|(from, to)| json!({"from": from, "to": to, "kind": "call"}))
        .collect();
    json!({
        "schema": atlas_model::SCHEMA, "repo": {"name": "t"}, "crates": [{"id": "app", "name": "app"}],
        "base": {"commit": {"sha": "abc"}, "functions": functions, "edges": edges, "commands": []},
    })
}

fn write(dir: &std::path::Path, name: &str, v: &Value) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, v.to_string()).expect("write");
    path
}

/// The delta from `from` to `to`, as `repo-atlas update` writes it.
fn delta(from: &Value, to: &Value) -> Value {
    let read = |v: &Value| atlas_model::Atlas::from_value(v.clone()).expect("atlas");
    serde_json::to_value(atlas_engine::compute_delta(&read(from), &read(to), None)).expect("delta")
}

fn diff_data(args: &[&std::ffi::OsStr]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
        .arg("diff-data")
        .args(args)
        .output()
        .expect("repo-atlas diff-data")
}

#[test]
fn delta_exit_codes_and_head_delta_exclusion() {
    let dir = std::env::temp_dir().join(format!("atlas-diff-data-delta-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let base = atlas(&[], &[("f", "a"), ("f", "b")]);
    let extracted = atlas(&["g"], &[("f", "g"), ("g", "a"), ("g", "b")]);
    let lost = atlas(&[], &[("f", "a")]);
    let base_file = write(&dir, "base.json", &base);
    let head_file = write(&dir, "extracted.json", &extracted);
    let to_extracted = write(&dir, "to-extracted.json", &delta(&base, &extracted));
    let to_lost = write(&dir, "to-lost.json", &delta(&base, &lost));
    let other_base = write(&dir, "other-base.json", &delta(&extracted, &lost));
    let o = std::ffi::OsStr::new;
    let run = |delta: &PathBuf, more: &[&str]| {
        let mut args = vec![base_file.as_os_str(), o("--delta"), delta.as_os_str()];
        args.extend(more.iter().map(std::ffi::OsStr::new));
        let out = diff_data(&args);
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        (out.status.code(), text(&out.stdout), text(&out.stderr))
    };

    // applied: the extracted function shows, and the refactor check passes
    let (code, out, err) = run(&to_extracted, &["--expect", "refactor", "--format", "json"]);
    assert_eq!(code, Some(0), "{out}{err}");
    let d: Value = serde_json::from_str(&out).expect("json");
    assert_eq!(d["functions"]["added"][0]["id"], "g");
    assert_eq!(d["refactorCheck"]["ok"], true);

    // a lost edge: exit 1 under --expect refactor, 0 without
    let (code, out, _) = run(&to_lost, &["--expect", "refactor"]);
    assert_eq!(code, Some(1), "{out}");
    assert!(out.contains("refactorCheck FAIL"), "{out}");
    assert_eq!(run(&to_lost, &[]).0, Some(0));

    // a delta made against another base: exit 2, the reason on stderr, nothing compared
    let (code, out, err) = run(&other_base, &["--expect", "refactor"]);
    assert_eq!((code, out.as_str()), (Some(2), ""), "{err}");
    assert!(err.contains("base_changed"), "{err}");

    // a head file and --delta together, or neither: a usage error (exit 2)
    let both = diff_data(&[
        base_file.as_os_str(),
        head_file.as_os_str(),
        o("--delta"),
        to_extracted.as_os_str(),
    ]);
    assert_eq!(both.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&both.stderr).contains("--delta"));
    assert_eq!(diff_data(&[base_file.as_os_str()]).status.code(), Some(2));
    // the two-file form still works
    let two = diff_data(&[base_file.as_os_str(), head_file.as_os_str()]);
    assert_eq!(two.status.code(), Some(0));

    let _ = std::fs::remove_dir_all(dir);
}
