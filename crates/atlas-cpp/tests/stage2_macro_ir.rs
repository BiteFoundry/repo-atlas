//! Stage 2A regression: calls a macro's body writes (A5), `Atlas.compile_config`, and units
//! whose IR is skipped for their errors (A6), read with libclang from a hand-written
//! `compile_commands.json`.
use atlas_common::config::Config;
use atlas_cpp::Built;
use atlas_model::schema::{BaseCommit, Edge, EdgeKind, Repo};
use serde_json::{Value, json};
use std::{fs, path::PathBuf};

/// A temporary folder with the repository in `repo` (headers outside it go next to it).
fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("atlas-s2-macro-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(d.join("repo")).unwrap();
    atlas_cpp::paths::simplify(d.canonicalize().unwrap())
}

/// Writes `files` (relative to the temporary folder) and builds `repo` with one compile command
/// for each `(file, extra arguments)` of `units`, in that order. The atlas is always valid.
fn build(name: &str, files: &[(&str, &str)], units: &[(&str, &[&str])]) -> Built {
    atlas_cpp::libclang_available().expect("libclang");
    let tmp = temp(name);
    for (rel, code) in files {
        let p = tmp.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, code).unwrap();
    }
    let root = tmp.join("repo");
    let commands: Vec<Value> = units
        .iter()
        .map(|(rel, extra)| {
            let file = tmp.join(rel);
            let (cc, std) = if rel.ends_with(".c") {
                ("clang", "-std=c11")
            } else {
                ("clang++", "-std=c++20")
            };
            let mut args = vec![json!(cc)];
            if !extra.iter().any(|a| a.starts_with("-std=")) {
                args.push(json!(std));
            }
            args.extend(
                extra
                    .iter()
                    .map(|a| json!(a.replace("@TMP", &tmp.to_string_lossy()))),
            );
            args.extend([json!("-c"), json!(file)]);
            json!({"directory": root, "file": file, "arguments": args})
        })
        .collect();
    let db = tmp.join("compile_commands.json");
    fs::write(&db, serde_json::to_vec(&commands).unwrap()).unwrap();
    let built = atlas_cpp::build(&atlas_cpp::Options {
        dir: root,
        compile_commands: Some(db),
        jobs: 1,
        worker: None,
        repo: Repo {
            name: name.into(),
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
    })
    .unwrap();
    let report = atlas_model::validate(&serde_json::to_value(&built.atlas).unwrap());
    assert!(report.ok(), "{name}: {:?}", report.errors);
    fs::remove_dir_all(tmp).unwrap();
    built
}

fn name_of<'a>(b: &'a Built, id: &str) -> &'a str {
    let f = b.atlas.base.functions.iter().find(|f| f.id == id);
    f.map_or("?", |f| f.name.as_str())
}

/// Every edge, for a failed assertion's message.
fn dump(b: &Built) -> String {
    let line = |e: &Edge| {
        format!(
            "{} -> {} {} via={:?} conf={:?} candidates={:?} sites={}\n",
            name_of(b, &e.from),
            name_of(b, &e.to),
            e.kind.as_str(),
            e.via,
            e.conf,
            e.candidates,
            e.sites.as_ref().map_or(0, Vec::len),
        )
    };
    b.atlas.base.edges.iter().map(line).collect()
}

/// The edges between the functions named `from` and `to`.
fn edges<'a>(b: &'a Built, from: &str, to: &str) -> Vec<&'a Edge> {
    let all = b.atlas.base.edges.iter();
    all.filter(|e| name_of(b, &e.from) == from && name_of(b, &e.to) == to)
        .collect()
}

/// The only edge between the functions named `from` and `to`.
fn edge<'a>(b: &'a Built, from: &str, to: &str) -> &'a Edge {
    let found = edges(b, from, to);
    assert_eq!(found.len(), 1, "{from} -> {to}:\n{}", dump(b));
    found[0]
}

const MACROS_C: &str = r#"
void lle_user_printf(const char* s) { (void)s; }
void g(void) {}
void h(void) {}
#define mtc_printf lle_user_printf
#define WRAP(x) (x)
#define CALLG() g()
#define OUTER() CALLG()
void alias(void) { mtc_printf("a"); }
void argument(void) { WRAP(g()); }
void body(void) { CALLG(); }
void nested(void) { OUTER(); }
void plain(void) { h(); }
int main(void) { alias(); argument(); body(); nested(); plain(); }
"#;

