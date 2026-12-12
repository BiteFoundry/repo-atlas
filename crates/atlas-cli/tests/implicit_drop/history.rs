use super::*;
use pretty_assertions::assert_eq;

/// History build (`--commits`) vs `--append` parity when ownership changes from drop to return,
/// plus stale `.mir` file isolation.
#[test]
fn cli_history_ownership_change_oneshot_matches_append() {
    if find_rust_analyzer().is_none() {
        eprintln!("SKIP: rust-analyzer가 없어 건너뜀");
        return;
    }
    let work = WorkDir::new("history");
    let repo = work.child("repo");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(
        repo.join("Cargo.toml"),
        "[workspace]\n\n[package]\nname = \"hist-drop\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    std::fs::write(repo.join(".gitignore"), "/target\n/index.scip\n").unwrap();

    const COMMON: &str = "/// Tracked guard.\npub struct Guard(pub u32);\nimpl Guard {\n    /// Creates a guard.\n    pub fn new(id: u32) -> Self { Self(id) }\n}\nimpl Drop for Guard {\n    fn drop(&mut self) { let _ = self.0; }\n}\n";
    let commit = |src: &str, msg: &str, init: bool| -> String {
        std::fs::write(repo.join("src/main.rs"), src).unwrap();
        if init {
            let lock = cargo_cmd()
                .args(["generate-lockfile", "--offline", "--quiet"])
                .current_dir(&repo)
                .output()
                .unwrap();
            assert!(lock.status.success(), "{}", text(&lock.stderr));
            git_in(&repo, &["init", "--quiet"]);
        }
        git_in(&repo, &["add", "-A"]);
        git_in(&repo, &["commit", "--quiet", "-m", msg]);
        git_in(&repo, &["rev-parse", "HEAD"])
    };

    let sha0 = commit(
        &format!(
            "{COMMON}\n/// Drops local guard.\nfn handle_guard() -> u32 {{ let g = Guard::new(1); g.0 }}\n/// Entrypoint.\nfn main() {{ let _ = handle_guard(); }}\n"
        ),
        "c0: own and drop",
        true,
    );
    let sha1 = commit(
        &format!(
            "{COMMON}\n/// Returns ownership.\nfn handle_guard() -> Guard {{ Guard::new(1) }}\n/// Entrypoint.\nfn main() {{ core::mem::forget(handle_guard()); }}\n"
        ),
        "c1: return ownership",
        false,
    );
    let sha2 = commit(
        &format!(
            "{COMMON}\n/// Returns ownership.\nfn handle_guard() -> Guard {{ Guard::new(1) }}\n/// Drops returned guard.\nfn consume_returned() -> u32 {{ let g = handle_guard(); g.0 }}\n/// Entrypoint.\nfn main() {{ let _ = consume_returned(); }}\n"
        ),
        "c2: caller consumes",
        false,
    );

    // Plant a bogus stale MIR file claiming handle_guard drops Guard.
    let stale = repo.join("target/debug/deps");
    std::fs::create_dir_all(&stale).unwrap();
    std::fs::write(
        stale.join("hist_drop-stale9999.mir"),
        "fn handle_guard() -> Guard {\n    let _1: Guard;\n    bb0: { drop(_1) -> [return: bb1, unwind continue]; }\n    bb1: { return; }\n}\n",
    )
    .unwrap();

    let full_range = format!("{sha0}..{sha2}");
    let (full, full_rep, _) =
        build_and_validate(&repo, &work, "oneshot", &["--commits", &full_range], &[]);
    assert_mir_report(&full_rep, "complete", 1, 1);
    assert_eq!(
        implicit_drop_edges(&full),
        vec![(
            "hist_drop::handle_guard".into(),
            "hist_drop::<Guard as Drop>::drop".into()
        )]
    );

    let commits = full["commits"].as_array().unwrap();
    assert_eq!(commits.len(), 2);
    let c1_removed = commits[0]["delta"]["edges"]["removed"]
        .as_array()
        .expect("c1 delta.edges.removed");
    assert!(
        c1_removed.iter().any(|e| {
            e["from"] == "hist_drop::handle_guard" && e["to"] == "hist_drop::<Guard as Drop>::drop"
        }),
        "c1 must remove handle_guard -> Guard::drop: {c1_removed:#?}"
    );
    let c2_added = commits[1]["delta"]["edges"]["added"]
        .as_array()
        .expect("c2 delta.edges.added");
    assert!(
        c2_added
            .iter()
            .any(|e| e["from"] == "hist_drop::consume_returned"
                && e["to"] == "hist_drop::<Guard as Drop>::drop"
                && e.get("via").and_then(Value::as_str) == Some("implicit Drop")
                && e.get("conf").and_then(Value::as_str) == Some("inferred")),
        "c2 must add consume_returned -> Guard::drop: {c2_added:#?}"
    );
    assert!(
        !c2_added
            .iter()
            .any(|e| e["from"] == "hist_drop::handle_guard"
                && e["to"] == "hist_drop::<Guard as Drop>::drop"),
        "stale MIR leaked into c2"
    );

    // Incremental `--commits c0..c1` + `--append` must match one-shot identically.
    let part_range = format!("{sha0}..{sha1}");
    let inc_path = work.child("part-atlas.json");
    let _ = build_and_validate(&repo, &work, "part", &["--commits", &part_range], &[]);
    let (appended, _, _) = build_and_validate(
        &repo,
        &work,
        "append",
        &["--append", inc_path.to_str().unwrap()],
        &[],
    );
    assert_eq!(appended, full);
}
