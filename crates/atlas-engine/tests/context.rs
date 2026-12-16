//! Context-sensitive reachability, scene, diff, validation, binary packing, and backward
//! compatibility tests for `Edge.ctx`.

use atlas_engine::{Engine, Graph, Item, Node, NowhereReach, View};
use atlas_model::packed;
use atlas_model::schema::{
    Atlas, Base, BaseCommit, Command, Commit, Confidence, Crate, Delta, Edge, EdgeContext,
    EdgeKind, Function, FunctionDelta, Repo, Test, TestEntryCtx,
};
use atlas_model::{History, SCHEMA, validate};

use std::collections::HashSet;

fn func(id: &str) -> Function {
    let code = format!("fn {}() {{}}", id.rsplit("::").next().unwrap_or(id));
    Function {
        id: id.into(),
        symbol: None,
        krate: "app".into(),
        name: id.rsplit("::").next().unwrap_or(id).into(),
        file: "src/lib.rs".into(),
        line: 1,
        summary: Some(format!("fn {id}")),
        keywords: None,
        doc: None,
        hash: atlas_model::hash::body_hash(&code),
        code,
        hub: None,
        note: None,
        lib_trait: None,
        end_line: None,
        unresolved_calls: None,
        indirect_calls: None,
        unindexed_calls: None,
        external_calls: None,
        meta: None,
        partial: None,
        sem_hash: None,
        sem_lines: None,
        dep_hash: None,
        signature: None,
        metrics: None,
    }
}

fn edge(from: &str, to: &str, kind: EdgeKind, ctx: Option<Vec<EdgeContext>>) -> Edge {
    Edge {
        from: from.into(),
        to: to.into(),
        kind,
        cond: None,
        via: None,
        conf: (kind == EdgeKind::Dyn || kind == EdgeKind::Chan).then_some(Confidence::Inferred),
        ctx,
        sites: None,
        candidates: None,
    }
}

fn rule(from: Option<&str>, to: Option<&str>) -> EdgeContext {
    EdgeContext {
        from: from.map(str::to_string),
        to: to.map(str::to_string),
    }
}

fn cmd(id: &str, root: &str) -> Command {
    Command {
        id: id.into(),
        group: "bin".into(),
        verb: "RUN".into(),
        label: id.into(),
        root: root.into(),
        desc: None,
        reg: None,
    }
}

fn test_entry(name: &str, entry: &[&str]) -> Test {
    Test {
        id: None,
        name: name.into(),
        krate: Some("app".into()),
        kind: None,
        framework: None,
        entry: Some(entry.iter().map(|s| (*s).to_string()).collect()),
        deps: None,
        entry_ctx: None,
        unresolved: None,
        input_files: None,
        since: None,
    }
}

fn base_atlas(
    functions: Vec<Function>,
    edges: Vec<Edge>,
    commands: Vec<Command>,
    tests: Vec<Test>,
    commits: Vec<Commit>,
) -> Atlas {
    Atlas {
        schema: SCHEMA.into(),
        repo: Repo {
            name: "ctx-demo".into(),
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
        crates: vec![Crate {
            id: "app".into(),
            name: "app".into(),
        }],
        base: Base {
            test_coverage: None,
            commit: BaseCommit {
                sha: "0000001".into(),
                title: Some("init".into()),
                pr: None,
                merged_at: None,
            },
            functions,
            edges,
            commands,
            tests: None,
        },
        commits: (!commits.is_empty()).then_some(commits),
        tests: (!tests.is_empty()).then_some(tests),
        couplings: None,
        policy: None,
        ui: None,
        statechart: None,
    }
}

/// Shared `dispatch -> nested` with product (`c0`), driver (`c1`), and unconstrained (`None`)
/// callers, plus two commits modifying a driver-only impl vs a product impl.
fn shared_pipeline_atlas() -> Atlas {
    let functions = vec![
        func("app::prod_main"),
        func("app::driver_entry"),
        func("app::open_entry"),
        func("app::dispatch"),
        func("app::nested"),
        func("app::BgImpl::run"),
        func("app::InlineImpl::run"),
        func("app::Runner::run_io"),
        func("app::prod_recv"),
        func("app::driver_recv"),
    ];
    let edges = vec![
        edge(
            "app::prod_main",
            "app::dispatch",
            EdgeKind::Spawn,
            Some(vec![rule(None, Some("c0"))]),
        ),
        edge(
            "app::driver_entry",
            "app::dispatch",
            EdgeKind::Call,
            Some(vec![rule(None, Some("c1"))]),
        ),
        edge("app::open_entry", "app::dispatch", EdgeKind::Call, None),
        edge(
            "app::dispatch",
            "app::nested",
            EdgeKind::Call,
            Some(vec![
                rule(Some("c0"), Some("c0")),
                rule(Some("c1"), Some("c1")),
            ]),
        ),
        edge(
            "app::nested",
            "app::BgImpl::run",
            EdgeKind::Dyn,
            Some(vec![rule(Some("c0"), None)]),
        ),
        edge(
            "app::nested",
            "app::InlineImpl::run",
            EdgeKind::Dyn,
            Some(vec![rule(Some("c1"), None)]),
        ),
        edge(
            "app::nested",
            "app::Runner::run_io",
            EdgeKind::Call,
            Some(vec![rule(Some("c1"), None)]),
        ),
        edge(
            "app::nested",
            "app::prod_recv",
            EdgeKind::Chan,
            Some(vec![rule(Some("c0"), None)]),
        ),
        edge(
            "app::nested",
            "app::driver_recv",
            EdgeKind::Chan,
            Some(vec![rule(Some("c1"), None)]),
        ),
    ];
    let commands = vec![cmd("bin:prod", "app::prod_main")];
    let tests = vec![
        test_entry("test_prod_flow", &["app::prod_main"]),
        test_entry("test_driver_flow", &["app::driver_entry"]),
        test_entry("test_open_flow", &["app::open_entry"]),
    ];
    let mut mod_inline = func("app::InlineImpl::run");
    mod_inline.code = "fn run() { record(); }".into();
    mod_inline.hash = atlas_model::hash::body_hash(&mod_inline.code);
    let mut mod_bg = func("app::BgImpl::run");
    mod_bg.code = "fn run() { record(); }".into();
    mod_bg.hash = atlas_model::hash::body_hash(&mod_bg.code);
    let commits = vec![
        Commit {
            sha: "0000002".into(),
            title: Some("change driver-only impl".into()),
            pr: None,
            merged_at: None,
            files: None,
            delta: Some(Delta {
                test_coverage: None,
                functions: Some(FunctionDelta {
                    added: None,
                    modified: Some(vec![mod_inline]),
                    removed: None,
                }),
                edges: None,
                commands: None,
                tests: None,
            }),
        },
        Commit {
            sha: "0000003".into(),
            title: Some("change prod impl".into()),
            pr: None,
            merged_at: None,
            files: None,
            delta: Some(Delta {
                test_coverage: None,
                functions: Some(FunctionDelta {
                    added: None,
                    modified: Some(vec![mod_bg]),
                    removed: None,
                }),
                edges: None,
                commands: None,
                tests: None,
            }),
        },
    ];
    base_atlas(functions, edges, commands, tests, commits)
}

#[path = "context/entries.rs"]
mod entries;
#[path = "context/impact.rs"]
mod impact;
#[path = "context/reach.rs"]
mod reach;
