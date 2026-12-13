//! Regression tests for D2 (dev-feature / `#[cfg(...)]` filtering and per-program product dyn
//! candidate scoping) and D5 (`BuildConditions` report provenance).
use atlas_common::config::{Config, IndexConfig};
use atlas_extract::cfg::TargetCfg;
use atlas_extract::conditions::{BuildEnv, ConditionStatus, IndexSource, RequestSource};
use atlas_extract::index::{Def, Document, Index, Info, Kind, Pos, Range, Ref, Sym};
use atlas_extract::workspace::Workspace;
use atlas_extract::{BuildReport, Input};
use atlas_model::schema::{Atlas, BaseCommit, EdgeKind, Repo};
use pretty_assertions::assert_eq;
use std::collections::HashMap;

const CORE_LIB: &str = r#"pub trait Store {
    fn load(&self);
}

pub struct RealStore;

impl Store for RealStore {
    fn load(&self) {
        prod_leaf();
    }
}

pub fn prod_leaf() {}

pub fn dispatch(s: &dyn Store) {
    #[cfg(not(feature = "extra-prod"))]
    s.load();
}

#[cfg(any(test, feature = "sim-fakes"))]
pub mod fakes;
#[cfg(test)]
#[path = "fakes.rs"]
mod test_alias;

#[cfg(feature = "sim-fakes")]
#[path = "custom_mocks/alt.rs"]
pub mod alt_mocks;

#[cfg(feature = "sim-fakes")]
pub mod inline_parent {
    pub mod child_file;
}

pub mod file_gated;

#[cfg(feature = "sim-fakes")]
pub mod inline_outer {
    #[cfg(not(feature = "disable_mocks"))]
    pub mod inner {
        pub struct InlineFake;
        impl super::super::Store for InlineFake {
            fn load(&self) {
                inline_fake_leaf();
            }
        }
        pub fn inline_fake_leaf() {}
    }
}

pub struct ImplFake;

#[cfg(all(any(test, feature = "sim-fakes"), not(feature = "disable_mocks")))]
impl Store for ImplFake {
    fn load(&self) {
        impl_fake_leaf();
    }
}

pub fn impl_fake_leaf() {}

pub struct ExtraProdStore;

#[cfg(feature = "extra-prod")]
impl Store for ExtraProdStore {
    fn load(&self) {
        extra_prod_leaf();
    }
}

#[cfg(feature = "extra-prod")]
pub fn extra_prod_leaf() {}

pub struct UnixFake;

#[cfg(all(unix, feature = "sim-fakes"))]
impl Store for UnixFake {
    fn load(&self) {}
}

#[cfg(test)]
mod tests {
    #[test]
    fn unit_through_fakes() {
        crate::fakes::drive_prod(&crate::RealStore);
    }
}
"#;

const CORE_FAKES_MOD: &str = r#"pub mod deep;

pub fn drive_prod(s: &dyn crate::Store) {
    crate::dispatch(s);
}
"#;

const CORE_FAKES_DEEP: &str = r#"pub struct DeepFake;

impl crate::Store for DeepFake {
    fn load(&self) {
        deep_fake_leaf();
    }
}

pub fn deep_fake_leaf() {}
"#;

const CORE_ALT_MOCK: &str = r#"pub struct PathFake;

impl crate::Store for PathFake {
    fn load(&self) {}
}
"#;

const CORE_INLINE_CHILD: &str = r#"pub struct InlineChildFake;

impl crate::Store for InlineChildFake {
    fn load(&self) {}
}
"#;

const CORE_FILE_GATED: &str = r#"#![cfg(feature = "sim-fakes")]

pub struct FileGatedFake;

impl crate::Store for FileGatedFake {
    fn load(&self) {}
}
"#;

const APP_MAIN: &str = r#"pub fn main() {
    app_call(&core::RealStore);
}

pub fn app_call(s: &dyn core::Store) {
    s.load();
}
"#;

const ADMIN_MAIN: &str = r#"pub fn main() {
    admin_call(&core::ExtraProdStore);
}

pub fn admin_call(s: &dyn core::Store) {
    s.load();
}
"#;

