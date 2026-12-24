//! `repo-atlas cache prune` and what v0.8.0 changes in `repo-atlas ingest-profile`.
#[path = "support/workspace.rs"]
mod workspace;

use serde_json::{Value, json};
use workspace::Workspace;

#[test]
fn cache_prune_removes_what_no_build_reads() {
    let w = Workspace::new("v080-prune");
    let old = format!("cache/ab/{}.r27", "ab".repeat(32));
    let prune = |extra: &[&str], code| {
        w.cli(
            &[&["cache", "prune", "--cache-dir", "cache"], extra].concat(),
            code,
        )
    };
    w.write(&old, "old");
    let text = prune(&["--dry-run"], 0);
    assert!(
        text.contains("파일 1개") && text.contains("삭제 예정"),
        "{text}"
    );
    assert!(w.0.join(&old).exists());
    let text = prune(&[], 0);
    assert!(
        text.contains("파일 1개") && !text.contains("예정"),
        "{text}"
    );
    assert!(!w.0.join(&old).exists());

    w.write(&old, "old");
    w.write("cache/notes.txt", "mine");
    assert!(prune(&["--all"], 2).contains("notes.txt"));
    assert!(w.0.join(&old).exists());
    std::fs::remove_file(w.0.join("cache/notes.txt")).unwrap();
    let report: Value = serde_json::from_str(&prune(&["--all", "--format", "json"], 0)).unwrap();
    assert_eq!(report["removedFiles"], 1);
    assert_eq!(
        (&report["removedBytes"], &report["dryRun"]),
        (&json!(3), &json!(false))
    );
    assert!(!w.0.join(&old).exists());
}

/// An atlas of these functions, each in its own file.
fn atlas(w: &Workspace, names: &[&str]) {
    let functions: Vec<_> = (names.iter().enumerate())
        .map(|(i, name)| {
            json!({"id": format!("app::{name}"), "crate": "app", "name": name,
                "file": format!("{i}.cpp"), "line": 1, "endLine": 9, "code": "",
                "hash": atlas_model::hash::body_hash("")})
        })
        .collect();
    let root = &functions[0]["id"];
    let data = json!({"schema": atlas_model::SCHEMA, "repo": {"name": "t"},
        "crates": [{"id": "app", "name": "app"}],
        "base": {"commit": {"sha": "abc"}, "functions": functions, "edges": [],
            "commands": [{"id": "app", "group": "bin", "verb": "RUN", "label": "app", "root": root}]}});
    w.write("atlas.json", data.to_string());
}

fn ingest(w: &Workspace, extra: &[&str]) -> Value {
    let args = [
        "ingest-profile",
        "atlas.json",
        "--input",
        "in.folded",
        "--out",
        "out.json",
    ];
    w.cli(&[&args, extra].concat(), 0);
    w.json("out.json")["profile"].clone()
}

#[test]
fn a_library_find_is_no_time_of_the_repository() {
    let w = Workspace::new("v080-find-spread");
    atlas(&w, &["D::lookup", "A::find", "B::find", "C::find"]);
    let library = "std::_Rb_tree<int, std::pair<int const, int> >::find(int const&)";
    w.write("in.folded", format!("D::lookup 100\n{library} 100\n"));
    let profile = ingest(&w, &["--format", "folded"]);
    assert_eq!(profile.as_object().unwrap().len(), 1, "{profile}");
    assert_eq!(profile["app::D::lookup"]["selfPct"], 50.0);
}

#[test]
fn several_roots_and_roots_for_stacks_only() {
    let w = Workspace::new("v080-roots");
    atlas(&w, &["run", "walk", "get", "put"]);
    w.write("in.folded", "x;run;walk;get 30\nx;walk 10\nx;put 60\n");
    for flag in ["--root", "--root-if-stacks"] {
        let profile = ingest(&w, &[flag, "run", flag, "walk"]);
        assert_eq!(profile["app::get"]["selfPct"], 75.0, "{flag}: {profile}");
        assert!(profile["app::put"].is_null());
    }
    // A flat profile has no stack to cut at a root.
    w.write("in.folded", r#"[{"id": "app::put", "selfPct": 60.0}]"#);
    assert_eq!(
        ingest(&w, &["--root-if-stacks", "run"])["app::put"]["selfPct"],
        60.0
    );
    let args = [
        "ingest-profile",
        "atlas.json",
        "--input",
        "in.folded",
        "--out",
        "out.json",
    ];
    w.cli(&[&args[..], &["--root", "run"]].concat(), 2);
}
