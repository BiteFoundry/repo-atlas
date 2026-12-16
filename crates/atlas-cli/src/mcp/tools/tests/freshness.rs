//! `--repo`: each answered function's file compared with the hash `Atlas.fileHashes` recorded.

use super::*;

use atlas_model::hash::file_hash;
use atlas_model::schema::{REF_READ, REF_WRITE, RefIndex, RefKind, RefSymbol, RefUse};
use pretty_assertions::assert_eq;

/// A scratch `repo` with `src/a.cc`, `src/nohash.cc` and `@gen/b.cc`, and the link
/// `repo/link` to the folder `outside` next to it; the scratch folder and `repo`, canonical.
fn checkout(name: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("atlas-mcp-fresh-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (repo, outside) = (dir.join("repo"), dir.join("outside"));
    for (path, text) in [
        (repo.join("src/a.cc"), "int a;"),
        (repo.join("src/nohash.cc"), "int n;"),
        (repo.join("@gen/b.cc"), "int b;"),
        (outside.join("secret.cc"), "int s;"),
    ] {
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(&path, text).expect("write");
    }
    link(&outside, &repo.join("link"));
    let repo = std::fs::canonicalize(&repo).expect("repo");
    (dir, repo)
}

/// A directory junction, which needs no privilege.
#[cfg(windows)]
fn link(target: &Path, link: &Path) {
    let out = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .expect("mklink");
    assert!(out.status.success(), "{out:?}");
}

#[cfg(unix)]
fn link(target: &Path, link: &Path) {
    std::os::unix::fs::symlink(target, link).expect("symlink");
}

/// Functions in files of [`checkout`]; `a` calls `b` and `gone`. Every file has its hash but
/// `src/nohash.cc`; `src/gone.cc` has no file. The paths through `link` and `..` hash as the file
/// outside the repository they lead to.
fn fresh_atlas() -> Atlas {
    let f = |id: &str, file: &str| json!({"id": id, "crate": "app", "name": id, "file": file, "line": 1, "code": "", "hash": ""});
    let mut atlas = records(
        json!([
            f("a", "src/a.cc"),
            f("b", "@gen/b.cc"),
            f("gone", "src/gone.cc"),
            f("nohash", "src/nohash.cc"),
            f("secret", "link/secret.cc"),
        ]),
        json!([
            {"from": "a", "to": "b", "kind": "call"},
            {"from": "a", "to": "gone", "kind": "call"},
        ]),
    );
    let (a, b, secret) = (
        file_hash(b"int a;"),
        file_hash(b"int b;"),
        file_hash(b"int s;"),
    );
    let hashes = [
        ("src/a.cc", a),
        ("@gen/b.cc", b.clone()),
        ("src/../@gen/b.cc", b),
        ("src/gone.cc", "x".into()),
        ("link/secret.cc", secret.clone()),
        ("../outside/secret.cc", secret),
    ];
    let hashes = hashes.into_iter().map(|(k, v)| (k.to_string(), v));
    atlas.file_hashes = Some(hashes.collect());
    atlas
}

#[test]
fn every_call_reads_the_file_again_and_only_inside_the_repository() {
    let (dir, repo) = checkout("direct");
    let mut atlas = fresh_atlas();
    let absolute = repo.join("src/nohash.cc").to_string_lossy().into_owned();
    (atlas.file_hashes.as_mut().expect("hashes")).insert(absolute.clone(), file_hash(b"int n;"));
    let s = Session {
        repo_root: Some(repo.clone()),
        ..Session::default()
    };
    let fresh = |rel: &str| s.freshness(&atlas, rel, &mut HashMap::new());
    assert_eq!(fresh("src/a.cc"), Some("unchanged"));
    assert_eq!(fresh("@gen/b.cc"), Some("unchanged"));
    // the same size, other bytes
    std::fs::write(repo.join("src/a.cc"), "int z;").expect("write");
    assert_eq!(fresh("src/a.cc"), Some("modified"));
    // within one call each file is read once
    let mut seen = HashMap::new();
    assert_eq!(s.freshness(&atlas, "src/a.cc", &mut seen), Some("modified"));
    std::fs::write(repo.join("src/a.cc"), "int a;").expect("write");
    assert_eq!(s.freshness(&atlas, "src/a.cc", &mut seen), Some("modified"));
    assert_eq!(fresh("src/a.cc"), Some("unchanged"));
    std::fs::remove_file(repo.join("src/a.cc")).expect("remove");
    let unknown = [
        "src/a.cc",
        "src/gone.cc",
        "src/nohash.cc",
        "link/secret.cc",
        "../outside/secret.cc",
        "src/../@gen/b.cc",
        absolute.as_str(),
        "",
    ];
    for rel in unknown {
        assert_eq!(fresh(rel), Some("unknown"), "{rel}");
    }
    // the hash matches: only the way out of the repository makes the link unknown
    let outside = dir.join("outside/secret.cc");
    assert_eq!(std::fs::read(outside).expect("secret"), b"int s;");
    assert_eq!(
        Session::default().freshness(&atlas, "@gen/b.cc", &mut HashMap::new()),
        None
    );
    std::fs::remove_dir_all(&dir).expect("cleanup");
}

#[test]
fn functions_in_answers_carry_freshness_only_under_repo() {
    let (dir, repo) = checkout("tools");
    std::fs::write(repo.join("@gen/b.cc"), "int c;").expect("write");
    let mut atlas = fresh_atlas();
    atlas.refs = Some(RefIndex {
        symbols: vec![RefSymbol {
            symbol: "c:@g".into(),
            name: "g".into(),
            kind: RefKind::Global,
            file: "src/a.cc".into(),
            line: 1,
        }],
        by_fn: [("a", REF_READ), ("b", REF_WRITE)]
            .into_iter()
            .map(|(id, access)| {
                let used = RefUse {
                    sym: 0,
                    access,
                    lines: vec![1],
                };
                (id.to_string(), vec![used])
            })
            .collect(),
    });
    with_view(&atlas, |view| {
        let fresh = Session {
            repo_root: Some(repo),
            ..Session::default()
        };
        let plain = Session::default();
        let call = |repo: bool, name: &str, args: Value| {
            let s = if repo { &fresh } else { &plain };
            ok(dispatch(s, &atlas, view, None, name, args))
        };
        let single = call(true, "atlas_trace", json!({"target": "a"}));
        assert_eq!(single["target"]["freshness"], "unchanged");
        let batch = call(
            true,
            "atlas_trace",
            json!({"targets": ["a"], "direction": "outbound"}),
        );
        assert_eq!(batch["targets"][0]["freshness"], "unchanged");
        let rows: Vec<Value> = (batch["outbound"]["items"].as_array().expect("items").iter())
            .map(|r| pick(&r["neighbor"], "id freshness"))
            .collect();
        assert_eq!(rows, [json!(["b", "modified"]), json!(["gone", "unknown"])]);
        let path = call(
            true,
            "atlas_path",
            json!({"from": "a", "to": "b", "compact": true}),
        );
        assert_eq!(
            pick(&path, "from to"),
            json!([
                {"id": "a", "name": "a", "file": "src/a.cc", "line": 1, "freshness": "unchanged"},
                {"id": "b", "name": "b", "file": "@gen/b.cc", "line": 1, "freshness": "modified"},
            ])
        );
        let steps: Vec<&Value> = (path["steps"].as_array().expect("steps").iter())
            .map(|s| &s["freshness"])
            .collect();
        assert_eq!(steps, ["unchanged", "modified"]);
        let symbol = call(true, "atlas_symbol", json!({"target": "gone"}));
        assert_eq!(symbol["function"]["freshness"], "unknown");
        let search = call(true, "atlas_search", json!({"query": "nohash"}));
        let hit = (search["hits"].as_array().expect("hits").iter())
            .find(|h| h["id"] == "nohash")
            .expect("nohash");
        assert_eq!(hit["freshness"], "unknown");
        let refs = call(true, "atlas_refs", json!({"target": "g"}));
        let rows: Vec<Value> = (refs["refs"].as_array().expect("refs").iter())
            .map(|r| pick(r, "id freshness"))
            .collect();
        assert_eq!(rows, [json!(["b", "modified"]), json!(["a", "unchanged"])]);
        // without --repo no answer has the key
        let answers = [
            call(false, "atlas_trace", json!({"target": "a"})),
            call(false, "atlas_trace", json!({"targets": ["a"]})),
            call(false, "atlas_path", json!({"from": "a", "to": "b"})),
            call(false, "atlas_symbol", json!({"target": "a"})),
            call(false, "atlas_search", json!({"query": "a"})),
            call(false, "atlas_refs", json!({"target": "g"})),
        ];
        for answer in answers {
            assert!(!answer.to_string().contains("freshness"), "{answer}");
        }
    });
    std::fs::remove_dir_all(&dir).expect("cleanup");
}