const TESTKIT_LIB: &str = r#"pub fn kit_drive(s: &dyn core::Store) {
    core::dispatch(s);
}
"#;

fn find_pos(src: &str, needle: &str) -> Pos {
    let idx = src
        .find(needle)
        .unwrap_or_else(|| panic!("needle not found: {needle}"));
    let prefix = &src[..idx];
    let line = prefix.bytes().filter(|&b| b == b'\n').count() as u32;
    let col = prefix
        .rsplit_once('\n')
        .map_or(prefix.len(), |(_, tail)| tail.len()) as u32;
    Pos { line, col }
}

fn item_range(src: &str, start_needle: &str) -> Range {
    let start_idx = src
        .find(start_needle)
        .unwrap_or_else(|| panic!("start not found: {start_needle}"));
    let mut depth = 0i32;
    let mut seen_open = false;
    let mut end_idx = src.len();
    for (off, ch) in src[start_idx..].char_indices() {
        if ch == '{' {
            depth += 1;
            seen_open = true;
        } else if ch == '}' {
            depth -= 1;
            if seen_open && depth == 0 {
                end_idx = start_idx + off + 1;
                break;
            }
        }
    }
    let to_pos = |i: usize| {
        let prefix = &src[..i];
        let line = prefix.bytes().filter(|&b| b == b'\n').count() as u32;
        let col = prefix
            .rsplit_once('\n')
            .map_or(prefix.len(), |(_, tail)| tail.len()) as u32;
        Pos { line, col }
    };
    Range {
        start: to_pos(start_idx),
        end: to_pos(end_idx),
    }
}

fn fn_def(
    src: &str,
    sym: &str,
    start_needle: &str,
    name_needle: &str,
    kind: Kind,
    symbols: &mut HashMap<Sym, Info>,
) -> Def {
    let range = item_range(src, start_needle);
    let start_idx = src.find(start_needle).unwrap();
    let rel_name = src[start_idx..]
        .find(name_needle)
        .unwrap_or_else(|| panic!("name {name_needle} after {start_needle}"));
    let abs_idx = start_idx + rel_name;
    let prefix = &src[..abs_idx];
    let line = prefix.bytes().filter(|&b| b == b'\n').count() as u32;
    let col = prefix
        .rsplit_once('\n')
        .map_or(prefix.len(), |(_, tail)| tail.len()) as u32;
    let sym_arc: Sym = sym.into();
    symbols.insert(
        sym_arc.clone(),
        Info {
            kind,
            doc: None,
            sig: None,
        },
    );
    Def {
        symbol: sym_arc,
        at: Pos { line, col },
        range,
    }
}

