//! Black-box CLI acceptance tests for named `fn` items passed to higher-order functions (no
//! global `via: mono` hub edge when the caller already has the edge) and for per-binary `dyn`
//! impls (a binary only follows impls whose concrete type it can make).

use atlas_engine::Graph;
use atlas_model::History;
use atlas_model::schema::{Atlas, Edge, EdgeKind};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static TMP_SEQ: AtomicUsize = AtomicUsize::new(0);

struct WorkDir(PathBuf);

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn find_rust_analyzer() -> Option<String> {
    if Command::new("rustup")
        .args(["run", "1.99.1", "rust-analyzer", "--version"])
        .output()
        .is_ok_and(|o| o.status.success())
    {
        return Some("rustup run 1.99.1 rust-analyzer".into());
    }
    if Command::new("rust-analyzer")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        return Some("rust-analyzer".into());
    }
    None
}

/// Writes the workspace `files` and returns `repo-atlas build`'s atlas.
fn build(tag: &str, files: &[(&str, &str)]) -> Atlas {
    let ra = find_rust_analyzer().expect("rust-analyzer must be available for this CLI test");
    let id = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = WorkDir(
        PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("hof-dyn-{}-{id}-{tag}", std::process::id())),
    );
    let ws = tmp.0.join("ws");
    for (path, body) in files {
        let path = ws.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }
    let out_json = tmp.0.join("atlas.json");
    let out = Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
        .args(["build", ws.to_str().unwrap(), "--rust-analyzer", &ra])
        .args(["--out", out_json.to_str().unwrap()])
        .env("CARGO_NET_OFFLINE", "true")
        .env("CARGO_TARGET_DIR", tmp.0.join("target"))
        .env_remove("REPO_ATLAS_SCIP_CACHE")
        .env_remove("RUSTC_BOOTSTRAP")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "build {tag} failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    Atlas::from_json(&std::fs::read_to_string(&out_json).unwrap()).unwrap()
}

fn edges<'a>(atlas: &'a Atlas, from: &str, to: &str) -> Vec<&'a Edge> {
    atlas
        .base
        .edges
        .iter()
        .filter(|e| e.from == from && e.to == to)
        .collect()
}

const WORKSPACE_TOML: &str = "[workspace]\nmembers = [\"app\", \"common\"]\nresolver = \"3\"\n";

const COMMON_LIB: &str = r#"pub fn run_op<F: FnOnce(u32) -> u32>(op: F) -> u32 {
    op(1)
}
"#;

const HOF_MAIN: &str = r#"use std::hint::black_box;

fn apply<F: Fn(u32) -> u32>(f: F) -> u32 {
    f(2) + shared_direct(3)
}

fn shared_direct(x: u32) -> u32 { x + 10 }
fn target_a(x: u32) -> u32 { x + 1 }
fn target_b(x: u32) -> u32 { x + 2 }
fn cross_a(x: u32) -> u32 { x * 2 }
fn cross_b(x: u32) -> u32 { x * 3 }
fn pointed(x: u32) -> u32 { x * 4 }

struct Holder<F> { f: F }
fn stored(x: u32) -> u32 { x * 5 }
fn run_holder<F: Fn(u32) -> u32>(h: Holder<F>) -> u32 { (h.f)(6) }

fn call_pointer(f: fn(u32) -> u32) -> u32 { f(5) }

fn caller_a() -> u32 { apply(target_a) + common::run_op(cross_a) }
fn caller_b() -> u32 { apply(target_b) + common::run_op(cross_b) + apply(shared_direct) }
fn caller_ptr() -> u32 { call_pointer(black_box(pointed as fn(u32) -> u32)) }
fn caller_stored() -> u32 { run_holder(Holder { f: stored }) }

fn main() {
    println!("{}", caller_a() + caller_b() + caller_ptr() + caller_stored());
}
"#;

