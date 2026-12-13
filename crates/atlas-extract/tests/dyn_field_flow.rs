use atlas_common::config::Config;
use atlas_extract::{
    Input,
    index::Index,
    workspace::{Package, Target, Workspace},
};
use atlas_model::schema::{BaseCommit, EdgeKind, Repo};

#[test]
fn trait_object_origins_flow_through_fields_and_factory_returns() {
    let index = Index::from_bytes(include_bytes!("fixtures/dyn_field_flow/index.scip")).unwrap();
    let workspace = Workspace {
        packages: vec![Package {
            name: "dyn-field-fixture".into(),
            targets: vec![Target {
                name: "dyn_field_fixture".into(),
                kind: vec!["lib".into()],
                src_path: "src/lib.rs".into(),
                ..Default::default()
            }],
            ..Default::default()
        }],
    };
    let (atlas, _) = atlas_extract::extract(&Input {
        index: &index,
        workspace: &workspace,
        read: &|path| {
            (path == "src/lib.rs")
                .then(|| include_str!("fixtures/dyn_field_flow/lib.rs.txt").to_owned())
        },
        config: &Config::default(),
        repo: Repo {
            name: "dyn-field-fixture".into(),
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
    });
    let candidates = |caller| {
        let mut targets = atlas
            .base
            .edges
            .iter()
            .filter(|e| {
                e.from == format!("dyn_field_fixture::{caller}")
                    && e.kind == EdgeKind::Dyn
                    && e.to.ends_with(" as Operation>::run")
            })
            .map(|e| e.to.strip_prefix("dyn_field_fixture::").unwrap())
            .collect::<Vec<_>>();
        targets.sort_unstable();
        targets
    };
    assert_eq!(candidates("Holder::run"), ["<Inner as Operation>::run"]);
    for caller in ["run_literal", "run_constructor", "run_forwarded"] {
        assert_eq!(
            candidates(caller),
            ["<Inner as Operation>::run"],
            "{caller}"
        );
    }
    assert_eq!(
        candidates("run_reassigned"),
        [
            "<Inner as Operation>::run",
            "<Other as Operation>::run",
            "<Wrapper as Operation>::run",
        ],
    );
    for caller in ["run_factory", "run_result", "run_option"] {
        assert_eq!(
            candidates(caller),
            ["<Wrapper as Operation>::run"],
            "{caller}"
        );
    }
    for caller in [
        "run_variant",
        "run_tuple",
        "State::run",
        "run_callback",
        "run_local_callback",
        "run_trait_return",
        "run_trait_path_return",
        "run_tuple_return",
    ] {
        assert_eq!(
            candidates(caller),
            ["<Inner as Operation>::run"],
            "{caller}"
        );
    }
    for caller in [
        "open_entry",
        "run_unknown",
        "run_unknown_variant",
        "run_unknown_tuple",
        "run_unknown_callback",
        "run_forwarded_callback",
        "run_unknown_trait_return",
        "run_unknown_impl_return",
    ] {
        assert_eq!(
            candidates(caller),
            [
                "<Inner as Operation>::run",
                "<Other as Operation>::run",
                "<Wrapper as Operation>::run"
            ],
            "{caller}",
        );
    }
}