fn make_input() -> (Index, Workspace) {
    let ws_json = r#"{
        "workspace_root": "/w",
        "packages": [
            {
                "name": "core",
                "manifest_path": "/w/crates/core/Cargo.toml",
                "description": null,
                "features": {
                    "sim-fakes": [],
                    "disable_mocks": [],
                    "extra-prod": []
                },
                "targets": [
                    {"name": "core", "kind": ["lib"], "src_path": "/w/crates/core/src/lib.rs"}
                ],
                "dependencies": [
                    {"name": "core", "kind": "dev", "features": ["sim-fakes"], "uses_default_features": true}
                ]
            },
            {
                "name": "app",
                "manifest_path": "/w/crates/app/Cargo.toml",
                "description": null,
                "features": {},
                "targets": [
                    {"name": "app", "kind": ["bin"], "src_path": "/w/crates/app/src/main.rs"}
                ],
                "dependencies": [
                    {"name": "core", "kind": null, "features": [], "uses_default_features": true},
                    {"name": "core", "kind": "dev", "features": ["sim-fakes"], "uses_default_features": true},
                    {"name": "testkit", "kind": "dev", "features": [], "uses_default_features": true}
                ]
            },
            {
                "name": "admin",
                "manifest_path": "/w/crates/admin/Cargo.toml",
                "description": null,
                "features": {},
                "targets": [
                    {"name": "admin", "kind": ["bin"], "src_path": "/w/crates/admin/src/main.rs"}
                ],
                "dependencies": [
                    {"name": "core", "kind": null, "features": ["extra-prod"], "uses_default_features": true}
                ]
            },
            {
                "name": "testkit",
                "manifest_path": "/w/crates/testkit/Cargo.toml",
                "description": null,
                "features": {},
                "targets": [
                    {"name": "testkit", "kind": ["lib"], "src_path": "/w/crates/testkit/src/lib.rs"}
                ],
                "dependencies": [
                    {"name": "core", "kind": null, "features": ["sim-fakes"], "uses_default_features": true}
                ]
            }
        ]
    }"#;
    let ws = Workspace::from_metadata(ws_json).expect("workspace");

    let mut symbols: HashMap<Sym, Info> = HashMap::new();
    symbols.insert(
        "rust-analyzer cargo core 0.1.0 Store#".into(),
        Info {
            kind: Kind::Trait,
            doc: None,
            sig: None,
        },
    );
    let s_trait_load = "rust-analyzer cargo core 0.1.0 Store#load().";
    symbols.insert(
        s_trait_load.into(),
        Info {
            kind: Kind::Method,
            doc: None,
            sig: None,
        },
    );
    let s_real_load = "rust-analyzer cargo core 0.1.0 impl#[RealStore][Store]load().";
    let s_prod_leaf = "rust-analyzer cargo core 0.1.0 prod_leaf().";
    let s_dispatch = "rust-analyzer cargo core 0.1.0 dispatch().";
    let s_inline_load =
        "rust-analyzer cargo core 0.1.0 inline_outer/inner/impl#[InlineFake][Store]load().";
    let s_inline_leaf = "rust-analyzer cargo core 0.1.0 inline_outer/inner/inline_fake_leaf().";
    let s_impl_fake_load = "rust-analyzer cargo core 0.1.0 impl#[ImplFake][Store]load().";
    let s_impl_fake_leaf = "rust-analyzer cargo core 0.1.0 impl_fake_leaf().";
    let s_extra_load = "rust-analyzer cargo core 0.1.0 impl#[ExtraProdStore][Store]load().";
    let s_extra_leaf = "rust-analyzer cargo core 0.1.0 extra_prod_leaf().";
    let s_unix_load = "rust-analyzer cargo core 0.1.0 impl#[UnixFake][Store]load().";
    let s_unit_test = "rust-analyzer cargo core 0.1.0 tests/unit_through_fakes().";
    let s_drive_prod = "rust-analyzer cargo core 0.1.0 fakes/drive_prod().";
    let s_deep_load = "rust-analyzer cargo core 0.1.0 fakes/deep/impl#[DeepFake][Store]load().";
    let s_deep_leaf = "rust-analyzer cargo core 0.1.0 fakes/deep/deep_fake_leaf().";
    let s_path_load = "rust-analyzer cargo core 0.1.0 alt_mocks/impl#[PathFake][Store]load().";
    let s_inline_child_load = "rust-analyzer cargo core 0.1.0 inline_parent/child_file/impl#[InlineChildFake][Store]load().";
    let s_file_gated_load =
        "rust-analyzer cargo core 0.1.0 file_gated/impl#[FileGatedFake][Store]load().";
    let s_app_main = "rust-analyzer cargo app 0.1.0 main().";
    let s_app_call = "rust-analyzer cargo app 0.1.0 app_call().";
    let s_admin_main = "rust-analyzer cargo admin 0.1.0 main().";
    let s_admin_call = "rust-analyzer cargo admin 0.1.0 admin_call().";
    let s_kit_drive = "rust-analyzer cargo testkit 0.1.0 kit_drive().";

    let core_defs = vec![
        fn_def(
            CORE_LIB,
            s_real_load,
            "    fn load(&self) {\n        prod_leaf();",
            "load",
            Kind::Method,
            &mut symbols,
        ),
        fn_def(
            CORE_LIB,
            s_prod_leaf,
            "pub fn prod_leaf() {}",
            "prod_leaf",
            Kind::Function,
            &mut symbols,
        ),
        fn_def(
            CORE_LIB,
            s_dispatch,
            "pub fn dispatch(s: &dyn Store)",
            "dispatch",
            Kind::Function,
            &mut symbols,
        ),
        fn_def(
            CORE_LIB,
            s_inline_load,
            "            fn load(&self) {\n                inline_fake_leaf();",
            "load",
            Kind::Method,
            &mut symbols,
        ),
        fn_def(
            CORE_LIB,
            s_inline_leaf,
            "pub fn inline_fake_leaf() {}",
            "inline_fake_leaf",
            Kind::Function,
            &mut symbols,
        ),
        fn_def(
            CORE_LIB,
            s_impl_fake_load,
            "    fn load(&self) {\n        impl_fake_leaf();",
            "load",
            Kind::Method,
            &mut symbols,
        ),
        fn_def(
            CORE_LIB,
            s_impl_fake_leaf,
            "pub fn impl_fake_leaf() {}",
            "impl_fake_leaf",
            Kind::Function,
            &mut symbols,
        ),
        fn_def(
            CORE_LIB,
            s_extra_load,
            "    fn load(&self) {\n        extra_prod_leaf();",
            "load",
            Kind::Method,
            &mut symbols,
        ),
        fn_def(
            CORE_LIB,
            s_extra_leaf,
            "pub fn extra_prod_leaf() {}",
            "extra_prod_leaf",
            Kind::Function,
            &mut symbols,
        ),
        fn_def(
            CORE_LIB,
            s_unix_load,
            "    fn load(&self) {}",
            "load",
            Kind::Method,
            &mut symbols,
        ),
        fn_def(
            CORE_LIB,
            s_unit_test,
            "    #[test]\n    fn unit_through_fakes()",
            "unit_through_fakes",
            Kind::Function,
            &mut symbols,
        ),
    ];
    let mut core_refs = vec![
        Ref {
            symbol: s_prod_leaf.into(),
            at: find_pos(CORE_LIB, "prod_leaf();"),
        },
        Ref {
            symbol: s_trait_load.into(),
            at: find_pos(CORE_LIB, "load();"),
        },
        Ref {
            symbol: s_inline_leaf.into(),
            at: find_pos(CORE_LIB, "inline_fake_leaf();"),
        },
        Ref {
            symbol: s_impl_fake_leaf.into(),
            at: find_pos(CORE_LIB, "impl_fake_leaf();"),
        },
        Ref {
            symbol: s_extra_leaf.into(),
            at: find_pos(CORE_LIB, "extra_prod_leaf();"),
        },
        Ref {
            symbol: s_drive_prod.into(),
            at: find_pos(CORE_LIB, "drive_prod(&crate::RealStore)"),
        },
    ];
    core_refs.sort_by_key(|r| r.at);

    let fakes_mod_defs = vec![fn_def(
        CORE_FAKES_MOD,
        s_drive_prod,
        "pub fn drive_prod",
        "drive_prod",
        Kind::Function,
        &mut symbols,
    )];
    let fakes_mod_refs = vec![Ref {
        symbol: s_dispatch.into(),
        at: find_pos(CORE_FAKES_MOD, "dispatch(s)"),
    }];

    let fakes_deep_defs = vec![
        fn_def(
            CORE_FAKES_DEEP,
            s_deep_load,
            "    fn load(&self)",
            "load",
            Kind::Method,
            &mut symbols,
        ),
        fn_def(
            CORE_FAKES_DEEP,
            s_deep_leaf,
            "pub fn deep_fake_leaf() {}",
            "deep_fake_leaf",
            Kind::Function,
            &mut symbols,
        ),
    ];
    let fakes_deep_refs = vec![Ref {
        symbol: s_deep_leaf.into(),
        at: find_pos(CORE_FAKES_DEEP, "deep_fake_leaf();"),
    }];
    let alt_mock_defs = vec![fn_def(
        CORE_ALT_MOCK,
        s_path_load,
        "    fn load(&self) {}",
        "load",
        Kind::Method,
        &mut symbols,
    )];
    let inline_child_defs = vec![fn_def(
        CORE_INLINE_CHILD,
        s_inline_child_load,
        "    fn load(&self) {}",
        "load",
        Kind::Method,
        &mut symbols,
    )];
    let file_gated_defs = vec![fn_def(
        CORE_FILE_GATED,
        s_file_gated_load,
        "    fn load(&self) {}",
        "load",
        Kind::Method,
        &mut symbols,
    )];

    let app_defs = vec![
        fn_def(
            APP_MAIN,
            s_app_main,
            "pub fn main()",
            "main",
            Kind::Function,
            &mut symbols,
        ),
        fn_def(
            APP_MAIN,
            s_app_call,
            "pub fn app_call",
            "app_call",
            Kind::Function,
            &mut symbols,
        ),
    ];
    let mut app_refs = vec![
        Ref {
            symbol: s_app_call.into(),
            at: find_pos(APP_MAIN, "app_call(&core::RealStore)"),
        },
        Ref {
            symbol: s_trait_load.into(),
            at: find_pos(APP_MAIN, "s.load();"),
        },
    ];
    app_refs.sort_by_key(|r| r.at);

    let admin_defs = vec![
        fn_def(
            ADMIN_MAIN,
            s_admin_main,
            "pub fn main()",
            "main",
            Kind::Function,
            &mut symbols,
        ),
        fn_def(
            ADMIN_MAIN,
            s_admin_call,
            "pub fn admin_call",
            "admin_call",
            Kind::Function,
            &mut symbols,
        ),
    ];
    let mut admin_refs = vec![
        Ref {
            symbol: s_admin_call.into(),
            at: find_pos(ADMIN_MAIN, "admin_call(&core::ExtraProdStore)"),
        },
        Ref {
            symbol: s_trait_load.into(),
            at: find_pos(ADMIN_MAIN, "s.load();"),
        },
    ];
    admin_refs.sort_by_key(|r| r.at);

    let testkit_defs = vec![fn_def(
        TESTKIT_LIB,
        s_kit_drive,
        "pub fn kit_drive",
        "kit_drive",
        Kind::Function,
        &mut symbols,
    )];
    let testkit_refs = vec![Ref {
        symbol: s_dispatch.into(),
        at: find_pos(TESTKIT_LIB, "dispatch(s)"),
    }];

    let doc = |path: &str, defs: Vec<Def>, refs: Vec<Ref>| Document {
        path: path.into(),
        defs,
        refs,
        locals: Vec::new(),
        local_occ: Vec::new(),
        local_info: HashMap::new(),
    };
    let mut documents = vec![
        doc("crates/core/src/lib.rs", core_defs, core_refs),
        doc("crates/core/src/fakes.rs", fakes_mod_defs, fakes_mod_refs),
        doc(
            "crates/core/src/fakes/deep.rs",
            fakes_deep_defs,
            fakes_deep_refs,
        ),
        doc(
            "crates/core/src/custom_mocks/alt.rs",
            alt_mock_defs,
            Vec::new(),
        ),
        doc(
            "crates/core/src/inline_parent/child_file.rs",
            inline_child_defs,
            Vec::new(),
        ),
        doc("crates/core/src/file_gated.rs", file_gated_defs, Vec::new()),
        doc("crates/app/src/main.rs", app_defs, app_refs),
        doc("crates/admin/src/main.rs", admin_defs, admin_refs),
        doc("crates/testkit/src/lib.rs", testkit_defs, testkit_refs),
    ];
    documents.sort_by(|a, b| a.path.cmp(&b.path));
    (Index { documents, symbols }, ws)
}

