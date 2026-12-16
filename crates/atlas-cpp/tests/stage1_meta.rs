//! Stage 1 metadata of C++ functions, end to end through `atlas_cpp::build_with`: unresolved
//! and unresolved-indirect call counts per function (A3), every place of a call on its edge (C2),
//! access / qualifiers / declaration / overridden methods (C3), summaries of banner comments (A8)
//! and the `-resource-dir` every clang invocation shares (F3). Each test has its own cache folder.
use atlas_common::config::Config;
use atlas_cpp::parse::{
    Scope, Unit, clang_args_for_scope, detect_resource_dir, probe_needs_resource_dir,
};
use atlas_cpp::{Built, Extra, Options, cache::Cache};
use atlas_model::schema::{BaseCommit, CallSite, Edge, EdgeKind, Function, Repo};
use serde_json::json;
use std::{env, fs, path::PathBuf};

/// Builds a repository of `files` (every `.cpp` a unit) with a cache folder of its own.
fn build(tag: &str, files: &[(&str, &str)]) -> Built {
    let root = env::temp_dir().join(format!("atlas-cpp-stage1-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let root = atlas_cpp::paths::simplify(fs::canonicalize(&root).unwrap());
    let mut entries = Vec::new();
    for (name, source) in files {
        fs::write(root.join(name), source).unwrap();
        if name.ends_with(".cpp") {
            let file = root.join(name);
            entries.push(json!({
                "directory": root,
                "file": file,
                "arguments": ["clang++", "-std=c++17", "-c", file],
            }));
        }
    }
    let db = root.join("compile_commands.json");
    fs::write(&db, json!(entries).to_string()).unwrap();
    let cache_dir = env::temp_dir().join(format!(
        "atlas-cpp-stage1-{tag}-cache-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&cache_dir);
    let cache = Cache::open(&cache_dir).unwrap();
    let built = atlas_cpp::build_with(
        &Options {
            dir: root.clone(),
            compile_commands: Some(db),
            worker: None,
            jobs: 1,
            repo: Repo {
                name: "stage1".into(),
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
        },
        &Extra {
            cache: Some(&cache),
            ..Extra::default()
        },
    )
    .unwrap();
    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&cache_dir);
    assert_eq!(
        built.report.units_with_errors, 0,
        "{:?}",
        built.report.errors
    );
    built
}

fn function<'a>(built: &'a Built, name: &str) -> &'a Function {
    let all = &built.atlas.base.functions;
    all.iter().find(|f| f.name == name).unwrap_or_else(|| {
        let names: Vec<&str> = all.iter().map(|f| f.name.as_str()).collect();
        panic!("no function {name} among {names:?}")
    })
}

fn edge<'a>(built: &'a Built, from: &str, to: &str) -> &'a Edge {
    let (from, to) = (&function(built, from).id, &function(built, to).id);
    let edges = &built.atlas.base.edges;
    edges
        .iter()
        .find(|e| &e.from == from && &e.to == to)
        .unwrap_or_else(|| panic!("no edge {from} -> {to} among {edges:?}"))
}

fn unresolved_sum(built: &Built) -> usize {
    built
        .atlas
        .base
        .functions
        .iter()
        .map(|f| f.unresolved_calls.unwrap() as usize)
        .sum()
}

const SINGLE: &str = r#"struct Alpha {
    static int kName() { return 1; }
};

template <typename T>
int miss(T& t) {
    return t.Missing() + t.Other();
}

template <typename T>
int one(T& t) { return t.Gone(); }

template <typename T>
int named() {
    return T::kName();
}

typedef int (*Fn)(int);
int through(Fn f) { return f(1); }

int lam() {
    auto l = [](int x) { return x + 1; };
    return l(2);
}

int main() { return named<Alpha>() + lam(); }
"#;

#[test]
fn a3_single_unit_counts_add_up_to_the_report() {
    let built = build("a3-single", &[("main.cpp", SINGLE)]);
    let report = &built.report;
    assert_eq!(report.units_with_ir, 1, "{:?}", report.ir_errors);
    let unresolved = |name: &str| function(&built, name).unresolved_calls;
    assert_eq!(unresolved("miss"), Some(2));
    assert_eq!(unresolved("one"), Some(1));
    // the instantiation's IR resolved the line: deducted, as in the report
    assert_eq!(unresolved("named"), Some(0));
    assert_eq!(unresolved("main"), Some(0));
    assert_eq!(report.call_sites.unresolved, 3, "{:?}", report.call_sites);
    assert_eq!(unresolved_sum(&built), report.call_sites.unresolved);
    // a function pointer nothing flows into is an unresolved indirect call; a named lambda is not
    assert_eq!(function(&built, "through").indirect_calls, Some(1));
    assert_eq!(function(&built, "lam").indirect_calls, Some(0));
    assert_eq!(function(&built, "main").indirect_calls, Some(0));
}

