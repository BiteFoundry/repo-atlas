//! Regression tests for guarded spawn wrapper callback boundaries (RCA 3 / section 1C).
//! Verifies cross-file spawn wrappers (including `panic::catch_unwind(AssertUnwindSafe(job))`,
//! `panic::catch_unwind(job)`, direct `thread::Builder::spawn`, and chained wrappers) mark only
//! the deferred task body as `spawn` without duplicate `call` edges, while keeping pre-call
//! arguments, same-thread wrappers, and pass-through wrappers as plain `call`.
use atlas_common::config::Config;
use atlas_extract::Input;
use atlas_extract::index::{
    Def, Document, Index, Info, Kind, LocalInfo, LocalKind, Pos, Range, Ref, Sym,
};
use atlas_extract::workspace::{Package, Target, Workspace};
use atlas_model::schema::{BaseCommit, EdgeKind, Repo};
use std::collections::HashMap;

const GUARD_SRC: &str = r#"use std::panic::{self, AssertUnwindSafe};
use std::thread;

pub struct Sink;

impl Sink {
    pub fn notify(&self) {
    }

    pub fn launch_method<F>(&self, _tag: u32, job: F)
    where
        F: FnOnce() + Send + 'static,
    {
        let _ = thread::spawn(move || {
            let _ = panic::catch_unwind(AssertUnwindSafe(job));
        });
    }
}

pub fn launch_supervised<F>(label: String, sink: Sink, job: F)
where
    F: FnOnce() + Send + 'static,
{
    let _ = thread::Builder::new().name(label).spawn(move || {
        match panic::catch_unwind(AssertUnwindSafe(job)) {
            Ok(()) => {}
            Err(_) => {
                sink.notify();
            }
        }
    });
}

pub fn launch_catch_direct<F>(job: F)
where
    F: FnOnce() + Send + 'static + panic::UnwindSafe,
{
    let _ = thread::spawn(move || {
        let _ = panic::catch_unwind(job);
    });
}

pub fn launch_layered<F>(sink: Sink, task: F)
where
    F: FnOnce() + Send + 'static,
{
    launch_supervised("layered".into(), sink, task);
}

pub fn run_inline<F: FnOnce()>(job: F) {
    job();
}

pub fn run_inline_guarded<F: FnOnce()>(job: F) {
    let _ = panic::catch_unwind(AssertUnwindSafe(job));
}

pub fn pass_only<F>(job: F) -> F {
    job
}

pub fn spawn_other_and_run_sync<F: FnOnce()>(job: F) {
    let _ = thread::spawn(move || {
        heartbeat_loop();
    });
    job();
}

pub fn heartbeat_loop() {
}
"#;

const ENGINE_SRC: &str = r#"use std::thread;
use crate::guard::{
    Sink, launch_catch_direct, launch_layered, launch_supervised, pass_only, run_inline,
    run_inline_guarded, spawn_other_and_run_sync,
};

fn pre_name() -> String {
    String::new()
}

fn build_label() -> String {
    String::new()
}

fn make_sink() -> Sink {
    Sink
}

fn prep_before_spawn() -> u32 {
    1
}

fn prep_factory() -> u32 {
    2
}

fn build_job(_n: u32) -> impl FnOnce() + Send + 'static {
    move || {}
}

fn direct_worker() {
}

fn make_direct() -> impl FnOnce() { direct_worker }

fn drive_stream() {
}

fn direct_catch_worker() {
}

fn layered_worker() {
}

fn deferred_worker(_cfg: u32) {
}

fn inline_worker() {
}

fn inline_guarded_worker() {
}

fn passthrough_worker() {
}

fn sync_after_other_spawn() {
}

fn pre_method_tag() -> u32 {
    3
}

fn method_worker() {
}