fn run_with(config: &Config, env: &BuildEnv) -> (Atlas, BuildReport) {
    let (index, ws) = make_input();
    let read = |p: &str| {
        Some(
            match p {
                "crates/core/src/lib.rs" => CORE_LIB,
                "crates/core/src/fakes.rs" => CORE_FAKES_MOD,
                "crates/core/src/fakes/deep.rs" => CORE_FAKES_DEEP,
                "crates/core/src/custom_mocks/alt.rs" => CORE_ALT_MOCK,
                "crates/core/src/inline_parent/child_file.rs" => CORE_INLINE_CHILD,
                "crates/core/src/file_gated.rs" => CORE_FILE_GATED,
                "crates/app/src/main.rs" => APP_MAIN,
                "crates/admin/src/main.rs" => ADMIN_MAIN,
                "crates/testkit/src/lib.rs" => TESTKIT_LIB,
                _ => return None,
            }
            .to_string(),
        )
    };
    atlas_extract::extract_with_conditions(
        &Input {
            index: &index,
            workspace: &ws,
            read: &read,
            repo: Repo {
                name: "feat-demo".into(),
                badge: None,
                example: None,
                version: None,
                lang: None,
                library: None,
            },
            commit: BaseCommit {
                sha: "0000000".into(),
                title: None,
                pr: None,
                merged_at: None,
            },
            config,
        },
        env,
    )
}

