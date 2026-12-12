use super::*;
use pretty_assertions::assert_eq;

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
        &[("CARGO_TARGET_DIR", target_dir.to_str().unwrap())],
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
