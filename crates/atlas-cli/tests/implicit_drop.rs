//! Black-box CLI acceptance tests for Rust implicit `Drop::drop` extraction.
//!
//! Covers runtime drop counter controls in `fixtures/implicit-drop`, positive/negative Drop edges,
//! deduplication, same-name/local-shadow disambiguation, default vs `--features guard-lib/alt_drop`,
//! `panic=unwind` vs `panic=abort`, `--scip` only (`unavailable`), partial MIR failure (`partial`),
//! and history `--commits` vs `--append` parity with stale `.mir` isolation.

use pretty_assertions::assert_eq;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static TMP_SEQ: AtomicUsize = AtomicUsize::new(0);

#[test]
fn cli_links_concrete_implicit_trait_calls_and_preserves_explicit_edges() {
    let Some(ra) = find_rust_analyzer() else {
        return;
    };
    let work = WorkDir::new("sugar");
    let ws = work.child("ws");
    for dir in ["types/src", "app/src"] {
        std::fs::create_dir_all(ws.join(dir)).unwrap();
    }
    for (file, text) in [
        (
            "Cargo.toml",
            "[workspace]\nresolver = \"3\"\nmembers = [\"types\", \"app\"]",
        ),
        (
            "types/Cargo.toml",
            "[package]\nname = \"sugar-types\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[features]\nhost = []",
        ),
        (
            "app/Cargo.toml",
            "[package]\nname = \"sugar-app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\nsugar-types = { path = \"../types\" }\nserde_json = \"1\"\ntracing = \"0.1\"\n[build-dependencies]\nsugar-types = { path = \"../types\", features = [\"host\"] }",
        ),
        ("app/build.rs", "fn main() {}"),
        (
            "types/src/lib.rs",
            r#"use std::ops::{Deref, DerefMut};
pub struct Counter(pub u8);
impl Iterator for Counter {
    type Item = u8;
    fn next(&mut self) -> Option<u8> { self.0 = self.0.checked_sub(1)?; Some(self.0) }
}
pub struct Owned(pub u8);
impl IntoIterator for Owned {
    type Item = u8;
    type IntoIter = Counter;
    fn into_iter(self) -> Counter { Counter(self.0) }
}
pub struct Borrowed(pub u8);
impl IntoIterator for &Borrowed {
    type Item = u8;
    type IntoIter = Counter;
    fn into_iter(self) -> Counter { Counter(self.0) }
}
pub struct Target { pub n: u8 }
impl Target {
    pub fn get(&self) -> u8 { self.n }
    pub fn inc(&mut self) { self.n += 1; }
}
impl std::ops::Index<usize> for Target {
    type Output = u8;
    fn index(&self, _: usize) -> &u8 { &self.n }
}
impl std::ops::IndexMut<usize> for Target {
    fn index_mut(&mut self, _: usize) -> &mut u8 { &mut self.n }
}
pub struct Wrapper(pub Target);
impl Deref for Wrapper {
    type Target = Target;
    fn deref(&self) -> &Target { &self.0 }
}
impl DerefMut for Wrapper {
    fn deref_mut(&mut self) -> &mut Target { &mut self.0 }
}
pub struct Label;
impl std::fmt::Display for Label {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("label") }
}
mod custom {
    pub trait ToString { fn to_string(&self) -> String; }
    impl ToString for super::Label {
        fn to_string(&self) -> String { "custom".to_owned() }
    }
}
pub fn custom_string(x: &Label) -> String {
    std::hint::black_box(1i32.to_string());
    custom::ToString::to_string(x)
}
"#,
        ),
        (
            "app/src/main.rs",
            r#"use std::hint::black_box;
use sugar_types::*;
fn make_iter() -> Counter { Counter(2) }
fn for_iterator() { for x in make_iter() { black_box(x); } }
fn for_owned() { for x in Owned(2) { black_box(x); } }
fn for_borrowed(b: &Borrowed) { for x in b { black_box(x); } }
fn for_std() { for x in [1,2] { black_box(x); } for x in vec![1,2] { black_box(x); } }
fn for_filter() { for x in make_iter().filter(|n| *n != 0) { black_box(x); } }
fn for_forwarded() { for x in &mut make_iter() { black_box(x); } }
fn while_next(mut it: Counter) { while let Some(x) = it.next() { black_box(x); } }
fn method(w: &Wrapper) { black_box(w.get()); }
fn field(w: &Wrapper) { black_box(w.n); }
fn index(w: &Wrapper) { black_box(w[0]); }
fn guarded_index(w: &Wrapper, yes: bool) { if yes { black_box(w[0]); } }
fn method_mut(w: &mut Wrapper) { w.inc(); }
fn field_mut(w: &mut Wrapper) { w.n += 1; }
fn index_mut(w: &mut Wrapper) { w[0] += 1; }
fn take(t: &Target) { black_box(t.n); }
fn take_mut(t: &mut Target) { t.inc(); }
fn coerce(w: &Wrapper) { take(w); }
fn coerce_mut(w: &mut Wrapper) { take_mut(w); }
fn builtin(w: &Target) { black_box(w.n); }
fn generic<T: std::ops::Deref>(w: &T) -> &T::Target { w }
fn explicit(w: &Wrapper, yes: bool) { if yes { black_box(&**w); } }
fn json_only(x: &Label) -> serde_json::Value { serde_json::json!(x.to_string()) }
fn cross_crate(x: &Label) -> String { x.to_string() }
fn guarded_fmt(x: &Label, yes: bool) { if yes { println!("{x}"); } }
fn trace_fmt(x: &Label) { tracing::info!(value = %x); }
fn std_string() { black_box(1i32.to_string()); black_box(String::to_string(&String::new())); }
fn main() {
    for_iterator(); for_owned(); for_borrowed(&Borrowed(2)); for_std(); for_filter();
    for_forwarded(); while_next(make_iter());
    let mut w = Wrapper(Target { n: 0 });
    method(&w); field(&w); index(&w); guarded_index(&w, true); coerce(&w); builtin(&w.0); generic(&w); explicit(&w, true);
    method_mut(&mut w); field_mut(&mut w); index_mut(&mut w); coerce_mut(&mut w);
    black_box(json_only(&Label)); black_box(cross_crate(&Label)); std_string();
    guarded_fmt(&Label, true); trace_fmt(&Label);
    black_box(custom_string(&Label));
}
"#,
        ),
    ] {
        std::fs::write(ws.join(file), text).unwrap();
    }
    let target_dir = work.child("target");
    let (atlas, report, _) = build_and_validate(
        &ws,
        &work,
        "sugar",
        &["--rust-analyzer", &ra],
        &[
            ("CARGO_NET_OFFLINE", "true"),
            ("CARGO_TARGET_DIR", target_dir.to_str().unwrap()),
        ],
    );
    assert_mir_report(&report, "complete", 2, 2);
    let edges = atlas["base"]["edges"].as_array().unwrap();
    let check = |caller: &str, callee: &str, inferred: Option<bool>| {
        let matches: Vec<_> = edges
            .iter()
            .filter(|e| e["from"] == caller && e["to"] == callee)
            .collect();
        assert_eq!(
            matches.len(),
            usize::from(inferred.is_some()),
            "{caller} -> {callee}"
        );
        if let Some(inferred) = inferred {
            assert_eq!(matches[0]["kind"], "call");
            assert_eq!(matches[0]["conf"] == "inferred", inferred);
        }
    };
    let next = "sugar_types::<Counter as Iterator>::next";
    for caller in ["for_iterator", "for_owned", "for_borrowed"] {
        check(&format!("sugar_app::{caller}"), next, Some(true));
    }
    check(
        "sugar_app::for_owned",
        "sugar_types::<Owned as IntoIterator>::into_iter",
        Some(true),
    );
    check(
        "sugar_app::for_borrowed",
        "sugar_types::<&Borrowed as IntoIterator>::into_iter",
        Some(true),
    );
    check("sugar_app::while_next", next, Some(false));
    check("sugar_app::for_std", next, None);
    for caller in ["for_filter", "for_forwarded"] {
        let from = format!("sugar_app::{caller}");
        check(&from, next, Some(true));
        let edge = edges
            .iter()
            .find(|e| e["from"] == from && e["to"] == next)
            .unwrap();
        assert_eq!(edge["via"], "mono", "{from} -> {next}");
    }
    let shared = "sugar_types::<Wrapper as Deref>::deref";
    let mutable = "sugar_types::<Wrapper as DerefMut>::deref_mut";
    for caller in ["method", "field", "index", "coerce"] {
        check(&format!("sugar_app::{caller}"), shared, Some(true));
    }
    for caller in ["method_mut", "field_mut", "index_mut", "coerce_mut"] {
        check(&format!("sugar_app::{caller}"), mutable, Some(true));
    }
    for (from, to) in [
        (
            "sugar_app::index",
            "sugar_types::<Target as Index<usize>>::index",
        ),
        (
            "sugar_app::index_mut",
            "sugar_types::<Target as IndexMut<usize>>::index_mut",
        ),
    ] {
        check(from, to, Some(false));
        let edge = edges
            .iter()
            .find(|e| e["from"] == from && e["to"] == to)
            .unwrap();
        assert_eq!(edge["via"], "MIR call");
        assert!(edge.get("cond").is_none());
    }
    check("sugar_app::explicit", shared, Some(false));
    check("sugar_app::builtin", shared, None);
    check("sugar_app::generic", shared, None);
    let fmt = "sugar_types::<Label as Display>::fmt";
    check("sugar_app::json_only", fmt, Some(true));
    check("sugar_app::cross_crate", fmt, Some(true));
    check("sugar_app::guarded_fmt", fmt, Some(true));
    check("sugar_app::trace_fmt", fmt, Some(true));
    for (from, to) in [
        ("sugar_app::guarded_fmt", fmt),
        (
            "sugar_app::guarded_index",
            "sugar_types::<Target as Index<usize>>::index",
        ),
    ] {
        let edge = edges
            .iter()
            .find(|e| e["from"] == from && e["to"] == to)
            .unwrap();
        assert_eq!(edge["cond"], "[yes]", "{edge:#?}");
    }
    check("sugar_app::std_string", fmt, None);
    check(
        "sugar_app::for_iterator",
        "sugar_types::<&Borrowed as IntoIterator>::into_iter",
        None,
    );
    for caller in ["sugar_app::json_only", "sugar_app::cross_crate"] {
        check(
            caller,
            "sugar_types::custom::<crate::Label as ToString>::to_string",
            None,
        );
    }
    check("sugar_types::custom_string", fmt, None);
}