fn dyn_targets<'a>(atlas: &'a Atlas, from: &str) -> Vec<&'a str> {
    let mut out: Vec<&str> = atlas
        .base
        .edges
        .iter()
        .filter(|e| e.from == from && e.kind == EdgeKind::Dyn)
        .map(|e| e.to.as_str())
        .collect();
    out.sort();
    out
}

#[test]
fn dev_only_feature_impls_are_excluded_by_default_and_re_enabled_explicitly() {
    let win = TargetCfg::from_rustc_print_cfg("windows\ntarget_os=\"windows\"\n");
    let win_env = BuildEnv {
        index_source: IndexSource::RustAnalyzer,
        requested_source: RequestSource::Default,
        rust_analyzer_command: Some("rust-analyzer".into()),
        rust_analyzer_version: Some("rust-analyzer 1.99.1".into()),
        scip_cache_hit: Some(false),
        target_triple: Some("x86_64-pc-windows-msvc".into()),
        target_source: Some("rustc -vV".into()),
        target_multi: None,
        target_cfg: Some(win.clone()),
        cfg_source: Some("rustc --print=cfg".into()),
    };

    // 1. Default product build on Windows: dev-only `sim-fakes` is NOT active in product builds.
    let (atlas, report) = run_with(&Config::default(), &win_env);
    let fn_ids: Vec<&str> = atlas.base.functions.iter().map(|f| f.id.as_str()).collect();
    assert!(fn_ids.contains(&"core::<RealStore as Store>::load"));
    assert!(fn_ids.contains(&"core::<ExtraProdStore as Store>::load"));
    for fake in [
        "core::fakes::deep::<DeepFake as Store>::load",
        "core::fakes::deep::deep_fake_leaf",
        "core::alt_mocks::<PathFake as Store>::load",
        "core::inline_parent::child_file::<InlineChildFake as Store>::load",
        "core::file_gated::<FileGatedFake as Store>::load",
        "core::inline_outer::inner::<InlineFake as Store>::load",
        "core::inline_outer::inner::inline_fake_leaf",
        "core::<ImplFake as Store>::load",
        "core::<UnixFake as Store>::load",
    ] {
        assert!(!fn_ids.contains(&fake), "unexpected dev-only fn: {fake}");
    }

    // Per-program product dyn scoping:
    // - `app::app_call` does NOT enable `core/extra-prod` -> only reaches `RealStore`.
    // - `admin::admin_call` DOES enable `core/extra-prod` -> reaches both `RealStore` and
    //   `ExtraProdStore`.
    assert_eq!(
        dyn_targets(&atlas, "app::app_call"),
        ["core::<RealStore as Store>::load"]
    );
    assert_eq!(
        dyn_targets(&atlas, "admin::admin_call"),
        [
            "core::<ExtraProdStore as Store>::load",
            "core::<RealStore as Store>::load",
        ]
    );
    assert_eq!(
        dyn_targets(&atlas, "core::dispatch"),
        ["core::<RealStore as Store>::load"]
    );
    // Test entrypoint through `fakes::drive_prod` (now Role::TestOnly) still reaches `core::dispatch`.
    let unit = atlas
        .tests
        .as_deref()
        .unwrap_or_default()
        .iter()
        .find(|t| t.name == "tests::unit_through_fakes")
        .expect("unit test");
    assert_eq!(
        unit.entry.as_deref(),
        Some(&["core::dispatch".to_string()][..])
    );

    // D5 provenance check on default run.
    let cond = report.build_conditions.as_ref().expect("buildConditions");
    assert_eq!(cond.index_source, IndexSource::RustAnalyzer);
    assert_eq!(cond.requested.source, RequestSource::Default);
    assert_eq!(cond.rust_analyzer.status, ConditionStatus::Observed);
    assert_eq!(cond.target.status, ConditionStatus::Observed);
    assert_eq!(cond.cfg.status, ConditionStatus::Observed);
    assert_eq!(cond.workspace_features.status, ConditionStatus::Estimated);
    assert!(cond.requested_feature_estimate.is_none());
    assert!(cond.unknowns.is_empty(), "{:?}", cond.unknowns);
    let core_rep = cond
        .workspace_features
        .packages
        .iter()
        .find(|p| p.package == "core")
        .expect("core report");
    assert_eq!(core_rep.product_features, ["extra-prod"]);
    assert_eq!(core_rep.dev_features, ["extra-prod", "sim-fakes"]);
    assert_eq!(core_rep.dev_only_features, ["sim-fakes"]);

    // 2. Explicit `--features sim-fakes` on Windows: nested out-of-line, inline, and compound-cfg
    // fakes enter the product graph and dyn candidates; `unix` fake stays excluded on Windows.
    let cfg_sim = Config {
        index: Some(IndexConfig {
            features: vec!["sim-fakes".into()],
            all_features: false,
            no_default_features: false,
        }),
        ..Default::default()
    };
    let explicit_env = BuildEnv {
        requested_source: RequestSource::Cli,
        ..win_env.clone()
    };
    let (atlas_sim, report_sim) = run_with(&cfg_sim, &explicit_env);
    assert_eq!(
        dyn_targets(&atlas_sim, "app::app_call"),
        [
            "core::<ImplFake as Store>::load",
            "core::<RealStore as Store>::load",
            "core::alt_mocks::<PathFake as Store>::load",
            "core::fakes::deep::<DeepFake as Store>::load",
            "core::file_gated::<FileGatedFake as Store>::load",
            "core::inline_outer::inner::<InlineFake as Store>::load",
            "core::inline_parent::child_file::<InlineChildFake as Store>::load",
        ]
    );
    let cond_sim = report_sim.build_conditions.as_ref().unwrap();
    assert_eq!(cond_sim.requested.source, RequestSource::Cli);
    assert_eq!(cond_sim.requested.features, ["sim-fakes"]);
    let core_sim = cond_sim
        .workspace_features
        .packages
        .iter()
        .find(|p| p.package == "core")
        .unwrap();
    assert!(core_sim.dev_only_features.is_empty());

    // 3. Compound `not(feature = "disable_mocks")`: enabling both `sim-fakes` and `disable_mocks`
    // keeps `DeepFake` but excludes `InlineFake` and `ImplFake`.
    let cfg_disable = Config {
        index: Some(IndexConfig {
            features: vec!["sim-fakes".into(), "disable_mocks".into()],
            all_features: false,
            no_default_features: false,
        }),
        ..Default::default()
    };
    let (atlas_dis, _) = run_with(&cfg_disable, &explicit_env);
    assert_eq!(
        dyn_targets(&atlas_dis, "app::app_call"),
        [
            "core::<RealStore as Store>::load",
            "core::alt_mocks::<PathFake as Store>::load",
            "core::fakes::deep::<DeepFake as Store>::load",
            "core::file_gated::<FileGatedFake as Store>::load",
            "core::inline_parent::child_file::<InlineChildFake as Store>::load",
        ]
    );

    // 4. On Linux with `--features sim-fakes`, `all(unix, feature = "sim-fakes")` IS active.
    let linux = TargetCfg::from_rustc_print_cfg("unix\ntarget_os=\"linux\"\n");
    let linux_env = BuildEnv {
        target_triple: Some("x86_64-unknown-linux-gnu".into()),
        target_cfg: Some(linux),
        ..explicit_env
    };
    let (atlas_linux, _) = run_with(&cfg_sim, &linux_env);
    assert!(
        dyn_targets(&atlas_linux, "app::app_call").contains(&"core::<UnixFake as Store>::load")
    );
}