pub fn start_all() {
    let _ = thread::spawn(make_direct());
    let _ = thread::Builder::new().name(pre_name()).spawn(move || {
        direct_worker();
    });

    launch_supervised(build_label(), make_sink(), move || {
        drive_stream();
    });

    launch_catch_direct(move || {
        direct_catch_worker();
    });

    launch_layered(Sink, move || {
        layered_worker();
    });

    launch_supervised("block".into(), Sink, {
        let cfg = prep_before_spawn();
        move || {
            deferred_worker(cfg);
        }
    });

    launch_supervised("factory".into(), Sink, build_job(prep_factory()));

    run_inline(move || {
        inline_worker();
    });

    run_inline_guarded(move || {
        inline_guarded_worker();
    });

    let _ = pass_only(move || {
        passthrough_worker();
    });

    spawn_other_and_run_sync(move || {
        sync_after_other_spawn();
    });

    let runner = Sink;
    runner.launch_method(pre_method_tag(), move || {
        method_worker();
    });
}
"#;

fn at(src: &str, needle: &str, n: usize, skip: u32) -> Pos {
    let i = src.match_indices(needle).nth(n).expect(needle).0;
    let line = src[..i].matches('\n').count() as u32;
    let col = (i - src[..i].rfind('\n').map_or(0, |j| j + 1)) as u32 + skip;
    Pos { line, col }
}

fn sym(pkg: &str, desc: &str) -> String {
    format!("rust-analyzer cargo {pkg} 0.1.0 {desc}")
}

fn std_sym(desc: &str) -> String {
    format!("rust-analyzer cargo std https://github.com/rust-lang/rust/library/std {desc}")
}

fn core_sym(desc: &str) -> String {
    format!("rust-analyzer cargo core https://github.com/rust-lang/rust/library/core {desc}")
}

fn def(src: &str, name: &str, indent: &str, symbol: &str) -> Def {
    let needle = format!("fn {name}");
    let name_at = at(src, &needle, 0, 3);
    let from = src.match_indices(&needle).next().expect(name).0;
    let close = format!("\n{indent}}}\n");
    let end = from + src[from..].find(&close).expect("end") + close.len() - 1;
    let end_line = src[..end].matches('\n').count() as u32;
    Def {
        symbol: sym("worker", symbol).into(),
        at: name_at,
        range: Range {
            start: Pos {
                line: name_at.line,
                col: 0,
            },
            end: Pos {
                line: end_line,
                col: indent.len() as u32 + 1,
            },
        },
    }
}

fn reference(src: &str, symbol: String, needle: &str, n: usize, skip: u32) -> Ref {
    Ref {
        symbol: symbol.into(),
        at: at(src, needle, n, skip),
    }
}