#[test]
fn a3_header_function_of_three_units_counts_once() {
    let header = "template <typename T>\ninline int hdr(T& t) { return t.Missing(); }\n";
    let unit = |n: u32| format!("#include \"hdr.h\"\nint use{n}() {{ return {n}; }}\n");
    let (a, b, c) = (unit(1), unit(2), unit(3));
    let built = build(
        "a3-multi",
        &[
            ("hdr.h", header),
            ("a.cpp", &a),
            ("b.cpp", &b),
            ("c.cpp", &c),
        ],
    );
    assert_eq!(function(&built, "hdr").unresolved_calls, Some(1));
    assert_eq!(unresolved_sum(&built), 1);
    // the report counts the call once in every unit that reads the header
    let report = &built.report.call_sites;
    assert_eq!(report.unresolved, 3, "{report:?}");
    assert!(unresolved_sum(&built) <= report.unresolved);
}

const SITES: &str = r#"int callee() { return 1; }
int twice() {
    int a = callee();
    return a + callee();
}

struct Base {
    virtual int run() { return 0; }
    virtual ~Base() {}
};
struct Derived : Base {
    int run() override { return 1; }
};
int use(Base* b) {
    return b->run();
}

typedef int (*Fn)(int);
int target(int x) { return x; }
int caller() {
    Fn f = target;
    return f(3);
}

int main() {
    Derived d;
    return twice() + use(&d) + caller();
}
"#;

#[test]
fn c2_edges_keep_every_call_place() {
    let built = build("c2", &[("main.cpp", SITES)]);
    let at = |line, col| CallSite {
        line,
        col: Some(col),
        loop_depth: None,
        cond: None,
    };
    // two calls of one function: both places, in order
    let twice = edge(&built, "twice", "callee");
    assert_eq!(twice.sites, Some(vec![at(3, 13), at(4, 16)]), "{twice:?}");
    // a virtual call: the place on the edge to what may run
    let dynamic = edge(&built, "use", "Derived::run");
    assert_eq!(dynamic.kind, EdgeKind::Dyn, "{dynamic:?}");
    assert_eq!(dynamic.sites, Some(vec![at(15, 12)]), "{dynamic:?}");
    // a call through a function pointer that resolved
    let indirect = edge(&built, "caller", "target");
    assert_eq!(indirect.kind, EdgeKind::Dyn, "{indirect:?}");
    assert_eq!(indirect.sites, Some(vec![at(22, 12)]), "{indirect:?}");
    assert_eq!(function(&built, "caller").indirect_calls, Some(0));
}

const SHAPE_H: &str = r#"struct Base {
    virtual int area() const = 0;
    virtual ~Base() {}
    static int count();
protected:
    int helper() noexcept;
private:
    int secret();
};
struct Derived : Base {
    int area() const override;
};
"#;

const SHAPE_CPP: &str = r#"#include "shape.h"
int Base::count() { return 0; }
int Base::helper() noexcept { return 1; }
int Base::secret() { return helper(); }
int Derived::area() const { return 2; }
int free_fn() { return 3; }
"#;

