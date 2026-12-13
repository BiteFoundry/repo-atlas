use super::*;
use crate::Input;
use crate::index::{Def, Document, Index, Info, Kind, Ref, Sym};
use crate::workspace::{Package, Target, Workspace};
use atlas_common::config::Config;
use atlas_model::schema::{BaseCommit, EdgeKind, Repo};

pub(super) fn assert_full_scan<'a>(
    actual: &WorkspaceParamSummary<'a>,
    ctx: &'a Ctx<'a>,
    skip_doc: &[bool],
    impls: &crate::TraitImpls<'a>,
    found: &adapters::Found,
    facts: &[DocumentFacts<'_>],
) {
    assert_eq!(
        actual,
        &full_scan::analyze_workspace_params_full_scan(ctx, skip_doc, impls, found, facts, &mut 0)
    );
}

#[test]
fn callback_contracts_apply_to_the_registered_argument() {
    let input = "rust-analyzer cargo cpal 0.18.2 traits/DeviceTrait#build_input_stream().";
    assert!(dependency_callback("cpal", input, 1));
    assert!(dependency_callback("cpal", input, 2));
    assert!(!dependency_callback("cpal", input, 0));
    assert!(!dependency_callback(
        "external",
        "rust-analyzer cargo external 0.1.0 register().",
        0
    ));
}

#[test]
fn sig_param_detects_callables_and_rejects_generic_value_sinks() {
    assert!(!sig_param_is_callable(
        "pub const fn black_box<T>(dummy: T) -> T",
        false,
        0
    ));
    assert!(!sig_param_is_callable("pub fn drop<T>(_x: T)", false, 0));
    assert!(!sig_param_is_callable(
        "pub fn push(&mut self, value: T)",
        true,
        0
    ));
    assert!(!sig_param_is_callable(
        "pub fn new(x: T) -> Box<T>",
        false,
        0
    ));

    assert!(sig_param_is_callable(
        "fn any<F>(&mut self, f: F) -> bool where Self: Sized, F: FnMut(Self::Item) -> bool",
        true,
        0
    ));
    assert!(sig_param_is_callable(
        "pub fn map<U, F>(self, f: F) -> Option<U> where F: FnOnce(T) -> U",
        true,
        0
    ));
    assert!(sig_param_is_callable(
        "pub fn draw<F>(&mut self, f: F) -> io::Result<CompletedFrame<'_>> where F: FnOnce(&mut Frame)",
        true,
        0
    ));
    assert!(sig_param_is_callable(
        "pub fn new<F, I, S, B>(factory: F) -> Self where F: Fn() -> I + Send + Clone + 'static",
        false,
        0
    ));
    assert!(sig_param_is_callable(
        "pub fn configure<F>(self, f: F) -> Self where F: FnOnce(&mut ServiceConfig)",
        true,
        0
    ));
    assert!(sig_param_is_callable(
        "fn build_input_stream<T, D, E>(&self, config: &StreamConfig, data_callback: D, error_callback: E, timeout: Option<Duration>) -> Result<Self::Stream, BuildStreamError> where D: FnMut(&[T], &InputCallbackInfo) + Send + 'static, E: FnMut(StreamError) + Send + 'static",
        true,
        1
    ));
    assert!(sig_param_is_callable(
        "fn build_input_stream<T, D, E>(&self, config: &StreamConfig, data_callback: D, error_callback: E, timeout: Option<Duration>) -> Result<Self::Stream, BuildStreamError> where D: FnMut(&[T], &InputCallbackInfo) + Send + 'static, E: FnMut(StreamError) + Send + 'static",
        true,
        2
    ));
    assert!(!sig_param_is_callable(
        "fn build_input_stream<T, D, E>(&self, config: &StreamConfig, data_callback: D, error_callback: E, timeout: Option<Duration>) -> Result<Self::Stream, BuildStreamError> where D: FnMut(&[T], &InputCallbackInfo) + Send + 'static, E: FnMut(StreamError) + Send + 'static",
        true,
        0
    ));
    assert!(sig_param_is_callable(
        "pub unsafe fn EnumWindows(lpenumfunc: WNDENUMPROC, lparam: LPARAM) -> Result<()>",
        false,
        0
    ));
    assert!(sig_param_is_callable(
        "pub fn set_hook(hook: Box<dyn for<'a, 'b> Fn(&'a PanicHookInfo<'b>) + Sync + Send + 'static>)",
        false,
        0
    ));
    assert!(sig_param_is_callable(
        "pub fn spawn<F, T>(f: F) -> JoinHandle<T> where F: FnOnce() -> T + Send + 'static",
        false,
        0
    ));
}

