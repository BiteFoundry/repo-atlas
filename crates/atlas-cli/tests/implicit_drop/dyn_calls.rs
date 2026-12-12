use super::*;
use pretty_assertions::assert_eq;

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