#[test]
fn c3_meta_has_access_qualifiers_declaration_and_overrides() {
    let built = build("c3", &[("shape.h", SHAPE_H), ("shape.cpp", SHAPE_CPP)]);
    let meta = |name: &str| function(&built, name).meta.clone();
    let quals = |name: &str| meta(name).unwrap().qualifiers.unwrap_or_default();

    let area = meta("Derived::area").unwrap();
    assert_eq!(area.access.as_deref(), Some("public"));
    // `override` is not a qualifier: the overridden methods say it
    assert_eq!(quals("Derived::area"), ["virtual", "const"]);
    let decl = area.decl_site.unwrap();
    assert_eq!(
        (decl.file.as_str(), decl.line, decl.col),
        ("shape.h", 11, Some(9))
    );
    // the overridden method is pure virtual: no function record, still named with its USR
    let overrides = area.overrides.unwrap();
    assert_eq!(overrides.len(), 1, "{overrides:?}");
    assert_eq!(overrides[0].name, "Base::area");
    assert!(
        overrides[0].symbol.starts_with("c:@S@Base@F@area"),
        "{overrides:?}"
    );
    assert!(
        built
            .atlas
            .base
            .functions
            .iter()
            .all(|f| f.symbol.as_deref() != Some(overrides[0].symbol.as_str()))
    );

    let count = meta("Base::count").unwrap();
    assert_eq!(count.access.as_deref(), Some("public"));
    assert_eq!(quals("Base::count"), ["static"]);
    assert_eq!(count.decl_site.unwrap().line, 4);
    assert_eq!(count.overrides, None);

    assert_eq!(
        meta("Base::helper").unwrap().access.as_deref(),
        Some("protected")
    );
    assert_eq!(quals("Base::helper"), ["noexcept"]);
    assert_eq!(
        meta("Base::secret").unwrap().access.as_deref(),
        Some("private")
    );
    // nothing to say about a plain free function defined where it is declared
    assert_eq!(meta("free_fn"), None);
}

const BANNER: &str = r#"/*****************************************
 * FUNCTION: banner
 * ---------------------------------------
 * ABSTRACT: Computes the banner width.
 * HISTORY:
 *   2001-01-01 kim  created
 *****************************************/
int banner() { return 1; }

/// Plain comments stay as they are.
int plain() { return banner(); }
"#;

#[test]
fn a8_banner_comments_give_the_labelled_summary() {
    let built = build("a8", &[("main.cpp", BANNER)]);
    let banner = function(&built, "banner");
    assert_eq!(
        banner.summary.as_deref(),
        Some("Computes the banner width.")
    );
    let doc = banner.doc.as_deref().unwrap_or_default();
    assert!(!doc.contains("***") && !doc.contains("---"), "{doc}");
    assert!(!doc.contains("kim") && !doc.contains("HISTORY"), "{doc}");
    assert_eq!(
        function(&built, "plain").summary.as_deref(),
        Some("Plain comments stay as they are.")
    );
}

#[test]
fn f3_resource_dir_is_added_once() {
    let unit = |extra: &[&str]| {
        let mut args = vec!["clang++".to_string(), "-std=c++17".into()];
        args.extend(extra.iter().map(|a| a.to_string()));
        args.extend(["-c".to_string(), "a.cpp".into()]);
        Unit {
            file: PathBuf::from("/repo/a.cpp"),
            dir: PathBuf::from("/repo"),
            args,
            outputs: Vec::new(),
        }
    };
    let given = |args: &[String]| -> Vec<String> {
        args.iter()
            .filter(|a| a.starts_with("-resource-dir"))
            .cloned()
            .collect()
    };
    let scope = Scope::default();
    // the command's own, in either spelling, is kept and nothing is added
    let separate = clang_args_for_scope(&unit(&["-resource-dir", "/own"]), &scope);
    assert_eq!(given(&separate), ["-resource-dir"], "{separate:?}");
    let joined = clang_args_for_scope(&unit(&["-resource-dir=/own"]), &scope);
    assert_eq!(given(&joined), ["-resource-dir=/own"], "{joined:?}");
    // the configured one
    let explicit = Scope {
        clang_resource_dir: Some(PathBuf::from("/configured")),
        ..Scope::default()
    };
    let args = clang_args_for_scope(&unit(&[]), &explicit);
    assert!(
        args.ends_with(&["-resource-dir".to_string(), "/configured".into()]),
        "{args:?}"
    );
    assert!(
        given(&clang_args_for_scope(
            &unit(&["-resource-dir=/own"]),
            &explicit
        ))
        .len()
            == 1
    );
    // none in scope means no implicit injection in clang_args_for_scope; build_with decides once via probe
    let args = clang_args_for_scope(&unit(&[]), &scope);
    assert!(given(&args).is_empty(), "{args:?}");
    let detected = detect_resource_dir().expect("clang -print-resource-dir");
    assert!(detected.join("include").is_dir(), "{detected:?}");
    assert!(
        probe_needs_resource_dir(&unit(&["-nostdinc"]), false),
        "probe must report missing stddef.h/stdarg.h under -nostdinc"
    );
}