#[test]
fn mir_direct_calls_select_trait_arguments_in_a_dormant_closure() {
    let Some(ra) = find_rust_analyzer() else {
        return;
    };
    let work = WorkDir::new("trait-args");
    let ws = work.child("ws");
    std::fs::create_dir_all(ws.join("src")).unwrap();
    std::fs::write(
        ws.join("Cargo.toml"),
        "[workspace]\n[package]\nname = \"trait-args\"\nversion = \"0.1.0\"\nedition = \"2024\"",
    )
    .unwrap();
    std::fs::write(
        ws.join("src/main.rs"),
        r#"use std::ops::AddAssign;
pub struct Stats;
impl AddAssign for Stats {
    fn add_assign(&mut self, _: Self) {}
}
impl<'a> AddAssign<&'a Stats> for Stats {
    fn add_assign(&mut self, _: &'a Stats) {}
}
fn caller() {
    let _callback = || {
        let mut lhs = Stats;
        lhs += Stats;
        lhs += &Stats;
    };
}
fn main() { caller(); }
"#,
    )
    .unwrap();
    let target_dir = work.child("target");
    let (atlas, _, _) = build_and_validate(
        &ws,
        &work,
        "trait-args",
        &["--rust-analyzer", &ra],
        &[("CARGO_TARGET_DIR", target_dir.to_str().unwrap())],
    );
    let edges = atlas["base"]["edges"].as_array().unwrap();
    for to in [
        "trait_args::<Stats as AddAssign<Self>>::add_assign",
        "trait_args::<Stats as AddAssign<&'a Stats>>::add_assign",
    ] {
        let edge = edges
            .iter()
            .find(|e| e["from"] == "trait_args::caller" && e["to"] == to)
            .unwrap_or_else(|| panic!("missing trait_args::caller -> {to}"));
        assert_eq!(edge["kind"], "call");
        assert_eq!(edge["conf"], "inferred");
        assert_eq!(edge["via"], "MIR call");
    }
}

#[test]
fn cli_dyn_dispatch_and_cfg_variants_follow_cargo_targets() {
    let Some(ra) = find_rust_analyzer() else {
        return;
    };
    let work = WorkDir::new("dyn-targets");
    let ws = work.child("ws");
    for name in ["app", "support"] {
        std::fs::create_dir_all(ws.join(name).join("src")).unwrap();
        let manifest =
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"");
        std::fs::write(ws.join(name).join("Cargo.toml"), manifest).unwrap();
    }
    for (file, text) in [
        (
            "Cargo.toml",
            "[workspace]\nresolver = \"3\"\nmembers = [\"app\", \"support\"]",
        ),
        ("support/src/lib.rs", "pub mod shared;"),
        ("support/src/shared.rs", "pub fn shared_fn() {}"),
        (
            "app/src/lib.rs",
            r#"
#[path = "../../support/src/shared.rs"]
mod shared;
pub mod left { pub trait Access<T> { fn read(&self); } }
pub mod right { pub trait Access<T> { fn read(&self); } }
pub struct Good;
pub struct WrongArgs;
pub struct WrongTrait;
impl left::Access<u8> for Good { fn read(&self) {} }
impl left::Access<u16> for WrongArgs { fn read(&self) {} }
impl right::Access<u8> for WrongTrait { fn read(&self) {} }
#[cfg(not(test))]
fn selected() { shared::shared_fn(); }
#[cfg(test)]
fn selected() {}
pub fn run() { selected(); }
"#,
        ),
        (
            "app/src/bin/first.rs",
            r#"
use app::left::Access;
fn dispatch(x: &dyn Access<u8>) { x.read(); }
fn main() { app::run(); std::hint::black_box(dispatch); }
"#,
        ),
        (
            "app/src/bin/second.rs",
            r#"
use app::left::Access;
struct Second;
impl Access<u8> for Second { fn read(&self) {} }
fn main() { Second.read(); }
"#,
        ),
    ] {
        let path = ws.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let target_dir = work.child("target");
    let (atlas, _, _) = build_and_validate(
        &ws,
        &work,
        "dyn-targets",
        &["--rust-analyzer", &ra],
        &[("CARGO_TARGET_DIR", target_dir.to_str().unwrap())],
    );
    let edges = atlas["base"]["edges"].as_array().unwrap();
    let dyn_targets = edges
        .iter()
        .filter(|e| e["from"] == "app::dispatch" && e["kind"] == "dyn");
    let [edge] = dyn_targets.collect::<Vec<_>>()[..] else {
        panic!("expected only the Good implementation")
    };
    assert!(edge["to"].as_str().unwrap().contains("<Good as "), "{edge}");
    let functions = atlas["base"]["functions"].as_array().unwrap();
    assert!(
        functions.iter().any(|f| f["id"] == "app::selected"
            && f["code"].as_str().unwrap().contains("shared::shared_fn"))
    );
    assert!(edges.iter().any(|e| e["from"] == "app::selected"
        && e["to"].as_str().unwrap().ends_with("::shared::shared_fn")));
}

/// Per-process, per-call unique temporary directory that cleans up on drop.
struct WorkDir(PathBuf);

impl WorkDir {
    fn new(tag: &str) -> Self {
        let id = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("implicit-drop-{}-{id}-{tag}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn child(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/implicit-drop")
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn read_json(p: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

#[test]
fn cli_external_dyn_unsize_edges() {
    let Some(ra) = find_rust_analyzer() else {
        return;
    };
    let work = WorkDir::new("external-dyn");
    let external = work.child("external");
    let app = work.child("app");
    for path in [&external, &app] {
        std::fs::create_dir_all(path.join("src")).unwrap();
    }
    std::fs::write(
        external.join("Cargo.toml"),
        "[package]\nname = 'registered-ext'\nversion = '0.1.0'\nedition = '2024'\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(
        external.join("src/lib.rs"),
        r#"
pub mod hooks {
    pub trait Sink {
        fn process(&self) {}
    }

    pub fn drive(sink: &impl Sink) {
        sink.process();
    }
}

pub mod api {
    use crate::hooks::Sink;

    pub struct Registry(Option<Box<dyn Sink>>);

    impl Registry {
        pub fn new() -> Self { Self(None) }
        pub fn register(&mut self, value: Box<dyn Sink>) { self.0 = Some(value); }
        pub fn render(&self) { self.0.as_ref().unwrap().process(); }
    }

    pub struct Parser<T>(T);
    impl<T: Sink> Parser<T> {
        pub fn new(sink: T) -> Self { Self(sink) }
    }
}
"#,
    )
    .unwrap();
    std::fs::write(
        app.join("Cargo.toml"),
        "[package]\nname = 'registered-app'\nversion = '0.1.0'\nedition = '2024'\n\
         [dependencies]\nregistered-ext = { path = '../external' }\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(
        app.join("src/main.rs"),
        r#"
use registered_ext::api::{Parser, Registry};
use registered_ext::hooks::{Sink, drive};
use std::{error::Error, fmt, sync::Arc};

struct Local;
impl Sink for Local {
    fn process(&self) { println!("processed"); }
}

fn rendered() {
    let mut registry = Registry::new();
    registry.register(Box::new(Local));
    registry.render();
}

fn stored() {
    let mut registry = Registry::new();
    registry.register(Box::new(Local));
    registry.register(Box::new(Local));
}

fn dyn_direct() {
    let local = Local;
    let sink: &dyn Sink = &local;
    sink.process();
}

fn arc_sink() -> Arc<dyn Sink> {
    Arc::new(Local)
}

fn existing_callback() {
    let local = Local;
    drive(&local);
    let sink: &dyn Sink = &local;
    std::hint::black_box(sink);
}

fn existing_direct() {
    let local = Local;
    local.process();
    let sink: &dyn Sink = &local;
    std::hint::black_box(sink);
}

mod internal {
    pub trait Sink { fn run(&self); }
}

impl internal::Sink for Local {
    fn run(&self) {}
}

fn workspace_dyn() {
    let local = Local;
    let sink: &dyn internal::Sink = &local;
    sink.run();
}

#[derive(Debug)]
struct Derived;

fn derived_debug() -> Box<dyn fmt::Debug> {
    Box::new(Derived)
}

#[derive(Debug)]
struct EmptyError;
impl fmt::Display for EmptyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str("empty") }
}
impl Error for EmptyError {}

fn empty_error() -> Box<dyn Error> {
    Box::new(EmptyError)
}

struct ManualDebug;
impl fmt::Debug for ManualDebug {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str("manual") }
}

fn std_ref(value: &ManualDebug) -> &dyn fmt::Debug {
    value
}

fn generic_argument() {
    let _parser = Parser::new(Local);
}

fn main() {
    rendered();
    stored();
    dyn_direct();
    arc_sink();
    existing_callback();
    existing_direct();
    workspace_dyn();
    derived_debug();
    empty_error();
    let _ = std_ref(&ManualDebug);
    generic_argument();
}
"#,
    )
    .unwrap();
    let (atlas, report, _) =
        build_and_validate(&app, &work, "registered", &["--rust-analyzer", &ra], &[]);
    assert_mir_report(&report, "complete", 1, 1);
    let edges = atlas["base"]["edges"].as_array().unwrap();
    let actual: BTreeSet<_> = edges
        .iter()
        .filter(|e| {
            e["via"]
                .as_str()
                .is_some_and(|s| s.starts_with("unsize as "))
        })
        .map(|e| {
            assert_eq!(e["kind"], "dyn");
            assert_eq!(e["conf"], "inferred");
            (
                e["from"].as_str().unwrap(),
                e["to"].as_str().unwrap(),
                e["via"].as_str().unwrap(),
            )
        })
        .collect();
    let mut expected = BTreeSet::from([(
        "registered_app::std_ref",
        "registered_app::<ManualDebug as Debug>::fmt",
        "unsize as core::fmt::Debug",
    )]);
    for caller in [
        "registered_app::rendered",
        "registered_app::stored",
        "registered_app::dyn_direct",
        "registered_app::arc_sink",
    ] {
        expected.insert((
            caller,
            "registered_app::<Local as Sink>::process",
            "unsize as registered_ext::hooks::Sink",
        ));
    }
    assert_eq!(actual, expected);
    for (caller, via) in [
        ("registered_app::existing_callback", Value::from("mono")),
        ("registered_app::existing_direct", Value::Null),
    ] {
        let pair: Vec<_> = edges
            .iter()
            .filter(|e| {
                e["from"] == caller && e["to"] == "registered_app::<Local as Sink>::process"
            })
            .collect();
        assert_eq!(pair.len(), 1, "{caller}");
        assert_eq!(pair[0]["kind"], "call", "{caller}");
        assert_eq!(pair[0]["via"], via, "{caller}");
    }
}

fn cargo_cmd() -> Command {
    if Command::new("rustup")
        .args(["run", "1.99.1", "cargo", "--version"])
        .output()
        .is_ok_and(|o| o.status.success())
    {
        let mut c = Command::new("rustup");
        c.args(["run", "1.99.1", "cargo"]);
        c
    } else {
        Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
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

fn run_atlas<S: AsRef<OsStr>>(args: &[S], env: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_repo-atlas"));
    cmd.args(args);
    cmd.env_remove("REPO_ATLAS_SCIP_CACHE");
    cmd.env_remove("RUSTC_BOOTSTRAP");
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.output().unwrap()
}

/// Runs `repo-atlas build` + `repo-atlas validate`, asserting both exit 0, and returns
/// `(atlas_json, report_json, raw_atlas_bytes)`.
fn build_and_validate(
    ws: &Path,
    work: &WorkDir,
    label: &str,
    extra_args: &[&str],
    env: &[(&str, &str)],
) -> (Value, Value, Vec<u8>) {
    let out_path = work.child(&format!("{label}-atlas.json"));
    let rep_path = work.child(&format!("{label}-report.json"));
    let mut args = vec!["build".to_string(), ws.to_string_lossy().into_owned()];
    args.extend(extra_args.iter().map(|s| (*s).to_string()));
    args.extend([
        "--out".to_string(),
        out_path.to_string_lossy().into_owned(),
        "--report".to_string(),
        rep_path.to_string_lossy().into_owned(),
    ]);
    let o = run_atlas(&args, env);
    assert_eq!(
        o.status.code(),
        Some(0),
        "build ({label}) failed:\nstdout:\n{}\nstderr:\n{}",
        text(&o.stdout),
        text(&o.stderr)
    );
    let v = run_atlas(&["validate", out_path.to_str().unwrap()], &[]);
    assert_eq!(
        v.status.code(),
        Some(0),
        "validate ({label}) failed:\nstdout:\n{}\nstderr:\n{}",
        text(&v.stdout),
        text(&v.stderr)
    );
    let raw = std::fs::read(&out_path).unwrap();
    let atlas: Value = serde_json::from_slice(&raw).unwrap();
    (atlas, read_json(&rep_path), raw)
}

fn git_in(dir: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .args(["-c", "user.name=test", "-c", "user.email=test@example.com"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(o.status.success(), "git {args:?}:\n{}", text(&o.stderr));
    text(&o.stdout).trim().to_string()
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).unwrap();
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if name == "target" || name == ".git" || name == "index.scip" {
            continue;
        }
        let (from, to) = (entry.path(), dst.join(&name));
        if from.is_dir() {
            copy_dir_recursive(&from, &to);
        } else {
            std::fs::copy(&from, &to).unwrap();
        }
    }
}

/// Stages an isolated git copy of `fixtures/implicit-drop` inside `work`.
fn stage_fixture_git(work: &WorkDir, append_root_cargo_toml: Option<&str>) -> PathBuf {
    let dir = work.child("ws");
    copy_dir_recursive(&fixture_dir(), &dir);
    if let Some(extra) = append_root_cargo_toml {
        let manifest = dir.join("Cargo.toml");
        let mut content = std::fs::read_to_string(&manifest).unwrap();
        content.push('\n');
        content.push_str(extra);
        std::fs::write(&manifest, content).unwrap();
    }
    git_in(&dir, &["init", "--quiet"]);
    git_in(&dir, &["add", "-A"]);
    git_in(&dir, &["commit", "--quiet", "-m", "fixture init"]);
    dir
}

fn assert_mir_report(report: &Value, status: &str, expected: usize, collected: usize) {
    let mir = &report["implicitDropMir"];
    assert_eq!(mir["status"], status, "implicitDropMir: {mir}");
    assert_eq!(mir["targetsExpected"], expected, "implicitDropMir: {mir}");
    assert_eq!(mir["targetsCollected"], collected, "implicitDropMir: {mir}");
    if collected > 0 {
        assert!(
            mir["totalBytes"].as_u64().is_some_and(|b| b > 0),
            "expected totalBytes > 0: {mir}"
        );
    } else {
        assert_eq!(mir["totalBytes"], 0, "implicitDropMir: {mir}");
    }
}

fn implicit_drop_edges(atlas: &Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for e in atlas["base"]["edges"].as_array().unwrap() {
        if e.get("via").and_then(Value::as_str) == Some("implicit Drop") {
            assert_eq!(e["kind"], "call", "implicit Drop edge kind: {e}");
            assert_eq!(e["conf"], "inferred", "implicit Drop edge conf: {e}");
            out.push((
                e["from"].as_str().unwrap().to_string(),
                e["to"].as_str().unwrap().to_string(),
            ));
        }
    }
    out
}

fn edges_to_any_drop(atlas: &Value) -> Vec<(String, String)> {
    let drop_ids: BTreeSet<&str> = atlas["base"]["functions"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f.get("libTrait").and_then(Value::as_str) == Some("core::ops::drop::Drop"))
        .map(|f| f["id"].as_str().unwrap())
        .collect();
    atlas["base"]["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| drop_ids.contains(e["to"].as_str().unwrap()))
        .map(|e| {
            (
                e["from"].as_str().unwrap().to_string(),
                e["to"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

fn fn_map(atlas: &Value) -> BTreeMap<String, &Value> {
    atlas["base"]["functions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| (f["id"].as_str().unwrap().to_string(), f))
        .collect()
}

fn direct_edges_from(atlas: &Value, from: &str) -> Vec<String> {
    atlas["base"]["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["from"] == from)
        .map(|e| e["to"].as_str().unwrap().to_string())
        .collect()
}

fn pairs(v: &Value) -> Vec<(String, String)> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|r| {
            let a = r.as_array().unwrap();
            (a[0].as_str().unwrap().into(), a[1].as_str().unwrap().into())
        })
        .collect()
}

fn assert_drop_expectations(
    atlas: &Value,
    required: &[(String, String)],
    forbidden_callers: &[String],
    forbidden_pairs: &[(String, String)],
) {
    let drops = implicit_drop_edges(atlas);
    for (from, to) in required {
        let count = drops.iter().filter(|(f, t)| f == from && t == to).count();
        assert_eq!(
            count, 1,
            "expected exactly 1 implicit Drop edge ({from} -> {to}), got {count}; all: {drops:#?}"
        );
    }
    let any_drop = edges_to_any_drop(atlas);
    for caller in forbidden_callers {
        let bad: Vec<_> = any_drop.iter().filter(|(f, _)| f == caller).collect();
        assert!(
            bad.is_empty(),
            "negative caller {caller} must have 0 Drop edges, got {bad:?}"
        );
    }
    for (from, to) in forbidden_pairs {
        assert!(
            !any_drop.iter().any(|(f, t)| f == from && t == to),
            "forbidden Drop link ({from} -> {to}) appeared; all: {any_drop:#?}"
        );
    }
}

/// Verifies the runtime `AtomicUsize` drop counter tests in `fixtures/implicit-drop` under both
/// default features and `--features guard-lib/alt_drop` using the real stable compiler.
#[test]
fn fixture_runtime_drop_counters_pass() {
    let work = WorkDir::new("runtime");
    let target_dir = work.child("target");
    for extra in [&[][..], &["--features", "guard-lib/alt_drop"][..]] {
        let out = cargo_cmd()
            .args(["test", "--manifest-path"])
            .arg(fixture_dir().join("Cargo.toml"))
            .arg("--offline")
            .args(extra)
            .env("CARGO_TARGET_DIR", &target_dir)
            .env_remove("RUSTC_BOOTSTRAP")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "fixture runtime counter tests failed ({extra:?}):\n{}\n{}",
            text(&out.stdout),
            text(&out.stderr)
        );
    }
}

/// Normal `repo-atlas build`: positives, deduplication, negatives (0 false positives), same-name
/// and local-shadow disambiguation, `libTrait` preservation, warm cache parity, and `alt_drop` cfg.
#[test]
fn cli_default_build_positive_negative_cfg_and_warm_cache() {
    if find_rust_analyzer().is_none() {
        eprintln!("SKIP: rust-analyzer가 없어 건너뜀");
        return;
    }
    let work = WorkDir::new("default");
    let ws = stage_fixture_git(&work, None);
    let expected = read_json(&fixture_dir().join("expected.json"));
    let cache = work.child("scip-cache");
    let cache_str = cache.to_string_lossy().into_owned();
    let cache_env = [("REPO_ATLAS_SCIP_CACHE", cache_str.as_str())];

    let (atlas, report, cold_bytes) = build_and_validate(&ws, &work, "cold", &[], &cache_env);
    assert_mir_report(&report, "complete", 2, 2);
    assert!(report["implicitDropMir"].get("targetsFailed").is_none());

    let fns = fn_map(&atlas);
    for id in [
        "guard_lib::<SingleInstanceGuard as Drop>::drop",
        "guard_lib::<Guard as Drop>::drop",
        "guard_lib::<OuterHook as Drop>::drop",
        "guard_lib::alpha::<Token as Drop>::drop",
        "guard_lib::beta::<Token as Drop>::drop",
        "guard_lib::<CfgGuard as Drop>::drop",
    ] {
        assert_eq!(fns[id]["libTrait"], "core::ops::drop::Drop");
    }
    assert!(
        direct_edges_from(&atlas, "guard_lib::<SingleInstanceGuard as Drop>::drop")
            .contains(&"guard_lib::close_handle".to_string())
    );

    let neg_callers: Vec<String> = expected["forbidden_negative_callers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().into())
        .collect();
    assert_drop_expectations(
        &atlas,
        &pairs(&expected["default_unwind_positive_pairs"]),
        &neg_callers,
        &pairs(&expected["forbidden_cross_links"]),
    );
    assert!(
        direct_edges_from(&atlas, "guard_lib::<CfgGuard as Drop>::drop")
            .contains(&"guard_lib::default_cfg_cleanup".to_string())
    );
    assert!(
        !fns.contains_key("guard_lib::alt_cfg_cleanup")
            && !fns.keys().any(|k| k.contains("gated::"))
    );

    // Warm rebuild with SCIP cache produces byte-identical atlas data.
    let (_, warm_report, warm_bytes) = build_and_validate(&ws, &work, "warm", &[], &cache_env);
    assert_eq!(warm_bytes, cold_bytes);
    assert_mir_report(&warm_report, "complete", 2, 2);

    // Explicit `--features guard-lib/alt_drop` switches active CfgGuard Drop and enables gated mod.
    let (alt_atlas, alt_report, _) = build_and_validate(
        &ws,
        &work,
        "alt",
        &["--features", "guard-lib/alt_drop"],
        &[],
    );
    assert_mir_report(&alt_report, "complete", 2, 2);
    let alt_fns = fn_map(&alt_atlas);
    assert!(
        direct_edges_from(&alt_atlas, "guard_lib::<CfgGuard as Drop>::drop")
            .contains(&"guard_lib::alt_cfg_cleanup".to_string())
    );
    assert!(!alt_fns.contains_key("guard_lib::default_cfg_cleanup"));
    assert_drop_expectations(
        &alt_atlas,
        &pairs(&expected["alt_drop_extra_positive_pairs"]),
        &neg_callers,
        &[(
            "guard_lib::local_guard".into(),
            "guard_lib::gated::<Guard as Drop>::drop".into(),
        )],
    );
}

/// `[profile.dev] panic = "abort"` omits unwind-only drops while keeping normal-return drops.
#[test]
fn cli_panic_abort_omits_unwind_only_drops() {
    if find_rust_analyzer().is_none() {
        eprintln!("SKIP: rust-analyzer가 없어 건너뜀");
        return;
    }
    let work = WorkDir::new("abort");
    let ws = stage_fixture_git(&work, Some("[profile.dev]\npanic = \"abort\"\n"));
    let expected = read_json(&fixture_dir().join("expected.json"));

    let (atlas, report, _) = build_and_validate(&ws, &work, "abort", &[], &[]);
    assert_mir_report(&report, "complete", 2, 2);

    let unwind_only = pairs(&expected["panic_unwind_only_pairs"]);
    let unwind_set: BTreeSet<_> = unwind_only.iter().cloned().collect();
    let normal_only: Vec<_> = pairs(&expected["default_unwind_positive_pairs"])
        .into_iter()
        .filter(|p| !unwind_set.contains(p))
        .collect();
    assert_drop_expectations(&atlas, &normal_only, &[], &unwind_only);
}

/// External `--scip` preserves the regular graph, fabricates 0 implicit Drop edges, and reports
/// `implicitDropMir.status == "unavailable"`.
#[test]
fn cli_scip_only_reports_unavailable() {
    let Some(ra) = find_rust_analyzer() else {
        eprintln!("SKIP: rust-analyzer가 없어 건너뜀");
        return;
    };
    let work = WorkDir::new("scip-only");
    let ws = stage_fixture_git(&work, None);
    let scip_file = ws.join("index.scip");
    let mut words = ra.split_whitespace();
    let scip_gen = Command::new(words.next().unwrap())
        .args(words)
        .args(["scip", ".", "--output"])
        .arg(&scip_file)
        .current_dir(&ws)
        .output()
        .unwrap();
    assert!(scip_gen.status.success(), "{}", text(&scip_gen.stderr));

    let (atlas, report, _) = build_and_validate(
        &ws,
        &work,
        "scip",
        &["--scip", scip_file.to_str().unwrap()],
        &[],
    );
    assert_eq!(implicit_drop_edges(&atlas), Vec::<(String, String)>::new());
    assert!(
        direct_edges_from(&atlas, "app::main")
            .contains(&"guard_lib::SingleInstanceGuard::acquire".to_string())
    );
    assert_eq!(report["buildConditions"]["indexSource"], "external-scip");
    assert_mir_report(&report, "unavailable", 0, 0);
    assert!(
        report["implicitDropMir"]["reason"]
            .as_str()
            .is_some_and(|r| !r.is_empty())
    );
}

/// Partial MIR failure: healthy target recovers its implicit Drop edge while the failing crate is
/// recorded in `implicitDropMir.targetsFailed` with `status == "partial"`.
#[test]
fn cli_partial_mir_failure_keeps_graph_and_reports_failed_target() {
    if find_rust_analyzer().is_none() {
        eprintln!("SKIP: rust-analyzer가 없어 건너뜀");
        return;
    }
    let work = WorkDir::new("partial");
    let ws = work.child("ws");
    for (rel, content) in [
        (
            "Cargo.toml",
            "[workspace]\nresolver = \"3\"\nmembers = [\"crates/good-app\", \"crates/broken-lib\"]\n",
        ),
        (".gitignore", "/target\n/index.scip\n"),
        (
            "crates/good-app/Cargo.toml",
            "[package]\nname = \"good-app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        ),
        (
            "crates/good-app/src/main.rs",
            "/// Healthy guard.\npub struct GoodGuard(pub u32);\nimpl Drop for GoodGuard {\n    fn drop(&mut self) { let _ = self.0; }\n}\n/// Entrypoint.\nfn main() { let _g = GoodGuard(1); }\n",
        ),
        (
            "crates/broken-lib/Cargo.toml",
            "[package]\nname = \"broken-lib\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        ),
        (
            "crates/broken-lib/src/lib.rs",
            "/// Ill-typed function to trigger partial MIR failure.\npub fn broken() -> u32 { \"not_u32\" }\n",
        ),
    ] {
        let p = ws.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, content).unwrap();
    }
    let lock = cargo_cmd()
        .args(["generate-lockfile", "--offline", "--quiet"])
        .current_dir(&ws)
        .output()
        .unwrap();
    assert!(lock.status.success(), "{}", text(&lock.stderr));
    git_in(&ws, &["init", "--quiet"]);
    git_in(&ws, &["add", "-A"]);
    git_in(&ws, &["commit", "--quiet", "-m", "partial fixture"]);

    let (atlas, report, _) = build_and_validate(&ws, &work, "partial", &[], &[]);
    assert_eq!(
        implicit_drop_edges(&atlas),
        vec![(
            "good_app::main".to_string(),
            "good_app::<GoodGuard as Drop>::drop".to_string()
        )]
    );
    assert_mir_report(&report, "partial", 2, 1);
    let failed = report["implicitDropMir"]["targetsFailed"]
        .as_array()
        .expect("targetsFailed");
    assert!(
        failed.iter().any(|f| f["package"] == "broken-lib"),
        "expected broken-lib in targetsFailed: {failed:#?}"
    );
    std::fs::write(
        ws.join("atlas.toml"),
        "exclude = [\"crates/broken-lib/\"]\n",
    )
    .unwrap();
    let (_, excluded, _) = build_and_validate(&ws, &work, "excluded", &[], &[]);
    assert_mir_report(&excluded, "complete", 1, 1);
}

/// History build (`--commits`) vs `--append` parity when ownership changes from drop to return,
/// plus stale `.mir` file isolation.
#[test]
fn cli_history_ownership_change_oneshot_matches_append() {
    if find_rust_analyzer().is_none() {
        eprintln!("SKIP: rust-analyzer가 없어 건너뜀");
        return;
    }
    let work = WorkDir::new("history");
    let repo = work.child("repo");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(
        repo.join("Cargo.toml"),
        "[workspace]\n\n[package]\nname = \"hist-drop\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    std::fs::write(repo.join(".gitignore"), "/target\n/index.scip\n").unwrap();

    const COMMON: &str = "/// Tracked guard.\npub struct Guard(pub u32);\nimpl Guard {\n    /// Creates a guard.\n    pub fn new(id: u32) -> Self { Self(id) }\n}\nimpl Drop for Guard {\n    fn drop(&mut self) { let _ = self.0; }\n}\n";
    let commit = |src: &str, msg: &str, init: bool| -> String {
        std::fs::write(repo.join("src/main.rs"), src).unwrap();
        if init {
            let lock = cargo_cmd()
                .args(["generate-lockfile", "--offline", "--quiet"])
                .current_dir(&repo)
                .output()
                .unwrap();
            assert!(lock.status.success(), "{}", text(&lock.stderr));
            git_in(&repo, &["init", "--quiet"]);
        }
        git_in(&repo, &["add", "-A"]);
        git_in(&repo, &["commit", "--quiet", "-m", msg]);
        git_in(&repo, &["rev-parse", "HEAD"])
    };

    let sha0 = commit(
        &format!(
            "{COMMON}\n/// Drops local guard.\nfn handle_guard() -> u32 {{ let g = Guard::new(1); g.0 }}\n/// Entrypoint.\nfn main() {{ let _ = handle_guard(); }}\n"
        ),
        "c0: own and drop",
        true,
    );
    let sha1 = commit(
        &format!(
            "{COMMON}\n/// Returns ownership.\nfn handle_guard() -> Guard {{ Guard::new(1) }}\n/// Entrypoint.\nfn main() {{ core::mem::forget(handle_guard()); }}\n"
        ),
        "c1: return ownership",
        false,
    );
    let sha2 = commit(
        &format!(
            "{COMMON}\n/// Returns ownership.\nfn handle_guard() -> Guard {{ Guard::new(1) }}\n/// Drops returned guard.\nfn consume_returned() -> u32 {{ let g = handle_guard(); g.0 }}\n/// Entrypoint.\nfn main() {{ let _ = consume_returned(); }}\n"
        ),
        "c2: caller consumes",
        false,
    );

    // Plant a bogus stale MIR file claiming handle_guard drops Guard.
    let stale = repo.join("target/debug/deps");
    std::fs::create_dir_all(&stale).unwrap();
    std::fs::write(
        stale.join("hist_drop-stale9999.mir"),
        "fn handle_guard() -> Guard {\n    let _1: Guard;\n    bb0: { drop(_1) -> [return: bb1, unwind continue]; }\n    bb1: { return; }\n}\n",
    )
    .unwrap();

    let full_range = format!("{sha0}..{sha2}");
    let (full, full_rep, _) =
        build_and_validate(&repo, &work, "oneshot", &["--commits", &full_range], &[]);
    assert_mir_report(&full_rep, "complete", 1, 1);
    assert_eq!(
        implicit_drop_edges(&full),
        vec![(
            "hist_drop::handle_guard".into(),
            "hist_drop::<Guard as Drop>::drop".into()
        )]
    );

    let commits = full["commits"].as_array().unwrap();
    assert_eq!(commits.len(), 2);
    let c1_removed = commits[0]["delta"]["edges"]["removed"]
        .as_array()
        .expect("c1 delta.edges.removed");
    assert!(
        c1_removed.iter().any(|e| {
            e["from"] == "hist_drop::handle_guard" && e["to"] == "hist_drop::<Guard as Drop>::drop"
        }),
        "c1 must remove handle_guard -> Guard::drop: {c1_removed:#?}"
    );
    let c2_added = commits[1]["delta"]["edges"]["added"]
        .as_array()
        .expect("c2 delta.edges.added");
    assert!(
        c2_added
            .iter()
            .any(|e| e["from"] == "hist_drop::consume_returned"
                && e["to"] == "hist_drop::<Guard as Drop>::drop"
                && e.get("via").and_then(Value::as_str) == Some("implicit Drop")
                && e.get("conf").and_then(Value::as_str) == Some("inferred")),
        "c2 must add consume_returned -> Guard::drop: {c2_added:#?}"
    );
    assert!(
        !c2_added
            .iter()
            .any(|e| e["from"] == "hist_drop::handle_guard"
                && e["to"] == "hist_drop::<Guard as Drop>::drop"),
        "stale MIR leaked into c2"
    );

    // Incremental `--commits c0..c1` + `--append` must match one-shot identically.
    let part_range = format!("{sha0}..{sha1}");
    let inc_path = work.child("part-atlas.json");
    let _ = build_and_validate(&repo, &work, "part", &["--commits", &part_range], &[]);
    let (appended, _, _) = build_and_validate(
        &repo,
        &work,
        "append",
        &["--append", inc_path.to_str().unwrap()],
        &[],
    );
    assert_eq!(appended, full);
}
