//! Context-specific channel and trait paths in a real rust-analyzer index.
use atlas_common::config::Config;
use atlas_engine::{Engine, NowhereReach};
use atlas_extract::{Input, index::Index, workspace::Workspace};
use atlas_model::{
    packed,
    schema::{Atlas, BaseCommit, Commit, Delta, EdgeKind, FunctionDelta, Repo},
    validate,
};
use std::path::Path;

fn fixture() -> Atlas {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/extract-context");
    let index = Index::from_bytes(&std::fs::read(dir.join("index.scip")).unwrap()).unwrap();
    let workspace: Workspace =
        serde_json::from_slice(&std::fs::read(dir.join("workspace.json")).unwrap()).unwrap();
    let read = |rel: &str| std::fs::read_to_string(dir.join(rel)).ok();
    atlas_extract::extract(&Input {
        index: &index,
        workspace: &workspace,
        read: &read,
        config: &Config::default(),
        repo: Repo {
            name: "extract-context".into(),
            badge: None,
            example: None,
            version: None,
            lang: None,
        },
        commit: BaseCommit {
            sha: "0000001".into(),
            title: None,
            pr: None,
            merged_at: None,
        },
    })
    .0
}

#[test]
fn channel_origins_separate_handles_and_shared_senders_while_keeping_unknown_conservative() {
    let reloaded = fixture();
    // 1. Struct-field handle `ClientHandle::submit` must emit chan ONLY to `run_service`,
    //    NEVER to `SyncDriver::drain`.
    let submit_chans: Vec<&str> = reloaded
        .base
        .edges
        .iter()
        .filter(|e| e.from == "chanctx::ClientHandle::submit" && e.kind == EdgeKind::Chan)
        .map(|e| e.to.as_str())
        .collect();
    assert_eq!(submit_chans, vec!["chanctx::run_service"]);

    // 2. Context-sensitive reachability through shared `forward_job`:
    let engine = Engine::new(&reloaded).expect("engine");
    let view = engine.view(0);

    // Product binary reaches `run_service` & `forward_job`, NOT `SyncDriver::drain`!
    assert!(
        view.path_to("bin:chanctx", "chanctx::run_service")
            .is_some()
    );
    assert!(
        view.path_to("bin:chanctx", "chanctx::forward_job")
            .is_some()
    );
    assert!(
        view.path_to("bin:chanctx", "chanctx::SyncDriver::drain")
            .is_none()
    );

    // Driver path reaches `forward_job` and `SyncDriver::drain`, NOT `run_service`!
    let step_node = view.graph.node("chanctx::SyncDriver::step").unwrap();
    let step_r = view.graph.bfs(step_node);
    assert!(step_r.has(view.graph.node("chanctx::forward_job").unwrap()));
    assert!(step_r.has(view.graph.node("chanctx::SyncDriver::drain").unwrap()));
    assert!(!step_r.has(view.graph.node("chanctx::run_service").unwrap()));

    // Unknown-origin `external_send` conservatively reaches BOTH receivers!
    let ext_node = view.graph.node("chanctx::external_send").unwrap();
    let ext_r = view.graph.bfs(ext_node);
    assert!(ext_r.has(view.graph.node("chanctx::run_service").unwrap()));
    assert!(ext_r.has(view.graph.node("chanctx::SyncDriver::drain").unwrap()));

    // `SyncDriver::drain` is unreached from commands and classified as testOnly!
    let test_roots: Vec<&str> = reloaded
        .tests
        .as_deref()
        .unwrap_or_default()
        .iter()
        .flat_map(|t| t.entry.as_deref().unwrap_or_default())
        .map(String::as_str)
        .collect();
    match view.nowhere_reach(Some(&test_roots), Some(&[])) {
        NowhereReach::Complete { test_only, .. } => {
            assert!(
                test_only.contains(&"chanctx::SyncDriver::drain"),
                "test_only={test_only:?}"
            );
        }
        NowhereReach::Unknown => panic!("expected complete"),
    }
}

