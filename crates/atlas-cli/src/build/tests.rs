use super::*;
use super::{features::unknown_features, history::worktree_names, probe::*, scip::*, snapshot::*};

fn f(list: &[&str], all: bool, no_default: bool) -> Features {
    let list: Vec<String> = list.iter().map(|s| s.to_string()).collect();
    Features::new(&list, all, no_default)
}

#[test]
fn speculative_collection_requires_the_final_toolchain_and_cfg() {
    let probe = BuildEnv {
        index_source: IndexSource::RustAnalyzer,
        rust_analyzer_command: Some(DEFAULT_RA.into()),
        target_cfg: Some(TargetCfg::from_rustc_print_cfg("unix")),
        ..Default::default()
    };
    let mut actual = probe.clone();
    actual.scip_cache_hit = Some(true);
    assert_eq!(
        finish_compiler(Some((probe.clone(), 1)), &actual, || panic!(
            "unexpected rerun"
        )),
        1
    );
    actual.target_cfg = Some(TargetCfg::from_rustc_print_cfg("windows"));
    assert_eq!(finish_compiler(Some((probe.clone(), 1)), &actual, || 2), 2);
    actual = probe.clone();
    actual.rust_analyzer_command = Some("rustup run another rust-analyzer".into());
    assert_eq!(finish_compiler(Some((probe.clone(), 1)), &actual, || 2), 2);
    assert_eq!(finish_compiler(None, &actual, || 2), 2);
    assert!(!overlap_budget(Some(1), 8));
    assert!(!overlap_budget(None, 1));
    assert!(overlap_budget(Some(2), 8));
    assert!(!compatible_flags(
        &serde_json::json!({"target":{"cfg(unix)":{"rustflags":["-Z", "mir-opt-level=0"]}}})
    ));
}

#[test]
fn features_are_kept_in_one_order() {
    let a = f(&["b,a", "c a", " "], false, false);
    assert_eq!(a.list, ["a", "b", "c"]);
    assert_eq!(a.args(), "--features a,b,c");
    assert!(f(&[""], false, false).is_default());
    assert_eq!(f(&[], false, false).settings(), None);
    let s = f(&["x"], false, true).settings().expect("settings");
    assert_eq!(s.features.as_deref(), Some(&["x".to_string()][..]));
    assert_eq!((s.all_features, s.no_default_features), (None, Some(true)));
    assert_eq!(Features::from_settings(Some(&s)), f(&["x"], false, true));
    assert_eq!(Features::from_settings(None), Features::default());
    assert_eq!(
        f(&["x"], false, true).args(),
        "--no-default-features --features x"
    );
    assert_eq!(
        f(&["a", "p/b"], false, false).ra_config(),
        serde_json::json!({"cargo": {"features": ["a", "p/b"], "noDefaultFeatures": false}})
    );
    assert_eq!(
        f(&[], true, false).ra_config(),
        serde_json::json!({"cargo": {"features": "all", "noDefaultFeatures": false}})
    );
}

