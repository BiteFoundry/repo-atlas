use super::artifacts::build_dirs;
use super::wrapper::direct_rustc;
use super::*;
use atlas_extract::workspace::{DepEdge, DepKind, Package, Target};
use std::collections::BTreeMap;

fn pkg(
    name: &str,
    dir: &str,
    targets: Vec<Target>,
    deps: Vec<&str>,
    dev_deps: Vec<&str>,
    features: BTreeMap<String, Vec<String>>,
) -> Package {
    let mut dep_edges = Vec::new();
    for d in &deps {
        dep_edges.push(DepEdge {
            package: (*d).into(),
            rename: None,
            kind: DepKind::Normal,
            optional: false,
            uses_default_features: true,
            features: Vec::new(),
            target: None,
        });
    }
    for d in &dev_deps {
        dep_edges.push(DepEdge {
            package: (*d).into(),
            rename: None,
            kind: DepKind::Dev,
            optional: false,
            uses_default_features: true,
            features: Vec::new(),
            target: None,
        });
    }
    Package {
        name: name.into(),
        dir: dir.into(),
        description: None,
        targets,
        deps: Some(deps.into_iter().map(String::from).collect()),
        dev_deps: Some(dev_deps.into_iter().map(String::from).collect()),
        features: Some(features),
        dep_edges: Some(dep_edges),
    }
}

fn target(name: &str, kind: &str, src: &str, req: &[&str]) -> Target {
    Target {
        name: name.into(),
        kind: vec![kind.into()],
        src_path: src.into(),
        optional_feature: !req.is_empty(),
        required_features: req.iter().map(|s| (*s).into()).collect(),
    }
}

#[test]
fn bin_ir_follows_the_promoted_binary_across_build_dirs() {
    let temp = TempDirGuard::new("atlas-bin-ir").unwrap();
    let dirs = (temp.path().join("target"), temp.path().join("build"));
    let target = dirs.0.join("triple/debug");
    let deps = dirs.1.join("triple/debug/deps");
    fs::create_dir_all(target.join("deps")).unwrap();
    fs::create_dir_all(&deps).unwrap();
    let suffix = std::env::consts::EXE_SUFFIX;
    let linked = target.join(format!("dash-probe{suffix}"));
    fs::write(&linked, b"current").unwrap();
    let record = CargoArtifact {
        package_id: "dash-probe".into(),
        profile: serde_json::Value::Null,
        features: vec![],
        target: ArtifactTarget {
            name: "dash-probe".into(),
            kind: vec!["bin".into()],
            src_path: "src/main.rs".into(),
        },
        filenames: vec![linked.clone()],
        executable: Some(linked.clone()),
        fresh: false,
    };
    let resolve = || record.llvm_ir(Some(&dirs));
    let legacy = deps.join("dash_probe.ll");
    fs::write(&legacy, b"legacy").unwrap();
    fs::write(target.join("deps/dash_probe.ll"), b"stale").unwrap();
    for hash in ["", "g", "ABC"] {
        fs::copy(&linked, deps.join(format!("dash_probe-{hash}{suffix}"))).unwrap();
    }
    assert_eq!(resolve(), Some(legacy));

    let old = deps.join(format!("dash_probe-bad{suffix}"));
    fs::write(&old, b"earlier").unwrap();
    fs::write(old.with_extension("ll"), b"old IR").unwrap();
    assert_eq!(resolve(), None);
    let current = deps.join(format!("dash_probe-abc1{suffix}"));
    fs::copy(&linked, &current).unwrap();
    assert_eq!(resolve(), None, "missing IR beside the matching copy");
    let ir = current.with_extension("ll");
    fs::write(&ir, b"current IR").unwrap();
    assert_eq!(resolve().as_ref(), Some(&ir));
    fs::copy(&linked, &old).unwrap();
    assert_eq!(resolve(), None, "two identical copies");

    #[cfg(unix)]
    {
        fs::remove_file(&current).unwrap();
        fs::hard_link(&linked, &current).unwrap();
        assert_eq!(resolve().as_ref(), Some(&ir));
        fs::remove_file(ir).unwrap();
        assert_eq!(resolve(), None, "missing IR beside the hard link");
    }
}