#[test]
fn dyn_and_generic_receiver_contexts_default_overrides_and_recursion() {
    let atlas = fixture();
    // JSON persistence, validation, and packed v4 round-trip parity
    let json = serde_json::to_string(&atlas).expect("serialize");
    let val: serde_json::Value = serde_json::from_str(&json).expect("value");
    let vrep = validate(&val);
    assert!(vrep.ok(), "validate failed: {:?}", vrep.errors);
    let reloaded = Atlas::from_json(&json).expect("reload");
    let (blob, code) = packed::encode(&reloaded);
    let decoded = packed::decode_with_code(&blob, &code).expect("decode");
    // a packed bundle keeps no call places
    let kept = reloaded
        .base
        .edges
        .iter()
        .cloned()
        .map(|e| atlas_model::schema::Edge { sites: None, ..e });
    assert_eq!(decoded.base.edges, kept.collect::<Vec<_>>());

    let engine = Engine::new(&decoded).expect("engine");
    let view = engine.view(0);

    // Product binary (`main`): reaches BgExecutor::run, BgExecutor::run_io, dispatch, dispatch_nested.
    // Must NOT reach InlineExecutor, ManualExecutor, or default Executor::run_io!
    for yes in [
        "dynctx::dispatch",
        "dynctx::dispatch_nested",
        "dynctx::<BgExecutor as Executor>::run",
        "dynctx::<BgExecutor as Executor>::run_io",
    ] {
        assert!(
            view.path_to("bin:dynctx", yes).is_some(),
            "product should reach {yes}"
        );
    }
    for no in [
        "dynctx::<InlineExecutor as Executor>::run",
        "dynctx::<ManualExecutor as Executor>::run",
        "dynctx::<ManualExecutor as Executor>::run_io",
        "dynctx::Executor::run_io",
    ] {
        assert!(
            view.path_to("bin:dynctx", no).is_none(),
            "product must NOT reach {no}"
        );
    }

    // Driver path (instantiated with InlineExecutor & ManualExecutor including Mutex::lock().unwrap()):
    // reaches InlineExecutor::run, ManualExecutor::{run, run_io}, AND inherited default Executor::run_io,
    // and does NOT falsely reach BgExecutor::{run, run_io}!
    let step_node = view.graph.node("dynctx::Driver<E>::step").unwrap();
    let step_r = view.graph.bfs(step_node);
    for yes in [
        "dynctx::<InlineExecutor as Executor>::run",
        "dynctx::<ManualExecutor as Executor>::run",
        "dynctx::<ManualExecutor as Executor>::run_io",
        "dynctx::Executor::run_io",
    ] {
        assert!(
            step_r.has(view.graph.node(yes).unwrap()),
            "Driver::step should reach {yes}"
        );
    }
    for no in [
        "dynctx::<BgExecutor as Executor>::run",
        "dynctx::<BgExecutor as Executor>::run_io",
    ] {
        assert!(
            !step_r.has(view.graph.node(no).unwrap()),
            "Driver::step must NOT reach {no}"
        );
    }

    // Unconstrained `open_caller(&dyn Executor)` conservatively reaches ALL impls + default!
    let open_node = view.graph.node("dynctx::open_caller").unwrap();
    let open_r = view.graph.bfs(open_node);
    for yes in [
        "dynctx::<BgExecutor as Executor>::run",
        "dynctx::<BgExecutor as Executor>::run_io",
        "dynctx::<InlineExecutor as Executor>::run",
        "dynctx::<ManualExecutor as Executor>::run",
        "dynctx::<ManualExecutor as Executor>::run_io",
        "dynctx::Executor::run_io",
    ] {
        assert!(
            open_r.has(view.graph.node(yes).unwrap()),
            "open_caller should conservatively reach {yes}"
        );
    }

    // All 4 test-only impls/default methods are classified under `testOnly` (not silently lost).
    let test_roots: Vec<&str> = decoded
        .tests
        .as_deref()
        .unwrap_or_default()
        .iter()
        .flat_map(|t| t.entry.as_deref().unwrap_or_default())
        .map(String::as_str)
        .collect();
    match view.nowhere_reach(Some(&test_roots), Some(&[])) {
        NowhereReach::Complete { test_only, .. } => {
            for expected in [
                "dynctx::<InlineExecutor as Executor>::run",
                "dynctx::<ManualExecutor as Executor>::run",
                "dynctx::<ManualExecutor as Executor>::run_io",
                "dynctx::Executor::run_io",
            ] {
                assert!(
                    test_only.contains(&expected),
                    "expected {expected} in test_only, got {test_only:?}"
                );
            }
        }
        NowhereReach::Unknown => panic!("expected complete"),
    }
}

fn diff_selected_tests(atlas: &Atlas, target_fn: &str) -> (Vec<String>, Vec<String>) {
    let mut modified = atlas.clone();
    let mut f = modified
        .base
        .functions
        .iter()
        .find(|f| f.id == target_fn)
        .unwrap_or_else(|| panic!("missing function {target_fn}"))
        .clone();
    f.code = format!("fn {}() {{ let _ = 77; }}", f.name);
    f.hash = atlas_model::hash::body_hash(&f.code);
    modified.commits = Some(vec![Commit {
        sha: "1111111".into(),
        title: Some(format!("modify {target_fn}")),
        pr: None,
        merged_at: None,
        files: None,
        delta: Some(Delta {
            test_coverage: None,
            tests: None,
            functions: Some(FunctionDelta {
                added: None,
                modified: Some(vec![f]),
                removed: None,
            }),
            edges: None,
            commands: None,
        }),
    }]);
    let eng = Engine::new(&modified).expect("engine");
    let diff = eng.diff(0, 1);
    let mut tests: Vec<String> = diff.tests.into_iter().map(|t| t.name).collect();
    tests.sort();
    let impact: Vec<String> = diff.impact.into_iter().map(|i| i.command).collect();
    (tests, impact)
}

