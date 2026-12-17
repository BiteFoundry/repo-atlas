//! libatlas_clang's filtered root visit against libclang's own, on the same parse: the unit must
//! come out the same. With a standard libclang there is no filter and both sides are one visit.
use super::*;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};

const SYS_H: &str = "#ifndef SYS_H\n#define SYS_H\n#include \"more.h\"\n\
    #define WRAP(x) x\n#define SYS_CALL() helper()\n\
    namespace ext { inline int in_ns() { return 1; } }\nnamespace CLI { struct Tag {}; }\n\
    inline int sys_fn() { return 2; }\ntemplate <class T> T sys_tpl(T x) { return x; }\n\
    struct SysS { int v; };\nextern \"C\" { int c_fn(void); }\n#endif\n";
const MORE_H: &str = "#pragma once\ninline int more() { return 3; }\n";
const COMMON_H: &str = "#ifndef COMMON_H\n#define COMMON_H\n#include <sys.h>\n#include <more.h>\n\
    #define INNER() helper()\nint helper();\n\
    namespace ext { inline int reopened() { return in_ns(); } }\n\
    namespace CLI { struct App { void add_subcommand() {} }; }\n\
    template <class T> T g(T x) { return x; }\ntemplate <class T> T f(T x) { return g(x); }\n\
    #endif\n";
const BODY: &str = "int helper() { return sys_fn() + more(); }\n\
    int run() { return WRAP(INNER()) + f(1) + SYS_CALL() + ext::reopened() + sys_tpl(2); }\n";

/// A checkout in "repo" beside a system include folder "sys" (`-isystem`).
struct Repo {
    dir: PathBuf,
    scope: Scope,
}

