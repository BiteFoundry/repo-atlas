use atlas_common::config::Config;
use atlas_cpp::{Extra, Options, cache::Cache};
use atlas_model::schema::{BaseCommit, Confidence, EdgeKind, Repo};
use serde_json::json;
use std::{env, fs, path::Path, process::Command};

fn options<'a>(root: &Path, db: std::path::PathBuf, config: &'a Config) -> Options<'a> {
    Options {
        dir: root.into(),
        compile_commands: Some(db),
        worker: None,
        jobs: 1,
        repo: Repo {
            name: "mono-ir".into(),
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
        config,
    }
}

#[test]
fn cached_ir_promotes_a_call_through_an_excluded_header_and_filters_template_overloads() {
    if !Command::new("clang++")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
    {
        eprintln!("SKIP: clang++ is unavailable");
        return;
    }
    let dir = env::temp_dir().join(format!("atlas-cpp-mono-ir-{}", std::process::id()));
    let cache = Cache::open(&dir.join("cache")).unwrap();
    let config = Config::from_toml("[cpp]\nexclude = ['adapter.hpp']\n").unwrap();
    let build = |root: &Path, config: &Config| {
        fs::create_dir_all(root).unwrap();
        let file = root.join("main.cpp");
        fs::write(
            &file,
            r#"#include "adapter.hpp"
int leaf(int n) { return n + 1; }

template<class U> struct View {};
template<class T> struct Receiver {
    int get(int id, int fallback = 1) const { return id + fallback; }
    int get(int id) { return id; }
    template<class U> int get(View<U>) const { return 2; }
    int get() const { return 3; }
};
template<class T> int dormant(const Receiver<T>& r, int id) {
    return r.get(id);
}

int main() { return adapter<leaf>(1); }

#include "iface.hpp"
int First::run() { return 1; }
First anchor;
int invoke_any(Root* p) { return p->run(); }
"#,
        )
        .unwrap();
        fs::write(
            root.join("adapter.hpp"),
            "template<int (*F)(int)> int adapter(int n) { return F(n); }\n",
        )
        .unwrap();
        fs::write(root.join("iface.hpp"), "struct Root { virtual int run() = 0; };\nstruct First : Root { int run() override; };\nstruct Later : Root { int run() override; };\n").unwrap();
        let other = root.join("later.cpp");
        fs::write(
            &other,
            "#include \"iface.hpp\"\nint Later::run() { return 2; }\n",
        )
        .unwrap();
        let db = root.join("compile_commands.json");
        fs::write(
            &db,
            json!([file, other].map(|file| json!({
                "directory": root,
                "file": file,
                "arguments": ["clang++", "-std=c++17", "-c", file],
            })))
            .to_string(),
        )
        .unwrap();
        atlas_cpp::build_with(
            &options(root, db, config),
            &Extra {
                cache: Some(&cache),
                cmake_build: None,

                ..Extra::default()
            },
        )
        .unwrap()
    };
    let first = dir.join("first");
    let included = build(&first, &Config::default());
    assert_eq!(included.report.cache.unwrap().stored, 2);
    assert!(
        included
            .atlas
            .base
            .functions
            .iter()
            .any(|f| f.file == "adapter.hpp")
    );
    let cold = build(&first, &config);
    let stats = cold.report.cache.as_ref().unwrap();
    assert_eq!((stats.parsed, stats.hits), (1, 1));
    assert!(
        cold.atlas
            .base
            .functions
            .iter()
            .all(|f| f.file != "adapter.hpp")
    );
    let root = dir.join("second");
    let warm = build(&root, &config);
    let unrelated = Config::from_toml("[cpp]\nexclude = ['adapter.hpp', 'tools/']\n").unwrap();
    assert_eq!(build(&root, &unrelated).report.cache.unwrap().hits, 2);
    assert_eq!(
        build(&root, &Config::default()).report.cache.unwrap().hits,
        2
    );
    assert_eq!(build(&root, &config).report.cache.unwrap().hits, 2);
    fs::remove_dir_all(&dir).unwrap();
    assert_eq!(warm.report.cache.as_ref().unwrap().hits, 2);
    assert_eq!(warm.atlas.base.edges, cold.atlas.base.edges);
    assert_eq!(cold.report.units_with_errors, 0, "{:?}", cold.report.errors);

    for implementation in ["First::run", "Later::run"] {
        assert!(
            cold.atlas
                .base
                .edges
                .iter()
                .any(|edge| edge.from.ends_with("::invoke_any")
                    && edge.to.ends_with(implementation)
                    && edge.kind == EdgeKind::Dyn),
            "missing virtual edge to {implementation}"
        );
    }

    let id_at = |line| {
        cold.atlas
            .base
            .functions
            .iter()
            .find(|f| f.file == "main.cpp" && f.line == line)
            .unwrap()
            .id
            .as_str()
    };
    let main = id_at(15);
    let leaf = id_at(2);
    let edge = cold
        .atlas
        .base
        .edges
        .iter()
        .find(|e| e.from == main && e.to == leaf)
        .unwrap();
    assert_eq!(edge.kind, EdgeKind::Call);
    assert_eq!(edge.conf, Some(Confidence::Inferred));
    assert_eq!(edge.via.as_deref(), Some("mono"));

    let dormant = id_at(11);
    let targets: Vec<_> = cold
        .atlas
        .base
        .edges
        .iter()
        .filter(|edge| edge.from == dormant)
        .map(|edge| edge.to.as_str())
        .collect();
    assert_eq!(targets, [id_at(6)]);
}