#[test]
fn feature_names_are_checked_like_cargo() {
    let m = serde_json::json!({"packages": [
        {"name": "app", "features": {"default": ["fast"], "fast": [], "self-update": []},
         "dependencies": [{"name": "tokio", "rename": null}, {"name": "serde_json", "rename": "json"}]},
        {"name": "dev", "features": {"render": []}, "dependencies": []},
        {"name": "bare", "features": {}, "dependencies": []},
    ]});
    let names =
        |l: &[&str]| unknown_features(&m, &l.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    assert!(
        names(&[
            "self-update",
            "render",
            "dev/render",
            "tokio/tracing",
            "json/raw"
        ])
        .is_empty()
    );
    let bad = names(&["nope", "dev/fast", "bare/x", "serde_json/raw", "other/x"]);
    assert_eq!(bad.len(), 5, "{bad:?}");
    assert!(bad[0].starts_with("nope: "));
    assert!(bad[1].contains("(있는 것: render)"), "{}", bad[1]);
    assert!(bad[2].contains("(있는 것: 없음)"), "{}", bad[2]);
    assert!(bad[3].contains("의존성도 아님"), "{}", bad[3]);
}

#[test]
fn the_no_deps_fallback_is_found_in_the_log() {
    let log = "rust-analyzer: Loading cargo metadata: started\n2026-11-26T08:19:12Z  WARN `cargo metadata` failed and returning succeeded result with `--no-deps` error=`cargo metadata` exited with an error: error: none of the selected packages contains this feature: nope\nselected packages: a, b\n\n\nStack backtrace:\n   0: x\n";
    let w = metadata_fallback(log).expect("warning");
    assert!(w.starts_with("2026-11-26T08:19:12Z  WARN"), "{w}");
    assert!(w.ends_with("selected packages: a, b"), "{w}");
    assert_eq!(metadata_fallback("Generating SCIP finished\n"), None);
}

#[test]
fn rustup_proxy_error_and_toolchain_ordering() {
    assert!(is_rustup_missing_ra(
        "error: Unknown binary 'rust-analyzer.exe' in official toolchain 'stable-x86_64-pc-windows-msvc'."
    ));
    assert!(is_rustup_missing_ra(
        "error: Unknown binary 'rust-analyzer' in official toolchain 'stable-x86_64-unknown-linux-gnu'."
    ));
    assert!(is_rustup_missing_ra(
        "error: 'rust-analyzer' is not installed for the toolchain 'stable'."
    ));
    assert!(!is_rustup_missing_ra(
        "error: failed to load workspace: cargo metadata exited with error"
    ));

    let list = parse_toolchain_list(
        "stable-x86_64-pc-windows-msvc (default)\n1.98.1-x86_64-pc-windows-msvc\n1.99.1-x86_64-pc-windows-msvc (active)\n",
    );
    assert_eq!(
        list,
        [
            "stable-x86_64-pc-windows-msvc",
            "1.98.1-x86_64-pc-windows-msvc",
            "1.99.1-x86_64-pc-windows-msvc",
        ]
    );
    assert!(has_ra_component(
        "cargo-x86_64-pc-windows-msvc\nrust-analyzer-x86_64-pc-windows-msvc\n"
    ));
    assert!(!has_ra_component("cargo-x86_64-pc-windows-msvc\nrustc\n"));

    let ordered = order_fallback_toolchains(&list, |tc| !tc.starts_with("stable"));
    assert_eq!(
        ordered,
        [
            "rustup run 1.99.1 rust-analyzer",
            "rustup run 1.98.1-x86_64-pc-windows-msvc rust-analyzer",
        ]
    );
    let tc_file = include_str!("../../../../rust-toolchain.toml");
    assert!(
        tc_file.contains(&format!("channel = \"{PINNED_TOOLCHAIN}\"")),
        "PINNED_TOOLCHAIN({PINNED_TOOLCHAIN}) must match rust-toolchain.toml"
    );
}

#[test]
fn probes_rustc_host_and_cargo_config_target() {
    let vv = "rustc 1.99.1 (58cf8f9c3 2026-10-13)\nbinary: rustc\nhost: x86_64-pc-windows-msvc\nrelease: 1.99.1\n";
    assert_eq!(
        parse_rustc_host(vv).as_deref(),
        Some("x86_64-pc-windows-msvc")
    );
    let cfg_double = "[net]\ngit-fetch-with-cli = true\n\n[build]\n# comment\ntarget = \"wasm32-unknown-unknown\"\n";
    assert_eq!(
        parse_cargo_config_target(cfg_double),
        Some(CargoConfigTarget::Single("wasm32-unknown-unknown".into()))
    );
    let cfg_single = "[build]\ntarget = 'x86_64-unknown-linux-gnu'\n";
    assert_eq!(
        parse_cargo_config_target(cfg_single),
        Some(CargoConfigTarget::Single("x86_64-unknown-linux-gnu".into()))
    );
    let multi = "[build]\ntarget = ['x86_64-unknown-linux-gnu', \"aarch64-unknown-linux-gnu\"]\n";
    assert_eq!(
        parse_cargo_config_target(multi),
        Some(CargoConfigTarget::Multiple(vec![
            "x86_64-unknown-linux-gnu".into(),
            "aarch64-unknown-linux-gnu".into(),
        ]))
    );
    assert!(is_standard_ra_cmd("rust-analyzer"));
    assert!(is_standard_ra_cmd("rustup run 1.99.1 rust-analyzer"));
    assert!(!is_standard_ra_cmd("cmd /C fake-ra.cmd"));

    // End-to-end check of `probe_build_env`: a multi-target `.cargo/config.toml` must NOT
    // fall back to host triple or host cfg.
    let dir = std::env::temp_dir().join(format!(
        "repo-atlas-multi-target-test-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(".cargo")).unwrap();
    std::fs::write(
        dir.join(".cargo/config.toml"),
        "[build]\ntarget = ['x86_64-unknown-linux-gnu', 'aarch64-unknown-linux-gnu']\n",
    )
    .unwrap();
    let opts = Options {
        dir: dir.clone(),
        scip: None,
        name: None,
        library: false,
        rust_analyzer: None,
        config: None,
        commits: None,
        last: None,
        append: None,
        to: None,
        jobs: 1,
        features: None,
        no_ir: false,
        cache_dir: None,
    };
    let indexed = IndexedScip {
        bytes: Vec::new(),
        ra: "rust-analyzer".into(),
        version: Some("rust-analyzer 1.99.1".into()),
        cache_hit: false,
    };
    let env = probe_build_env(&dir, &opts, &Config::default(), Some(&indexed));
    assert_eq!(env.target_triple, None);
    assert_eq!(env.target_cfg, None);
    assert_eq!(
        env.target_multi,
        Some(vec![
            "x86_64-unknown-linux-gnu".into(),
            "aarch64-unknown-linux-gnu".into(),
        ])
    );

    // Single-quoted `.cargo/config.toml` target is parsed properly too.
    std::fs::write(
        dir.join(".cargo/config.toml"),
        "[build]\ntarget = 'wasm32-unknown-unknown'\n",
    )
    .unwrap();
    let env_single = probe_build_env(&dir, &opts, &Config::default(), Some(&indexed));
    assert_eq!(
        env_single.target_triple.as_deref(),
        Some("wasm32-unknown-unknown")
    );
    assert_eq!(
        env_single.target_source.as_deref(),
        Some(".cargo/config.toml")
    );
    assert_eq!(env_single.target_multi, None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn text_report_includes_implicit_drop_mir_summary() {
    let make = |mir: atlas_extract::ImplicitDropMirReport| {
        let report = BuildReport {
            implicit_drop_mir: Some(mir),
            ..BuildReport::default()
        };
        let atlas = Atlas {
            schema: atlas_model::SCHEMA.into(),
            repo: Repo {
                name: "demo".into(),
                badge: None,
                example: None,
                version: None,
                lang: None,
                library: None,
            },
            index: None,
            snapshot: None,
            compile_config: None,
            surfaces: None,
            refs: None,
            file_hashes: None,
            no_code: None,
            crates: Vec::new(),
            base: atlas_model::schema::Base {
                test_coverage: None,
                commit: BaseCommit {
                    sha: "abc".into(),
                    title: None,
                    pr: None,
                    merged_at: None,
                },
                functions: Vec::new(),
                edges: Vec::new(),
                commands: Vec::new(),
                tests: None,
            },
            commits: None,
            tests: None,
            couplings: None,
            policy: None,
            ui: None,
            statechart: None,
        };
        text(&Built {
            atlas,
            report,
            rust_analyzer: None,
            snapshots: 1,
            commits_total: None,
            times: vec![("MIR", 0.4), ("추출", 0.1)],
        })
    };

    let complete = make(atlas_extract::ImplicitDropMirReport {
        status: atlas_extract::MirCollectionStatus::Complete,
        reason: None,
        targets_expected: 2,
        targets_collected: 2,
        collected_targets: vec!["a:lib:a".into(), "b:bin:b".into()],
        targets_failed: Vec::new(),
        total_bytes: 2048,
    });
    assert!(
        complete.contains("암시적 Drop MIR: 2/2 타깃 (2.0 KB)\n"),
        "{complete}"
    );

    let partial = make(atlas_extract::ImplicitDropMirReport {
        status: atlas_extract::MirCollectionStatus::Partial,
        reason: Some("일부 실패".into()),
        targets_expected: 2,
        targets_collected: 1,
        collected_targets: vec!["a:lib:a".into()],
        targets_failed: vec![atlas_extract::MirTargetFailure {
            package: "b".into(),
            target_name: "b".into(),
            kind: "bin".into(),
            root_file: "crates/b/src/main.rs".into(),
            error: "compile error".into(),
        }],
        total_bytes: 1024,
    });
    assert!(
        partial.contains("암시적 Drop MIR: 일부 실패 1/2 타깃 (실패: b:bin:b)\n"),
        "{partial}"
    );

    let unavailable = make(atlas_extract::ImplicitDropMirReport {
        status: atlas_extract::MirCollectionStatus::Unavailable,
        reason: Some("external-scip".into()),
        targets_expected: 0,
        targets_collected: 0,
        collected_targets: Vec::new(),
        targets_failed: Vec::new(),
        total_bytes: 0,
    });
    assert!(
        unavailable.contains("암시적 Drop MIR: 미수집 (external-scip)\n"),
        "{unavailable}"
    );
}

#[test]
fn rust_worktree_names_preserve_job_and_stable_prefix() {
    let repo = Path::new(".");
    let (s0, m0) = worktree_names(repo, 0).expect("job 0");
    let (s0_again, m0_again) = worktree_names(repo, 0).expect("job 0 again");
    let (s1, m1) = worktree_names(repo, 1).expect("job 1");
    assert_eq!(s0, s0_again);
    assert_eq!(m0, m0_again);
    assert_ne!(s0, s1);
    assert!(s0.starts_with("repo-atlas-wt-"), "{s0}");
    assert!(s0.ends_with("-0"), "{s0}");
    assert_eq!(s0.len(), "repo-atlas-wt-".len() + 16 + "-0".len());
    assert_eq!(m0, format!("repo-atlas-wt-{}-0", std::process::id()));
    assert_eq!(m1, format!("repo-atlas-wt-{}-1", std::process::id()));
}