fn input() -> (Index, Workspace) {
    let mut guard_defs = vec![
        def(GUARD_SRC, "notify", "    ", "guard/impl#[Sink]notify()."),
        def(
            GUARD_SRC,
            "launch_method",
            "    ",
            "guard/impl#[Sink]launch_method().",
        ),
        def(
            GUARD_SRC,
            "launch_supervised",
            "",
            "guard/launch_supervised().",
        ),
        def(
            GUARD_SRC,
            "launch_catch_direct",
            "",
            "guard/launch_catch_direct().",
        ),
        def(GUARD_SRC, "launch_layered", "", "guard/launch_layered()."),
        def(GUARD_SRC, "run_inline", "", "guard/run_inline()."),
        def(
            GUARD_SRC,
            "run_inline_guarded",
            "",
            "guard/run_inline_guarded().",
        ),
        def(GUARD_SRC, "pass_only", "", "guard/pass_only()."),
        def(
            GUARD_SRC,
            "spawn_other_and_run_sync",
            "",
            "guard/spawn_other_and_run_sync().",
        ),
        def(GUARD_SRC, "heartbeat_loop", "", "guard/heartbeat_loop()."),
    ];
    guard_defs.sort_by_key(|d| (d.range.start, d.at));

    let builder_spawn = std_sym("thread/builder/impl#[Builder]spawn().");
    let thread_spawn = std_sym("thread/spawn().");
    let catch_unwind = std_sym("panic/catch_unwind().");
    let assert_unwind_safe = core_sym("panic/unwind_safe/AssertUnwindSafe#");

    let mut guard_refs = vec![
        reference(
            GUARD_SRC,
            thread_spawn.clone(),
            "thread::spawn(move || {",
            0,
            8,
        ),
        reference(
            GUARD_SRC,
            catch_unwind.clone(),
            "catch_unwind(AssertUnwindSafe(job))",
            0,
            0,
        ),
        reference(
            GUARD_SRC,
            assert_unwind_safe.clone(),
            "AssertUnwindSafe(job)",
            0,
            0,
        ),
        reference(GUARD_SRC, builder_spawn.clone(), ".spawn(move || {", 0, 1),
        reference(
            GUARD_SRC,
            catch_unwind.clone(),
            "catch_unwind(AssertUnwindSafe(job))",
            1,
            0,
        ),
        reference(
            GUARD_SRC,
            assert_unwind_safe.clone(),
            "AssertUnwindSafe(job)",
            1,
            0,
        ),
        reference(
            GUARD_SRC,
            sym("worker", "guard/impl#[Sink]notify()."),
            "sink.notify()",
            0,
            5,
        ),
        reference(
            GUARD_SRC,
            thread_spawn.clone(),
            "thread::spawn(move || {",
            1,
            8,
        ),
        reference(GUARD_SRC, catch_unwind.clone(), "catch_unwind(job)", 0, 0),
        reference(
            GUARD_SRC,
            sym("worker", "guard/launch_supervised()."),
            "launch_supervised(\"layered\"",
            0,
            0,
        ),
        reference(
            GUARD_SRC,
            catch_unwind,
            "catch_unwind(AssertUnwindSafe(job))",
            2,
            0,
        ),
        reference(GUARD_SRC, assert_unwind_safe, "AssertUnwindSafe(job)", 2, 0),
        reference(GUARD_SRC, thread_spawn, "thread::spawn(move || {", 2, 8),
        reference(
            GUARD_SRC,
            sym("worker", "guard/heartbeat_loop()."),
            "heartbeat_loop()",
            0,
            0,
        ),
    ];
    guard_refs.sort_by_key(|r| r.at);

    // Local occurrences for each wrapper's parameters and uses.
    let mut guard_local_occ: Vec<(Pos, Sym, bool)> = vec![
        // Sink::launch_method(&self, _tag, job)
        (at(GUARD_SRC, "job: F)", 0, 0), "local 11".into(), true),
        (
            at(GUARD_SRC, "AssertUnwindSafe(job)", 0, 17),
            "local 11".into(),
            false,
        ),
        // launch_supervised(label, sink, job)
        (at(GUARD_SRC, "label: String", 0, 0), "local 1".into(), true),
        (at(GUARD_SRC, "name(label)", 0, 5), "local 1".into(), false),
        (
            at(GUARD_SRC, "sink: Sink, job", 0, 0),
            "local 2".into(),
            true,
        ),
        (
            at(GUARD_SRC, "sink.notify()", 0, 0),
            "local 2".into(),
            false,
        ),
        (at(GUARD_SRC, "job: F)", 1, 0), "local 3".into(), true),
        (
            at(GUARD_SRC, "AssertUnwindSafe(job)", 1, 17),
            "local 3".into(),
            false,
        ),
        // launch_catch_direct(job)
        (at(GUARD_SRC, "job: F)", 2, 0), "local 4".into(), true),
        (
            at(GUARD_SRC, "catch_unwind(job)", 0, 13),
            "local 4".into(),
            false,
        ),
        // launch_layered(sink, task)
        (
            at(GUARD_SRC, "sink: Sink, task", 0, 0),
            "local 5".into(),
            true,
        ),
        (at(GUARD_SRC, ", sink, task", 0, 2), "local 5".into(), false),
        (at(GUARD_SRC, "task: F)", 0, 0), "local 6".into(), true),
        (at(GUARD_SRC, ", sink, task", 0, 8), "local 6".into(), false),
        // run_inline(job)
        (at(GUARD_SRC, "job: F)", 3, 0), "local 7".into(), true),
        (at(GUARD_SRC, "job();", 0, 0), "local 7".into(), false),
        // run_inline_guarded(job)
        (at(GUARD_SRC, "job: F)", 4, 0), "local 8".into(), true),
        (
            at(GUARD_SRC, "AssertUnwindSafe(job)", 2, 17),
            "local 8".into(),
            false,
        ),
        // pass_only(job)
        (at(GUARD_SRC, "job: F) -> F", 0, 0), "local 9".into(), true),
        (at(GUARD_SRC, "\n    job\n}", 0, 5), "local 9".into(), false),
        // spawn_other_and_run_sync(job)
        (at(GUARD_SRC, "job: F)", 6, 0), "local 10".into(), true),
        (at(GUARD_SRC, "job();", 1, 0), "local 10".into(), false),
    ];
    guard_local_occ.sort();
    let guard_locals: Vec<Pos> = guard_local_occ.iter().map(|(p, _, _)| *p).collect();
    let mut guard_local_info = HashMap::new();
    for i in 1..=11 {
        guard_local_info.insert(
            format!("local {i}").into(),
            LocalInfo {
                kind: LocalKind::Param,
                sig: None,
            },
        );
    }

    let mut engine_defs = vec![
        def(ENGINE_SRC, "pre_name", "", "engine/pre_name()."),
        def(ENGINE_SRC, "build_label", "", "engine/build_label()."),
        def(ENGINE_SRC, "make_sink", "", "engine/make_sink()."),
        def(
            ENGINE_SRC,
            "prep_before_spawn",
            "",
            "engine/prep_before_spawn().",
        ),
        def(ENGINE_SRC, "prep_factory", "", "engine/prep_factory()."),
        def(ENGINE_SRC, "build_job", "", "engine/build_job()."),
        def(ENGINE_SRC, "direct_worker", "", "engine/direct_worker()."),
        def(ENGINE_SRC, "make_direct", "", "engine/make_direct()."),
        def(ENGINE_SRC, "drive_stream", "", "engine/drive_stream()."),
        def(
            ENGINE_SRC,
            "direct_catch_worker",
            "",
            "engine/direct_catch_worker().",
        ),
        def(ENGINE_SRC, "layered_worker", "", "engine/layered_worker()."),
        def(
            ENGINE_SRC,
            "deferred_worker",
            "",
            "engine/deferred_worker().",
        ),
        def(ENGINE_SRC, "inline_worker", "", "engine/inline_worker()."),
        def(
            ENGINE_SRC,
            "inline_guarded_worker",
            "",
            "engine/inline_guarded_worker().",
        ),
        def(
            ENGINE_SRC,
            "passthrough_worker",
            "",
            "engine/passthrough_worker().",
        ),
        def(
            ENGINE_SRC,
            "sync_after_other_spawn",
            "",
            "engine/sync_after_other_spawn().",
        ),
        def(ENGINE_SRC, "pre_method_tag", "", "engine/pre_method_tag()."),
        def(ENGINE_SRC, "method_worker", "", "engine/method_worker()."),
        def(ENGINE_SRC, "start_all", "", "engine/start_all()."),
    ];
    engine_defs.sort_by_key(|d| (d.range.start, d.at));

    let mut engine_refs = vec![
        reference(
            ENGINE_SRC,
            std_sym("thread/spawn()."),
            "thread::spawn(make_direct",
            0,
            8,
        ),
        reference(
            ENGINE_SRC,
            sym("worker", "engine/make_direct()."),
            "make_direct()",
            1,
            0,
        ),
        reference(
            ENGINE_SRC,
            sym("worker", "engine/pre_name()."),
            "pre_name()",
            1,
            0,
        ),
        reference(ENGINE_SRC, builder_spawn, ".spawn(move || {", 0, 1),
        reference(
            ENGINE_SRC,
            sym("worker", "engine/direct_worker()."),
            "direct_worker()",
            1,
            0,
        ),
        reference(
            ENGINE_SRC,
            sym("worker", "guard/launch_supervised()."),
            "launch_supervised(build_label",
            0,
            0,
        ),
        reference(
            ENGINE_SRC,
            sym("worker", "engine/build_label()."),
            "build_label()",
            1,
            0,
        ),
        reference(
            ENGINE_SRC,
            sym("worker", "engine/make_sink()."),
            "make_sink()",
            1,
            0,
        ),
        reference(
            ENGINE_SRC,
            sym("worker", "engine/drive_stream()."),
            "drive_stream()",
            1,
            0,
        ),
        reference(
            ENGINE_SRC,
            sym("worker", "guard/launch_catch_direct()."),
            "launch_catch_direct(move",
            0,
            0,
        ),
        reference(
            ENGINE_SRC,
            sym("worker", "engine/direct_catch_worker()."),
            "direct_catch_worker()",
            1,
            0,
        ),
        reference(
            ENGINE_SRC,
            sym("worker", "guard/launch_layered()."),
            "launch_layered(Sink",
            0,
            0,
        ),
        reference(
            ENGINE_SRC,
            sym("worker", "engine/layered_worker()."),
            "layered_worker()",
            1,
            0,
        ),
        reference(
            ENGINE_SRC,
            sym("worker", "guard/launch_supervised()."),
            "launch_supervised(\"block\"",
            0,
            0,
        ),
        reference(
            ENGINE_SRC,
            sym("worker", "engine/prep_before_spawn()."),
            "prep_before_spawn()",
            1,
            0,
        ),
        reference(
            ENGINE_SRC,
            sym("worker", "engine/deferred_worker()."),
            "deferred_worker(cfg)",
            0,
            0,
        ),
        reference(
            ENGINE_SRC,
            sym("worker", "guard/launch_supervised()."),
            "launch_supervised(\"factory\"",
            0,
            0,
        ),
        reference(
            ENGINE_SRC,
            sym("worker", "engine/build_job()."),
            "build_job(prep_factory",
            0,
            0,
        ),
        reference(
            ENGINE_SRC,
            sym("worker", "engine/prep_factory()."),
            "prep_factory()",
            1,
            0,
        ),
        reference(
            ENGINE_SRC,
            sym("worker", "guard/run_inline()."),
            "run_inline(move",
            0,
            0,
        ),
        reference(
            ENGINE_SRC,
            sym("worker", "engine/inline_worker()."),
            "inline_worker()",
            1,
            0,
        ),
        reference(
            ENGINE_SRC,
            sym("worker", "guard/run_inline_guarded()."),
            "run_inline_guarded(move",
            0,
            0,
        ),
        reference(
            ENGINE_SRC,
            sym("worker", "engine/inline_guarded_worker()."),
            "inline_guarded_worker()",
            1,
            0,
        ),
        reference(
            ENGINE_SRC,
            sym("worker", "guard/pass_only()."),
            "pass_only(move",
            0,
            0,
        ),
        reference(
            ENGINE_SRC,
            sym("worker", "engine/passthrough_worker()."),
            "passthrough_worker()",
            1,
            0,
        ),
        reference(
            ENGINE_SRC,
            sym("worker", "guard/spawn_other_and_run_sync()."),
            "spawn_other_and_run_sync(move",
            0,
            0,
        ),
        reference(
            ENGINE_SRC,
            sym("worker", "engine/sync_after_other_spawn()."),
            "sync_after_other_spawn()",
            1,
            0,
        ),
        reference(
            ENGINE_SRC,
            sym("worker", "guard/impl#[Sink]launch_method()."),
            "runner.launch_method(",
            0,
            7,
        ),
        reference(
            ENGINE_SRC,
            sym("worker", "engine/pre_method_tag()."),
            "pre_method_tag()",
            1,
            0,
        ),
        reference(
            ENGINE_SRC,
            sym("worker", "engine/method_worker()."),
            "method_worker()",
            1,
            0,
        ),
    ];
    engine_refs.sort_by_key(|r| r.at);

    let mut symbols = HashMap::new();
    for d in guard_defs.iter().chain(&engine_defs) {
        symbols.insert(
            d.symbol.clone(),
            Info {
                kind: if d.symbol.contains("impl#") {
                    Kind::Method
                } else {
                    Kind::Function
                },
                doc: None,
                sig: None,
            },
        );
    }

    let documents = vec![
        Document {
            path: "worker/src/guard.rs".into(),
            defs: guard_defs,
            refs: guard_refs,
            locals: guard_locals,
            local_occ: guard_local_occ,
            local_info: guard_local_info,
        },
        Document {
            path: "worker/src/engine.rs".into(),
            defs: engine_defs,
            refs: engine_refs,
            locals: Vec::new(),
            local_occ: Vec::new(),
            local_info: HashMap::new(),
        },
    ];
    let ws = Workspace {
        packages: vec![Package {
            name: "worker".into(),
            dir: "worker".into(),
            description: None,
            targets: vec![Target {
                name: "worker".into(),
                kind: vec!["lib".into()],
                src_path: "worker/src/lib.rs".into(),
                optional_feature: false,
                ..Default::default()
            }],
            deps: Some(Vec::new()),
            dev_deps: Some(Vec::new()),
            ..Default::default()
        }],
    };
    (Index { documents, symbols }, ws)
}