#[test]
fn pure_c_pointer_assignment_resolves_without_ir() {
    let dir = env::temp_dir().join(format!("atlas-cpp-pointer-ir-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let db = dir.join("compile_commands.json");
    fs::write(
        &db,
        json!([{"directory":dir,"file":"main.c","arguments":["clang","-c","main.c"]}]).to_string(),
    )
    .unwrap();
    let path = dir.join("main.c");
    let source = "void leaf(void) {}\nint main(void) { void (*p)(void); (p) = leaf; p(); }\n";
    fs::write(&path, source).unwrap();
    let config = Config::default();
    let options = options(&dir, db, &config);
    let built = atlas_cpp::build(&options).unwrap();
    let r = built.report;
    assert_eq!(
        (
            r.call_sites.indirect,
            r.call_sites.unresolved,
            r.call_sites.dependent
        ),
        (1, 0, 0)
    );
    assert_eq!((r.units_with_ir, r.ir_complete), (0, true), "{r:?}");
    let edges = &built.atlas.base.edges;
    assert_eq!(edges.len(), 1, "{edges:?}");
    assert!(
        edges[0].from.ends_with("::main") && edges[0].to.ends_with("::leaf"),
        "{edges:?}"
    );
    assert_eq!(
        (edges[0].kind, edges[0].conf, edges[0].via.as_deref()),
        (
            EdgeKind::Dyn,
            Some(Confidence::Inferred),
            Some("p 함수 포인터")
        )
    );
    // The next in-process build sees the edit at the same byte offsets.
    fs::write(path, source.replace("= leaf", "==leaf")).unwrap();
    let edited = atlas_cpp::build(&options).unwrap();
    assert!(edited.atlas.base.edges.is_empty());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn resource_selection_and_ir_outcomes_survive_cache() {
    let dir = env::temp_dir().join(format!("atlas-cpp-ir-outcomes-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let db = dir.join("compile_commands.json");
    fs::write(dir.join("adapter.h"), "").unwrap();
    let config = Config::from_toml("[cpp]\nexclude = ['adapter.h']\n").unwrap();
    let options = options(&dir, db.clone(), &config);
    let cache = Cache::open(&dir.join("cache")).unwrap();
    let build = || {
        atlas_cpp::build_with(
            &options,
            &Extra {
                cache: Some(&cache),
                cmake_build: None,

                ..Extra::default()
            },
        )
        .unwrap()
        .report
    };
    let entry = |name: &str, source: &str, flags: &[&str]| {
        fs::write(dir.join(name), source).unwrap();
        let mut args = vec!["clang", "-c"];
        args.extend_from_slice(flags);
        args.push(name);
        json!({"directory":dir,"file":name,"arguments":args})
    };
    let plain = entry("plain.c", "int plain(void) { return 1; }", &[]);
    let resource = entry("app.RC", "1 ICON \"x.ico\"", &[]);
    fs::write(&db, json!([plain, resource]).to_string()).unwrap();
    let r = build();
    assert_eq!(
        (r.translation_units, r.skipped_units, r.failed_units.len()),
        (1, 1, 0)
    );
    assert_eq!(
        (r.units_with_ir, r.targets_collected, r.ir_complete),
        (0, 0, true)
    );
    let forced = entry(
        "forced.rc",
        "#include \"adapter.h\"\nint invoke(int (*f)(void)) { return f(); }",
        &["-x", "c"],
    );
    fs::write(&db, json!([plain, forced, resource]).to_string()).unwrap();
    let r = build();
    assert_eq!(
        (
            r.translation_units,
            r.skipped_units,
            r.units_with_ir,
            r.targets_collected,
            r.ir_complete
        ),
        (2, 1, 1, 1, true),
        "{r:?}"
    );
    let bad = entry(
        "bad.c",
        "#include \"adapter.h\"\nint bad(int (*f)(void)) { return f(); }",
        &[
            "-Xclang",
            "-mlink-builtin-bitcode",
            "-Xclang",
            "missing-atlas.bc",
        ],
    );
    fs::write(&db, json!([plain, forced, bad, resource]).to_string()).unwrap();
    for pass in 0..2 {
        let r = build();
        assert_eq!(
            (
                r.units_with_errors,
                r.units_with_ir,
                r.targets_collected,
                r.ir_complete
            ),
            (0, 1, 1, false),
            "{r:?}"
        );
        assert_eq!(r.ir_errors.len(), 1);
        assert!(
            r.ir_errors[0].contains("bad.c") && r.ir_errors[0].contains("missing-atlas.bc"),
            "{:?}",
            r.ir_errors
        );
        if pass == 1 {
            assert_eq!(r.cache.unwrap().hits, 3);
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn specialization_sites_and_pointer_classification() {
    let dir = env::temp_dir().join(format!("atlas-cpp-ir-sites-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let source = r#"typedef unsigned long long uint64_t;
struct R { void (*fn)(int); virtual int run() { return 0; } };
struct A : R { int run() override { return 1; } };
struct B : R { int run() override { return 2; } };
template<class T> uint64_t convert(T x,R record) { (*record.fn)(x); return uint64_t{x}; }
int member(R* r, int (R::*m)()) { return (r->*m)(); }
int left(int v) { return v; }
int right(double v) { return int(v); }
int discarded(long v) { return int(v); }
template<class T> int pick(T x) {
    if constexpr(sizeof(T)==sizeof(int)) return left(x); else if constexpr(sizeof(T)==sizeof(double)) return right(x); else return discarded(x);
}
int mixed(R *r) { return left(1) + r->run(); }
template<class T> int unknown(T t) { return (t.missing)(); }
int main() { A a; B b; return pick(1) + pick(1.0) + mixed(&a) + mixed(&b); }
"#;
    fs::write(dir.join("sites.cpp"), source).unwrap();
    let db = dir.join("compile_commands.json");
    fs::write(&db,json!([{"directory":dir,"file":"sites.cpp","arguments":["clang++","-std=c++17","-c","sites.cpp"]}]).to_string()).unwrap();
    let config = Config::default();
    let options = options(&dir, db, &config);
    let built = atlas_cpp::build(&options).unwrap();
    let report = &built.report;
    assert_eq!(
        (report.units_with_ir, report.units_with_errors),
        (1, 0),
        "{report:?}"
    );
    assert_eq!(
        (report.call_sites.indirect, report.call_sites.conversions),
        (2, 1),
        "{report:?}"
    );
    assert!(!report.unresolved_call_sites.is_empty());
    assert!(report.unresolved_call_sites.iter().all(|s| {
        s.split_once(' ')
            .is_some_and(|(_, name)| !name.trim().is_empty())
    }));
    let edge = |from: &str, to: &str| {
        built
            .atlas
            .base
            .edges
            .iter()
            .any(|e| e.from.ends_with(from) && e.to.ends_with(to))
    };
    assert!(edge("::pick", "::left") && edge("::pick", "::right"));
    assert!(!edge("::pick", "::discarded"));
    assert!(edge("::mixed", "::left") && edge("::mixed", "A::run") && edge("::mixed", "B::run"));
    // With one specialization lacking debug information, both the ordinary
    // direct call and the source-possible discarded candidate must survive.
    fs::write(dir.join("sites.cpp"),format!("{source}\ntemplate<> __attribute__((nodebug)) int pick<char>(char x) {{return discarded(x);}}\n")).unwrap();
    let partial = atlas_cpp::build(&options).unwrap();
    assert_eq!(
        (
            partial.report.units_with_ir,
            partial.report.units_with_errors
        ),
        (1, 0)
    );
    assert!(
        partial
            .atlas
            .base
            .edges
            .iter()
            .any(|e| e.from.ends_with("::pick(T)") && e.to.ends_with("::discarded"))
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn scan_preserves_vtable_owners_and_mediated_site_evidence() {
    use atlas_common::mono_ir::{DebugIndex, Lang, contract_units, parse_unit_ir};
    let source = r#"
@_ZTV1A = constant [1 x ptr] [ptr @one]
@storage = constant [2 x ptr] [ptr @"??_R4B@@", ptr @two]
@"??_7B@@6B@" = alias ptr, ptr @storage
define void @first() !dbg !1 {
  call void @wrap(), !dbg !4
}
define void @second() !dbg !1 {
  call void @two(), !dbg !4
}
define void @wrap() !dbg !5 {
  call void @one()
}
define void @one() !dbg !2 {
}
define void @two() !dbg !3 {
}
!1 = distinct !DISubprogram(name: "caller", file: !10, line: 1)
!2 = distinct !DISubprogram(name: "one", file: !10, line: 2)
!3 = distinct !DISubprogram(name: "two", file: !10, line: 3)
!4 = !DILocation(line: 8, scope: !1)
!5 = distinct !DISubprogram(name: "wrap", file: !11, line: 1)
!10 = !DIFile(filename: "sites.cc", directory: "")
!11 = !DIFile(filename: "adapter.h", directory: "")
"#;
    let mut index = DebugIndex::new_cpp([
        ("sites.cc", 1, "caller", "caller", ""),
        ("sites.cc", 2, "one", "one", ""),
        ("sites.cc", 3, "two", "two", ""),
    ]);
    index.track_trait_lines([(0, 8)]);
    let scan = |ir: &str| {
        contract_units(
            &[parse_unit_ir(ir.as_bytes(), Path::new("."), Lang::Cpp).unwrap()],
            &index,
            Lang::Cpp,
        )
    };
    let result = scan(source);
    assert_eq!(result.vtable_owners["_ZTV1A"], ["one".to_owned()].into());
    assert_eq!(
        result.vtable_owners["??_7B@@6B@"],
        ["two".to_owned()].into()
    );
    assert_eq!(
        result.call_sites["caller"][&8].targets,
        ["one".to_owned(), "two".to_owned()].into()
    );
    for partial in [
        source.replace("@one()\n}", "%cb()\n}"),
        source.replace("@two(), !dbg !4", "@two()"),
        source.replace("!DILocation(line: 8", "!DILocation(line: 0"),
    ] {
        assert!(
            scan(&partial)
                .call_sites
                .get("caller")
                .and_then(|sites| sites.get(&8))
                .is_none_or(|s| s.incomplete)
        );
    }
}

#[test]
fn always_inline_template_callee_survives_the_ir_line() {
    let dir = env::temp_dir().join(format!("atlas-cpp-ir-inline-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    // At -O0 `both<int>` keeps only line 3's `keep` call: `leaf<int>` is inlined and has no
    // definition of its own, yet `both` runs its body.
    let source = r#"int keep() { return 2; }
template<class T> __attribute__((always_inline)) inline int leaf(T x) { return x + 1; }
template<class T> int both(T x) { return leaf(x) + keep(); }
int run(int x) { return both(x); }
"#;
    fs::write(dir.join("inline.cpp"), source).unwrap();
    let db = dir.join("compile_commands.json");
    fs::write(&db,json!([{"directory":dir,"file":"inline.cpp","arguments":["clang++","-std=c++17","-c","inline.cpp"]}]).to_string()).unwrap();
    let config = Config::default();
    let built = atlas_cpp::build(&options(&dir, db, &config)).unwrap();
    fs::remove_dir_all(dir).unwrap();
    let report = &built.report;
    assert_eq!(
        (report.units_with_ir, report.units_with_errors),
        (1, 0),
        "{report:?}"
    );
    let edges = &built.atlas.base.edges;
    let edge = |from: &str, to: &str| {
        edges
            .iter()
            .any(|e| e.from.ends_with(from) && e.to.ends_with(to))
    };
    assert!(
        edge("::both", "::leaf") && edge("::both", "::keep") && edge("::run", "::both"),
        "{edges:?}"
    );
}

#[test]
fn standard_algorithm_callbacks_and_lambdas_recover_their_callers_through_cache() {
    let dir = env::temp_dir().join(format!("atlas-cpp-ir-lambda-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let algo = r#"#include <algorithm>
#include <variant>
#include <vector>
int hit(int x) { return x + 1; }
int cmp_hit(int x) { return x; }
int seen(int x) { return x * 2; }
struct ByValue { bool operator()(int a, int b) const { return cmp_hit(a) < cmp_hit(b); } };
struct Visitor {
    int operator()(int x) const { return seen(x); }
    int operator()(double) const { return 0; }
};
void sort_lambda(std::vector<int>& v) {
    std::sort(v.begin(), v.end(), [](int a, int b) { return hit(a) < hit(b); });
}
void sort_functor(std::vector<int>& v) { std::sort(v.begin(), v.end(), ByValue{}); }
int visit_it(std::variant<int, double> x) { return std::visit(Visitor{}, x); }
"#;
    // a callable stored in a container is no callback: no IR
    let push = r#"#include <vector>
struct Cmp { bool operator()(int a, int b) const { return a < b; } };
void keep(std::vector<Cmp>& v) { v.push_back(Cmp{}); }
"#;
    let lambdas = r#"int hit(int x);
int cmp_hit(int x);
int seen(int x);
struct F { int operator()() const { return hit(1); } }; int same_line() { auto l = [] { return cmp_hit(2); }; return F{}() + l(); }
auto global_l = [](int x) { return seen(x); };
int call_global() { return global_l(3); }
auto make_l() { return [](int x) { return cmp_hit(x); }; }
int call_made() { return make_l()(4); }
template <class G> int call_it(G g) { return g(5); }
int pass_l() { return call_it([](int x) { return seen(x); }); }
template <class T>
  requires(sizeof(T) > 0)
int req(T x) {
    auto l = [&] { return hit(x); };
    return l();
}
struct Pt { int x; };
int brace(Pt p = Pt{1}) { auto l = [=] { return seen(p.x); }; return l(); }
int use_req() { return req(1) + brace(); }
"#;
    let mut entries = Vec::new();
    for (name, source) in [
        ("algo.cpp", algo),
        ("push.cpp", push),
        ("lambdas.cpp", lambdas),
    ] {
        fs::write(dir.join(name), source).unwrap();
        entries.push(
            json!({"directory":dir,"file":name,"arguments":["clang++","-std=c++20","-c",name]}),
        );
    }
    let db = dir.join("compile_commands.json");
    fs::write(&db, json!(entries).to_string()).unwrap();
    let config = Config::default();
    let options = options(&dir, db, &config);
    let cache = Cache::open(&dir.join("cache")).unwrap();
    let extra = Extra {
        cache: Some(&cache),
        cmake_build: None,

        ..Extra::default()
    };
    let cold = atlas_cpp::build_with(&options, &extra).unwrap();
    let warm = atlas_cpp::build_with(&options, &extra).unwrap();
    fs::remove_dir_all(dir).unwrap();
    assert_eq!(cold.atlas.base.edges, warm.atlas.base.edges);
    assert_eq!(warm.report.cache.as_ref().unwrap().hits, 3);
    let report = &warm.report;
    assert_eq!(
        (report.units_with_ir, report.units_with_errors),
        (2, 0),
        "{report:?}"
    );
    let edges = &warm.atlas.base.edges;
    let edge = |from: &str, to: &str| {
        edges
            .iter()
            .any(|e| e.from.ends_with(from) && e.to.contains(to))
    };
    for (from, to) in [
        ("::sort_lambda", "::hit"),
        ("::sort_functor", "::ByValue::operator()"),
        ("::visit_it", "::Visitor::operator()"),
        ("::same_line", "::cmp_hit"),
        ("::F::operator()", "::hit"),
        ("::call_global", "::seen"),
        ("::make_l", "::cmp_hit"),
        ("::pass_l", "::seen"),
        ("::req", "::hit"),
        ("::brace", "::seen"),
    ] {
        assert!(edge(from, to), "{from} -> {to}: {edges:#?}");
    }
    // a lambda belongs to the function around it, never to a same-line functor or its callee
    for (from, to) in [
        ("::F::operator()", "::cmp_hit"),
        ("::call_it", "::seen"),
        ("::call_made", "::cmp_hit"),
    ] {
        assert!(!edge(from, to), "{from} -/-> {to}: {edges:#?}");
    }
}

#[test]
fn no_ir_skips_ir_marks_incomplete_and_isolates_cache() {
    let dir = env::temp_dir().join(format!("atlas-cpp-no-ir-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let src = r#"int hit(int x) { return x + 1; }
template <class G> int call_it(G g) { return g(1); }
int run() { return call_it([](int v) { return hit(v); }); }
"#;
    fs::write(dir.join("main.cpp"), src).unwrap();
    let db = dir.join("compile_commands.json");
    fs::write(
        &db,
        json!([{"directory": dir, "file": "main.cpp", "arguments": ["clang++", "-std=c++17", "-c", "main.cpp"]}]).to_string(),
    )
    .unwrap();
    let config = Config::default();
    let opts = options(&dir, db, &config);
    let cache = Cache::open(&dir.join("cache")).unwrap();

    let fast = atlas_cpp::build_with(
        &opts,
        &Extra {
            cache: Some(&cache),
            no_ir: true,
            ..Extra::default()
        },
    )
    .unwrap();
    assert_eq!(fast.report.units_with_ir, 0);
    assert!(!fast.report.ir_complete);
    assert_eq!(fast.report.cache.as_ref().unwrap().stored, 1);

    let full = atlas_cpp::build_with(
        &opts,
        &Extra {
            cache: Some(&cache),
            no_ir: false,
            ..Extra::default()
        },
    )
    .unwrap();
    let _ = fs::remove_dir_all(&dir);
    assert_eq!(
        full.report.cache.as_ref().unwrap().hits,
        0,
        "{:?}",
        full.report
    );
    assert_eq!(full.report.units_with_ir, 1, "{:?}", full.report);
    assert!(full.report.ir_complete);
    assert!(
        full.atlas
            .base
            .edges
            .iter()
            .any(|e| e.from.ends_with("::run") && e.to.ends_with("::hit")),
        "{:?}",
        full.atlas.base.edges
    );
}