#[test]
fn promoted_rlib_selects_the_product_in_either_record_order() {
    let dirs = (PathBuf::from("target"), PathBuf::from("build"));
    let target = MirTarget {
        package: "sample".into(),
        target_name: "sample".into(),
        kind: MirTargetKind::Lib,
        root_file: "src/lib.rs".into(),
    };
    let source = Path::new(&target.root_file);
    let record = |linked: &str, stem: &str| CargoArtifact {
        package_id: "sample".into(),
        profile: serde_json::Value::Null,
        features: vec![],
        target: ArtifactTarget {
            name: "sample".into(),
            kind: vec!["rlib".into(), "cdylib".into()],
            src_path: source.into(),
        },
        filenames: vec![
            linked.into(),
            format!("build/triple/debug/deps/libsample-{stem}.rmeta").into(),
        ],
        executable: None,
        fresh: false,
    };
    let product = || record("target/triple/debug/libsample.rlib", "product");
    let host = || record("build/triple/debug/deps/libsample-host.rlib", "host");
    let select = |rows: &[CargoArtifact]| {
        root_record(rows, &target, source, Some(&dirs)).and_then(|r| r.llvm_ir(Some(&dirs)))
    };
    for rows in [[host(), product()], [product(), host()]] {
        assert_eq!(
            select(&rows).unwrap(),
            Path::new("build/triple/debug/deps/sample-product.ll")
        );
    }
    assert!(select(&[host()]).is_none());
    assert!(select(&[product(), product()]).is_none());
    assert!(select(&[record("target/debug/libsample.rlib", "wrong-triple")]).is_none());
    let mut others = [product(), host()];
    for other in &mut others {
        other.target.kind = vec!["dylib".into()];
    }
    assert!(select(&others).is_none());
}

fn sample_workspace(root: &Path) -> &'static str {
    let manifest = "[package]\nname='sample'\nversion='0.1.0'\nedition='2024'\n\
            [workspace]\nresolver='2'\nmembers=['consumer']\nexclude=['leaf']\n\
            [dependencies]\nleaf={path='leaf'}\n";
    fs::write(root.join("Cargo.toml"), manifest).unwrap();
    fs::create_dir_all(root.join("leaf/src")).unwrap();
    fs::write(
        root.join("leaf/Cargo.toml"),
        "[package]\nname='leaf'\nversion='0.1.0'\nedition='2024'\n[features]\nproduct=[]\n",
    )
    .unwrap();
    fs::write(
        root.join("leaf/src/lib.rs"),
        "pub const VALUE: u32 = if cfg!(feature=\"product\") { 71379 } else { 43557 };",
    )
    .unwrap();
    fs::create_dir_all(root.join("consumer/src")).unwrap();
    fs::write(
        root.join("consumer/Cargo.toml"),
        "[package]\nname='consumer'\nversion='0.1.0'\nedition='2024'\n\
             [[bin]]\nname='sample'\npath='src/main.rs'\n\
             [dependencies]\nsample={path='..'}\nleaf={path='../leaf',features=['product']}\n\
             [build-dependencies]\nsample={path='..'}\n",
    )
    .unwrap();
    fs::write(
        root.join("consumer/build.rs"),
        "fn main() { assert_eq!(sample::value(), 43557); }",
    )
    .unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(
        root.join("src/lib.rs"),
        r#"
pub struct Guard(pub String);
pub fn value() -> u32 { leaf::VALUE }
impl Drop for Guard { fn drop(&mut self) { self.0.clear(); } }
pub trait Run { fn run(&self) -> usize; }
impl Run for Guard { fn run(&self) -> usize { self.0.len() } }
pub fn dispatch(g: &dyn Run, f: fn(usize)->usize) -> usize { f(g.run()) }
"#,
    )
    .unwrap();
    let main = "fn main() { let g = sample::Guard(String::new()); println!(\"{}\", sample::dispatch(&g, |n| n + 1)); }";
    fs::write(root.join("consumer/src/main.rs"), main).unwrap();
    manifest
}