#[test]
fn per_test_generic_driver_entry_ctx_separates_impls_and_defaults() {
    let atlas = fixture();
    let tests = atlas.tests.as_ref().expect("tests");
    for name in ["test_inline", "test_manual"] {
        let t = tests
            .iter()
            .find(|t| t.name == name)
            .unwrap_or_else(|| panic!("missing test {name}"));
        let entry_ctx = t
            .entry_ctx
            .as_ref()
            .unwrap_or_else(|| panic!("{name} should have entry_ctx"));
        assert!(
            entry_ctx
                .iter()
                .any(|ec| ec.entry == "dynctx::Driver<E>::step" && !ec.ctx.is_empty()),
            "{name} entry_ctx={entry_ctx:?}"
        );
    }

    // InlineExecutor::run and inherited default Executor::run_io select ONLY test_inline.
    for fn_id in [
        "dynctx::<InlineExecutor as Executor>::run",
        "dynctx::Executor::run_io",
    ] {
        let (sel, imp) = diff_selected_tests(&atlas, fn_id);
        assert!(imp.is_empty(), "{fn_id} must not impact bin:dynctx");
        assert_eq!(sel, vec!["test_inline"], "diff for {fn_id}");
    }

    // ManualExecutor::run and ManualExecutor::run_io select ONLY test_manual.
    for fn_id in [
        "dynctx::<ManualExecutor as Executor>::run",
        "dynctx::<ManualExecutor as Executor>::run_io",
    ] {
        let (sel, imp) = diff_selected_tests(&atlas, fn_id);
        assert!(imp.is_empty(), "{fn_id} must not impact bin:dynctx");
        assert_eq!(sel, vec!["test_manual"], "diff for {fn_id}");
    }

    // Product BgExecutor::run impacts bin:dynctx and selects neither driver test.
    let (sel_bg, imp_bg) = diff_selected_tests(&atlas, "dynctx::<BgExecutor as Executor>::run");
    assert_eq!(imp_bg, vec!["bin:dynctx"]);
    assert!(sel_bg.is_empty(), "bg diff tests={sel_bg:?}");

    // Shared dispatch selects BOTH driver tests and impacts bin:dynctx.
    let (sel_disp, imp_disp) = diff_selected_tests(&atlas, "dynctx::dispatch");
    assert_eq!(imp_disp, vec!["bin:dynctx"]);
    assert_eq!(sel_disp, vec!["test_inline", "test_manual"]);
}

