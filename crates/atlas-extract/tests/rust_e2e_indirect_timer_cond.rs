use atlas_common::config::Config;
use atlas_extract::index::{Def, Document, Info, Kind, LocalInfo, LocalKind, Pos, Ref, Sym};
use atlas_extract::{
    Input,
    index::Index,
    workspace::{Package, Target, Workspace},
};
use atlas_model::schema::{BaseCommit, Repo};

const SRC: &str = r#"use std::sync::{Arc, mpsc::{Receiver, SyncSender}};
use std::time::{Duration, Instant};

struct Shared { producer: Arc<dyn Fn()> }
struct Worker { task: Arc<dyn Fn()> }
struct Saved { sleeping: Arc<dyn Fn()> }
fn stored_target() {}
fn store_only(saved: Saved) { let _unused = || { (saved.sleeping)(); Worker { task: Arc::clone(&saved.sleeping) } }; }
fn dormant_field() { store_only(Saved { sleeping: Arc::new(stored_target) }); }
fn run_remote() {}
fn install(producer: Arc<dyn Fn()>) -> Shared { Shared { producer } }
fn start() { let shared = install(Arc::new(run_remote)); launch(shared); }
fn launch(shared: Shared) { let worker = Worker { task: Arc::clone(&shared.producer) }; let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (worker.task)())); }