fn check_unit_graph(root: &Path, cargo: &(String, Vec<String>)) {
    let graph = Command::new(&cargo.0)
        .args(&cargo.1)
        .args([
            "build",
            "--workspace",
            "--lib",
            "--bins",
            "--unit-graph",
            "-Zunstable-options",
        ])
        .env("RUSTC_BOOTSTRAP", "1")
        .current_dir(root)
        .output()
        .unwrap();
    let graph: serde_json::Value = serde_json::from_slice(&graph.stdout).unwrap();
    let units: Vec<_> = graph["units"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .filter(|(_, u)| u["target"]["name"] == "sample" && u["target"]["kind"][0] == "lib")
        .collect();
    assert_eq!(units.len(), 2);
    assert_eq!(
        units
            .iter()
            .filter(|(idx, _)| graph["roots"].as_array().unwrap().contains(&(*idx).into()))
            .count(),
        1
    );
    assert_eq!(units[0].1["profile"], units[1].1["profile"]);
    assert_eq!(units[0].1["features"], units[1].1["features"]);
    assert_ne!(units[0].1["dependencies"], units[1].1["dependencies"]);
}

fn normalize_srcloc(raw: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(raw);
    let mut srcloc_ids = std::collections::HashSet::new();
    for part in text.split("!srcloc !").skip(1) {
        let digits: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() {
            srcloc_ids.insert(digits);
        }
    }
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        if let Some((lhs, rhs)) = line.split_once(" = !{i64 ")
            && let Some(id) = lhs.strip_prefix('!')
            && srcloc_ids.contains(id)
            && rhs.trim_end().ends_with('}')
        {
            let eol = if line.ends_with("\r\n") {
                "\r\n"
            } else if line.ends_with('\n') {
                "\n"
            } else {
                ""
            };
            out.push_str(lhs);
            out.push_str(" = !{i64 <srcloc>}");
            out.push_str(eol);
        } else {
            out.push_str(line);
        }
    }
    out.into_bytes()
}

fn check_llvm(root: &Path, files: &[PathBuf], expected_ir: Vec<Vec<u8>>) {
    for (path, expected) in files.iter().zip(expected_ir) {
        let actual = fs::read(path).unwrap();
        let actual_unit = atlas_common::mono_ir::parse_unit_ir(
            std::io::BufReader::new(actual.as_slice()),
            root,
            atlas_common::mono_ir::Lang::Rust,
        )
        .unwrap();
        let expected_unit = atlas_common::mono_ir::parse_unit_ir(
            std::io::BufReader::new(expected.as_slice()),
            root,
            atlas_common::mono_ir::Lang::Rust,
        )
        .unwrap();
        assert_eq!(actual_unit, expected_unit, "UnitIr differs: {path:?}");
        assert!(
            normalize_srcloc(&actual) == normalize_srcloc(&expected),
            "LLVM bytes differ beyond !srcloc cookies: {path:?}"
        );
    }
}

type MonoIr = (atlas_common::mono_ir::Input, Vec<Option<String>>);

