//! End-to-end CLI regression tests for D2 (dev-feature filtering) and D5 (buildConditions
//! provenance) on a minimal Cargo workspace using real `rust-analyzer`, SCIP caching, explicit
//! `--features`, `atlas.toml [index]`, and external `--scip`.
use pretty_assertions::assert_eq;
use serde_json::Value;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn tmp(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("build-conditions");
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn find_rust_analyzer() -> Option<String> {
    if Command::new("rust-analyzer")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        return Some("rust-analyzer".into());
    }
    if Command::new("rustup")
        .args(["run", "1.99.1", "rust-analyzer", "--version"])
        .output()
        .is_ok_and(|o| o.status.success())
    {
        return Some("rustup run 1.99.1 rust-analyzer".into());
    }
    None
}

fn run_atlas<S: AsRef<OsStr>>(args: &[S], env: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_repo-atlas"));
    cmd.args(args).arg("--overwrite");
    cmd.env_remove("REPO_ATLAS_SCIP_CACHE");
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.output().unwrap()
}

fn git_in(dir: &Path, args: &[&str]) {
    let o = Command::new("git")
        .args(["-c", "user.name=test", "-c", "user.email=test@example.com"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(o.status.success(), "{args:?}: {}", text(&o.stderr));
}

const WS_TOML: &str = r#"[workspace]
resolver = "3"
members = ["crates/core-lib", "crates/app"]
"#;

const CORE_TOML: &str = r#"[package]
name = "core-lib"
version = "0.1.0"
edition = "2024"

[features]
sim = []

[dev-dependencies]
core-lib = { path = ".", features = ["sim"] }
"#;

const CORE_LIB: &str = r#"/// Trait implemented by real and simulated backends.
pub trait Runner {
    fn run(&self) -> u32;
}

/// Real production implementation.
pub struct RealRunner;

impl Runner for RealRunner {
    fn run(&self) -> u32 {
        prod_leaf()
    }
}

/// Leaf called by the real runner.
pub fn prod_leaf() -> u32 {
    42
}

/// Dispatches through a trait object.
pub fn dispatch(r: &dyn Runner) -> u32 {
    r.run()
}

#[cfg(any(test, feature = "sim"))]
pub mod fakes;

#[cfg(test)]
mod tests {
    #[test]
    fn uses_fake_helper() {
        assert_eq!(crate::fakes::drive_real(), 42);
    }
}
"#;

const CORE_FAKES: &str = r#"/// Simulated backend only enabled in tests or with `feature = "sim"`.
pub struct FakeRunner;

impl crate::Runner for FakeRunner {
    fn run(&self) -> u32 {
        fake_leaf()
    }
}

/// Leaf only called by the simulated backend.
pub fn fake_leaf() -> u32 {
    7
}

/// Test helper that forwards into production dispatch.
pub fn drive_real() -> u32 {
    crate::dispatch(&crate::RealRunner)
}
"#;

const APP_TOML: &str = r#"[package]
name = "app"
version = "0.1.0"
edition = "2024"

[dependencies]
core-lib = { path = "../core-lib" }

[dev-dependencies]
core-lib = { path = "../core-lib", features = ["sim"] }
"#;

const APP_MAIN: &str = r#"/// Entry point using the production runner.
fn main() {
    let _ = core_lib::dispatch(&core_lib::RealRunner);
}

#[cfg(test)]
mod tests {
    #[test]
    fn app_uses_core_fake() {
        let f = core_lib::fakes::FakeRunner;
        let _ = core_lib::dispatch(&f);
    }
}
"#;

fn write_workspace(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
    for (rel, content) in [
        ("Cargo.toml", WS_TOML),
        (".gitignore", "/target\n/index.scip\n/atlas.toml\n"),
        ("crates/core-lib/Cargo.toml", CORE_TOML),
        ("crates/core-lib/src/lib.rs", CORE_LIB),
        ("crates/core-lib/src/fakes.rs", CORE_FAKES),
        ("crates/app/Cargo.toml", APP_TOML),
        ("crates/app/src/main.rs", APP_MAIN),
    ] {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, content).unwrap();
    }
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let lock = Command::new(&cargo)
        .args(["generate-lockfile", "--offline", "--quiet"])
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(lock.status.success(), "{}", text(&lock.stderr));
    git_in(dir, &["init", "--quiet"]);
    git_in(dir, &["add", "-A"]);
    git_in(dir, &["commit", "--quiet", "-m", "init"]);
}

fn read_json(p: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

fn fn_ids(atlas: &Value) -> Vec<String> {
    atlas["base"]["functions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["id"].as_str().unwrap().to_string())
        .collect()
}

fn dyn_edges_from(atlas: &Value, from: &str) -> Vec<String> {
    let mut out: Vec<String> = atlas["base"]["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["from"] == from && e["kind"] == "dyn")
        .map(|e| e["to"].as_str().unwrap().to_string())
        .collect();
    out.sort();
    out
}

#[test]
fn d2_and_d5_default_explicit_config_and_external_scip() {
    let Some(ra) = find_rust_analyzer() else {
        eprintln!("rust-analyzer가 없어 건너뜀");
        return;
    };
    let ws_dir = tmp("mini-dev-feat");
    write_workspace(&ws_dir);
    let cache_dir = tmp("scip-cache");
    let _ = std::fs::remove_dir_all(&cache_dir);
    let cache_str = cache_dir.to_string_lossy().into_owned();

    // Observe ground truth from Cargo itself: normal+build omits `sim`, default tree includes `sim`.
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let prod_tree = Command::new(&cargo)
        .args([
            "tree",
            "--workspace",
            "-e",
            "normal,build",
            "--depth",
            "0",
            "--offline",
            "--prefix",
            "none",
            "--format",
            "{p} [{f}]",
        ])
        .current_dir(&ws_dir)
        .output()
        .unwrap();
    assert!(prod_tree.status.success(), "{}", text(&prod_tree.stderr));
    let prod_tree_txt = text(&prod_tree.stdout);
    assert!(
        !prod_tree_txt.contains("[sim]"),
        "cargo normal+build tree should not enable sim:\n{prod_tree_txt}"
    );
    let dev_tree = Command::new(&cargo)
        .args([
            "tree",
            "--workspace",
            "--depth",
            "0",
            "--offline",
            "--prefix",
            "none",
            "--format",
            "{p} [{f}]",
        ])
        .current_dir(&ws_dir)
        .output()
        .unwrap();
    assert!(dev_tree.status.success(), "{}", text(&dev_tree.stderr));
    let dev_tree_txt = text(&dev_tree.stdout);
    assert!(
        dev_tree_txt.contains("[sim]"),
        "cargo unified tree should enable sim:\n{dev_tree_txt}"
    );

    // 1. Default options (first run populates the --cache-dir SCIP cache, second run hits it).
    let (def_out, def_rep) = (tmp("def-atlas.json"), tmp("def-report.json"));
    let o = run_atlas(
        &[
            "build",
            ws_dir.to_str().unwrap(),
            "--rust-analyzer",
            &ra,
            "--out",
            def_out.to_str().unwrap(),
            "--report",
            def_rep.to_str().unwrap(),
            "--cache-dir",
            &cache_str,
        ],
        &[],
    );
    assert_eq!(
        o.status.code(),
        Some(0),
        "stdout:\n{}\nstderr:\n{}",
        text(&o.stdout),
        text(&o.stderr)
    );
    let def_atlas = read_json(&def_out);
    let def_report = read_json(&def_rep);
    // The serialized, uncached collector sees exactly the same graph and MIR coverage.
    let serial_out = tmp("serial-atlas.json");
    let serial_rep = tmp("serial-report.json");
    let serial = run_atlas(
        &[
            "build",
            ws_dir.to_str().unwrap(),
            "--jobs",
            "1",
            "--rust-analyzer",
            &ra,
            "--out",
            serial_out.to_str().unwrap(),
            "--report",
            serial_rep.to_str().unwrap(),
        ],
        &[],
    );
    assert!(serial.status.success(), "{}", text(&serial.stderr));
    assert_eq!(
        std::fs::read(serial_out).unwrap(),
        std::fs::read(&def_out).unwrap()
    );
    let serial_report = read_json(&serial_rep);
    assert_eq!(
        serial_report["implicitDropMir"],
        def_report["implicitDropMir"]
    );
    // Without --cache-dir (and REPO_ATLAS_SCIP_CACHE) there is no cache, so no hit.
    assert_eq!(
        serial_report["buildConditions"]["rustAnalyzer"]["cacheHit"],
        false
    );

    let check_mono = |report: &Value| {
        let phases = report["timings"].as_array().unwrap();
        let parse = phases
            .iter()
            .find(|p| p["phase"] == "mono_ir.parse")
            .unwrap();
        assert_eq!(parse["targetsExpected"], 2);
        assert_eq!(parse["targetsCollected"], 2);
        assert_eq!(parse["workspaceUnits"], 2);
        assert!(phases.iter().any(|p| p["phase"] == "mono_ir.contract"));
    };
    check_mono(&def_report);
    let provenance = &def_report["sourceInput"];
    assert_eq!(provenance["gitState"], "clean");
    assert_eq!(provenance["head"], def_atlas["base"]["commit"]["sha"]);
    assert_eq!(provenance["sourceSha256"].as_str().unwrap().len(), 64);
    assert!(provenance["filesRead"].as_u64().unwrap() >= 2);

    // D2: FakeRunner & fake_leaf are NOT in the product graph and have 0 dyn edges from dispatch.
    let ids = fn_ids(&def_atlas);
    assert!(
        ids.iter()
            .all(|id| !id.contains("FakeRunner") && !id.contains("fake_leaf")),
        "dev-only fakes leaked into product graph: {ids:?}"
    );
    assert_eq!(
        dyn_edges_from(&def_atlas, "core_lib::dispatch"),
        ["core_lib::<RealRunner as Runner>::run"]
    );
    // Test entrypoints through fakes::drive_real are preserved.
    let unit = def_atlas["tests"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "tests::uses_fake_helper")
        .expect("unit test");
    assert_eq!(unit["entry"], serde_json::json!(["core_lib::dispatch"]));

    // D5: default build report provenance.
    assert!(def_report.get("index").is_none());
    let bc = &def_report["buildConditions"];
    assert_eq!(bc["indexSource"], "rust-analyzer");
    assert_eq!(bc["requested"]["source"], "default");
    assert_eq!(bc["requested"]["features"], serde_json::json!([]));
    assert_eq!(bc["rustAnalyzer"]["status"], "observed");
    assert_eq!(bc["rustAnalyzer"]["command"], ra);
    assert!(
        bc["rustAnalyzer"]["version"]
            .as_str()
            .is_some_and(|v| !v.is_empty())
    );
    assert_eq!(bc["rustAnalyzer"]["cacheHit"], false);
    assert_eq!(bc["target"]["status"], "observed");
    assert!(
        bc["target"]["triple"]
            .as_str()
            .is_some_and(|t| t.contains('-'))
    );
    assert_eq!(bc["cfg"]["status"], "observed");
    assert!(bc["cfg"].get("indexerSetsCfgTest").is_none());
    assert!(bc["cfg"].get("indexerIncludesDevDeps").is_none());
    assert_eq!(bc["workspaceFeatures"]["status"], "estimated");
    assert!(bc.get("requestedFeatureEstimate").is_none());
    assert_eq!(bc["unknowns"], serde_json::json!([]));
    let core_pkg = bc["workspaceFeatures"]["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["package"] == "core-lib")
        .expect("core-lib pkg report");
    assert_eq!(core_pkg["productFeatures"], serde_json::json!([]));
    assert_eq!(core_pkg["devFeatures"], serde_json::json!(["sim"]));
    assert_eq!(core_pkg["devOnlyFeatures"], serde_json::json!(["sim"]));
    let core_lib_target = core_pkg["targets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "core_lib")
        .expect("core_lib target");
    assert_eq!(core_lib_target["scope"], "product");
    assert_eq!(core_lib_target["productFeatures"], serde_json::json!([]));
    assert_eq!(core_lib_target["devFeatures"], serde_json::json!(["sim"]));
    assert_eq!(core_lib_target["activeInProduct"], true);
    assert_eq!(core_lib_target["activeInDev"], true);

    // Second run with cache hits SCIP cache and produces identical atlas data.
    let (cached_out, cached_rep) = (tmp("cached-atlas.json"), tmp("cached-report.json"));
    let o_cached = run_atlas(
        &[
            "build",
            ws_dir.to_str().unwrap(),
            "--rust-analyzer",
            &ra,
            "--out",
            cached_out.to_str().unwrap(),
            "--report",
            cached_rep.to_str().unwrap(),
            "--cache-dir",
            &cache_str,
        ],
        &[],
    );
    assert_eq!(
        o_cached.status.code(),
        Some(0),
        "{}",
        text(&o_cached.stderr)
    );
    assert_eq!(
        std::fs::read(&cached_out).unwrap(),
        std::fs::read(&def_out).unwrap()
    );
    let repeated = read_json(&cached_rep);
    check_mono(&repeated);
    assert_eq!(
        repeated["buildConditions"]["rustAnalyzer"]["cacheHit"],
        true
    );
    assert_eq!(&repeated["sourceInput"], provenance);

    // 2. Explicit `--features sim`: FakeRunner enters the product graph & dyn candidates!
    let (exp_out, exp_rep) = (tmp("exp-atlas.json"), tmp("exp-report.json"));
    let o_exp = run_atlas(
        &[
            "build",
            ws_dir.to_str().unwrap(),
            "--rust-analyzer",
            &ra,
            "--features",
            "sim",
            "--out",
            exp_out.to_str().unwrap(),
            "--report",
            exp_rep.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(o_exp.status.code(), Some(0), "{}", text(&o_exp.stderr));
    let exp_atlas = read_json(&exp_out);
    let exp_report = read_json(&exp_rep);
    assert_eq!(
        dyn_edges_from(&exp_atlas, "core_lib::dispatch"),
        [
            "core_lib::<RealRunner as Runner>::run",
            "core_lib::fakes::<FakeRunner as Runner>::run",
        ]
    );
    assert_eq!(
        exp_report["index"],
        serde_json::json!({"features": ["sim"]})
    );
    assert_eq!(exp_report["buildConditions"]["requested"]["source"], "cli");
    assert_eq!(
        exp_report["buildConditions"]["requested"]["features"],
        serde_json::json!(["sim"])
    );
    let core_exp = exp_report["buildConditions"]["workspaceFeatures"]["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["package"] == "core-lib")
        .unwrap();
    assert_eq!(core_exp["productFeatures"], serde_json::json!(["sim"]));
    assert_eq!(core_exp["devOnlyFeatures"], serde_json::json!([]));

    // 3. External `--scip`: index conditions are reported as unknown with clear reasons.
    let scip_file = ws_dir.join("index.scip");
    let mut ra_words = ra.split_whitespace();
    let prog = ra_words.next().unwrap();
    let scip_gen = Command::new(prog)
        .args(ra_words)
        .args(["scip", ".", "--output"])
        .arg(&scip_file)
        .current_dir(&ws_dir)
        .output()
        .unwrap();
    assert!(scip_gen.status.success(), "{}", text(&scip_gen.stderr));

    let (scip_out, scip_rep) = (tmp("scip-atlas.json"), tmp("scip-report.json"));
    let o_scip = run_atlas(
        &[
            "build",
            ws_dir.to_str().unwrap(),
            "--scip",
            scip_file.to_str().unwrap(),
            "--out",
            scip_out.to_str().unwrap(),
            "--report",
            scip_rep.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(o_scip.status.code(), Some(0), "{}", text(&o_scip.stderr));
    let scip_report = read_json(&scip_rep);
    assert!(
        scip_report["timings"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| { !p["phase"].as_str().unwrap().starts_with("mono_ir.") })
    );
    let sbc = &scip_report["buildConditions"];
    assert_eq!(sbc["indexSource"], "external-scip");
    assert_eq!(sbc["requested"]["source"], "default");
    assert_eq!(sbc["rustAnalyzer"]["status"], "unknown");
    assert_eq!(sbc["target"]["status"], "unknown");
    assert!(sbc["target"].get("triple").is_none());
    assert_eq!(sbc["cfg"]["status"], "unknown");
    assert!(sbc["cfg"].get("flags").is_none());
    assert_eq!(sbc["workspaceFeatures"]["status"], "unknown");
    assert!(sbc["workspaceFeatures"].get("packages").is_none());
    assert_eq!(sbc["requestedFeatureEstimate"]["status"], "estimated");
    let scip_core = sbc["requestedFeatureEstimate"]["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["package"] == "core-lib")
        .expect("core-lib estimate");
    assert_eq!(scip_core["devOnlyFeatures"], serde_json::json!(["sim"]));
    let unknowns: Vec<&str> = sbc["unknowns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(
        unknowns.iter().any(|u| u.starts_with("rustAnalyzer:")),
        "{unknowns:?}"
    );
    assert!(
        unknowns.iter().any(|u| u.starts_with("target:")),
        "{unknowns:?}"
    );
    assert!(
        unknowns.iter().any(|u| u.starts_with("cfg:")),
        "{unknowns:?}"
    );
    assert!(
        unknowns.iter().any(|u| u.starts_with("workspaceFeatures:")),
        "{unknowns:?}"
    );

    // 4. `atlas.toml [index]` records `requested.source == "atlas.toml"`.
    std::fs::write(ws_dir.join("atlas.toml"), "[index]\nfeatures = [\"sim\"]\n").unwrap();
    let (cfg_out, cfg_rep) = (tmp("cfg-atlas.json"), tmp("cfg-report.json"));
    let o_cfg = run_atlas(
        &[
            "build",
            ws_dir.to_str().unwrap(),
            "--scip",
            scip_file.to_str().unwrap(),
            "--out",
            cfg_out.to_str().unwrap(),
            "--report",
            cfg_rep.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(o_cfg.status.code(), Some(0), "{}", text(&o_cfg.stderr));
    assert_eq!(
        read_json(&cfg_rep)["buildConditions"]["requested"]["source"],
        "atlas.toml"
    );

    // 5. History build (`--commits`): every snapshot filters dev-only features and the report
    // keeps buildConditions for the last snapshot.
    std::fs::remove_file(ws_dir.join("atlas.toml")).unwrap();
    std::fs::remove_file(&scip_file).unwrap();
    let sha1 = String::from_utf8_lossy(
        &Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&ws_dir)
            .output()
            .unwrap()
            .stdout,
    )
    .trim()
    .to_string();
    std::fs::write(
        ws_dir.join("crates/core-lib/src/lib.rs"),
        CORE_LIB.replace("42", "43"),
    )
    .unwrap();
    git_in(&ws_dir, &["add", "crates/core-lib/src/lib.rs"]);
    git_in(&ws_dir, &["commit", "--quiet", "-m", "bump prod_leaf"]);
    let range = format!("{sha1}..HEAD");
    let (hist_out, hist_rep) = (tmp("hist-atlas.json"), tmp("hist-report.json"));
    let o_hist = run_atlas(
        &[
            "build",
            ws_dir.to_str().unwrap(),
            "--rust-analyzer",
            &ra,
            "--commits",
            &range,
            "--out",
            hist_out.to_str().unwrap(),
            "--report",
            hist_rep.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(o_hist.status.code(), Some(0), "{}", text(&o_hist.stderr));
    let hist_atlas = read_json(&hist_out);
    assert!(
        fn_ids(&hist_atlas)
            .iter()
            .all(|id| !id.contains("FakeRunner") && !id.contains("fake_leaf"))
    );
    let hist_report = read_json(&hist_rep);
    assert_eq!(
        hist_report["buildConditions"]["indexSource"],
        "rust-analyzer"
    );
    assert_eq!(
        hist_report["buildConditions"]["target"]["status"],
        "observed"
    );
}