#[test]
fn a_call_written_by_a_macro_body_names_the_macro() {
    let b = build("macros", &[("repo/m.c", MACROS_C)], &[("repo/m.c", &[])]);
    assert_eq!(b.report.units_with_errors, 0, "{:?}", b.report.errors);
    for (from, to, via) in [
        ("alias", "lle_user_printf", Some("macro:mtc_printf")),
        // the call is the macro's argument, written where the macro is used
        ("argument", "g", None),
        ("body", "g", Some("macro:CALLG")),
        // the macro written in the function, not the one its body uses
        ("nested", "g", Some("macro:OUTER")),
        ("plain", "h", None),
    ] {
        let e = edge(&b, from, to);
        assert_eq!(e.kind, EdgeKind::Call, "{from}:\n{}", dump(&b));
        assert_eq!(e.via.as_deref(), via, "{from}:\n{}", dump(&b));
        assert_eq!(e.conf, None, "{from}:\n{}", dump(&b));
    }
}

const NOTIFY_CPP: &str = r#"
struct Obs { virtual ~Obs() = default; virtual void ping() = 0; };
struct Bell : Obs { void ping() override {} };
struct Horn : Obs { void ping() override {} };
struct Mute : Obs { void ping() override {} };
#define NOTIFY(o) (o)->ping()
void any(Obs* o) { NOTIFY(o); }
void known() { Bell bell; Obs* o = &bell; NOTIFY(o); }
int main() { Bell b; Horn h; Mute m; any(&b); any(&h); any(&m); known(); }
"#;

#[test]
fn a_virtual_call_in_a_macro_stays_dyn_and_is_still_narrowed() {
    let b = build(
        "notify",
        &[("repo/n.cpp", NOTIFY_CPP)],
        &[("repo/n.cpp", &[])],
    );
    assert_eq!(b.report.units_with_errors, 0, "{:?}", b.report.errors);
    for to in ["Bell::ping", "Horn::ping", "Mute::ping"] {
        let e = edge(&b, "any", to);
        assert_eq!(
            (e.kind, e.candidates),
            (EdgeKind::Dyn, Some(3)),
            "{}",
            dump(&b)
        );
        assert_eq!(e.via, None, "{}", dump(&b));
    }
    // the receiver is known to be a `Bell`: the macro does not hide that
    let e = edge(&b, "known", "Bell::ping");
    assert_eq!(e.kind, EdgeKind::Dyn, "{}", dump(&b));
    assert_ne!(e.via.as_deref(), Some("macro:NOTIFY"), "{}", dump(&b));
    assert!(edges(&b, "known", "Horn::ping").is_empty(), "{}", dump(&b));
    assert!(edges(&b, "known", "Mute::ping").is_empty(), "{}", dump(&b));
    let all = b.atlas.base.edges.iter();
    assert!(
        all.filter(|e| e.kind == EdgeKind::Dyn)
            .all(|e| { !e.via.as_deref().is_some_and(|v| v.starts_with("macro:")) })
    );
}

#[test]
fn compile_config_reads_target_standards_and_defines_whatever_the_order() {
    let files = [
        ("repo/a.c", "void a(void) {}\n"),
        ("repo/b.cpp", "void b() {}\nint main() { b(); }\n"),
    ];
    let target = "--target=x86_64-unknown-linux-gnu";
    let a: (&str, &[&str]) = (
        "repo/a.c",
        &[target, "-std=c11", "-DCOMMON", "-DLEVEL=2", "-DONLY_A"],
    );
    let b: (&str, &[&str]) = (
        "repo/b.cpp",
        &[target, "-std=c++20", "-DCOMMON", "-DLEVEL=2", "-DONLY_B=3"],
    );
    let forward = build("config-fwd", &files, &[a, b]);
    let reverse = build("config-rev", &files, &[b, a]);
    let config = forward
        .atlas
        .compile_config
        .clone()
        .expect("compile config");
    assert_eq!(config.target.as_deref(), Some("x86_64-unknown-linux-gnu"));
    assert_eq!(
        config.stds,
        Some(vec!["c++20".to_string(), "c11".to_string()])
    );
    // what every unit defines; the two units' sets differ
    assert_eq!(
        config.defines,
        Some(vec!["COMMON".to_string(), "LEVEL=2".to_string()])
    );
    assert_eq!(config.define_sets, Some(2));
    assert_eq!(reverse.atlas.compile_config, Some(config));

    // units that do not agree on a target have none
    let mixed = build("config-mixed", &files, &[a, ("repo/b.cpp", &["-DCOMMON"])]);
    let config = mixed.atlas.compile_config.expect("compile config");
    assert_eq!(config.target, None);
    assert_eq!(config.defines, Some(vec!["COMMON".to_string()]));
}