fn check_sidecars(
    mono_ir: &impl Fn(Option<&UnitPlan>) -> MonoIr,
    plan: &UnitPlan,
    files: &[PathBuf],
    expected: &[String],
    collect: &impl Fn(bool) -> Collected,
) {
    let warm = || mono_ir(Some(plan)).1;
    assert_eq!(
        warm(),
        expected.iter().cloned().map(Some).collect::<Vec<_>>()
    );
    let root_ir = files
        .iter()
        .find(|p| fs::read_to_string(p).unwrap().contains("ret i32 71379"))
        .unwrap();
    let host_ir = fs::read_dir(root_ir.parent().unwrap())
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .find(|p| {
            p.extension() == Some(OsStr::new("ll"))
                && fs::read_to_string(p).unwrap().contains("ret i32 43557")
        })
        .unwrap();
    assert_ne!(root_ir, &host_ir);
    let sidecar = |ir: &Path| -> (Emission, [u8; 32]) {
        serde_json::from_slice(&fs::read(ir.with_extension(MIR_FORMAT)).unwrap()).unwrap()
    };
    let (product, _) = sidecar(root_ir);
    let (sibling, _) = sidecar(&host_ir);
    assert!(product.unit == sibling.unit);
    let saved = fs::read(root_ir.with_extension(MIR_FORMAT)).unwrap();
    fs::copy(
        host_ir.with_extension(MIR_FORMAT),
        root_ir.with_extension(MIR_FORMAT),
    )
    .unwrap();
    assert_eq!(warm().iter().filter(|u| u.is_none()).count(), 1);
    // Even a correctly checksummed sidecar must agree with the invocation's output stem.
    let mixed = Emission {
        rustc_args: sibling.rustc_args,
        ..product
    };
    let digest = emission_digest(&mixed, &fs::read(&mixed.mir).unwrap()).unwrap();
    fs::write(
        root_ir.with_extension(MIR_FORMAT),
        serde_json::to_vec(&(mixed, digest)).unwrap(),
    )
    .unwrap();
    assert_eq!(warm().iter().filter(|u| u.is_none()).count(), 1);
    fs::write(root_ir.with_extension(MIR_FORMAT), saved).unwrap();
    fs::rename(root_ir, root_ir.with_extension("saved")).unwrap();
    assert!(host_ir.is_file());
    for mode in [Some(plan), None] {
        let (ir, _) = mono_ir(mode);
        assert!(!ir.complete);
        assert_eq!(ir.files.len(), 1);
        assert!(!ir.files.contains(&host_ir));
    }
    fs::rename(root_ir.with_extension("saved"), root_ir).unwrap();
    // A complete, checksummed sidecar from a different unit is still a miss.
    fs::copy(
        files[1].with_extension(MIR_FORMAT),
        files[0].with_extension(MIR_FORMAT),
    )
    .unwrap();
    let mismatched = warm();
    assert!(mismatched.iter().any(Option::is_none));
    assert!(mismatched.iter().any(Option::is_some));
    assert_eq!(mir(&collect(true)), expected);
    fs::remove_file(files[0].with_extension(MIR_FORMAT)).unwrap();
    fs::write(files[1].with_extension("mir"), "corrupt").unwrap();
    assert_eq!(warm(), [None, None]);
    assert_eq!(mir(&collect(true)), expected);
    fs::write(files[1].with_extension(MIR_FORMAT), "{").unwrap();
    assert_eq!(mir(&collect(true)), expected);
}

fn mir(col: &Collected) -> Vec<String> {
    col.mir.0.iter().map(|u| u.text.clone()).collect()
}

/// `--no-ir` on a warm target folder: cargo keeps the check units fresh, their MIR comes from
/// `atlas-mir`, and a deleted or stale sidecar is emitted again for its target alone.
fn check_mir_sidecars(target: &Path, expected: &[String], no_ir: &impl Fn() -> Collected) {
    let store = target.join("atlas-mir");
    let rmeta = || {
        let mut files: Vec<_> = fs::read_dir(target.join("debug/deps"))
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension() == Some(OsStr::new("rmeta")))
            .map(|p| (fs::metadata(&p).unwrap().modified().unwrap(), p))
            .collect();
        files.sort();
        files
    };
    let sidecars = |ext: &str| {
        let mut files: Vec<PathBuf> = fs::read_dir(&store)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension() == Some(OsStr::new(ext)))
            .collect();
        files.sort();
        files
    };
    let complete = |col: &Collected| {
        assert_eq!(col.mir.1.status, MirCollectionStatus::Complete);
        assert_eq!(mir(col), expected);
    };
    complete(&no_ir());
    let warm = rmeta();
    let mirs = sidecars("mir");
    assert_eq!(mirs.len(), 2);
    assert_eq!(sidecars("meta").len(), 2);
    complete(&no_ir());
    assert_eq!(rmeta(), warm, "a fresh workspace is not checked again");

    fs::remove_file(&mirs[0]).unwrap();
    complete(&no_ir());
    assert!(mirs[0].is_file(), "the deleted sidecar is emitted again");
    fs::write(&mirs[1], "stale").unwrap();
    fs::write(mirs[1].with_extension("meta"), "{}").unwrap();
    complete(&no_ir());
    assert_ne!(fs::read_to_string(&mirs[1]).unwrap(), "stale");
    fs::remove_dir_all(&store).unwrap();
    complete(&no_ir());
    assert_eq!(sidecars("mir"), mirs);
    let after = rmeta();
    complete(&no_ir());
    assert_eq!(rmeta(), after);
}

