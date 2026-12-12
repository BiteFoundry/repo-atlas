use super::*;

#[test]
fn dependencies_and_linkable_packages() {
    let pkg = |name: &str, deps: &str| {
        format!(
            r#"{{"name":"{name}","manifest_path":"/w/{name}/Cargo.toml","description":null,"targets":[],"dependencies":[{deps}]}}"#
        )
    };
    let dep = |name: &str, kind: &str| format!(r#"{{"name":"{name}","kind":{kind}}}"#);
    let json = format!(
        r#"{{"workspace_root":"/w","packages":[{},{},{},{}]}}"#,
        pkg("core", &dep("serde", "null")),
        pkg("driver", &dep("core", "null")),
        pkg(
            "app",
            &[dep("driver", "null"), dep("helper", "\"dev\"")].join(",")
        ),
        pkg("helper", &dep("core", "null")),
    );
    let ws = Workspace::from_metadata(&json).expect("metadata");
    let deps = |n: &str| {
        ws.packages
            .iter()
            .find(|p| p.name == n)
            .and_then(|p| p.deps.clone())
    };
    assert_eq!(deps("core"), Some(vec![]));
    assert_eq!(deps("app"), Some(vec!["driver".to_string()]));
    let l = ws.linkable().expect("known");
    // app holds driver and core; helper holds core; nothing holds driver and helper together
    assert!(l["driver"].contains("core") && l["core"].contains("helper"));
    assert!(!l["driver"].contains("helper") && !l["helper"].contains("app"));
    // a workspace file without dependencies: not known
    let mut old = ws.clone();
    old.packages[0].deps = None;
    assert!(old.linkable().is_none());
    assert!(old.dev_only_crates().is_empty());
    assert!(old.outside_workspace_crates().is_empty());
}

#[test]
fn dev_only_and_outside_workspace_crates() {
    let pkg = |name: &str, kinds: &[&str], deps: &str| {
        let targets = kinds
            .iter()
            .map(|k| {
                format!(r#"{{"name":"{name}","kind":["{k}"],"src_path":"/w/{name}/src/lib.rs"}}"#)
            })
            .collect::<Vec<_>>()
            .join(",");
        format!(
            r#"{{"name":"{name}","manifest_path":"/w/{name}/Cargo.toml","description":null,"targets":[{targets}],"dependencies":[{deps}]}}"#
        )
    };
    let dep = |name: &str, kind: &str| format!(r#"{{"name":"{name}","kind":{kind}}}"#);
    let json = format!(
        r#"{{"workspace_root":"/w","packages":[{},{},{},{},{},{}]}}"#,
        pkg("core", &["lib"], ""),
        pkg(
            "app",
            &["bin"],
            &[
                dep("core", "null"),
                dep("testkit", "\"dev\""),
                dep("daemon", "\"dev\""),
            ]
            .join(",")
        ),
        // daemon has a bin target so being a dev-dep of app does not make it dev-only
        pkg("daemon", &["lib", "bin"], &dep("core", "null")),
        // testkit is only used as a dev-dep; test-base is a normal dep of testkit only
        pkg(
            "testkit",
            &["lib"],
            &[dep("core", "null"), dep("test-base", "null")].join(",")
        ),
        pkg("test-base", &["lib"], ""),
        // outside-lib is not depended on by any workspace package and has no bin/cdylib/staticlib
        pkg("outside-lib", &["lib"], &dep("core", "null")),
    );
    let ws = Workspace::from_metadata(&json).expect("metadata");
    let app = ws.packages.iter().find(|p| p.name == "app").expect("app");
    assert_eq!(app.deps.as_deref(), Some(&["core".to_string()][..]));
    assert_eq!(
        app.dev_deps.as_deref(),
        Some(&["daemon".to_string(), "testkit".to_string()][..])
    );
    let dev_only: std::collections::BTreeSet<&str> = ws.dev_only_crates().into_iter().collect();
    assert_eq!(dev_only, ["test-base", "testkit"].into());
    let outside: std::collections::BTreeSet<&str> =
        ws.outside_workspace_crates().into_iter().collect();
    assert_eq!(outside, ["outside-lib"].into());

    // a pure-library workspace whose testkit depends back on the library: only testkit is dev-only
    let lib_ws = Workspace::from_metadata(&format!(
        r#"{{"workspace_root":"/w","packages":[{},{}]}}"#,
        pkg("mylib", &["lib"], &dep("mylib-testkit", "\"dev\"")),
        pkg("mylib-testkit", &["lib"], &dep("mylib", "null")),
    ))
    .expect("lib ws");
    assert_eq!(
        lib_ws.dev_only_crates().into_iter().collect::<Vec<_>>(),
        ["mylib-testkit"]
    );
    assert_eq!(
        lib_ws
            .outside_workspace_crates()
            .into_iter()
            .collect::<Vec<_>>(),
        ["mylib"]
    );

    // old workspace.json without dev_deps still deserializes and yields empty sets
    let old_json = r#"{"packages":[{"name":"a","dir":"a","targets":[{"name":"a","kind":["lib"],"src_path":"a/src/lib.rs"}],"deps":[]}]}"#;
    let old: Workspace = serde_json::from_str(old_json).expect("old json");
    assert_eq!(old.packages[0].dev_deps, None);
    assert!(old.dev_only_crates().is_empty());
    assert!(old.outside_workspace_crates().is_empty());
}

#[test]
fn optional_feature_targets() {
    let json = r#"{
            "workspace_root": "/w",
            "packages": [{
                "name": "app",
                "manifest_path": "/w/app/Cargo.toml",
                "description": null,
                "features": {
                    "default": ["a", "dep:serde", "other/x"],
                    "a": ["b"],
                    "b": ["a"],
                    "fixture": []
                },
                "targets": [
                    {"name": "plain", "kind": ["bin"], "src_path": "/w/app/src/main.rs"},
                    {"name": "on-by-default", "kind": ["bin"], "src_path": "/w/app/src/bin/on.rs", "required-features": ["b"]},
                    {"name": "test-fixture", "kind": ["bin"], "src_path": "/w/app/src/bin/fix.rs", "required-features": ["fixture"]},
                    {"name": "mixed", "kind": ["bin"], "src_path": "/w/app/src/bin/mix.rs", "required-features": ["b", "fixture"]}
                ],
                "dependencies": []
            }]
        }"#;
    let ws = Workspace::from_metadata(json).expect("metadata");
    let flags: Vec<(&str, bool)> = ws.packages[0]
        .targets
        .iter()
        .map(|t| (t.name.as_str(), t.optional_feature))
        .collect();
    assert_eq!(
        flags,
        [
            ("plain", false),
            ("on-by-default", false),
            ("test-fixture", true),
            ("mixed", true),
        ]
    );
    // default-false targets omit `optional_feature` when serialized, and old JSON still loads
    let plain_json = serde_json::to_string(&ws.packages[0].targets[0]).expect("ser");
    assert!(!plain_json.contains("optional_feature"));
    let old: Target =
        serde_json::from_str(r#"{"name":"x","kind":["bin"],"src_path":"src/main.rs"}"#)
            .expect("old target");
    assert!(!old.optional_feature);
    assert!(old.required_features.is_empty());
}

const PROGRAM_METADATA: &str = r#"{
            "workspace_root": "/w",
            "packages": [
                {
                    "name": "core",
                    "manifest_path": "/w/core/Cargo.toml",
                    "description": null,
                    "features": {
                        "default": ["base"],
                        "base": [],
                        "mock-support": [],
                        "admin-only": [],
                        "unix-extra": []
                    },
                    "targets": [{"name": "core", "kind": ["lib"], "src_path": "/w/core/src/lib.rs"}],
                    "dependencies": [
                        {"name": "core", "kind": "dev", "features": ["mock-support"], "uses_default_features": true}
                    ]
                },
                {
                    "name": "app",
                    "manifest_path": "/w/app/Cargo.toml",
                    "description": null,
                    "features": {},
                    "targets": [{"name": "app", "kind": ["bin"], "src_path": "/w/app/src/main.rs"}],
                    "dependencies": [
                        {"name": "core", "kind": null, "features": [], "uses_default_features": true},
                        {"name": "core", "kind": "dev", "features": ["mock-support"], "uses_default_features": true},
                        {"name": "testkit", "kind": "dev", "features": [], "uses_default_features": true},
                        {"name": "core", "kind": null, "features": ["unix-extra"], "uses_default_features": true, "target": "cfg(unix)"}
                    ]
                },
                {
                    "name": "admin",
                    "manifest_path": "/w/admin/Cargo.toml",
                    "description": null,
                    "features": {},
                    "targets": [{"name": "admin", "kind": ["bin"], "src_path": "/w/admin/src/main.rs"}],
                    "dependencies": [
                        {"name": "core", "kind": null, "features": ["admin-only"], "uses_default_features": true}
                    ]
                },
                {
                    "name": "testkit",
                    "manifest_path": "/w/testkit/Cargo.toml",
                    "description": null,
                    "features": {},
                    "targets": [{"name": "testkit", "kind": ["lib"], "src_path": "/w/testkit/src/lib.rs"}],
                    "dependencies": [
                        {"name": "core", "kind": null, "features": ["mock-support"], "uses_default_features": true}
                    ]
                }
            ]
        }"#;

#[test]
fn resolves_product_vs_dev_and_per_program_features() {
    let ws = Workspace::from_metadata(PROGRAM_METADATA).expect("metadata");
    let win = crate::cfg::TargetCfg::from_rustc_print_cfg("windows\ntarget_os=\"windows\"\n");

    let def = ws
        .resolve_features(
            &FeatureRequest::default(),
            Some(&win),
            Some("x86_64-pc-windows-msvc"),
        )
        .expect("resolved");
    // In product builds on Windows: `base`, `default`, and `admin-only` (from normal dep of
    // `admin`) are active on `core`; `mock-support` (dev dep and testkit's normal dep) and
    // `unix-extra` (cfg(unix) dep) are NOT active.
    assert_eq!(
        def.product["core"],
        ["admin-only", "base", "default"]
            .into_iter()
            .map(String::from)
            .collect()
    );
    // In dev/test builds on Windows: `mock-support` IS active.
    assert!(def.dev["core"].contains("mock-support"));
    assert!(!def.dev["core"].contains("unix-extra"));

    // Per-program: `app` does NOT have `admin-only` on `core`, whereas `admin` does.
    let app_prog = def.per_program.iter().find(|p| p.root == "app").unwrap();
    let admin_prog = def.per_program.iter().find(|p| p.root == "admin").unwrap();
    assert!(!app_prog.features["core"].contains("admin-only"));
    assert!(!app_prog.features["core"].contains("mock-support"));
    assert!(admin_prog.features["core"].contains("admin-only"));

    // Explicit `--features mock-support`: now active in product builds too.
    let explicit = ws
        .resolve_features(
            &FeatureRequest {
                features: vec!["mock-support".into()],
                all_features: false,
                no_default_features: false,
            },
            Some(&win),
            Some("x86_64-pc-windows-msvc"),
        )
        .expect("resolved");
    assert!(explicit.product["core"].contains("mock-support"));
    let app_explicit = explicit
        .per_program
        .iter()
        .find(|p| p.root == "app")
        .unwrap();
    assert!(app_explicit.features["core"].contains("mock-support"));

    // On Linux, `unix-extra` IS active in `app`'s product build.
    let linux = crate::cfg::TargetCfg::from_rustc_print_cfg("unix\ntarget_os=\"linux\"\n");
    let on_linux = ws
        .resolve_features(
            &FeatureRequest::default(),
            Some(&linux),
            Some("x86_64-unknown-linux-gnu"),
        )
        .expect("resolved");
    assert!(on_linux.product["core"].contains("unix-extra"));

    // Old workspace.json without feature metadata yields None.
    let old_json = r#"{"packages":[{"name":"a","dir":"a","targets":[{"name":"a","kind":["lib"],"src_path":"a/src/lib.rs"}],"deps":[]}]}"#;
    let old: Workspace = serde_json::from_str(old_json).expect("old");
    assert!(
        old.resolve_features(&FeatureRequest::default(), None, None)
            .is_none()
    );
}