impl Repo {
    fn new(name: &str, exclude: &[&str], files: &[(&str, &str)]) -> Self {
        crate::libclang_available().expect("libclang");
        let dir =
            std::env::temp_dir().join(format!("atlas-root-filter-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let shared = [("sys/sys.h", SYS_H), ("sys/more.h", MORE_H)];
        for (path, text) in shared.iter().chain(files) {
            let path = dir.join("repo").join("..").join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let scope = Scope {
            root: crate::paths::canonical(&dir.join("repo")),
            exclude: exclude.iter().map(|s| (*s).to_owned()).collect(),
            ..Scope::default()
        };
        let dir = scope.root.parent().unwrap().to_owned();
        Self { dir, scope }
    }

    fn unit(&self, file: &str, extra: &[&str]) -> Unit {
        let sys = self.dir.join("sys").display().to_string();
        let mut args = vec!["clang++".to_owned(), "-std=c++17".into(), "-I.".into()];
        args.extend(["-isystem".into(), sys]);
        args.extend(extra.iter().map(|s| (*s).to_owned()));
        Unit {
            file: self.scope.root.join(file),
            dir: self.scope.root.clone(),
            args,
            outputs: Vec::new(),
        }
    }

    /// The unit parsed with libclang's own root visit and with the filtered one.
    fn both(&self, parser: &Parser, unit: &Unit, exclude_pch: bool, mode: LoadedPpMode) -> [Tu; 2] {
        [false, true].map(|on| parser.parse_with_options(unit, &self.scope, exclude_pch, mode, on))
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn def<'a>(tu: &'a Tu, name: &str) -> &'a Def {
    let mut found = tu.defs.iter().filter(|d| d.name == name);
    let def = found.next().unwrap_or_else(|| panic!("no {name}"));
    assert!(found.next().is_none(), "{name} twice");
    def
}

/// The cache entries a result makes: the [`crate::cache`] variant as it is stored. The cache
/// loads libclang itself, so no [`Parser`] may be alive.
fn stored(repo: &Repo, unit: &Unit, tu: &Tu, side: &str) -> Vec<serde_json::Value> {
    let dir = repo.dir.join(format!("cache-{side}"));
    let cache = crate::cache::Cache::open(&dir).unwrap();
    let mut session = cache.session(&repo.scope, None);
    let key = session.key(unit).unwrap();
    session.put(&key, unit, &mut tu.clone());
    let mut files: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .flat_map(|d| fs::read_dir(d.unwrap().path()).unwrap())
        .map(|f| f.unwrap().path())
        .collect();
    files.sort();
    assert!(!files.is_empty(), "nothing stored");
    // an entry is its variants on the first line and each one's unit as JSON on a line of its
    // own: the units' maps are compared, not their order
    files
        .iter()
        .map(|f| {
            let gz = flate2::read::GzDecoder::new(fs::File::open(f).unwrap());
            let text = std::io::read_to_string(gz).unwrap();
            let mut lines = text.lines();
            let metas: Vec<serde_json::Value> =
                serde_json::from_str(lines.next().unwrap()).unwrap();
            let variants: Vec<_> = metas
                .iter()
                .zip(lines)
                .map(|(m, tu)| {
                    let tu: serde_json::Value = serde_json::from_str(tu).unwrap();
                    serde_json::json!({
                        "deps": m["deps"],
                        "excluded_deps": m["excluded_deps"],
                        "tu": tu,
                    })
                })
                .collect();
            serde_json::json!({ "variants": variants })
        })
        .collect()
}

#[test]
fn filtered_root_visit_gives_the_same_unit() {
    let repo = Repo::new(
        "plain",
        &[],
        &[
            ("repo/common.h", COMMON_H),
            ("repo/inc/real.h", "inline int real() { return more(); }\n"),
        ],
    );
    let _guard = crate::lock();
    let parser = Parser::new().unwrap();
    let inc = repo.scope.root.join("inc").display().to_string();
    let unit = repo.unit("a.cpp", &["-isystem", &inc]);
    for missing in [false, true] {
        let tail = if missing {
            "#include \"no_such_12345.h\"\n"
        } else {
            ""
        };
        let includes = "#include \"common.h\"\n#include \"common.h\"\n#include <real.h>\n";
        fs::write(&unit.file, format!("{includes}{BODY}{tail}")).unwrap();
        let [off, on] = repo.both(&parser, &unit, false, LoadedPpMode::Full);
        assert_eq!(off, on);
        assert_eq!(on.failed, None);
        assert_eq!(
            (on.missing_include, on.error_count),
            (missing, usize::from(missing))
        );
        assert_eq!(on.ir.is_some(), off.ir.is_some());
        // one template, one function: not the template and the function inside it
        assert_eq!(def(&on, "f").file, "common.h");
        assert_eq!(def(&on, "real").file, "inc/real.h");
        assert_eq!(def(&on, "reopened").scope, ["ext"]);
        assert!(
            on.defs
                .iter()
                .all(|d| d.name != "sys_fn" && d.name != "in_ns")
        );
        assert_eq!(on.vendored, ["CLI"]);
        let macros: Vec<_> = def(&on, "run")
            .calls
            .iter()
            .map(|c| c.macro_name.as_deref())
            .collect();
        // WRAP(INNER()) is written in a macro's argument: it has no macro of its own
        assert!(
            macros.contains(&Some("SYS_CALL")) && macros.contains(&None),
            "{macros:?}"
        );
        let names: Vec<_> = on
            .includes
            .iter()
            .filter_map(|p| p.file_name()?.to_str())
            .collect();
        assert_eq!(names.len(), 5, "{names:?}");
    }
}

#[test]
fn external_pch_keeps_its_directives() {
    let repo = Repo::new(
        "external",
        &["vendor/"],
        &[
            (
                "repo/common.h",
                &COMMON_H.replace("<more.h>", "\"vendor/x.h\""),
            ),
            ("repo/vendor/x.h", "#pragma once\n#include <more.h>\n"),
            ("outside.h", "#include \"common.h\"\n"),
            ("repo/a.cpp", &format!("#include \"common.h\"\n{BODY}")),
        ],
    );
    let mut unit = repo.unit("a.cpp", &[]);
    let (header, pch) = (repo.dir.join("outside.h"), repo.dir.join("outside.pch"));
    let mut pch_args = vec!["clang++".to_owned()];
    pch_args.extend(clang_args(&unit));
    pch_args
        .extend(["-Xclang", "-detailed-preprocessing-record", "-xc++-header"].map(String::from));
    pch_args.extend([
        header.display().to_string(),
        "-o".into(),
        pch.display().to_string(),
    ]);
    match crate::libclang::resolved_library_path()
        .and_then(|p| atlas_clang_ext::AtlasClangExt::open(&p))
    {
        Some(ext) => drop(
            ext.build_pch(&pch_args, &unit.dir, true, &repo.dir)
                .expect("PCH"),
        ),
        None => {
            let mut clang = std::process::Command::new(driver("clang++").expect("clang++"));
            assert!(
                clang
                    .current_dir(&unit.dir)
                    .args(&pch_args[1..])
                    .status()
                    .unwrap()
                    .success()
            );
        }
    }
    unit.args
        .extend(["-include-pch".into(), pch.display().to_string()]);
    let [off, on] = {
        let _guard = crate::lock();
        repo.both(&Parser::new().unwrap(), &unit, false, LoadedPpMode::Full)
    };
    assert_eq!(off, on);
    assert_eq!(
        (on.failed.as_ref(), on.error_count),
        (None, 0),
        "{:?}",
        on.errors
    );
    // only the directives the PCH recorded for common.h lead to the excluded header that makes the unit want IR
    assert!(
        on.includes.iter().any(|p| p.ends_with("vendor/x.h")),
        "{:?}",
        on.includes
    );
    assert!(on.wants_ir(&repo.scope, false));
    assert_eq!(def(&on, "run").calls.len(), def(&off, "run").calls.len());
    assert_eq!(
        stored(&repo, &unit, &off, "off"),
        stored(&repo, &unit, &on, "on")
    );
}

/// Two units behind one PCH of `crate::pch`: the mode it chose, and the same units and cache
/// variants with and without the filter once the PCH's inputs are added.
fn group_pch(name: &str, exclude: &[&str], common: &str, lead: &str, mode: LoadedPpMode) {
    let sources = ["a.cpp", "b.cpp"].map(|f| (format!("repo/{f}"), format!("{lead}{BODY}")));
    let mut files = vec![
        ("repo/common.h", common),
        ("repo/vendor/x.h", "#pragma once\n#include <more.h>\n"),
    ];
    files.extend(sources.iter().map(|(f, text)| (f.as_str(), text.as_str())));
    let repo = Repo::new(name, exclude, &files);
    let units = ["a.cpp", "b.cpp"].map(|f| repo.unit(f, &[]));
    let prepared = crate::pch::prepare(&units, &repo.scope);
    let guard = crate::lock();
    let parser = Parser::new().unwrap();
    let mut parsed = Vec::new();
    for (i, unit) in prepared.units.iter().enumerate() {
        assert!(
            unit.args.iter().any(|a| a == "-include-pch"),
            "no PCH for {name}"
        );
        assert_eq!(prepared.loaded_pp_mode(i), mode);
        let [mut off, mut on] = repo.both(&parser, unit, prepared.is_external_only(i), mode);
        assert_eq!(
            (on.failed.as_ref(), on.error_count),
            (None, 0),
            "{:?}",
            on.errors
        );
        assert_eq!(
            on.wants_ir(&repo.scope, false),
            off.wants_ir(&repo.scope, false)
        );
        prepared.includes(i, &mut off.includes);
        prepared.includes(i, &mut on.includes);
        assert_eq!(off, on);
        assert_eq!(def(&on, "f").file, "common.h");
        parsed.push((unit, off, on));
    }
    drop((parser, guard));
    for (unit, off, on) in parsed {
        assert_eq!(
            stored(&repo, unit, &off, "off"),
            stored(&repo, unit, &on, "on")
        );
    }
}

#[test]
fn group_pch_modes_keep_units_and_cache_variants() {
    let excluded = COMMON_H.replace("<more.h>", "\"vendor/x.h\"");
    let quoted = "#include \"common.h\"\n";
    group_pch("prefix", &[], COMMON_H, quoted, LoadedPpMode::SkipSystem);
    group_pch(
        "excluded",
        &["vendor/"],
        &excluded,
        quoted,
        LoadedPpMode::Full,
    );
    // the PCH holds the system headers alone: common.h is read by each unit after it
    let system = "#include <sys.h>\n#include <more.h>\nint before();\n#include \"common.h\"\n";
    group_pch("system", &[], COMMON_H, system, LoadedPpMode::SkipAll);
}

#[test]
fn filter_guards_nest_recover_from_panics_and_pass_breaks_on() {
    let repo = Repo::new("guards", &[], &[("repo/common.h", COMMON_H)]);
    let unit = repo.unit("a.cpp", &[]);
    fs::write(&unit.file, format!("#include \"common.h\"\n{BODY}")).unwrap();
    let _guard = crate::lock();
    let parser = Parser::new().unwrap();
    let Some(ext) = parser.atlas_ext.as_ref().filter(|e| e.has_root_filter()) else {
        return;
    };
    let index = Index::new(&parser.clang, false, false);
    let parsed = index
        .parser(&unit.file)
        .arguments(&clang_args(&unit))
        .detailed_preprocessing_record(true)
        .parse()
        .unwrap();
    let root = parsed.get_entity();
    let count = || {
        let mut n = 0usize;
        root.visit_children(|_, _| {
            n += 1;
            EntityVisitResult::Continue
        });
        n
    };
    let with = |in_repo: bool, f: &dyn Fn() -> usize| {
        ext.with_root_filter(LoadedPpMode::Full, move |_| in_repo, f)
    };
    let (all, inside, outside) = (count(), with(true, &count), with(false, &count));
    assert!(outside < inside && inside < all, "{outside} {inside} {all}");
    // the guard of the inner filter puts the outer one back, the outer one none
    assert_eq!(
        with(true, &|| with(false, &count) + count()),
        outside + inside
    );
    assert_eq!(count(), all);
    // a visit started inside a filtered one is libclang's own
    let mut nested = 0;
    ext.with_root_filter(
        LoadedPpMode::Full,
        |_| true,
        || {
            root.visit_children(|_, _| {
                nested = count();
                EntityVisitResult::Break
            })
        },
    );
    assert_eq!(nested, all);
    let mut seen = 0;
    let stopped = ext.with_root_filter(
        LoadedPpMode::Full,
        |_| true,
        || {
            root.visit_children(|_, _| {
                seen += 1;
                EntityVisitResult::Break
            })
        },
    );
    assert!(stopped && seen == 1);
    let panicked = catch_unwind(AssertUnwindSafe(|| {
        ext.with_root_filter(
            LoadedPpMode::Full,
            |_| -> bool { panic!("classify") },
            count,
        )
    }));
    assert_eq!(
        panicked.unwrap_err().downcast_ref::<&str>(),
        Some(&"classify")
    );
    assert_eq!(count(), all);
}

#[test]
fn repo_headers_inside_external_namespace_and_extern_c_wrappers_stay() {
    let wrap_h = "#pragma once\nnamespace ext_wrap {\n#include \"inner_ns.h\"\n}\n\
                  extern \"C\" {\n#include \"inner_c.h\"\n}\n";
    let inner_ns = "#pragma once\ninline int wrapped_ns_fn() { return 11; }\n";
    let inner_c = "#pragma once\nstatic inline int wrapped_c_fn(void) { return 22; }\n";
    let main_cc =
        "#include <wrap.h>\nint caller() { return ext_wrap::wrapped_ns_fn() + wrapped_c_fn(); }\n";
    let repo = Repo::new(
        "ext-wrap",
        &[],
        &[
            ("ext/wrap.h", wrap_h),
            ("repo/inner_ns.h", inner_ns),
            ("repo/inner_c.h", inner_c),
            ("repo/main.cc", main_cc),
        ],
    );
    let ext = repo.dir.join("ext").display().to_string();
    let unit = repo.unit("main.cc", &["-I", &ext]);
    let _guard = crate::lock();
    let parser = Parser::new().expect("parser");
    let [plain, filtered] = repo.both(&parser, &unit, false, LoadedPpMode::Full);
    assert_eq!((plain.failed.as_deref(), plain.error_count), (None, 0));
    assert_eq!(filtered, plain);
    assert_eq!(def(&filtered, "wrapped_ns_fn").scope, ["ext_wrap"]);
    assert_eq!(def(&filtered, "wrapped_c_fn").file, "inner_c.h");
    assert_eq!(def(&filtered, "caller").calls.len(), 2);
}
