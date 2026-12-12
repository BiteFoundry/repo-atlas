use super::*;
use pretty_assertions::assert_eq;

#[test]
fn mir_direct_calls_select_trait_arguments_in_a_dormant_closure() {
    let Some(ra) = find_rust_analyzer() else {
        return;
    };
    let work = WorkDir::new("trait-args");
    let ws = work.child("ws");
    std::fs::create_dir_all(ws.join("src")).unwrap();
    std::fs::write(
        ws.join("Cargo.toml"),
        "[workspace]\n[package]\nname = \"trait-args\"\nversion = \"0.1.0\"\nedition = \"2024\"",
    )
    .unwrap();
    std::fs::write(
        ws.join("src/main.rs"),
        r#"use std::ops::AddAssign;
pub struct Stats;
impl AddAssign for Stats {
    fn add_assign(&mut self, _: Self) {}
}
impl<'a> AddAssign<&'a Stats> for Stats {
    fn add_assign(&mut self, _: &'a Stats) {}
}
fn caller() {
    let _callback = || {
        let mut lhs = Stats;
        lhs += Stats;
        lhs += &Stats;
    };
}
fn main() { caller(); }
"#,
    )
    .unwrap();
    let target_dir = work.child("target");
    let (atlas, _, _) = build_and_validate(
        &ws,
        &work,
        "trait-args",
        &["--rust-analyzer", &ra],
        &[("CARGO_TARGET_DIR", target_dir.to_str().unwrap())],
    );
    let edges = atlas["base"]["edges"].as_array().unwrap();
    for to in [
        "trait_args::<Stats as AddAssign<Self>>::add_assign",
        "trait_args::<Stats as AddAssign<&'a Stats>>::add_assign",
    ] {
        let edge = edges
            .iter()
            .find(|e| e["from"] == "trait_args::caller" && e["to"] == to)
            .unwrap_or_else(|| panic!("missing trait_args::caller -> {to}"));
        assert_eq!(edge["kind"], "call");
        assert_eq!(edge["conf"], "inferred");
        assert_eq!(edge["via"], "MIR call");
    }
}

/// Verifies the runtime `AtomicUsize` drop counter tests in `fixtures/implicit-drop` under both
/// default features and `--features guard-lib/alt_drop` using the real stable compiler.
#[test]
fn fixture_runtime_drop_counters_pass() {
    let work = WorkDir::new("runtime");
    let target_dir = work.child("target");
    for extra in [&[][..], &["--features", "guard-lib/alt_drop"][..]] {
        let out = cargo_cmd()
            .args(["test", "--manifest-path"])
            .arg(fixture_dir().join("Cargo.toml"))
            .arg("--offline")
            .args(extra)
            .env("CARGO_TARGET_DIR", &target_dir)
            .env_remove("RUSTC_BOOTSTRAP")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "fixture runtime counter tests failed ({extra:?}):\n{}\n{}",
            text(&out.stdout),
            text(&out.stderr)
        );
    }
}