#[test]
fn generic_driver_chan_backedge_default_self_dual_and_conservative_fallback() {
    use atlas_extract::index::{Def, Document, Info, Kind, LocalInfo, LocalKind, Pos, Range, Ref};
    use atlas_extract::workspace::{Package, Target};
    use std::collections::HashMap;
    use std::sync::Arc;

    const SRC: &str = r#"use std::sync::mpsc;

pub trait Runner {
    fn run(&self);
    fn run_extra(&self) {
        self.run();
    }
}

pub struct InlineRunner;
impl Runner for InlineRunner {
    fn run(&self) {
    }
}

pub struct ManualRunner;
impl Runner for ManualRunner {
    fn run(&self) {
    }
    fn run_extra(&self) {
    }
}

pub struct CustomRunner;
impl Runner for CustomRunner {
    fn run(&self) {
    }
}

pub struct JobDriver<R: Runner> {
    runner: R,
    tx: mpsc::Sender<u32>,
    rx: mpsc::Receiver<u32>,
}

impl<R: Runner> JobDriver<R> {
    pub fn new(runner: R) -> Self {
        let (tx, rx) = mpsc::channel();
        Self { runner, tx, rx }
    }

    pub fn send_job(&mut self) {
        dispatch_job(&self.runner, &self.tx);
        self.drain_inbox();
    }

    pub fn drain_inbox(&mut self) {
        while let Ok(_) = self.rx.try_recv() {
            dispatch_job(&self.runner, &self.tx);
        }
    }
}

pub fn dispatch_job(runner: &dyn Runner, tx: &mpsc::Sender<u32>) {
    runner.run();
    runner.run_extra();
    let _ = tx.send(1);
}

pub fn open_runner(runner: &dyn Runner, tx: &mpsc::Sender<u32>) {
    dispatch_job(runner, tx);
}

fn run_with_helper<R: Runner>(r: R) {
    let mut d = JobDriver::new(r);
    d.send_job();
}

fn main() {
}

#[test]
fn t_inline() {
    let mut d = JobDriver::new(InlineRunner);
    d.send_job();
}

#[test]
fn t_manual() {
    let mut d = JobDriver::new(ManualRunner);
    d.send_job();
}

#[test]
fn t_custom_default() {
    let mut d = JobDriver::new(CustomRunner);
    d.send_job();
}

#[test]
fn t_dual() {
    let mut a = JobDriver::new(InlineRunner);
    a.send_job();
    let mut b = JobDriver::new(ManualRunner);
    b.send_job();
}

#[test]
fn t_helper_inline() {
    run_with_helper(InlineRunner);
}

#[test]
fn t_open_unknown() {
    let (tx, _rx) = mpsc::channel();
    let boxed: Box<dyn Runner> = Box::new(ManualRunner);
    open_runner(boxed.as_ref(), &tx);
}
"#;

    let at = |needle: &str, n: usize, skip: u32| -> Pos {
        let i = SRC.match_indices(needle).nth(n).expect(needle).0;
        let line = SRC[..i].matches('\n').count() as u32;
        let col = (i - SRC[..i].rfind('\n').map_or(0, |j| j + 1)) as u32 + skip;
        Pos { line, col }
    };
    let sym = |desc: &str| -> Arc<str> { format!("rust-analyzer cargo drv 0.1.0 {desc}").into() };
    let std_sym =
        |desc: &str| -> Arc<str> { format!("rust-analyzer cargo std 0.1.0 {desc}").into() };

    let make_def = |needle: &str, n: usize, skip: u32, desc: &str, end_pat: &str| -> Def {
        let from = SRC.match_indices(needle).nth(n).expect(needle).0;
        let mut item_start = from;
        if let Some(prev_nl) = SRC[..from].rfind('\n') {
            let prev_line_start = SRC[..prev_nl].rfind('\n').map_or(0, |j| j + 1);
            if SRC[prev_line_start..prev_nl].trim() == "#[test]" {
                item_start = prev_line_start;
            }
        }
        let start_line = SRC[..item_start].matches('\n').count() as u32;
        let close = from + SRC[from..].find(end_pat).expect(end_pat) + end_pat.len() - 1;
        let end_pos = if SRC.as_bytes()[close] == b'\n' {
            close - 1
        } else {
            close
        };
        let end_line = SRC[..end_pos].matches('\n').count() as u32;
        let end_col = (end_pos - SRC[..end_pos].rfind('\n').map_or(0, |j| j + 1)) as u32 + 1;
        Def {
            symbol: sym(desc),
            at: at(needle, n, skip),
            range: Range {
                start: Pos {
                    line: start_line,
                    col: 0,
                },
                end: Pos {
                    line: end_line,
                    col: end_col,
                },
            },
        }
    };

    let mut defs = vec![
        make_def("pub trait Runner", 0, 10, "Runner#", "\n}\n"),
        make_def("fn run(&self);", 0, 3, "Runner#run().", ";"),
        make_def(
            "fn run_extra(&self) {",
            0,
            3,
            "Runner#run_extra().",
            "\n    }\n",
        ),
        make_def("pub struct InlineRunner;", 0, 11, "InlineRunner#", ";"),
        make_def(
            "fn run(&self) {",
            0,
            3,
            "impl#[InlineRunner][Runner]run().",
            "\n    }\n",
        ),
        make_def("pub struct ManualRunner;", 0, 11, "ManualRunner#", ";"),
        make_def(
            "fn run(&self) {",
            1,
            3,
            "impl#[ManualRunner][Runner]run().",
            "\n    }\n",
        ),
        make_def(
            "fn run_extra(&self) {",
            1,
            3,
            "impl#[ManualRunner][Runner]run_extra().",
            "\n    }\n",
        ),
        make_def("pub struct CustomRunner;", 0, 11, "CustomRunner#", ";"),
        make_def(
            "fn run(&self) {",
            2,
            3,
            "impl#[CustomRunner][Runner]run().",
            "\n    }\n",
        ),
        make_def(
            "pub struct JobDriver<R: Runner>",
            0,
            11,
            "JobDriver#",
            "\n}\n",
        ),
        make_def("runner: R,", 0, 0, "JobDriver#runner.", ","),
        make_def("tx: mpsc::Sender<u32>,", 0, 0, "JobDriver#tx.", ","),
        make_def("rx: mpsc::Receiver<u32>,", 0, 0, "JobDriver#rx.", ","),
        make_def(
            "pub fn new(runner: R)",
            0,
            7,
            "impl#[JobDriver]new().",
            "\n    }\n",
        ),
        make_def(
            "pub fn send_job(&mut self)",
            0,
            7,
            "impl#[JobDriver]send_job().",
            "\n    }\n",
        ),
        make_def(
            "pub fn drain_inbox(&mut self)",
            0,
            7,
            "impl#[JobDriver]drain_inbox().",
            "\n    }\n",
        ),
        make_def("pub fn dispatch_job(", 0, 7, "dispatch_job().", "\n}\n"),
        make_def("pub fn open_runner(", 0, 7, "open_runner().", "\n}\n"),
        make_def("fn run_with_helper<", 0, 3, "run_with_helper().", "\n}\n"),
        make_def("fn main() {", 0, 3, "main().", "\n}\n"),
        make_def("fn t_inline()", 0, 3, "t_inline().", "\n}\n"),
        make_def("fn t_manual()", 0, 3, "t_manual().", "\n}\n"),
        make_def(
            "fn t_custom_default()",
            0,
            3,
            "t_custom_default().",
            "\n}\n",
        ),
        make_def("fn t_dual()", 0, 3, "t_dual().", "\n}\n"),
        make_def("fn t_helper_inline()", 0, 3, "t_helper_inline().", "\n}\n"),
        make_def("fn t_open_unknown()", 0, 3, "t_open_unknown().", "\n}\n"),
    ];
    defs.sort_by_key(|d| (d.range.start, d.at));

    let mut refs = vec![
        // Trait impl headers (needed so generic solver maps `Runner#` -> concrete impl types)
        Ref {
            symbol: sym("Runner#"),
            at: at("impl Runner for InlineRunner", 0, 5),
        },
        Ref {
            symbol: sym("InlineRunner#"),
            at: at("impl Runner for InlineRunner", 0, 16),
        },
        Ref {
            symbol: sym("Runner#"),
            at: at("impl Runner for ManualRunner", 0, 5),
        },
        Ref {
            symbol: sym("ManualRunner#"),
            at: at("impl Runner for ManualRunner", 0, 16),
        },
        Ref {
            symbol: sym("Runner#"),
            at: at("impl Runner for CustomRunner", 0, 5),
        },
        Ref {
            symbol: sym("CustomRunner#"),
            at: at("impl Runner for CustomRunner", 0, 16),
        },
        Ref {
            symbol: sym("JobDriver#"),
            at: at("impl<R: Runner> JobDriver<R>", 0, 16),
        },
        // Default `Runner::run_extra` calling `self.run()`
        Ref {
            symbol: sym("Runner#run()."),
            at: at("self.run()", 0, 5),
        },
        // `JobDriver::new`
        Ref {
            symbol: std_sym("sync/mpsc/channel()."),
            at: at("mpsc::channel()", 0, 6),
        },
        Ref {
            symbol: sym("JobDriver#runner."),
            at: at("Self { runner, tx, rx }", 0, 7),
        },
        Ref {
            symbol: sym("JobDriver#tx."),
            at: at("Self { runner, tx, rx }", 0, 15),
        },
        Ref {
            symbol: sym("JobDriver#rx."),
            at: at("Self { runner, tx, rx }", 0, 19),
        },
        // `JobDriver::send_job`
        Ref {
            symbol: sym("dispatch_job()."),
            at: at("dispatch_job(&self.runner", 0, 0),
        },
        Ref {
            symbol: sym("JobDriver#runner."),
            at: at("&self.runner, &self.tx", 0, 6),
        },
        Ref {
            symbol: sym("JobDriver#tx."),
            at: at("&self.runner, &self.tx", 0, 20),
        },
        Ref {
            symbol: sym("impl#[JobDriver]drain_inbox()."),
            at: at("self.drain_inbox()", 0, 5),
        },
        // `JobDriver::drain_inbox`
        Ref {
            symbol: sym("JobDriver#rx."),
            at: at("self.rx.try_recv()", 0, 5),
        },
        Ref {
            symbol: std_sym("sync/mpsc/impl#[Receiver]try_recv()."),
            at: at("self.rx.try_recv()", 0, 8),
        },
        Ref {
            symbol: sym("dispatch_job()."),
            at: at("dispatch_job(&self.runner", 1, 0),
        },
        Ref {
            symbol: sym("JobDriver#runner."),
            at: at("&self.runner, &self.tx", 1, 6),
        },
        Ref {
            symbol: sym("JobDriver#tx."),
            at: at("&self.runner, &self.tx", 1, 20),
        },
        // `dispatch_job`
        Ref {
            symbol: sym("Runner#"),
            at: at("dispatch_job(runner: &dyn Runner", 0, 26),
        },
        Ref {
            symbol: sym("Runner#run()."),
            at: at("runner.run()", 0, 7),
        },
        Ref {
            symbol: sym("Runner#run_extra()."),
            at: at("runner.run_extra()", 0, 7),
        },
        Ref {
            symbol: std_sym("sync/mpsc/impl#[Sender]send()."),
            at: at("tx.send(1)", 0, 3),
        },
        // `open_runner`
        Ref {
            symbol: sym("Runner#"),
            at: at("open_runner(runner: &dyn Runner", 0, 25),
        },
        Ref {
            symbol: sym("dispatch_job()."),
            at: at("dispatch_job(runner, tx)", 0, 0),
        },
        // `run_with_helper`
        Ref {
            symbol: sym("JobDriver#"),
            at: at("JobDriver::new(r)", 0, 0),
        },
        Ref {
            symbol: sym("impl#[JobDriver]new()."),
            at: at("JobDriver::new(r)", 0, 11),
        },
        Ref {
            symbol: sym("impl#[JobDriver]send_job()."),
            at: at("d.send_job();", 0, 2),
        },
        // `t_inline`
        Ref {
            symbol: sym("JobDriver#"),
            at: at("JobDriver::new(InlineRunner)", 0, 0),
        },
        Ref {
            symbol: sym("InlineRunner#"),
            at: at("JobDriver::new(InlineRunner)", 0, 15),
        },
        Ref {
            symbol: sym("impl#[JobDriver]new()."),
            at: at("JobDriver::new(InlineRunner)", 0, 11),
        },
        Ref {
            symbol: sym("impl#[JobDriver]send_job()."),
            at: at("d.send_job();", 1, 2),
        },
        // `t_manual`
        Ref {
            symbol: sym("JobDriver#"),
            at: at("JobDriver::new(ManualRunner)", 0, 0),
        },
        Ref {
            symbol: sym("ManualRunner#"),
            at: at("JobDriver::new(ManualRunner)", 0, 15),
        },
        Ref {
            symbol: sym("impl#[JobDriver]new()."),
            at: at("JobDriver::new(ManualRunner)", 0, 11),
        },
        Ref {
            symbol: sym("impl#[JobDriver]send_job()."),
            at: at("d.send_job();", 2, 2),
        },
        // `t_custom_default`
        Ref {
            symbol: sym("JobDriver#"),
            at: at("JobDriver::new(CustomRunner)", 0, 0),
        },
        Ref {
            symbol: sym("CustomRunner#"),
            at: at("JobDriver::new(CustomRunner)", 0, 15),
        },
        Ref {
            symbol: sym("impl#[JobDriver]new()."),
            at: at("JobDriver::new(CustomRunner)", 0, 11),
        },
        Ref {
            symbol: sym("impl#[JobDriver]send_job()."),
            at: at("d.send_job();", 3, 2),
        },
        // `t_dual`
        Ref {
            symbol: sym("JobDriver#"),
            at: at("JobDriver::new(InlineRunner)", 1, 0),
        },
        Ref {
            symbol: sym("InlineRunner#"),
            at: at("JobDriver::new(InlineRunner)", 1, 15),
        },
        Ref {
            symbol: sym("impl#[JobDriver]new()."),
            at: at("JobDriver::new(InlineRunner)", 1, 11),
        },
        Ref {
            symbol: sym("impl#[JobDriver]send_job()."),
            at: at("a.send_job();", 0, 2),
        },
        Ref {
            symbol: sym("JobDriver#"),
            at: at("JobDriver::new(ManualRunner)", 1, 0),
        },
        Ref {
            symbol: sym("ManualRunner#"),
            at: at("JobDriver::new(ManualRunner)", 1, 15),
        },
        Ref {
            symbol: sym("impl#[JobDriver]new()."),
            at: at("JobDriver::new(ManualRunner)", 1, 11),
        },
        Ref {
            symbol: sym("impl#[JobDriver]send_job()."),
            at: at("b.send_job();", 0, 2),
        },
        // `t_helper_inline`
        Ref {
            symbol: sym("run_with_helper()."),
            at: at("run_with_helper(InlineRunner)", 0, 0),
        },
        Ref {
            symbol: sym("InlineRunner#"),
            at: at("run_with_helper(InlineRunner)", 0, 16),
        },
        // `t_open_unknown`
        Ref {
            symbol: std_sym("sync/mpsc/channel()."),
            at: at("mpsc::channel()", 1, 6),
        },
        Ref {
            symbol: sym("Runner#"),
            at: at("Box<dyn Runner>", 0, 8),
        },
        Ref {
            symbol: sym("open_runner()."),
            at: at("open_runner(boxed.as_ref()", 0, 0),
        },
    ];
    refs.sort_by_key(|r| r.at);

    // Local symbols for parameters & driver variables so generic/context tracking binds each call.
    let mut local_occ: Vec<(Pos, Arc<str>, bool)> = Vec::new();
    let mut local_info: HashMap<Arc<str>, LocalInfo> = HashMap::new();
    let mut add_local =
        |id: &str, kind: LocalKind, sig: Option<&str>, def_pos: Pos, uses: &[Pos]| {
            let s: Arc<str> = id.into();
            local_info.insert(
                s.clone(),
                LocalInfo {
                    kind,
                    sig: sig.map(Into::into),
                },
            );
            local_occ.push((def_pos, s.clone(), true));
            for &u in uses {
                local_occ.push((u, s.clone(), false));
            }
        };
    add_local(
        "local 0",
        LocalKind::Variable,
        Some("let mut d: JobDriver<R>"),
        at("let mut d = JobDriver::new(r);", 0, 8),
        &[at("d.send_job();", 0, 0)],
    );
    add_local(
        "local 1",
        LocalKind::Param,
        Some("r: R"),
        at("(r: R)", 0, 1),
        &[at("JobDriver::new(r)", 0, 15)],
    );
    add_local(
        "local 2",
        LocalKind::Variable,
        Some("let mut d: JobDriver<InlineRunner>"),
        at("let mut d = JobDriver::new(InlineRunner);", 0, 8),
        &[at("d.send_job();", 1, 0)],
    );
    add_local(
        "local 3",
        LocalKind::Variable,
        Some("let mut d: JobDriver<ManualRunner>"),
        at("let mut d = JobDriver::new(ManualRunner);", 0, 8),
        &[at("d.send_job();", 2, 0)],
    );
    add_local(
        "local 4",
        LocalKind::Variable,
        Some("let mut d: JobDriver<CustomRunner>"),
        at("let mut d = JobDriver::new(CustomRunner);", 0, 8),
        &[at("d.send_job();", 3, 0)],
    );
    add_local(
        "local 5",
        LocalKind::Variable,
        Some("let mut a: JobDriver<InlineRunner>"),
        at("let mut a = JobDriver::new(InlineRunner);", 0, 8),
        &[at("a.send_job();", 0, 0)],
    );
    add_local(
        "local 6",
        LocalKind::Variable,
        Some("let mut b: JobDriver<ManualRunner>"),
        at("let mut b = JobDriver::new(ManualRunner);", 0, 8),
        &[at("b.send_job();", 0, 0)],
    );
    add_local(
        "local 7",
        LocalKind::Param,
        Some("runner: &dyn Runner"),
        at("dispatch_job(runner: &dyn Runner", 0, 13),
        &[at("runner.run()", 0, 0), at("runner.run_extra()", 0, 0)],
    );
    add_local(
        "local 8",
        LocalKind::Param,
        Some("tx: &mpsc::Sender<u32>"),
        at("tx: &mpsc::Sender<u32>)", 0, 0),
        &[at("tx.send(1)", 0, 0)],
    );
    add_local(
        "local 9",
        LocalKind::Param,
        Some("runner: &dyn Runner"),
        at("open_runner(runner: &dyn Runner", 0, 12),
        &[at("dispatch_job(runner, tx)", 0, 13)],
    );
    add_local(
        "local 10",
        LocalKind::Param,
        Some("tx: &mpsc::Sender<u32>"),
        at("tx: &mpsc::Sender<u32>)", 1, 0),
        &[at("dispatch_job(runner, tx)", 0, 21)],
    );
    add_local(
        "local 11",
        LocalKind::SelfParam,
        Some("&mut JobDriver<R>"),
        at("pub fn send_job(&mut self)", 0, 21),
        &[
            at("&self.runner, &self.tx", 0, 1),
            at("&self.runner, &self.tx", 0, 15),
            at("self.drain_inbox()", 0, 0),
        ],
    );
    add_local(
        "local 12",
        LocalKind::SelfParam,
        Some("&mut JobDriver<R>"),
        at("pub fn drain_inbox(&mut self)", 0, 24),
        &[
            at("self.rx.try_recv()", 0, 0),
            at("&self.runner, &self.tx", 1, 1),
            at("&self.runner, &self.tx", 1, 15),
        ],
    );
    add_local(
        "local 13",
        LocalKind::SelfParam,
        Some("&Self"),
        at("fn run_extra(&self) {", 0, 14),
        &[at("self.run()", 0, 0)],
    );
    local_occ.sort_by_key(|(p, _, _)| *p);
    let locals: Vec<Pos> = local_occ.iter().map(|(p, _, _)| *p).collect();

    let mut symbols = HashMap::new();
    for (desc, kind, sig) in [
        ("Runner#", Kind::Trait, None),
        ("Runner#run().", Kind::TraitMethod, None),
        ("Runner#run_extra().", Kind::TraitMethod, None),
        ("InlineRunner#", Kind::Type, None),
        ("impl#[InlineRunner][Runner]run().", Kind::Method, None),
        ("ManualRunner#", Kind::Type, None),
        ("impl#[ManualRunner][Runner]run().", Kind::Method, None),
        (
            "impl#[ManualRunner][Runner]run_extra().",
            Kind::Method,
            None,
        ),
        ("CustomRunner#", Kind::Type, None),
        ("impl#[CustomRunner][Runner]run().", Kind::Method, None),
        ("JobDriver#", Kind::Type, None),
        ("JobDriver#runner.", Kind::Field, Some("runner: R")),
        ("JobDriver#tx.", Kind::Field, Some("tx: mpsc::Sender<u32>")),
        (
            "JobDriver#rx.",
            Kind::Field,
            Some("rx: mpsc::Receiver<u32>"),
        ),
        (
            "impl#[JobDriver]new().",
            Kind::StaticMethod,
            Some("pub fn new(runner: R) -> Self"),
        ),
        (
            "impl#[JobDriver]send_job().",
            Kind::Method,
            Some("pub fn send_job(&mut self)"),
        ),
        (
            "impl#[JobDriver]drain_inbox().",
            Kind::Method,
            Some("pub fn drain_inbox(&mut self)"),
        ),
        ("dispatch_job().", Kind::Function, None),
        ("open_runner().", Kind::Function, None),
        ("run_with_helper().", Kind::Function, None),
        ("main().", Kind::Function, None),
        ("t_inline().", Kind::Function, None),
        ("t_manual().", Kind::Function, None),
        ("t_custom_default().", Kind::Function, None),
        ("t_dual().", Kind::Function, None),
        ("t_helper_inline().", Kind::Function, None),
        ("t_open_unknown().", Kind::Function, None),
    ] {
        symbols.insert(
            sym(desc),
            Info {
                kind,
                doc: None,
                sig: sig.map(Into::into),
            },
        );
    }

    let index = Index {
        documents: vec![Document {
            path: "drv/src/main.rs".into(),
            defs,
            refs,
            locals,
            local_occ,
            local_info,
        }],
        symbols,
    };
    let ws = Workspace {
        packages: vec![Package {
            name: "drv".into(),
            dir: "drv".into(),
            targets: vec![Target {
                name: "drv".into(),
                kind: vec!["bin".into()],
                src_path: "drv/src/main.rs".into(),
                optional_feature: false,
                ..Default::default()
            }],
            deps: Some(Vec::new()),
            dev_deps: Some(Vec::new()),
            ..Default::default()
        }],
    };
    let read = |p: &str| (p == "drv/src/main.rs").then(|| SRC.to_string());
    let (atlas, _) = atlas_extract::extract(&Input {
        index: &index,
        workspace: &ws,
        read: &read,
        config: &Config::default(),
        repo: Repo {
            name: "drv-demo".into(),
            badge: None,
            example: None,
            version: None,
            lang: None,
        },
        commit: BaseCommit {
            sha: "0000001".into(),
            title: None,
            pr: None,
            merged_at: None,
        },
    });

    // Validate JSON and packed round-trip.
    let json = serde_json::to_string(&atlas).expect("serialize");
    let val: serde_json::Value = serde_json::from_str(&json).expect("value");
    let vrep = validate(&val);
    assert!(vrep.ok(), "validate failed: {:?}", vrep.errors);
    let (blob, code) = packed::encode(&atlas);
    let decoded = packed::decode_with_code(&blob, &code).expect("decode");

    // 1. InlineRunner::run: selects inline + dual + helper_inline + open_unknown.
    //    Must NOT select t_manual (chan back-edge preserves R) or t_custom_default (default
    //    Runner::run_extra forwards CustomRunner Self instead of widening to InlineRunner)!
    let (sel_inline, _) = diff_selected_tests(&decoded, "drv::<InlineRunner as Runner>::run");
    assert_eq!(
        sel_inline,
        vec!["t_dual", "t_helper_inline", "t_inline", "t_open_unknown"]
    );

    // 2. ManualRunner::run & ManualRunner::run_extra: select manual + dual + open_unknown only.
    for fn_id in [
        "drv::<ManualRunner as Runner>::run",
        "drv::<ManualRunner as Runner>::run_extra",
    ] {
        let (sel, _) = diff_selected_tests(&decoded, fn_id);
        assert_eq!(
            sel,
            vec!["t_dual", "t_manual", "t_open_unknown"],
            "diff {fn_id}"
        );
    }

    // 3. CustomRunner::run: selects custom_default + open_unknown only.
    let (sel_custom, _) = diff_selected_tests(&decoded, "drv::<CustomRunner as Runner>::run");
    assert_eq!(sel_custom, vec!["t_custom_default", "t_open_unknown"]);

    // 4. Default Runner::run_extra: selects all non-overriding runners (inline, custom, dual,
    //    helper_inline) + open_unknown, NOT t_manual!
    let (sel_def, _) = diff_selected_tests(&decoded, "drv::Runner::run_extra");
    assert_eq!(
        sel_def,
        vec![
            "t_custom_default",
            "t_dual",
            "t_helper_inline",
            "t_inline",
            "t_open_unknown",
        ]
    );

    // 5. Shared dispatch_job: selects ALL 6 tests!
    let (sel_all, _) = diff_selected_tests(&decoded, "drv::dispatch_job");
    assert_eq!(
        sel_all,
        vec![
            "t_custom_default",
            "t_dual",
            "t_helper_inline",
            "t_inline",
            "t_manual",
            "t_open_unknown",
        ]
    );
}