#[test]
fn rayon_core_scip_symbols_are_recognized_for_spawn_and_scope() {
    for raw in [
        "rust-analyzer cargo rayon-core 1.13.0 spawn/spawn().",
        "rust-analyzer cargo rayon-core 1.13.0 spawn/spawn_fifo().",
        "rust-analyzer cargo rayon-core 1.13.0 scope/impl#[`Scope<'scope>`]spawn().",
        "rust-analyzer cargo rayon-core 1.13.0 scope/impl#[`ScopeFifo<'scope>`]spawn_fifo().",
        "rust-analyzer cargo rayon 1.12.0 spawn/spawn().",
    ] {
        let sym = Symbol::parse(raw).expect("symbol");
        assert!(
            is_direct_spawn_symbol(raw, &sym, Some(0)),
            "expected direct spawn for {raw}"
        );
    }

    for raw in [
        "rust-analyzer cargo rayon-core 1.13.0 join/join().",
        "rust-analyzer cargo rayon 1.12.0 join/join().",
    ] {
        let sym = Symbol::parse(raw).expect("symbol");
        assert!(is_direct_spawn_symbol(raw, &sym, Some(0)), "{raw} arg 0");
        assert!(is_direct_spawn_symbol(raw, &sym, Some(1)), "{raw} arg 1");
        assert!(!is_direct_spawn_symbol(raw, &sym, Some(2)), "{raw} arg 2");
    }

    for raw in [
        "rust-analyzer cargo rayon-core 1.13.0 thread_pool/impl#[ThreadPoolBuilder]spawn_handler().",
        "rust-analyzer cargo other 0.1.0 join/join().",
    ] {
        let sym = Symbol::parse(raw).expect("symbol");
        assert!(
            !is_direct_spawn_symbol(raw, &sym, Some(0)),
            "did not expect direct spawn for {raw}"
        );
    }

    for name in ["scope", "scope_fifo", "in_place_scope"] {
        assert!(is_known_exec_api_name(name, false, 0), "{name} arg 0");
        assert!(!is_known_exec_api_name(name, false, 1), "{name} arg 1");
    }
}

const RAYON_SOURCE: &str = r#"fn cb_join_a() {}
fn cb_join_b() {}
fn cb_scope() {}
fn cb_scope_fifo() {}
fn cb_in_place() {}
fn cb_spawn() {}
fn cb_spawn_fifo() {}
fn cb_unused() {}

fn caller_join() {
    rayon::join(|| cb_join_a(), || cb_join_b());
}

fn caller_scope() {
    rayon::scope(|s| { s.spawn(|_| cb_scope()); });
}

fn caller_scope_fifo() {
    rayon::scope_fifo(|s| { s.spawn_fifo(|_| cb_scope_fifo()); });
}

fn caller_in_place() {
    rayon::in_place_scope(|s| { s.spawn(|_| cb_in_place()); });
}

fn caller_spawn() {
    rayon::spawn(|| cb_spawn());
}

fn caller_spawn_fifo() {
    rayon::spawn_fifo(|| cb_spawn_fifo());
}

fn caller_unused() {
    let _cl = || cb_unused();
}
"#;

