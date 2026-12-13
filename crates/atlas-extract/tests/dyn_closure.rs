//! Product callback dispatch with rustc 1.99.1 span MIR and rust-analyzer SCIP.
use atlas_common::config::Config;
use atlas_extract::{
    Input,
    implicit_drop::MirUnit,
    index::Index,
    workspace::{Package, Target, Workspace},
};
use atlas_model::schema::{BaseCommit, Confidence, EdgeKind, Repo};

#[test]
fn dyn_dispatch_requires_a_compiled_callback_invocation() {
    let mut index = Index::from_bytes(include_bytes!("fixtures/dyn_closure/index.scip")).unwrap();
    // Exercise the MIR path when the index has no reference at the inner call site.
    for doc in &mut index.documents {
        doc.refs.retain(|r| {
            !matches!(
                r.symbol.rsplit([' ', '/']).next(),
                Some(
                    "borrowed()."
                        | "consumed()."
                        | "ignored()."
                        | "forwarded()."
                        | "test_target()."
                )
            )
        });
    }
    let workspace = Workspace {
        packages: vec![Package {
            name: "dyn-closure-fixture".into(),
            targets: vec![Target {
                name: "dyn_closure_fixture".into(),
                kind: vec!["lib".into()],
                src_path: "src/lib.rs".into(),
                ..Default::default()
            }],
            ..Default::default()
        }],
    };
    let input = Input {
        index: &index,
        workspace: &workspace,
        read: &|path| {
            (path == "src/lib.rs")
                .then(|| include_str!("fixtures/dyn_closure/lib.rs.txt").to_owned())
        },
        config: &Config::default(),
        repo: Repo {
            name: "dyn-closure-fixture".into(),
            badge: None,
            example: None,
            version: None,
            lang: None,
            library: None,
        },
        commit: BaseCommit {
            sha: "fixture".into(),
            title: None,
            pr: None,
            merged_at: None,
        },
    };
    let unit = |text: &str| MirUnit {
        package: "dyn-closure-fixture".into(),
        target_name: "dyn_closure_fixture".into(),
        root_file: "src/lib.rs".into(),
        text: text.into(),
    };
    let product = include_str!("fixtures/dyn_closure/product.mir");
    let test_impl = include_str!("fixtures/dyn_closure/test-impl.mir");
    for mir in [vec![unit(product)], vec![unit(product), unit(test_impl)]] {
        let (atlas, _) = atlas_extract::extract_with_mir(&input, &Default::default(), &mir);
        let edge = |caller, callee| {
            atlas.base.edges.iter().find(|e| {
                e.from == format!("dyn_closure_fixture::{caller}")
                    && e.to == format!("dyn_closure_fixture::{callee}")
            })
        };
        for (caller, callee) in [
            ("borrow", "borrowed"),
            ("consume", "consumed"),
            ("generic", "records::forwarded"),
        ] {
            let e = edge(caller, callee).unwrap_or_else(|| panic!("missing {caller} -> {callee}"));
            assert_eq!(e.kind, EdgeKind::Call);
            assert_eq!(e.conf, Some(Confidence::Inferred));
            assert_eq!(e.via.as_deref(), Some("MIR dyn closure"));
        }
        assert_eq!(
            edge("borrow", "borrowed").unwrap().cond.as_deref(),
            Some("[flag]")
        );
        assert!(edge("ignore", "ignored").is_none());
        assert!(edge("test_only", "test_target").is_none());
        assert!(edge("generic", "records::nested::forwarded").is_none());
    }
}