#[test]
fn nested_cfg_regression_scip_ignores_inactive_refs_and_keeps_test_entries() {
    let src = r#"
fn run() {
    #[cfg(unix)]
    fn pick() { inactive_local(); }
    #[cfg(windows)]
    fn pick() { active_local(); }
    pick();
    #[cfg(unix)]
    { inactive_block(); }
    #[cfg(windows)]
    { active_block(); }
    #[cfg(probe_unknown)]
    { unknown_block(); }
}

fn inactive_local() {}
fn active_local() {}
fn inactive_block() {}
fn active_block() {}
fn unknown_block() {}
fn active_in_tests() {}

#[cfg(unix)]
fn inactive_top() { inactive_local(); }

struct Widget;
impl Widget {
    #[cfg(unix)]
    fn inactive_method(&self) { inactive_local(); }
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "sim-fakes")]
    fn test_helper() { super::active_in_tests(); }

    #[test]
    fn test_entry() { test_helper(); }
}
"#;
    let (_, workspace) = make_input();
    let mut symbols = HashMap::new();
    let defs = [
        ("run", "fn run()"),
        ("pick", "fn pick() { active_local(); }"),
        ("inactive_local", "fn inactive_local()"),
        ("active_local", "fn active_local()"),
        ("inactive_block", "fn inactive_block()"),
        ("active_block", "fn active_block()"),
        ("unknown_block", "fn unknown_block()"),
        ("active_in_tests", "fn active_in_tests()"),
        ("tests/test_helper", "#[cfg(feature = \"sim-fakes\")]"),
        ("tests/test_entry", "#[test]"),
    ]
    .into_iter()
    .map(|(path, item)| {
        let name = path.rsplit('/').next().unwrap();
        fn_def(
            src,
            &format!("rust-analyzer cargo core 0.1.0 {path}()."),
            item,
            name,
            Kind::Function,
            &mut symbols,
        )
    })
    .collect();
    let mut refs: Vec<_> = [
        ("pick();", "pick"),
        ("inactive_local();", "inactive_local"),
        ("active_local();", "active_local"),
        ("inactive_block();", "inactive_block"),
        ("active_block();", "active_block"),
        ("unknown_block();", "unknown_block"),
        ("active_in_tests();", "active_in_tests"),
        ("test_helper();", "tests/test_helper"),
    ]
    .into_iter()
    .flat_map(|(needle, item)| {
        src.match_indices(needle).map(move |(byte, _)| Ref {
            symbol: format!("rust-analyzer cargo core 0.1.0 {item}().").into(),
            at: Pos {
                line: src[..byte].matches('\n').count() as u32,
                col: src[..byte].rsplit('\n').next().unwrap().len() as u32,
            },
        })
    })
    .collect();
    refs.sort_by_key(|r| r.at);
    let index = Index {
        symbols,
        documents: vec![Document {
            path: "crates/core/src/lib.rs".into(),
            defs,
            refs,
            locals: Vec::new(),
            local_occ: Vec::new(),
            local_info: HashMap::new(),
        }],
    };
    let (atlas, _) = atlas_extract::extract_with_conditions(
        &Input {
            index: &index,
            workspace: &workspace,
            read: &|p| (p == "crates/core/src/lib.rs").then(|| src.to_string()),
            repo: Repo {
                name: "feat-demo".into(),
                badge: None,
                example: None,
                version: None,
                lang: None,
                library: None,
            },
            commit: BaseCommit {
                sha: "0000000".into(),
                title: None,
                pr: None,
                merged_at: None,
            },
            config: &Config::default(),
        },
        &BuildEnv {
            target_cfg: Some(TargetCfg::from_rustc_print_cfg("windows\n")),
            ..BuildEnv::default()
        },
    );
    assert_eq!(
        atlas.tests.unwrap()[0].entry.as_deref(),
        Some(&["core::active_in_tests".to_string()][..])
    );
    let pairs: Vec<_> = atlas
        .base
        .edges
        .iter()
        .map(|e| (e.from.as_str(), e.to.as_str()))
        .collect();
    assert_eq!(
        pairs,
        [
            ("core::run", "core::pick"),
            ("core::run", "core::active_block"),
            ("core::run", "core::unknown_block"),
            ("core::pick", "core::active_local"),
        ]
    );
}