fn rayon_index(src: &str) -> Index {
    let find = |needle: &str| -> Pos {
        let off = src.find(needle).expect(needle);
        let before = &src[..off];
        let line = before.bytes().filter(|&b| b == b'\n').count() as u32;
        let col = before.rsplit('\n').next().unwrap_or("").len() as u32;
        Pos { line, col }
    };
    let fn_names = [
        "cb_join_a",
        "cb_join_b",
        "cb_scope",
        "cb_scope_fifo",
        "cb_in_place",
        "cb_spawn",
        "cb_spawn_fifo",
        "cb_unused",
        "caller_join",
        "caller_scope",
        "caller_scope_fifo",
        "caller_in_place",
        "caller_spawn",
        "caller_spawn_fifo",
        "caller_unused",
    ];
    let lines: Vec<&str> = src.lines().collect();
    let mut defs = Vec::new();
    let mut symbols = HashMap::new();
    for name in fn_names {
        let sym: Sym = format!("rust-analyzer cargo demo 0.1.0 {name}().").into();
        let at = find(&format!("fn {name}("));
        let end_line = (at.line as usize..lines.len())
            .find(|&l| lines[l].ends_with('}'))
            .expect("closing brace") as u32;
        defs.push(Def {
            symbol: sym.clone(),
            at: Pos {
                line: at.line,
                col: at.col + 3,
            },
            range: Range {
                start: Pos {
                    line: at.line,
                    col: 0,
                },
                end: Pos {
                    line: end_line,
                    col: lines[end_line as usize].len() as u32,
                },
            },
        });
        symbols.insert(
            sym,
            Info {
                kind: Kind::Function,
                doc: None,
                sig: None,
            },
        );
    }

    let refs = rayon_refs(src);
    let mut ix = Index {
        documents: vec![Document {
            path: "demo/src/lib.rs".into(),
            defs,
            refs,
            locals: Vec::new(),
            local_occ: Vec::new(),
            local_info: HashMap::new(),
        }],
        symbols,
    };
    ix.documents[0].refs.sort_by_key(|r| r.at);
    ix
}

fn rayon_refs(src: &str) -> Vec<Ref> {
    let find_call = |anchor: &str, needle: &str, skip: u32| -> Pos {
        let start = src.find(anchor).expect(anchor);
        let rel = src[start..].find(needle).expect(needle);
        let off = start + rel + skip as usize;
        let before = &src[..off];
        let line = before.bytes().filter(|&b| b == b'\n').count() as u32;
        let col = before.rsplit('\n').next().unwrap_or("").len() as u32;
        Pos { line, col }
    };

    let find_after = |anchor: &str, needle: &str| find_call(anchor, needle, 0);
    vec![
            Ref {
                symbol: "rust-analyzer cargo rayon-core 1.13.0 join/join().".into(),
                at: find_call("fn caller_join", "::join(", 2),
            },
            Ref {
                symbol: "rust-analyzer cargo demo 0.1.0 cb_join_a().".into(),
                at: find_after("fn caller_join", "cb_join_a"),
            },
            Ref {
                symbol: "rust-analyzer cargo demo 0.1.0 cb_join_b().".into(),
                at: find_after("fn caller_join", "cb_join_b"),
            },
            Ref {
                symbol: "rust-analyzer cargo rayon-core 1.13.0 scope/scope().".into(),
                at: find_call("fn caller_scope()", "::scope(", 2),
            },
            Ref {
                symbol: "rust-analyzer cargo rayon-core 1.13.0 scope/impl#[`Scope<'scope>`]spawn()."
                    .into(),
                at: find_call("fn caller_scope()", ".spawn(", 1),
            },
            Ref {
                symbol: "rust-analyzer cargo demo 0.1.0 cb_scope().".into(),
                at: find_after("fn caller_scope()", "cb_scope"),
            },
            Ref {
                symbol: "rust-analyzer cargo rayon-core 1.13.0 scope/scope_fifo().".into(),
                at: find_call("fn caller_scope_fifo", "::scope_fifo(", 2),
            },
            Ref {
                symbol:
                    "rust-analyzer cargo rayon-core 1.13.0 scope/impl#[`ScopeFifo<'scope>`]spawn_fifo()."
                        .into(),
                at: find_call("fn caller_scope_fifo", ".spawn_fifo(", 1),
            },
            Ref {
                symbol: "rust-analyzer cargo demo 0.1.0 cb_scope_fifo().".into(),
                at: find_after("fn caller_scope_fifo", "cb_scope_fifo"),
            },
            Ref {
                symbol: "rust-analyzer cargo rayon-core 1.13.0 scope/in_place_scope().".into(),
                at: find_call("fn caller_in_place", "::in_place_scope(", 2),
            },
            Ref {
                symbol: "rust-analyzer cargo rayon-core 1.13.0 scope/impl#[`Scope<'scope>`]spawn()."
                    .into(),
                at: find_call("fn caller_in_place", ".spawn(", 1),
            },
            Ref {
                symbol: "rust-analyzer cargo demo 0.1.0 cb_in_place().".into(),
                at: find_after("fn caller_in_place", "cb_in_place"),
            },
            Ref {
                symbol: "rust-analyzer cargo rayon-core 1.13.0 spawn/spawn().".into(),
                at: find_call("fn caller_spawn()", "::spawn(", 2),
            },
            Ref {
                symbol: "rust-analyzer cargo demo 0.1.0 cb_spawn().".into(),
                at: find_after("fn caller_spawn()", "cb_spawn"),
            },
            Ref {
                symbol: "rust-analyzer cargo rayon-core 1.13.0 spawn/spawn_fifo().".into(),
                at: find_call("fn caller_spawn_fifo", "::spawn_fifo(", 2),
            },
            Ref {
                symbol: "rust-analyzer cargo demo 0.1.0 cb_spawn_fifo().".into(),
                at: find_after("fn caller_spawn_fifo", "cb_spawn_fifo"),
            },
            Ref {
                symbol: "rust-analyzer cargo demo 0.1.0 cb_unused().".into(),
                at: find_after("fn caller_unused", "cb_unused"),
            },
        ]
}

