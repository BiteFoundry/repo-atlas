use super::*;
use pretty_assertions::assert_eq;

#[test]
fn validate_example_passes() {
    let out = run(&[
        OsString::from("validate"),
        fixture("strata/atlas-data.json").into(),
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(
        text(&out.stdout),
        "functions 58, edges 71, commands 12, commits 5, tests 20, couplings 1\nPASS (경고 0)\n"
    );
}

#[test]
fn validate_broken_data_exits_1_with_codes() {
    let mut d = example();
    d["base"]["edges"][0]["kind"] = "jump".into();
    let p = tmp("broken.json");
    std::fs::write(&p, serde_json::to_string(&d).unwrap()).unwrap();
    let out = run(&[
        OsString::from("validate"),
        p.into(),
        "--format".into(),
        "json".into(),
    ]);
    assert_eq!(out.status.code(), Some(1));
    let r: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(r["errors"][0]["code"], "edge_kind_invalid");
    assert_eq!(r["errors"][0]["where"], "base");
}

#[test]
fn diff_json_is_the_golden_format_plus_nextest() {
    let golden: Value = serde_json::from_str(
        &std::fs::read_to_string(fixture("strata/golden/diffs.json")).unwrap(),
    )
    .unwrap();
    for want in golden.as_array().unwrap() {
        let (base, head) = (
            want["base"].as_str().unwrap(),
            want["head"].as_str().unwrap(),
        );
        let out = run(&[
            OsString::from("diff"),
            fixture("strata/atlas-data.json").into(),
            "--base".into(),
            base.into(),
            "--head".into(),
            head.into(),
            "--format".into(),
            "json".into(),
        ]);
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        let mut got: Value = serde_json::from_slice(&out.stdout).unwrap();
        let nextest = got.as_object_mut().unwrap().remove("nextest").unwrap();
        assert_eq!(&got, want, "{base}..{head}");
        assert!(
            nextest
                .as_str()
                .unwrap()
                .starts_with(if want["verdict"] == "full" {
                    "cargo nextest run --workspace"
                } else {
                    "cargo nextest run -E '"
                })
        );
    }
}

#[test]
fn diff_text_defaults_to_the_last_commit() {
    let out = run(&[
        OsString::from("diff"),
        fixture("strata/atlas-data.json").into(),
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let s = text(&out.stdout);
    assert!(
        s.starts_with("비교 9e4b7d2..f60d1e3 (커밋 1개)\n판정: 선택 실행."),
        "{s}"
    );
    assert!(s.contains("다시 돌릴 테스트 10 / 20"), "{s}");
    assert!(s.contains("cargo nextest run -E 'test(="), "{s}");
}

#[test]
fn diff_rejects_unknown_or_reversed_commits() {
    let data = fixture("strata/atlas-data.json");
    assert_eq!(
        run(&[
            OsString::from("diff"),
            data.clone().into(),
            "--head".into(),
            "zzzz".into()
        ])
        .status
        .code(),
        Some(2)
    );
    let out = run(&[
        OsString::from("diff"),
        data.into(),
        "--base".into(),
        "f60d1e3".into(),
        "--head".into(),
        "3b9a6f1".into(),
    ]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        text(&out.stderr).contains("--base"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn usage_and_io_problems_exit_2() {
    assert_eq!(run::<&str>(&[]).status.code(), Some(2));
    assert_eq!(run(&["validate"]).status.code(), Some(2));
    assert_eq!(
        run(&["validate", "x.json", "--format", "yaml"])
            .status
            .code(),
        Some(2)
    );
    assert_eq!(
        run(&[
            OsString::from("validate"),
            tmp("does-not-exist.json").into()
        ])
        .status
        .code(),
        Some(2)
    );
    let bad = tmp("not-json.json");
    std::fs::write(&bad, "{ nope").unwrap();
    let out = run(&[OsString::from("validate"), bad.into()]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        text(&out.stderr).contains("JSON 형식 오류"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn build_fails_early_when_no_scip_document_matches_workspace() {
    let out = tmp("unmatched.json");
    let _ = std::fs::remove_file(&out);
    let o = run(&[
        OsString::from("build"),
        fixture("extract-mini").into(),
        "--scip".into(),
        fixture("extract-generic/index.scip").into(),
        "--out".into(),
        out.clone().into(),
    ]);
    assert_eq!(o.status.code(), Some(2), "{}", text(&o.stdout));
    let err = text(&o.stderr);
    assert!(
        err.contains("workspace 패키지 폴더에 드는 것이 0개임"),
        "{err}"
    );
    assert!(err.contains("crates/gen-demo/src/main.rs"), "{err}");
    assert!(!out.exists());
}

#[test]
fn standalone_history_options_fail_before_writing_a_snapshot() {
    let dir = tmp(&format!("history-options-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for lang in ["ts", "py", "go", "tcl"] {
        for (flag, value) in [
            ("--last", "1"),
            ("--commits", "A..B"),
            ("--append", "old.json"),
        ] {
            let result = Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
                .current_dir(&dir)
                .args(["build", ".", "--lang", lang, flag, value])
                .output()
                .unwrap();
            assert_eq!(result.status.code(), Some(2));
            assert!(
                text(&result.stderr).contains(flag),
                "{lang}: {}",
                text(&result.stderr)
            );
            assert!(!dir.join("atlas-data.json").exists());
            assert!(!dir.join("old.json").exists());
        }
    }
    std::fs::remove_dir(dir).unwrap();
}