#[test]
fn guarded_spawn_wrappers_apply_spawn_only_to_deferred_task_bodies() {
    let (index, ws) = input();
    let read = |p: &str| match p {
        "worker/src/guard.rs" => Some(GUARD_SRC.to_string()),
        "worker/src/engine.rs" => Some(ENGINE_SRC.to_string()),
        _ => None,
    };
    let (atlas, _) = atlas_extract::extract(&Input {
        index: &index,
        workspace: &ws,
        read: &read,
        repo: Repo {
            name: "worker".into(),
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
    });

    let edges_for = |from: &str, to: &str| -> Vec<EdgeKind> {
        atlas
            .base
            .edges
            .iter()
            .filter(|e| e.from == from && e.to == to)
            .map(|e| e.kind)
            .collect()
    };

    let start = "worker::engine::start_all";

    // Positive: direct spawn, catch_unwind(AssertUnwindSafe(job)), catch_unwind(job),
    // two-level forwarding wrapper, and closure returned from a block — each has exactly one
    // `spawn` edge and no duplicate `call` edge.
    for target in [
        "worker::engine::direct_worker",
        "worker::engine::drive_stream",
        "worker::engine::direct_catch_worker",
        "worker::engine::layered_worker",
        "worker::engine::deferred_worker",
        "worker::engine::method_worker",
    ] {
        assert_eq!(
            edges_for(start, target),
            vec![EdgeKind::Spawn],
            "expected single spawn edge {start} -> {target}"
        );
    }

    // Calls to the wrappers themselves stay plain `call`.
    assert_eq!(
        edges_for(start, "worker::guard::launch_supervised"),
        vec![EdgeKind::Call]
    );
    assert_eq!(
        edges_for(start, "worker::guard::launch_catch_direct"),
        vec![EdgeKind::Call]
    );
    assert_eq!(
        edges_for(start, "worker::guard::launch_layered"),
        vec![EdgeKind::Call]
    );
    assert_eq!(
        edges_for(start, "worker::guard::Sink::launch_method"),
        vec![EdgeKind::Call]
    );

    // Negative: pre-call arguments evaluated on the caller thread must remain `call`.
    for target in [
        "worker::engine::pre_name",
        "worker::engine::make_direct",
        "worker::engine::build_label",
        "worker::engine::make_sink",
        "worker::engine::prep_before_spawn",
        "worker::engine::build_job",
        "worker::engine::prep_factory",
        "worker::engine::pre_method_tag",
    ] {
        assert_eq!(
            edges_for(start, target),
            vec![EdgeKind::Call],
            "pre-call argument {target} must stay call, not spawn"
        );
    }

    // Negative: same-thread wrappers and wrappers that spawn a different task while executing
    // `job` synchronously must remain `call`.
    for target in [
        "worker::engine::inline_worker",
        "worker::engine::inline_guarded_worker",
        "worker::engine::sync_after_other_spawn",
    ] {
        assert_eq!(
            edges_for(start, target),
            vec![EdgeKind::Call],
            "non-spawning wrapper target {target} must stay call, not spawn"
        );
    }

    // Discarded pass-through wrapper (`let _ = pass_only(move || passthrough_worker())`) never
    // executes the closure, so it produces neither a `spawn` edge nor a false `call` edge.
    assert_eq!(
        edges_for(start, "worker::engine::passthrough_worker"),
        vec![],
        "discarded pass-through closure must produce no edge"
    );

    // The unrelated thread spawned inside `spawn_other_and_run_sync` itself stays `spawn`.
    assert_eq!(
        edges_for(
            "worker::guard::spawn_other_and_run_sync",
            "worker::guard::heartbeat_loop"
        ),
        vec![EdgeKind::Spawn]
    );
}