fn hof_files() -> Vec<(&'static str, &'static str)> {
    vec![
        ("Cargo.toml", WORKSPACE_TOML),
        (
            "app/Cargo.toml",
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\ncommon = { path = \"../common\" }\n",
        ),
        ("app/src/main.rs", HOF_MAIN),
        (
            "common/Cargo.toml",
            "[package]\nname = \"common\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        ),
        ("common/src/lib.rs", COMMON_LIB),
    ]
}

#[test]
fn fn_item_args_of_higher_order_functions_stay_with_their_callers() {
    let atlas = build("hof", &hof_files());
    let found = |from: &str, to: &str| -> Vec<(EdgeKind, Option<String>)> {
        edges(&atlas, from, to)
            .iter()
            .map(|e| (e.kind, e.via.clone()))
            .collect()
    };
    let call = || vec![(EdgeKind::Call, None)];
    // Each caller keeps the function it names, in its own crate or across crates.
    for (caller, target) in [
        ("app::caller_a", "app::target_a"),
        ("app::caller_b", "app::target_b"),
        ("app::caller_a", "app::cross_a"),
        ("app::caller_b", "app::cross_b"),
        ("app::caller_b", "app::shared_direct"),
        ("app::caller_ptr", "app::pointed"),
        ("app::caller_stored", "app::stored"),
    ] {
        assert_eq!(found(caller, target), call(), "{caller} -> {target}");
    }
    // The higher-order functions do not reach every function their callers pass in.
    for (hof, target) in [
        ("app::apply", "app::target_a"),
        ("app::apply", "app::target_b"),
        ("common::run_op", "app::cross_a"),
        ("common::run_op", "app::cross_b"),
        ("app::call_pointer", "app::pointed"),
    ] {
        assert_eq!(found(hof, target), [], "{hof} -> {target}");
    }
    // A call in the higher-order function's own body stays, and so does the compiled edge of a
    // callback passed inside a value.
    assert_eq!(found("app::apply", "app::shared_direct"), call());
    assert_eq!(
        found("app::run_holder", "app::stored"),
        [(EdgeKind::Call, Some("mono".to_string()))]
    );
}

const DYN_WORKSPACE_TOML: &str =
    "[workspace]\nmembers = [\"apps\", \"shared\"]\nresolver = \"3\"\n";

const SHARED_LIB: &str = r#"pub trait Worker {
    fn op(&self) -> u32;
}

pub struct A;
pub struct B;
pub struct Global;
pub struct Hidden;

impl Worker for A {
    fn op(&self) -> u32 { 1 }
}
impl Worker for B {
    fn op(&self) -> u32 { 2 }
}
impl Worker for Global {
    fn op(&self) -> u32 { 3 }
}
impl Worker for Hidden {
    fn op(&self) -> u32 { 4 }
}

pub static GLOBAL: Global = Global;

macro_rules! hidden {
    () => {
        &Hidden
    };
}

pub fn a() -> &'static dyn Worker { &A }
pub fn b() -> &'static dyn Worker { &B }
pub fn global() -> &'static dyn Worker { &GLOBAL }
pub fn hidden() -> &'static dyn Worker { hidden!() }

pub fn drive(w: &dyn Worker) -> u32 {
    w.op()
}
"#;

const APPS_LIB: &str = r#"pub struct Local;

impl shared::Worker for Local {
    fn op(&self) -> u32 { 5 }
}
"#;

const BIN_A: &str = r#"fn main() {
    println!("{}", shared::drive(shared::a()));
}
"#;

const BIN_B: &str = r#"fn main() {
    let total = shared::drive(shared::b())
        + shared::drive(&apps::Local)
        + shared::drive(shared::global())
        + shared::drive(shared::hidden());
    println!("{total}");
}
"#;