fn skipped<'a>(b: &'a Built, unit: &str) -> Option<&'a str> {
    let found = b.report.ir_skipped.iter().find(|s| s.unit == unit);
    found.map(|s| s.reason.as_str())
}

#[test]
fn units_with_errors_are_categorized_and_reported_as_ir_skipped() {
    let files = [
        ("repo/miss.cpp", "#include \"nope.h\"\nvoid missing() {}\n"),
        (
            "repo/undecl.cpp",
            "void undeclared() { never_declared_anywhere(); }\n",
        ),
        (
            "repo/clean.cpp",
            "void clean() {}\nint main() { clean(); }\n",
        ),
    ];
    let b = build(
        "errors",
        &files,
        &[
            ("repo/miss.cpp", &[]),
            ("repo/undecl.cpp", &[]),
            ("repo/clean.cpp", &[]),
        ],
    );
    let r = &b.report;
    assert_eq!(r.units_with_errors, 2, "{:?}", r.errors);
    assert!(
        r.error_categories.missing_header >= 1,
        "{:?}",
        r.error_categories
    );
    assert!(
        r.error_categories.undeclared >= 1,
        "{:?}",
        r.error_categories
    );
    assert_eq!(r.error_categories.other, 0, "{:?}", r.errors);
    assert_eq!(r.ir_skipped_for_errors, 2, "{:?}", r.ir_skipped);
    assert_eq!(
        skipped(&b, "miss.cpp"),
        Some("missing_include"),
        "{:?}",
        r.ir_skipped
    );
    assert_eq!(
        skipped(&b, "undecl.cpp"),
        Some("ast_errors"),
        "{:?}",
        r.ir_skipped
    );
    // a clean unit with nothing for IR to resolve is not skipped
    assert_eq!(skipped(&b, "clean.cpp"), None, "{:?}", r.ir_skipped);
    assert!(!r.ir_complete);

    let clean = build("no-errors", &files[2..], &[("repo/clean.cpp", &[])]);
    assert!(clean.report.error_categories.is_empty());
    assert!(clean.report.ir_skipped.is_empty());
    assert_eq!(clean.report.ir_skipped_for_errors, 0);
    assert!(clean.report.ir_complete);
}

#[test]
fn a_clean_unit_makes_a_shared_header_function_whole() {
    let files = [
        ("repo/shared.h", "inline int shared_fn() { return 1; }\n"),
        (
            "repo/bad.cpp",
            "#include \"shared.h\"\nint only_bad() { return shared_fn() + never_declared_anywhere; }\n",
        ),
        (
            "repo/good.cpp",
            "#include \"shared.h\"\nint only_good() { return shared_fn(); }\nint main() { return only_good(); }\n",
        ),
    ];
    // the unit with errors is read first
    let b = build(
        "partial",
        &files,
        &[("repo/bad.cpp", &[]), ("repo/good.cpp", &[])],
    );
    assert_eq!(b.report.units_with_errors, 1, "{:?}", b.report.errors);
    let partial = |name: &str| {
        let f = b.atlas.base.functions.iter().find(|f| f.name == name);
        f.unwrap_or_else(|| panic!("{name} missing")).partial
    };
    assert_eq!(partial("shared_fn"), None);
    assert_eq!(partial("only_good"), None);
    assert_eq!(partial("only_bad"), Some(true));
}