#[test]
fn rayon_core_callbacks_connect_and_unused_closure_stays_unlinked() {
    let src = RAYON_SOURCE;
    let ix = rayon_index(src);
    let ws = Workspace {
        packages: vec![Package {
            name: "demo".into(),
            dir: "demo".into(),
            description: None,
            deps: Some(vec!["rayon".into(), "rayon-core".into()]),
            dev_deps: Some(Vec::new()),
            targets: vec![Target {
                name: "demo".into(),
                kind: vec!["lib".into()],
                src_path: "demo/src/lib.rs".into(),
                optional_feature: false,
                ..Default::default()
            }],
            ..Default::default()
        }],
    };
    let repo = Repo {
        name: "demo".into(),
        badge: None,
        example: None,
        version: None,
        lang: None,
        library: None,
    };
    let commit = BaseCommit {
        sha: "0000000".into(),
        title: None,
        pr: None,
        merged_at: None,
    };
    let read = |p: &str| (p == "demo/src/lib.rs").then(|| src.to_string());
    let (atlas, _) = crate::extract(&Input {
        index: &ix,
        workspace: &ws,
        config: &Config::default(),
        repo,
        commit,
        read: &read,
    });

    let name_by_id: HashMap<&str, &str> = atlas
        .base
        .functions
        .iter()
        .map(|f| (f.id.as_str(), f.name.as_str()))
        .collect();
    let edge_kinds = |from: &str, to: &str| -> Vec<EdgeKind> {
        atlas
            .base
            .edges
            .iter()
            .filter(|e| {
                name_by_id.get(e.from.as_str()) == Some(&from)
                    && name_by_id.get(e.to.as_str()) == Some(&to)
            })
            .map(|e| e.kind)
            .collect()
    };

    for (from, to) in [
        ("caller_join", "cb_join_a"),
        ("caller_join", "cb_join_b"),
        ("caller_scope", "cb_scope"),
        ("caller_scope_fifo", "cb_scope_fifo"),
        ("caller_in_place", "cb_in_place"),
        ("caller_spawn", "cb_spawn"),
        ("caller_spawn_fifo", "cb_spawn_fifo"),
    ] {
        assert_eq!(
            edge_kinds(from, to),
            vec![EdgeKind::Spawn],
            "expected spawn edge for {from} -> {to}"
        );
    }
    assert_eq!(
        edge_kinds("caller_unused", "cb_unused"),
        vec![],
        "unused closure must not create an edge"
    );
}