fn dyn_files() -> Vec<(&'static str, &'static str)> {
    vec![
        ("Cargo.toml", DYN_WORKSPACE_TOML),
        (
            "apps/Cargo.toml",
            "[package]\nname = \"apps\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\nshared = { path = \"../shared\" }\n",
        ),
        ("apps/src/lib.rs", APPS_LIB),
        ("apps/src/bin/bin_a.rs", BIN_A),
        ("apps/src/bin/bin_b.rs", BIN_B),
        (
            "shared/Cargo.toml",
            "[package]\nname = \"shared\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        ),
        ("shared/src/lib.rs", SHARED_LIB),
    ]
}

#[test]
fn dyn_impls_follow_the_binaries_that_make_their_types() {
    let atlas = build("dyn", &dyn_files());
    let history = History::new(&atlas);
    let snap = history.snapshot(0);
    let graph = Graph::new(&snap);
    let node = |id: &str| graph.node(id).unwrap_or_else(|| panic!("no function {id}"));
    let [a, b, local, global, hidden] = [
        "shared::<A as Worker>::op",
        "shared::<B as Worker>::op",
        "apps::<Local as Worker>::op",
        "shared::<Global as Worker>::op",
        "shared::<Hidden as Worker>::op",
    ];
    let all = [a, b, local, global, hidden];
    let reached = |from: &str| -> Vec<&str> {
        let reach = graph.bfs(node(from));
        all.into_iter().filter(|i| reach.has(node(i))).collect()
    };
    // Each binary follows the impls of the types it makes: `a()`/`b()` from the shared rlib, and
    // `Local` from its own package. A `static`-backed type and one no function names (built by a
    // macro) stay with every binary.
    assert_eq!(
        reached("apps::main@apps/src/bin/bin_a.rs"),
        [a, global, hidden]
    );
    assert_eq!(
        reached("apps::main@apps/src/bin/bin_b.rs"),
        [b, local, global, hidden]
    );
    // The edges and context-free traversal keep every impl.
    assert_eq!(reached("shared::drive"), all);
    for imp in all {
        let kinds: Vec<_> = edges(&atlas, "shared::drive", imp)
            .iter()
            .map(|e| e.kind)
            .collect();
        assert_eq!(kinds, [EdgeKind::Dyn], "{imp}");
    }
}

#[test]
fn dyn_impls_propagate_through_constructed_containers_only() {
    const SHARED: &str = r#"pub trait Runtime: Send + Sync {
    fn run(&self) -> u32;
}

pub struct OnlyInA;
#[derive(Default)]
pub struct InnerA;
pub struct OnlyInB;

impl Runtime for OnlyInA {
    fn run(&self) -> u32 { 1 }
}
impl Runtime for InnerA {
    fn run(&self) -> u32 { 2 }
}
impl Runtime for OnlyInB {
    fn run(&self) -> u32 { 3 }
}

#[derive(Default)]
pub struct WrapperA {
    pub inner: InnerA,
}

pub struct HolderB {
    pub rt: std::sync::Arc<OnlyInB>,
}

pub fn make_a() -> std::sync::Arc<dyn Runtime> {
    std::sync::Arc::new(OnlyInA)
}

pub fn make_wrapped_a() -> std::sync::Arc<dyn Runtime> {
    let w = WrapperA::default();
    std::sync::Arc::new(w.inner)
}

pub fn make_holder_b() -> HolderB {
    HolderB {
        rt: std::sync::Arc::new(OnlyInB),
    }
}

pub fn dispatch(rt: &dyn Runtime) -> u32 {
    rt.run()
}
"#;
    const APP_A: &str = r#"fn main() {
    let a = shared::make_a();
    let w = shared::make_wrapped_a();
    println!("{}", shared::dispatch(&*a) + shared::dispatch(&*w));
}
"#;
    const APP_B: &str = r#"fn main() {
    let h = shared::make_holder_b();
    println!("{}", shared::dispatch(&*h.rt));
}
"#;
    let files = [
        ("Cargo.toml", DYN_WORKSPACE_TOML),
        (
            "apps/Cargo.toml",
            "[package]\nname = \"apps\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\nshared = { path = \"../shared\" }\n",
        ),
        ("apps/src/lib.rs", ""),
        ("apps/src/bin/bin_a.rs", APP_A),
        ("apps/src/bin/bin_b.rs", APP_B),
        (
            "shared/Cargo.toml",
            "[package]\nname = \"shared\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        ),
        ("shared/src/lib.rs", SHARED),
    ];
    let atlas = build("dyn-container", &files);
    let history = History::new(&atlas);
    let snap = history.snapshot(0);
    let graph = Graph::new(&snap);
    let node = |id: &str| graph.node(id).unwrap_or_else(|| panic!("no function {id}"));
    let [a, inner_a, b] = [
        "shared::<OnlyInA as Runtime>::run",
        "shared::<InnerA as Runtime>::run",
        "shared::<OnlyInB as Runtime>::run",
    ];
    let all = [a, inner_a, b];
    let reached = |from: &str| -> Vec<&str> {
        let reach = graph.bfs(node(from));
        all.into_iter().filter(|i| reach.has(node(i))).collect()
    };
    assert_eq!(reached("apps::main@apps/src/bin/bin_a.rs"), [a, inner_a]);
    assert_eq!(reached("apps::main@apps/src/bin/bin_b.rs"), [b]);
}