enum Handshake { Local { connect: Box<dyn FnOnce()> } }
fn connect_channel() {}
fn prepare(connect: impl FnOnce() + 'static) -> Handshake { Handshake::Local { connect: Box::new(connect) } }
fn dispatch(h: Handshake) { let Handshake::Local { connect } = h; invoke(connect); }
fn invoke(run: impl FnOnce()) { run(); }
fn begin() { dispatch(prepare(connect_channel)); }
fn upgrade() -> usize { 7 }
fn print_result(command: fn() -> usize) { println!("{}", command()); }
fn early() { print_result(upgrade); }
fn by_mut(callback: &mut dyn FnMut()) { (*callback)(); }
fn borrowed() { by_mut(&mut run_remote); }

fn background() {}
fn foreground() {}
fn never_run() {}
async fn jobs() {
    let pending = async move { background(); };
    tokio::task::spawn_local(pending);
    let waited = async { foreground(); };
    waited.await;
    let _unused = async { never_run(); };
    let _ = async { never_run(); };
}

struct Command;
struct WakingSender<T> { inner: SyncSender<T> }
impl<T> WakingSender<T> {
    fn try_send(&self, value: T) { let _ = self.inner.try_send(value); }
}
fn message() -> Command { Command }
fn emit(tx: &WakingSender<Command>) { tx.try_send(message()); }
struct Outbox { sender: SyncSender<Command> }
fn emit_field(out: &Outbox) { let _ = out.sender.try_send(message()); }
fn receive(rx: &Receiver<Command>) { let _ = rx.recv_timeout(Duration::from_secs(1)); }

async fn bounded() {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop { if Instant::now() >= deadline { break; } tokio::time::sleep(Duration::from_millis(150)).await; }
}
async fn retries() {
    for _ in 0..4 { tokio::time::sleep(Duration::from_millis(150)).await; }
}
async fn elapsed() {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(2) { tokio::time::sleep(Duration::from_millis(150)).await; }
}
async fn periodic() {
    loop { let _sample = Instant::now(); tokio::time::sleep(Duration::from_millis(150)).await; }
}
async fn ticking() {
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline { tick.tick().await; }
}
fn timers() {
    tokio::spawn(bounded()); tokio::spawn(retries()); tokio::spawn(elapsed()); tokio::spawn(periodic()); tokio::spawn(ticking());
}
"#;

#[test]
fn indirect_calls_channel_forwarding_and_timer_roots() {
    let index = index();
    let ws = Workspace {
        packages: vec![Package {
            name: "track-c".into(),
            dir: String::new(),
            targets: vec![Target {
                name: "track_c".into(),
                kind: vec!["lib".into()],
                src_path: "src/lib.rs".into(),
                ..Default::default()
            }],
            ..Default::default()
        }],
    };
    let (atlas, report) = atlas_extract::extract(&Input {
        index: &index,
        workspace: &ws,
        read: &|p| (p == "src/lib.rs").then(|| SRC.to_owned()),
        repo: Repo {
            name: "track-c".into(),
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
    let edges = |from: &str, to: &str| {
        atlas
            .base
            .edges
            .iter()
            .filter(|e| e.from == format!("track_c::{from}") && e.to == format!("track_c::{to}"))
            .map(|e| e.kind.as_str())
            .collect::<Vec<_>>()
    };
    for (from, to, kind) in [
        ("start", "run_remote", "call"),
        ("begin", "connect_channel", "call"),
        ("early", "upgrade", "call"),
        ("borrowed", "run_remote", "call"),
        ("jobs", "background", "spawn"),
        ("jobs", "foreground", "call"),
        ("emit", "receive", "chan"),
        ("emit_field", "receive", "chan"),
    ] {
        assert_eq!(edges(from, to), [kind], "{from} -> {to}");
    }
    assert!(edges("jobs", "never_run").is_empty());
    assert!(edges("dormant_field", "stored_target").is_empty());
    assert_eq!(report.adapters.timers, 2);
    let mut timers: Vec<_> = atlas
        .base
        .commands
        .iter()
        .filter(|c| c.verb == "TIMER")
        .map(|c| c.root.as_str())
        .collect();
    timers.sort();
    assert_eq!(timers, ["track_c::periodic", "track_c::ticking"]);
}

fn positions(needle: &str, word: &str) -> impl Iterator<Item = Pos> {
    assert!(needle.contains(word), "{needle} / {word}");
    let offset = needle.rfind(word).unwrap();
    SRC.lines().enumerate().flat_map(move |(line, text)| {
        text.match_indices(needle).map(move |(col, _)| Pos {
            line: line as u32,
            col: (col + offset) as u32,
        })
    })
}

// Relevant SCIP facts from rust-analyzer 1.99.1, located by their source spelling.
fn index() -> Index {
    let mut ix = Index::default();
    let mut d = Document {
        path: "src/lib.rs".into(),
        defs: vec![],
        refs: vec![],
        locals: vec![],
        local_occ: vec![],
        local_info: Default::default(),
    };
    let ws = |desc: &str| -> Sym { format!("rust-analyzer cargo track-c 0.1.0 {desc}").into() };
    let info = |kind| Info {
        kind,
        doc: None,
        sig: None,
    };
    let wrapper = ws("impl#[`WakingSender<T>`]try_send().");
    for (at, range) in atlas_extract::syntax::parse(SRC).unwrap().fn_items {
        let line = SRC.lines().nth(at.line as usize).unwrap();
        let name = line[at.col as usize..].split('(').next().unwrap();
        let (symbol, kind) = if name == "try_send" {
            (wrapper.clone(), Kind::Method)
        } else {
            (ws(&format!("{name}().")), Kind::Function)
        };
        ix.symbols.insert(symbol.clone(), info(kind));
        d.defs.push(Def { at, range, symbol });
    }
    let mut refs = |needle: &str, word: &str, symbol: Sym| {
        let ps: Vec<_> = positions(needle, word).collect();
        assert!(!ps.is_empty(), "{needle}");
        d.refs.extend(ps.into_iter().map(|at| Ref {
            at,
            symbol: symbol.clone(),
        }));
    };
    for (needle, name) in [
        ("{ store_only(", "store_only"),
        ("new(stored_target)", "stored_target"),
        ("{ by_mut(", "by_mut"),
        ("&mut run_remote)", "run_remote"),
        ("= install(", "install"),
        ("new(run_remote", "run_remote"),
        ("; launch(", "launch"),
        ("; invoke(", "invoke"),
        ("{ dispatch(", "dispatch"),
        ("dispatch(prepare", "prepare"),
        ("prepare(connect_channel", "connect_channel"),
        ("{ print_result(", "print_result"),
        ("print_result(upgrade", "upgrade"),
        ("{ background();", "background"),
        ("{ foreground();", "foreground"),
        ("{ never_run();", "never_run"),
        ("try_send(message(", "message"),
    ] {
        refs(needle, name, ws(&format!("{name}().")));
    }
    for name in ["bounded", "retries", "elapsed", "periodic", "ticking"] {
        refs(&format!("spawn({name}"), name, ws(&format!("{name}().")));
    }
    for (needle, word, desc) in [
        ("Shared { producer }", "producer", "Shared#producer."),
        ("&shared.producer", "producer", "Shared#producer."),
        ("{ task: Arc::clone", "task", "Worker#task."),
        ("worker.task", "task", "Worker#task."),
        (
            "Local { connect: Box::new",
            "connect",
            "Handshake#Local#connect.",
        ),
        ("Local { connect }", "connect", "Handshake#Local#connect."),
        ("self.inner", "inner", "WakingSender#inner."),
        ("saved.sleeping", "sleeping", "Saved#sleeping."),
        ("Saved { sleeping: Arc::new", "sleeping", "Saved#sleeping."),
        ("out.sender", "sender", "Outbox#sender."),
    ] {
        ix.symbols.insert(ws(desc), info(Kind::Field));
        refs(needle, word, ws(desc));
    }
    ix.symbols.get_mut(&ws("Outbox#sender.")).unwrap().sig =
        Some("sender: SyncSender<Command>".into());
    refs(
        "sender.try_send",
        "try_send",
        "rust-analyzer cargo std 1.0.0 sync/mpsc/impl#[`SyncSender<T>`]try_send().".into(),
    );
    refs(
        "panic::catch_unwind",
        "catch_unwind",
        "rust-analyzer cargo std 1.0.0 panic/catch_unwind().".into(),
    );
    refs("tx.try_send", "try_send", wrapper);
    for (needle, name, pkg, desc) in [
        ("Arc::new", "new", "alloc", "sync/impl#[`Arc<T>`]new()."),
        (
            "Arc::clone",
            "clone",
            "alloc",
            "sync/impl#[`Arc<T, A>`][Clone]clone().",
        ),
        ("Box::new", "new", "alloc", "boxed/impl#[`Box<T>`]new()."),
        (
            "task::spawn_local",
            "spawn_local",
            "tokio",
            "task/local/spawn_local().",
        ),
        (
            "inner.try_send",
            "try_send",
            "std",
            "sync/mpsc/impl#[`SyncSender<T>`]try_send().",
        ),
        (
            "rx.recv_timeout",
            "recv_timeout",
            "std",
            "sync/mpsc/impl#[`Receiver<T>`]recv_timeout().",
        ),
        ("tokio::spawn(", "spawn", "tokio", "task/spawn/spawn()."),
        ("time::sleep", "sleep", "tokio", "time/sleep/sleep()."),
        (
            "tick.tick()",
            "tick",
            "tokio",
            "time/interval/impl#[Interval]tick().",
        ),
    ] {
        refs(
            needle,
            name,
            format!("rust-analyzer cargo {pkg} 1.0.0 {desc}").into(),
        );
    }
    let mut local = |word: &str, kind, sig: &str, sites: &[&str]| {
        let sym: Sym = format!("local {}", d.local_info.len()).into();
        d.local_info.insert(
            sym.clone(),
            LocalInfo {
                kind,
                sig: Some(sig.to_owned()),
            },
        );
        for (i, site) in sites.iter().enumerate() {
            let at = positions(site, word).next().expect(site);
            d.local_occ.push((at, sym.clone(), i == 0));
            d.locals.push(at);
        }
    };
    use LocalKind::{Param, SelfParam, Variable};
    local(
        "callback",
        Param,
        "callback: &mut dyn FnMut()",
        &["by_mut(callback:", "(*callback)"],
    );
    local(
        "producer",
        Param,
        "producer: Arc<dyn Fn()>",
        &["install(producer", "Shared { producer }"],
    );
    local(
        "connect",
        Param,
        "connect: impl FnOnce()",
        &["prepare(connect:", "Box::new(connect)"],
    );
    local(
        "connect",
        Variable,
        "let connect: Box<dyn FnOnce()>",
        &["Local { connect }", "invoke(connect)"],
    );
    local(
        "run",
        Param,
        "run: impl FnOnce()",
        &["invoke(run:", "{ run();"],
    );
    local(
        "command",
        Param,
        "command: fn() -> usize",
        &["print_result(command:", "command()"],
    );
    local(
        "pending",
        Variable,
        "let pending: impl Future",
        &["let pending", "spawn_local(pending"],
    );
    local(
        "waited",
        Variable,
        "let waited: impl Future",
        &["let waited", "waited.await"],
    );
    local(
        "self",
        SelfParam,
        "self: &WakingSender<T>",
        &["&self,", "self.inner"],
    );
    local("value", Param, "value: T", &["value: T", "try_send(value)"]);
    local(
        "tx",
        Param,
        "tx: &WakingSender<Command>",
        &["emit(tx:", "tx.try_send"],
    );
    local(
        "rx",
        Param,
        "rx: &Receiver<Command>",
        &["receive(rx:", "rx.recv_timeout"],
    );
    d.refs.sort_by_key(|r| r.at);
    d.defs.sort_by_key(|d| (d.range.start, d.at));
    d.local_occ.sort();
    d.locals.sort();
    ix.documents.push(d);
    ix
}