/// Normal `repo-atlas build`: positives, deduplication, negatives (0 false positives), same-name
/// and local-shadow disambiguation, `libTrait` preservation, warm cache parity, and `alt_drop` cfg.
#[test]
fn cli_default_build_positive_negative_cfg_and_warm_cache() {
    if find_rust_analyzer().is_none() {
        eprintln!("SKIP: rust-analyzer가 없어 건너뜀");
        return;
    }
    let work = WorkDir::new("default");
    let ws = stage_fixture_git(&work, None);
    let expected = read_json(&fixture_dir().join("expected.json"));
    let cache = work.child("scip-cache");
    let cache_str = cache.to_string_lossy().into_owned();
    let cache_env = [("REPO_ATLAS_SCIP_CACHE", cache_str.as_str())];

    let (atlas, report, cold_bytes) = build_and_validate(&ws, &work, "cold", &[], &cache_env);
    assert_mir_report(&report, "complete", 2, 2);
    assert!(report["implicitDropMir"].get("targetsFailed").is_none());

    let fns = fn_map(&atlas);
    for id in [
        "guard_lib::<SingleInstanceGuard as Drop>::drop",
        "guard_lib::<Guard as Drop>::drop",
        "guard_lib::<OuterHook as Drop>::drop",
        "guard_lib::alpha::<Token as Drop>::drop",
        "guard_lib::beta::<Token as Drop>::drop",
        "guard_lib::<CfgGuard as Drop>::drop",
    ] {
        assert_eq!(fns[id]["libTrait"], "core::ops::drop::Drop");
    }
    assert!(
        direct_edges_from(&atlas, "guard_lib::<SingleInstanceGuard as Drop>::drop")
            .contains(&"guard_lib::close_handle".to_string())
    );

    let neg_callers: Vec<String> = expected["forbidden_negative_callers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().into())
        .collect();
    assert_drop_expectations(
        &atlas,
        &pairs(&expected["default_unwind_positive_pairs"]),
        &neg_callers,
        &pairs(&expected["forbidden_cross_links"]),
    );
    assert!(
        direct_edges_from(&atlas, "guard_lib::<CfgGuard as Drop>::drop")
            .contains(&"guard_lib::default_cfg_cleanup".to_string())
    );
    assert!(
        !fns.contains_key("guard_lib::alt_cfg_cleanup")
            && !fns.keys().any(|k| k.contains("gated::"))
    );

    // Warm rebuild with SCIP cache produces byte-identical atlas data.
    let (_, warm_report, warm_bytes) = build_and_validate(&ws, &work, "warm", &[], &cache_env);
    assert_eq!(warm_bytes, cold_bytes);
    assert_mir_report(&warm_report, "complete", 2, 2);

    // Explicit `--features guard-lib/alt_drop` switches active CfgGuard Drop and enables gated mod.
    let (alt_atlas, alt_report, _) = build_and_validate(
        &ws,
        &work,
        "alt",
        &["--features", "guard-lib/alt_drop"],
        &[],
    );
    assert_mir_report(&alt_report, "complete", 2, 2);
    let alt_fns = fn_map(&alt_atlas);
    assert!(
        direct_edges_from(&alt_atlas, "guard_lib::<CfgGuard as Drop>::drop")
            .contains(&"guard_lib::alt_cfg_cleanup".to_string())
    );
    assert!(!alt_fns.contains_key("guard_lib::default_cfg_cleanup"));
    assert_drop_expectations(
        &alt_atlas,
        &pairs(&expected["alt_drop_extra_positive_pairs"]),
        &neg_callers,
        &[(
            "guard_lib::local_guard".into(),
            "guard_lib::gated::<Guard as Drop>::drop".into(),
        )],
    );
}

/// `[profile.dev] panic = "abort"` omits unwind-only drops while keeping normal-return drops.
#[test]
fn cli_panic_abort_omits_unwind_only_drops() {
    if find_rust_analyzer().is_none() {
        eprintln!("SKIP: rust-analyzer가 없어 건너뜀");
        return;
    }
    let work = WorkDir::new("abort");
    let ws = stage_fixture_git(&work, Some("[profile.dev]\npanic = \"abort\"\n"));
    let expected = read_json(&fixture_dir().join("expected.json"));

    let (atlas, report, _) = build_and_validate(&ws, &work, "abort", &[], &[]);
    assert_mir_report(&report, "complete", 2, 2);

    let unwind_only = pairs(&expected["panic_unwind_only_pairs"]);
    let unwind_set: BTreeSet<_> = unwind_only.iter().cloned().collect();
    let normal_only: Vec<_> = pairs(&expected["default_unwind_positive_pairs"])
        .into_iter()
        .filter(|p| !unwind_set.contains(p))
        .collect();
    assert_drop_expectations(&atlas, &normal_only, &[], &unwind_only);
}

/// External `--scip` preserves the regular graph, fabricates 0 implicit Drop edges, and reports
/// `implicitDropMir.status == "unavailable"`.
#[test]
fn cli_scip_only_reports_unavailable() {
    let Some(ra) = find_rust_analyzer() else {
        eprintln!("SKIP: rust-analyzer가 없어 건너뜀");
        return;
    };
    let work = WorkDir::new("scip-only");
    let ws = stage_fixture_git(&work, None);
    let scip_file = ws.join("index.scip");
    let mut words = ra.split_whitespace();
    let scip_gen = Command::new(words.next().unwrap())
        .args(words)
        .args(["scip", ".", "--output"])
        .arg(&scip_file)
        .current_dir(&ws)
        .output()
        .unwrap();
    assert!(scip_gen.status.success(), "{}", text(&scip_gen.stderr));

    let (atlas, report, _) = build_and_validate(
        &ws,
        &work,
        "scip",
        &["--scip", scip_file.to_str().unwrap()],
        &[],
    );
    assert_eq!(implicit_drop_edges(&atlas), Vec::<(String, String)>::new());
    assert!(
        direct_edges_from(&atlas, "app::main")
            .contains(&"guard_lib::SingleInstanceGuard::acquire".to_string())
    );
    assert_eq!(report["buildConditions"]["indexSource"], "external-scip");
    assert_mir_report(&report, "unavailable", 0, 0);
    assert!(
        report["implicitDropMir"]["reason"]
            .as_str()
            .is_some_and(|r| !r.is_empty())
    );
}

/// Partial MIR failure: healthy target recovers its implicit Drop edge while the failing crate is
/// recorded in `implicitDropMir.targetsFailed` with `status == "partial"`.
#[test]
fn cli_partial_mir_failure_keeps_graph_and_reports_failed_target() {
    if find_rust_analyzer().is_none() {
        eprintln!("SKIP: rust-analyzer가 없어 건너뜀");
        return;
    }
    let work = WorkDir::new("partial");
    let ws = work.child("ws");
    for (rel, content) in [
        (
            "Cargo.toml",
            "[workspace]\nresolver = \"3\"\nmembers = [\"crates/good-app\", \"crates/broken-lib\"]\n",
        ),
        (".gitignore", "/target\n/index.scip\n"),
        (
            "crates/good-app/Cargo.toml",
            "[package]\nname = \"good-app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        ),
        (
            "crates/good-app/src/main.rs",
            "/// Healthy guard.\npub struct GoodGuard(pub u32);\nimpl Drop for GoodGuard {\n    fn drop(&mut self) { let _ = self.0; }\n}\n/// Entrypoint.\nfn main() { let _g = GoodGuard(1); }\n",
        ),
        (
            "crates/broken-lib/Cargo.toml",
            "[package]\nname = \"broken-lib\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        ),
        (
            "crates/broken-lib/src/lib.rs",
            "/// Ill-typed function to trigger partial MIR failure.\npub fn broken() -> u32 { \"not_u32\" }\n",
        ),
    ] {
        let p = ws.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, content).unwrap();
    }
    let lock = cargo_cmd()
        .args(["generate-lockfile", "--offline", "--quiet"])
        .current_dir(&ws)
        .output()
        .unwrap();
    assert!(lock.status.success(), "{}", text(&lock.stderr));
    git_in(&ws, &["init", "--quiet"]);
    git_in(&ws, &["add", "-A"]);
    git_in(&ws, &["commit", "--quiet", "-m", "partial fixture"]);

    let (atlas, report, _) = build_and_validate(&ws, &work, "partial", &[], &[]);
    assert_eq!(
        implicit_drop_edges(&atlas),
        vec![(
            "good_app::main".to_string(),
            "good_app::<GoodGuard as Drop>::drop".to_string()
        )]
    );
    assert_mir_report(&report, "partial", 2, 1);
    let failed = report["implicitDropMir"]["targetsFailed"]
        .as_array()
        .expect("targetsFailed");
    assert!(
        failed.iter().any(|f| f["package"] == "broken-lib"),
        "expected broken-lib in targetsFailed: {failed:#?}"
    );
    std::fs::write(
        ws.join("atlas.toml"),
        "exclude = [\"crates/broken-lib/\"]\n",
    )
    .unwrap();
    let (_, excluded, _) = build_and_validate(&ws, &work, "excluded", &[], &[]);
    assert_mir_report(&excluded, "complete", 1, 1);
}
