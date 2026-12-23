use super::{Facts, Origin, Origins, SET_MAX, facts::Method, origins::Val};
use crate::parse::Scope;
use std::collections::BTreeSet;

#[test]
fn an_abstract_or_undefined_final_method_keeps_the_override_candidates() {
    let recv = Origin::Concrete("Base".into());
    let parents = vec!["Base".into()];
    let concrete = Method {
        class: "Child".into(),
        pure: false,
    };
    for (pure, defined) in [(true, true), (false, false), (false, true)] {
        let base = Method {
            class: "Base".into(),
            pure,
        };
        let origins = Origins {
            bases: [("Base", &[][..]), ("Child", parents.as_slice())]
                .into_iter()
                .collect(),
            methods: [("run", &base), ("override", &concrete)]
                .into_iter()
                .collect(),
            defined: ["override"]
                .into_iter()
                .chain(defined.then_some("run"))
                .collect(),
            ..Origins::default()
        };
        let got = origins.targets(&recv, "run", &["override"], &|u| {
            if u == "run" { &["override"] } else { &[] }
        });
        assert_eq!(got, (!pure && defined).then(|| BTreeSet::from(["run"])));
    }
}

/// The facts of `source`, a repository's only file, parsed with real libclang.
fn facts(name: &str, source: &str) -> Facts {
    crate::libclang_available().expect("libclang");
    let dir = std::env::temp_dir().join(format!("atlas-poly-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.cpp"), source).unwrap();
    let root = std::fs::canonicalize(&dir).unwrap();
    let file = root.join("a.cpp");
    let unit = crate::parse::Unit {
        args: vec![
            "clang++".into(),
            "-std=c++17".into(),
            "-c".into(),
            file.display().to_string(),
        ],
        file,
        dir: root.clone(),
        outputs: Vec::new(),
    };
    let scope = Scope {
        root,
        ..Scope::default()
    };
    let tu = {
        let _guard = crate::lock();
        crate::parse::Parser::new()
            .expect("libclang")
            .parse(&unit, &scope)
    };
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(tu.error_count, 0, "{:?}", tu.errors);
    tu.poly
}

#[test]
fn init_calls_are_what_runs_before_main() {
    let facts = facts(
        "init-calls",
        r#"
int reg_a(); int reg_b(); int reg_c(); int reg_d(); int dormant();
static int a = (reg_a(), 0);
struct S { static int b; };
int S::b = reg_b();
static int c = [] { return reg_c(); }();
static auto lazy = [] { return dormant(); };
__attribute__((constructor)) static void boot() {}
__attribute__((unused)) static void spare() {}
int f() { return reg_d(); }
"#,
    );
    let names: BTreeSet<_> = facts
        .init_calls
        .iter()
        .map(|u| u.rsplit_once("@F@").map_or(u.as_str(), |(_, n)| n))
        .collect();
    assert_eq!(
        names,
        BTreeSet::from(["boot#", "reg_a#", "reg_b#", "reg_c#"])
    );
}

#[test]
fn a_set_holds_set_max_classes_and_one_more_is_top() {
    assert_eq!(SET_MAX, 64);
    let names: Vec<_> = (0..=SET_MAX).map(|i| format!("C{i}")).collect();
    let mut val = Val::Set(Vec::new());
    for name in &names[..SET_MAX] {
        val.extend(Val::Set(vec![name.as_str()]));
    }
    assert!(matches!(&val, Val::Set(s) if s.len() == SET_MAX));
    assert!(val.extend(Val::Set(vec![names[SET_MAX].as_str()])));
    assert!(val == Val::Top);
}