#[test]
fn single_pass_matches_separate_and_recovers_missing_mir() {
    let temp = TempDirGuard::new("atlas-compiler-test").unwrap();
    let root = temp.path();
    let manifest = sample_workspace(root);
    let (workspace, metadata) = Workspace::load_with_metadata(root).unwrap();
    let config = Config::default();
    let features = Features::default();
    let target = root.join("custom-target");
    let compiler = Compiler {
        dir: root,
        workspace: &workspace,
        config: &config,
        features: &features,
        target_dir: Some(&target),
    };
    let host = crate::scip_cache::rustc_for_ra(root, "rust-analyzer", &["-vV"])
        .unwrap()
        .lines()
        .find_map(|s| s.strip_prefix("host: "))
        .unwrap()
        .to_owned();
    let env = BuildEnv {
        index_source: IndexSource::RustAnalyzer,
        target_triple: Some(host),
        ..Default::default()
    };
    let collect =
        |combined| compiler.collect(&env, Some("rust-analyzer"), combined, false, &metadata);
    let separate = collect(false);
    let llvm = |col: &Collected| {
        col.ir
            .as_ref()
            .unwrap()
            .files
            .iter()
            .map(|p| fs::read(p).unwrap())
            .collect::<Vec<_>>()
    };
    let expected = mir(&separate);
    let expected_ir = llvm(&separate);
    assert!(separate.ir.as_ref().unwrap().complete);
    let warm_separate = collect(false);
    assert_eq!(mir(&warm_separate), expected);
    assert!(llvm(&warm_separate) == expected_ir);
    assert_eq!(expected.len(), 2);
    assert_eq!(expected_ir.len(), 2);
    let no_ir = || compiler.collect(&env, Some("rust-analyzer"), false, true, &metadata);
    check_mir_sidecars(&target, &expected, &no_ir);
    fs::remove_dir_all(&target).unwrap();
    let cargo = cargo_for_ra("rust-analyzer").unwrap();
    let targets = select_product_targets(&workspace, &config, None);
    let dirs = build_dirs(&metadata, Some(&target));
    let mono_ir = |plan: Option<&UnitPlan>| {
        compiler
            .collect_mono_ir(&targets, &cargo, plan, dirs.as_ref())
            .unwrap()
    };
    let plan = compiler.plan(&cargo, &targets, &env).unwrap();
    assert_eq!(
        plan.units
            .iter()
            .filter(|u| u.target.kind == ["lib"])
            .count(),
        1
    );
    check_unit_graph(root, &cargo);
    let cold_start = std::time::Instant::now();
    let (cold_ir, cold_mir) = mono_ir(Some(&plan));
    assert!(cold_ir.complete);
    let cold_time = cold_start.elapsed();
    assert_eq!(
        cold_mir,
        expected.iter().cloned().map(Some).collect::<Vec<_>>()
    );
    let warm_combined = collect(true);
    assert_eq!(warm_combined.times[0].0, "MIR + LLVM IR");
    eprintln!(
        "compiler fixture cold separate {:?}, combined build {cold_time:?}; warm separate {:?}, combined {:?}",
        separate.times, warm_separate.times, warm_combined.times
    );
    assert_eq!(mir(&warm_combined), expected);
    assert!(warm_combined.ir.as_ref().unwrap().complete);
    let files = &warm_combined.ir.as_ref().unwrap().files;
    assert_eq!(files, &cold_ir.files);
    assert_eq!(files.len(), 2);
    check_llvm(root, files, expected_ir);
    check_sidecars(&mono_ir, &plan, files, &expected, &collect);
    fs::write(
        root.join("Cargo.toml"),
        format!("{manifest}\n[profile.dev.package.sample]\nopt-level=3\n"),
    )
    .unwrap();
    let optimized = collect(true);
    assert_eq!(optimized.times[0].0, "MIR");
    assert_eq!(mir(&optimized), mir(&collect(false)));

    fs::write(root.join("Cargo.toml"), manifest).unwrap();
    fs::write(root.join("consumer/build.rs"),
            r#"fn main() { println!("cargo:rustc-link-arg-bin=sample=atlas_missing_native_library.a"); }"#).unwrap();
    let partial = collect(true);
    assert_eq!(partial.times[0].0, "MIR + LLVM IR");
    assert_eq!(partial.mir.1.targets_collected, 2);
    assert!(!partial.ir.as_ref().unwrap().complete);
    assert_eq!(partial.ir.as_ref().unwrap().files.len(), 1);
    assert_eq!(mir(&partial), mir(&collect(false)));
}

#[test]
fn cargo_for_ra_maps_standard_and_rejects_custom() {
    assert_eq!(
        cargo_for_ra("rust-analyzer"),
        Some(("cargo".into(), vec![]))
    );
    assert_eq!(
        cargo_for_ra("rustup run 1.99.1 rust-analyzer"),
        Some((
            "rustup".into(),
            vec!["run".into(), "1.99.1".into(), "cargo".into()]
        ))
    );
    assert_eq!(cargo_for_ra("cmd /C fake-ra.cmd"), None);
    assert_eq!(cargo_for_ra("/custom/bin/rust-analyzer"), None);
}

#[test]
fn select_product_targets_filters_dev_only_excluded_and_optional_bins() {
    let ws = Workspace {
        packages: vec![
            pkg(
                "app",
                "crates/app",
                vec![
                    target("app", "bin", "crates/app/src/main.rs", &[]),
                    target("opt-bin", "bin", "crates/app/src/bin/opt.rs", &["extra"]),
                    target("app_test", "test", "crates/app/tests/t.rs", &[]),
                ],
                vec!["core-lib"],
                vec!["testkit"],
                BTreeMap::from([("extra".into(), vec![])]),
            ),
            pkg(
                "core-lib",
                "crates/core-lib",
                vec![target("core_lib", "lib", "crates/core-lib/src/lib.rs", &[])],
                vec![],
                vec![],
                BTreeMap::new(),
            ),
            pkg(
                "testkit",
                "crates/testkit",
                vec![target("testkit", "lib", "crates/testkit/src/lib.rs", &[])],
                vec!["core-lib"],
                vec![],
                BTreeMap::new(),
            ),
            pkg(
                "xtask",
                "crates/xtask",
                vec![target("xtask", "bin", "crates/xtask/src/main.rs", &[])],
                vec![],
                vec![],
                BTreeMap::new(),
            ),
        ],
    };
    let mut cfg = Config::default();
    cfg.exclude.push("crates/xtask/".into());
    let env = BuildEnv::default();

    let res_def = ws.resolve_features(&FeatureRequest::default(), None, None);
    let def = select_product_targets(&ws, &cfg, res_def.as_ref());
    let labels: Vec<String> = def.iter().map(MirTarget::label).collect();
    assert_eq!(labels, ["app:bin:app", "core-lib:lib:core_lib"]);

    cfg.index = Some(atlas_common::config::IndexConfig {
        features: vec!["extra".into()],
        all_features: false,
        no_default_features: false,
    });
    let req_extra = FeatureRequest::from_index_config(cfg.index.as_ref());
    let res_extra = ws.resolve_features(&req_extra, None, None);
    let with_extra = select_product_targets(&ws, &cfg, res_extra.as_ref());
    let labels_extra: Vec<String> = with_extra.iter().map(MirTarget::label).collect();
    assert_eq!(
        labels_extra,
        ["app:bin:app", "app:bin:opt-bin", "core-lib:lib:core_lib"]
    );
    let _ = env;
}

#[test]
fn unavailable_status_for_external_scip_custom_ra_and_multi_target() {
    let ws = Workspace { packages: vec![] };
    let cfg = Config::default();
    let feats = Features::default();

    let compiler = Compiler {
        dir: Path::new("."),
        workspace: &ws,
        config: &cfg,
        features: &feats,
        target_dir: None,
    };
    let scip_env = BuildEnv {
        index_source: IndexSource::ExternalScip,
        ..BuildEnv::default()
    };
    let none = serde_json::Value::Null;
    let (units, rep) = compiler.collect(&scip_env, None, true, false, &none).mir;
    assert!(units.is_empty());
    assert_eq!(rep.status, MirCollectionStatus::Unavailable);
    assert!(
        rep.reason
            .as_deref()
            .is_some_and(|r| r.contains("external-scip"))
    );

    let custom_env = BuildEnv {
        index_source: IndexSource::RustAnalyzer,
        ..BuildEnv::default()
    };
    let (_, rep_custom) = compiler
        .collect(&custom_env, Some("cmd /C fake-ra.cmd"), true, false, &none)
        .mir;
    assert_eq!(rep_custom.status, MirCollectionStatus::Unavailable);
    assert!(
        rep_custom
            .reason
            .as_deref()
            .is_some_and(|r| r.contains("custom-rust-analyzer"))
    );

    let multi_env = BuildEnv {
        index_source: IndexSource::RustAnalyzer,
        target_multi: Some(vec!["a".into(), "b".into()]),
        ..BuildEnv::default()
    };
    let (_, rep_multi) = compiler
        .collect(&multi_env, Some("rust-analyzer"), true, false, &none)
        .mir;
    assert_eq!(rep_multi.status, MirCollectionStatus::Unavailable);
    assert!(
        rep_multi
            .reason
            .as_deref()
            .is_some_and(|r| r.contains("multi-target"))
    );
}

#[test]
fn direct_rustc_unwraps_outer_cache_wrapper() {
    let args: Vec<OsString> = ["rustc.exe", "--crate-name", "foo"]
        .into_iter()
        .map(OsString::from)
        .collect();
    let (prog, rest) = direct_rustc(OsStr::new("sccache.exe"), &args);
    assert_eq!(prog, OsStr::new("rustc.exe"));
    assert_eq!(rest, &args[1..]);

    let plain: Vec<OsString> = ["--crate-name", "foo"]
        .into_iter()
        .map(OsString::from)
        .collect();
    let (prog, rest) = direct_rustc(OsStr::new("rustc.exe"), &plain);
    assert_eq!(prog, OsStr::new("rustc.exe"));
    assert_eq!(rest, plain.as_slice());
}

#[test]
fn line_tables_and_dep_opt_level_keep_single_pass_and_build_dir_finds_bin_ir() {
    let temp = TempDirGuard::new("atlas-build-env-compat").unwrap();
    let root = temp.path();
    fs::write(
        root.join("Cargo.toml"),
        concat!(
            "[package]\nname='sample'\nversion='0.1.0'\nedition='2024'\n",
            "[workspace]\n",
            "[profile.dev]\ndebug='line-tables-only'\n",
            "[profile.dev.package.'*']\nopt-level=2\ndebug=false\n",
        ),
    )
    .unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/lib.rs"), "pub fn leaf() -> usize { 1 }\n").unwrap();
    fs::write(
        root.join("src/main.rs"),
        "fn main() { let _ = sample::leaf(); }\n",
    )
    .unwrap();
    let build_dir = root.join("custom-build-dir");
    fs::create_dir(root.join(".cargo")).unwrap();
    fs::write(
        root.join(".cargo/config.toml"),
        format!(
            "[build]\nbuild-dir = \"{}\"\n",
            build_dir.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();
    let (workspace, metadata) = Workspace::load_with_metadata(root).unwrap();
    let config = Config::default();
    let features = Features::default();
    let compiler = Compiler {
        dir: root,
        workspace: &workspace,
        config: &config,
        features: &features,
        target_dir: None,
    };
    let host = crate::scip_cache::rustc_for_ra(root, "rust-analyzer", &["-vV"])
        .unwrap()
        .lines()
        .find_map(|s| s.strip_prefix("host: "))
        .unwrap()
        .to_owned();
    let env = BuildEnv {
        index_source: IndexSource::RustAnalyzer,
        target_triple: Some(host),
        ..Default::default()
    };
    let collected = compiler.collect(&env, Some("rust-analyzer"), true, false, &metadata);
    assert_eq!(collected.times[0].0, "MIR + LLVM IR");
    assert_eq!(collected.mir.0.len(), 2);
    let ir = collected.ir.expect("LLVM IR collected under build-dir");
    assert!(
        ir.complete,
        "expected complete IR for lib+bin under build-dir"
    );
    assert_eq!(ir.files.len(), 2);
    assert!(
        ir.files.iter().all(|p| p.starts_with(&build_dir)),
        "expected IR files inside custom build-dir: {:?}",
        ir.files
    );
}
