use crate::ctx::{Guard, Site, SiteCond, module_dir, path_at, target_of};
use crate::defs::{Def, Role};
use crate::index::{Pos, Range};
use crate::modules::test_module_dir;
use crate::records::build_edges;
use crate::report::{BuildReport, ratio};
use crate::symbol::Symbol;
use crate::{cfg, source, workspace};
use atlas_model::schema::{Confidence, EdgeKind};

#[test]
fn out_of_line_test_modules() {
    assert_eq!(
        test_module_dir("src/a/b.rs", "tests", None),
        "src/a/b/tests"
    );
    assert_eq!(
        test_module_dir("src/a/mod.rs", "tests", None),
        "src/a/tests"
    );
    assert_eq!(test_module_dir("src/lib.rs", "t", None), "src/t");
    assert_eq!(test_module_dir("lib.rs", "t", None), "t");
    assert_eq!(test_module_dir("src/a.rs", "x", Some("t/x.rs")), "src/t/x");
}

#[test]
fn targets_and_paths() {
    assert_eq!(module_dir("crates/uv/src/lib.rs"), "crates/uv/src/");
    assert_eq!(
        module_dir("crates/uv/src/bin/uv.rs"),
        "crates/uv/src/bin/uv/"
    );
    assert_eq!(module_dir("main.rs"), "");
    let t = |name: &str, kind: &str, src: &str| workspace::Target {
        name: name.into(),
        kind: vec![kind.into()],
        src_path: src.into(),
        optional_feature: false,
        required_features: Vec::new(),
    };
    let p = workspace::Package {
        name: "uv".into(),
        dir: "crates/uv".into(),
        description: None,
        targets: vec![
            t("uv", "lib", "crates/uv/src/lib.rs"),
            t("uv", "bin", "crates/uv/src/bin/uv.rs"),
            t("uvx", "bin", "crates/uv/src/bin/uvx.rs"),
        ],
        deps: None,
        dev_deps: None,
        features: None,
        dep_edges: None,
    };
    assert_eq!(target_of(&p, "crates/uv/src/bin/uv.rs"), Some(1));
    assert_eq!(target_of(&p, "crates/uv/src/bin/uvx/util.rs"), Some(2));
    assert_eq!(target_of(&p, "crates/uv/src/commands/mod.rs"), Some(0));
    // src/main.rs next to src/lib.rs: the modules under src/ could be either's
    let both = workspace::Package {
        targets: vec![t("a", "lib", "src/lib.rs"), t("a", "bin", "src/main.rs")],
        ..p
    };
    assert_eq!(target_of(&both, "src/main.rs"), Some(1));
    assert_eq!(target_of(&both, "src/cli.rs"), None);
    assert_eq!(
        path_at("    uv_main(args)", 4),
        Some(("uv_main", "uv_main"))
    );
    assert_eq!(
        path_at("    ::uv::cli :: main(args)", 17),
        Some(("uv", "main"))
    );
    assert_eq!(path_at("x = Box::pin(f())", 13), Some(("f", "f")));
}

#[test]
fn ratios() {
    assert_eq!(ratio(35, 3220), 0.0109);
    assert_eq!(ratio(1, 3), 0.3333);
    assert_eq!(ratio(0, 0), 0.0);
}

fn make_def(name: &str) -> Def {
    Def {
        symbol: format!("rust-analyzer cargo demo 0.1.0 {name}().").into(),
        sym: Symbol::parse(&format!("rust-analyzer cargo demo 0.1.0 {name}().")).unwrap(),
        doc: 0,
        at: Pos { line: 0, col: 0 },
        range: Range {
            start: Pos { line: 0, col: 0 },
            end: Pos { line: 1, col: 0 },
        },
        item: source::Item {
            line: 1,
            code: format!("fn {name}() {{}}"),
            attrs: String::new(),
        },
        role: Role::Graph,
        integration: false,
        cfg: cfg::CfgExpr::True,
    }
}

#[test]
fn build_edges_cond_corners_and_field_preservation() {
    let cond = |label: &str, full: Option<&str>| {
        Some(vec![Guard {
            label: label.into(),
            full: full.map(String::from),
        }])
    };
    let site = |to: usize, kind: EdgeKind, c: Option<SiteCond>, via: Option<&str>, inf| Site {
        to,
        kind,
        cond: c,
        via: via.map(String::from),
        inferred: inf,
        site: None,
    };

    let names = [
        "caller",
        "first_meta",
        "three_sites",
        "long_distinct",
        "elided_vs_if",
    ];
    let defs: Vec<Def> = names.iter().map(|n| make_def(n)).collect();
    let ids: Vec<String> = names.iter().map(|n| format!("demo::{n}")).collect();
    let graph: Vec<usize> = (0..defs.len()).collect();
    let clipped = "[shared_long_condition_prefix_exceeding_sixty_characters_00…";

    let mut out: Vec<Vec<Site>> = vec![Vec::new(); defs.len()];
    out[0] = vec![
        // Each kind keeps its own condition and representative evidence.
        site(1, EdgeKind::Dyn, cond("[left]", None), Some("via-1"), true),
        site(
            1,
            EdgeKind::Call,
            cond("[right]", None),
            Some("via-2"),
            false,
        ),
        site(
            1,
            EdgeKind::Call,
            cond("[right]", None),
            Some("indirect"),
            true,
        ),
        // Sticky omission across 3 sites ([a], [b], [a])
        site(2, EdgeKind::Call, cond("[a]", None), None, false),
        site(2, EdgeKind::Call, cond("[b]", None), None, false),
        site(2, EdgeKind::Call, cond("[a]", None), None, false),
        // Distinct source guards would clip to the same display prefix
        site(
            3,
            EdgeKind::Call,
            cond(&format!("{clipped}left]"), None),
            None,
            false,
        ),
        site(
            3,
            EdgeKind::Call,
            cond(&format!("{clipped}right]"), None),
            None,
            false,
        ),
        // Elided long-scrutinee match arm vs `if` with identical display label
        site(
            4,
            EdgeKind::Call,
            cond("[flag]", Some("[long_scrutinee_expr = flag]")),
            None,
            false,
        ),
        site(4, EdgeKind::Call, cond("[flag]", None), None, false),
    ];

    let mut report = BuildReport::default();
    let (edges, incoming) = build_edges(&defs, &ids, &graph, &out, &mut report);

    assert_eq!(
        edges.iter().map(|e| e.to.as_str()).collect::<Vec<_>>(),
        [
            "demo::first_meta",
            "demo::first_meta",
            "demo::three_sites",
            "demo::long_distinct",
            "demo::elided_vs_if"
        ]
    );
    assert_eq!(incoming, [0, 2, 1, 1, 1]);
    assert_eq!(report.inferred_edges, 1);
    assert_eq!(report.edges.get("dyn"), Some(&1));
    assert_eq!(report.edges.get("call"), Some(&4));
    assert_eq!(edges[0].kind, EdgeKind::Dyn);
    assert_eq!(edges[0].via.as_deref(), Some("via-1"));
    assert_eq!(edges[0].conf, Some(Confidence::Inferred));
    assert_eq!(edges[0].ctx, None);
    assert_eq!(edges[0].cond.as_deref(), Some("[left]"));
    assert_eq!(edges[1].cond.as_deref(), Some("[right]"));
    assert_eq!(edges[1].via.as_deref(), Some("via-2"));
    assert_eq!(edges[1].conf, None);
    assert!(edges[2..].iter().all(|e| e.cond.is_none()));
}
