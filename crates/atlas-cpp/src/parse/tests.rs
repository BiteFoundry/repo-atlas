use super::*;

/// Parses `source` as the only file of a repository, with real libclang.
fn parse_source(name: &str, source: &str) -> Tu {
    crate::libclang_available().expect("libclang");
    let dir = std::env::temp_dir().join(format!("atlas-cpp-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let file = dir.join("a.cpp");
    std::fs::write(&file, source).expect("write source");
    let root = std::fs::canonicalize(&dir).expect("canonical");
    let scope = Scope {
        root: root.clone(),
        ..Scope::default()
    };
    let file = std::fs::canonicalize(&file).expect("canonical source");
    let u = Unit {
        args: vec![
            "clang++".into(),
            "-std=c++17".into(),
            "-c".into(),
            file.display().to_string(),
        ],
        file,
        dir: root,
        outputs: Vec::new(),
    };
    let tu = {
        let _guard = crate::lock();
        Parser::new().expect("libclang").parse(&u, &scope)
    };
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(tu.error_count, 0, "{:?}", tu.errors);
    tu
}

fn def<'a>(tu: &'a Tu, name: &str) -> &'a Def {
    tu.defs
        .iter()
        .find(|d| {
            [&d.scope[..], std::slice::from_ref(&d.name)]
                .concat()
                .join("::")
                == name
        })
        .unwrap_or_else(|| panic!("no {name}"))
}

const VIRTUAL_TEMPLATES: &str = r#"
template <typename T> struct Base { virtual void run() {} };
template <typename T> struct Der : Base<T> { void run() override {} };
template <typename T> struct Mid : Base<T> { void run() override; };
template <typename T> struct Leaf : Mid<T> { void run() override {} };
namespace ns { Base<int>* p; }
void global() { ns::p->run(); }
template <typename T> struct User {
  void ptr(Base<T>* b) { b->run(); }
  void ref(Base<T>& r) { r.run(); }
  void rref(Base<T>&& r) { r.run(); }
  void val(Base<T> v) { v.run(); }
  void der(Der<T>* d) { d->run(); }
  void qual(Base<T>* b) { b->Base<T>::run(); }
  void qual_der(Der<T>* d) { d->Base<T>::run(); }
  static Base<T>* shared_;
  void stat() { User::shared_->run(); }
};
template <typename T> struct Self : Base<T> { void go() { this->run(); } };
template <typename T> struct Solo { virtual void f() {} };
template <typename T> struct Solo<T*> { virtual void g() {} };
"#;

#[test]
fn dependent_virtual_member_calls_dispatch_through_pointers_and_references() {
    let tu = parse_source("dependent-virtual", VIRTUAL_TEMPLATES);
    let (base, der, slf) = ("c:@ST>1#T@Base", "c:@ST>1#T@Der", "c:@ST>1#T@Self");
    let base_run = def(&tu, "Base::run").usr.as_str();
    let der_run = def(&tu, "Der::run").usr.as_str();
    let receiver = |class: &str| {
        Some(Receiver {
            origin: crate::poly::Origin::Top,
            recv_class: Some(class.to_string()),
        })
    };
    for (caller, usr, dynamic, recv) in [
        ("global", base_run, true, None),
        ("User::ptr", base_run, true, receiver(base)),
        ("User::ref", base_run, true, receiver(base)),
        ("User::rref", base_run, true, receiver(base)),
        ("User::val", base_run, false, None),
        ("User::der", der_run, true, receiver(der)),
        ("User::qual", base_run, false, None),
        ("User::qual_der", base_run, false, None),
        ("User::stat", base_run, true, receiver(base)),
        ("Self::go", base_run, true, receiver(slf)),
    ] {
        let calls = &def(&tu, caller).calls;
        assert_eq!(calls.len(), 1, "{caller}: {calls:?}");
        let call = &calls[0];
        assert_eq!(
            (call.usr.as_str(), call.dynamic),
            (usr, dynamic),
            "{caller}"
        );
        if caller != "global" {
            assert_eq!(call.recv_slot.as_deref(), recv.as_ref(), "{caller}");
        }
    }
    assert!(tu.sites.unresolved_at.is_empty(), "{:?}", tu.sites);
}

#[test]
fn declared_template_override_joins_the_override_chain() {
    let tu = parse_source("declared-override", VIRTUAL_TEMPLATES);
    let mid_run = "c:@ST>1#T@Mid@F@run#";
    assert!(
        tu.virtuals.contains(&Virtual {
            usr: mid_run.to_string(),
            overrides: vec![def(&tu, "Base::run").usr.clone()],
        }),
        "{:?}",
        tu.virtuals
    );
    assert_eq!(def(&tu, "Leaf::run").overrides, [mid_run]);
}

#[test]
fn class_template_definitions_record_their_virtual_methods() {
    let tu = parse_source("template-record", VIRTUAL_TEMPLATES);
    for (method, class) in [
        ("Solo::f", "c:@ST>1#T@Solo"),
        ("Solo::g", "c:@SP>1#T@Solo>#*t0.0"),
        ("Der::run", "c:@ST>1#T@Der"),
        ("Leaf::run", "c:@ST>1#T@Leaf"),
    ] {
        let usr = &def(&tu, method).usr;
        assert_eq!(
            tu.poly.methods.get(usr).map(|m| m.class.as_str()),
            Some(class),
            "{method}"
        );
    }
}

#[test]
fn unary_address_of_a_function_is_builtin_and_of_an_object_stays_open() {
    let tu = parse_source(
        "unary-address",
        r#"
template <typename T> struct W { T v; };
template <typename T> bool operator&(const W<T>&, int) { return true; }
template <typename T> struct Fns { static void Delete(void*) {} };
template <typename T> struct Helper : Fns<T> {
  static void* get() { return (void*)&Helper::Delete; }
};
template <typename T> void fwd(T) {}
template <typename T> struct Box {
  static W<T> value;
  static void* fn() { return (void*)&fwd<T>; }
  static void* data() { return (void*)&Box::value; }
};
template <typename T> struct Friendly {
  friend Friendly* operator&(const Friendly&) { return nullptr; }
};
template <typename T> const void* addr(const T& x) { return &x; }
const void* uses() { Friendly<int> f; return addr(f); }
"#,
    );
    assert_eq!(tu.sites.conversions, 2, "{:?}", tu.sites);
    assert_eq!(
        tu.sites.unresolved_at,
        ["a.cpp:12 &Box::value", "a.cpp:17 &x"],
        "{:?}",
        tu.sites
    );
}

#[test]
fn dependent_virtual_call_keeps_overrides_of_a_specialization() {
    use atlas_model::schema::{BaseCommit, EdgeKind, Repo};
    crate::libclang_available().expect("libclang");
    let dir = std::env::temp_dir().join(format!("atlas-cpp-spec-override-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let file = dir.join("a.cpp");
    std::fs::write(
        &file,
        r#"
template <typename T> struct Base { virtual int run() { return 0; } };
template <typename T> struct Der : Base<T> { int run() override { return 1; } };
struct Impl : Base<int> { int run() override { return 2; } };
template <typename T> int call(Base<T>* b) { return b->run(); }
template <typename T> int value(Base<T> v) { return v.run(); }
template <typename T> int qual(Base<T>* b) { return b->Base<T>::run(); }
int use() {
  Impl i;
  Der<int> d;
  return call<int>(&i) + call<int>(&d) + value<int>(Base<int>()) + qual<int>(&i);
}
"#,
    )
    .expect("write source");
    let entries = serde_json::json!([{
        "directory": dir,
        "file": file,
        "arguments": ["clang++", "-std=c++17", "-c", file],
    }]);
    let cc = dir.join("compile_commands.json");
    std::fs::write(&cc, serde_json::to_vec(&entries).expect("json")).expect("write cc");
    let built = crate::build(&crate::Options {
        dir: dir.clone(),
        compile_commands: Some(cc),
        jobs: 1,
        worker: None,
        repo: Repo {
            name: "spec".into(),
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
        config: &atlas_common::config::Config::default(),
    })
    .expect("build");
    let _ = std::fs::remove_dir_all(&dir);
    let edges = &built.atlas.base.edges;
    for (caller, kind, want) in [
        (
            "call",
            EdgeKind::Dyn,
            &["Base::run", "Der::run", "Impl::run"][..],
        ),
        ("value", EdgeKind::Call, &["Base::run"][..]),
        ("qual", EdgeKind::Call, &["Base::run"][..]),
    ] {
        let mut got: Vec<_> = edges
            .iter()
            .filter(|e| e.from.ends_with(&format!("::{caller}")))
            .map(|e| (e.kind, e.to.split_once("::").map_or("", |(_, n)| n)))
            .collect();
        got.sort_by_key(|(_, n)| *n);
        let want: Vec<_> = want.iter().map(|n| (kind, *n)).collect();
        assert_eq!(got, want, "{caller}");
    }
}

fn unit(file: &str, args: &[&str]) -> Unit {
    Unit {
        file: PathBuf::from(file),
        dir: PathBuf::from("."),
        args: args.iter().map(|s| (*s).to_string()).collect(),
        outputs: Vec::new(),
    }
}

#[test]
fn external_pch_keeps_calls_macro_expansions_refs_and_missing_includes() {
    use std::fs;
    let dir = std::env::temp_dir().join(format!("atlas-external-pch-{}", std::process::id()));
    fs::create_dir_all(dir.join("repo")).unwrap();
    let scope = Scope {
        root: crate::paths::canonical(&dir.join("repo")),
        ..Scope::default()
    };
    let mut u = unit("main.c", &["clang", "-std=c11"]);
    u.dir = scope.root.clone();
    u.file = u.dir.join(&u.file);
    let header = dir.join("external.h");
    let pch = dir.join("external.pch");
    fs::write(&header, "#include <stddef.h>\n#define INVOKE() target()\n").unwrap();
    if let Some(ext) = crate::libclang::resolved_library_path()
        .and_then(|p| atlas_clang_ext::AtlasClangExt::open(&p))
    {
        let mut pch_args = vec!["clang".to_owned()];
        pch_args.extend(clang_args(&u));
        pch_args.extend([
            "-Xclang".into(),
            "-detailed-preprocessing-record".into(),
            "-xc-header".into(),
            header.to_string_lossy().into_owned(),
            "-o".into(),
            pch.to_string_lossy().into_owned(),
        ]);
        ext.build_pch(&pch_args, &u.dir, true, &dir)
            .expect("in-process PCH build");
    } else {
        let built = std::process::Command::new(driver("clang").unwrap())
            .args(clang_args(&u))
            .args(["-Xclang", "-detailed-preprocessing-record", "-xc-header"])
            .arg(&header)
            .arg("-o")
            .arg(&pch)
            .status()
            .unwrap();
        assert!(built.success());
    }
    u.args
        .extend(["-include-pch".into(), pch.display().to_string()]);
    let _guard = crate::lock();
    let parser = Parser::new().unwrap();
    let source = "int count; int target(void) { return count; } int run(void) { return INVOKE(); }";
    for extra in ["", "#include \"does_not_exist_12345.h\""] {
        fs::write(&u.file, format!("{source}\n{extra}\n")).unwrap();
        let full = parser.parse_with_pch(&u, &scope, false);
        let filtered = parser.parse_with_pch(&u, &scope, true);
        for tu in [&full, &filtered] {
            assert_eq!(tu.failed, None);
            assert_eq!(tu.missing_include, !extra.is_empty());
            assert_eq!(
                tu.error_count,
                usize::from(!extra.is_empty()),
                "{:?}",
                tu.errors
            );
            let calls = &def(tu, "run").calls;
            assert_eq!(calls[0].usr, def(tu, "target").usr);
            assert_eq!(calls[0].macro_name.as_deref(), Some("INVOKE"));
            assert!(tu.ref_symbols.iter().any(|s| s.name == "count"));
        }
        assert_eq!(full.defs, filtered.defs);
        assert_eq!(full.ref_symbols, filtered.ref_symbols);
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn repository_isystem_header_keeps_its_function() {
    let dir = std::env::temp_dir().join(format!("atlas-repo-isystem-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("inc")).unwrap();
    std::fs::write(dir.join("inc/real.h"), "int secret(void) { return 7; }").unwrap();
    let scope = Scope {
        root: crate::paths::canonical(&dir),
        ..Scope::default()
    };
    let mut u = unit("main.c", &["clang", "-isystem", "inc"]);
    u.dir = scope.root.clone();
    u.file = u.dir.join(&u.file);
    std::fs::write(&u.file, "#include <real.h>\n").unwrap();
    let _guard = crate::lock();
    let tu = Parser::new().unwrap().parse(&u, &scope);
    std::fs::remove_dir_all(dir).unwrap();
    assert_eq!(tu.error_count, 0, "{:?}", tu.errors);
    assert_eq!(def(&tu, "secret").file, "inc/real.h");
}

#[test]
fn cpp_drivers_only_supply_the_missing_language_of_c_sources() {
    for driver in [
        "g++",
        "c++",
        "/usr/bin/clang++-18.1",
        r"C:\tools\x86_64-linux-gnu-g++-13.exe",
        "aarch64-c++",
        "arm-clang++",
    ] {
        let args = clang_args(&unit("a.c", &[driver, "-c", "a.c"]));
        assert_eq!(&args[..2], ["-x", "c++"], "{driver}");
        assert!(args.iter().any(|a| a == "-fno-delayed-template-parsing"));
    }
    let mode = clang_args(&unit("a.c", &["clang", "--driver-mode=g++", "-c", "a.c"]));
    assert_eq!(&mode[..2], ["-x", "c++"]);
    for file in ["b.cpp", "b.cc", "b.cxx", "b.h", "b.i", "b.C"] {
        let args = clang_args_inner(&unit(file, &["g++", "-c", file]), true);
        assert!(!args.iter().any(|a| a.starts_with("-x")), "{file}");
    }
    for flags in [
        &["g++", "-x", "c", "-c", "a.c"][..],
        &["g++", "-xc", "-c", "a.c"],
    ] {
        let u = unit("a.c", flags);
        let args = clang_args_inner(&u, true);
        assert_eq!(args.iter().filter(|a| a.starts_with("-x")).count(), 1);
        assert!(is_c(&u.file, &args));
    }
    let u = unit("a.c", &["g++", "-xc++", "-x", "c-header"]);
    assert_eq!(effective_lang(&u.file, &clang_args(&u)), "c-header");
}

#[test]
fn force_cpp_makes_gcc_c_sources_eligible_for_overlay_cxx_headers() {
    let u = unit("a.c", &["gcc", "-c", "a.c"]);
    assert!(is_c(&u.file, &clang_args(&u)));
    let scope = Scope {
        force_cpp: true,
        vfs_overlay: Some("overlay.yaml".into()),
        vfs_cxx_tail: vec!["--gcc-toolchain=/host".into()],
        ..Scope::default()
    };
    let args = clang_args_inner(&u, scope.force_cpp);
    assert_eq!(&args[..2], ["-x", "c++"]);
    assert!(args.iter().any(|a| a == "-fno-delayed-template-parsing"));
    assert!(!is_c(&u.file, &args) && uses_default_cxx_stdlib(&args));
    assert!(clang_args_with_tail(&u, &scope).contains(&scope.vfs_cxx_tail[0]));
}

#[test]
fn overlay_cxx_headers_follow_unit_language_and_flags() {
    let scope = Scope {
        vfs_overlay: Some("overlay.yaml".into()),
        vfs_cxx_tail: vec!["--gcc-toolchain=/host".into()],
        ..Scope::default()
    };
    for flag in [
        "-nostdinc++",
        "--sysroot",
        "-stdlib=libc++",
        "--gcc-toolchain=/sdk",
    ] {
        assert!(!uses_default_cxx_stdlib(&[flag.to_owned()]), "{flag}");
    }
    for (u, expected) in [
        (unit("main.cpp", &["clang++"]), true),
        (unit("main.cpp", &["clang++", "-nostdinc++"]), false),
        (unit("main.c", &["clang"]), false),
    ] {
        assert_eq!(
            clang_args_with_tail(&u, &scope).contains(&scope.vfs_cxx_tail[0]),
            expected
        );
    }
}

#[test]
fn ir_is_only_needed_for_clean_units_with_evidence_to_resolve() {
    let scope = Scope {
        root: PathBuf::from("/repo"),
        exclude: vec!["vendor/".into()],
        ..Scope::default()
    };
    let mut tu = Tu {
        includes: vec!["/repo/main.cpp".into(), "/external/vendor/x.h".into()],
        ..Tu::default()
    };
    assert!(!tu.needs_ir(&scope, false));
    assert!(tu.needs_ir(&scope, true));
    for sites in [
        Sites {
            unresolved: 1,
            ..Sites::default()
        },
        Sites {
            dependent: 1,
            ..Sites::default()
        },
        Sites {
            indirect: 1,
            ..Sites::default()
        },
    ] {
        tu.sites = sites;
        assert!(tu.needs_ir(&scope, false));
    }
    tu.sites = Sites::default();
    tu.includes.push("/repo/vendor/adapter.hpp".into());
    assert!(tu.needs_ir(&scope, false));
    tu.missing_include = true;
    assert!(!tu.needs_ir(&scope, false));
    tu.missing_include = false;
    tu.error_count = 1;
    assert!(!tu.needs_ir(&scope, false));
    assert!(!tu.needs_ir(&scope, true));
}

#[test]
fn clang_args_disables_delayed_template_parsing_for_cpp_only() {
    let cpp = clang_args(&unit(
        "src/a.cpp",
        &["clang++", "-std=c++17", "-c", "src/a.cpp"],
    ));
    assert!(cpp.iter().any(|a| a == "-fno-delayed-template-parsing"));

    let c = clang_args(&unit("src/a.c", &["clang", "-std=c11", "-c", "src/a.c"]));
    assert!(!c.iter().any(|a| a == "-fno-delayed-template-parsing"));

    let forced_cpp = clang_args(&unit("src/a.c", &["clang++", "-x", "c++", "-c", "src/a.c"]));
    assert!(
        forced_cpp
            .iter()
            .any(|a| a == "-fno-delayed-template-parsing")
    );

    let explicit = clang_args(&unit(
        "src/a.cpp",
        &[
            "clang++",
            "-std=c++17",
            "-fdelayed-template-parsing",
            "-c",
            "src/a.cpp",
        ],
    ));
    assert!(explicit.iter().any(|a| a == "-fdelayed-template-parsing"));
    assert!(
        !explicit
            .iter()
            .any(|a| a == "-fno-delayed-template-parsing")
    );
}

const STL_MISMATCH: &str = "_ALLOW_COMPILER_AND_STL_VERSION_MISMATCH";

/// How many `-D_ALLOW_COMPILER_AND_STL_VERSION_MISMATCH` arguments libclang gets for the command.
fn stl_mismatch_defines(file: &str, args: &[&str]) -> usize {
    let define = format!("-D{STL_MISMATCH}");
    let args = clang_args(&unit(file, args));
    args.iter().filter(|a| **a == define).count()
}

#[test]
fn msvc_cpp_units_accept_a_newer_stl_than_clang() {
    let windows = usize::from(cfg!(windows));
    assert_eq!(
        stl_mismatch_defines("a.cpp", &["clang++", "-c", "a.cpp"]),
        windows
    );
    assert_eq!(stl_mismatch_defines("a.c", &["clang", "-c", "a.c"]), 0);
    for triple in ["x86_64-pc-windows-msvc", "x86_64-pc-win32"] {
        assert_eq!(
            stl_mismatch_defines("a.cpp", &["clang++", "-target", triple]),
            1
        );
        assert_eq!(
            stl_mismatch_defines("a.c", &["clang", "-target", triple]),
            0
        );
    }
    for triple in ["x86_64-unknown-linux-gnu", "x86_64-w64-mingw32"] {
        assert_eq!(
            stl_mismatch_defines("a.cpp", &["clang++", "-target", triple]),
            0
        );
    }
}

#[test]
fn a_command_that_sets_the_stl_mismatch_macro_keeps_its_own_choice() {
    let define = format!("-D{STL_MISMATCH}");
    let define_1 = format!("{define}=1");
    let undefine = format!("-U{STL_MISMATCH}");
    for (flags, own) in [
        (&[define.as_str()][..], 1),
        (&[define_1.as_str()], 0),
        (&["-D", STL_MISMATCH], 0),
        (&[undefine.as_str()], 0),
        (&["-U", STL_MISMATCH], 0),
        (&["-Xclang", define.as_str()], 1),
        (&["-Xclang", "-U", "-Xclang", STL_MISMATCH], 0),
        (&["-U", "OTHER", "-D", STL_MISMATCH], 0),
    ] {
        let mut args = vec!["clang++", "-target", "x86_64-pc-windows-msvc"];
        args.extend(flags);
        assert_eq!(stl_mismatch_defines("a.cpp", &args), own, "{flags:?}");
    }
    let cl = |option: &str| {
        let args = [
            "clang-cl",
            "--target=x86_64-pc-windows-msvc",
            option,
            "a.cpp",
        ];
        let args = crate::compdb::msvc_to_clang(&args.map(String::from), Path::new("a.cpp"));
        stl_mismatch_defines(
            "a.cpp",
            &args.iter().map(String::as_str).collect::<Vec<_>>(),
        )
    };
    assert_eq!(cl("/EHsc"), 1);
    assert_eq!(cl(&format!("/D{STL_MISMATCH}")), 1);
    assert_eq!(cl(&format!("/U{STL_MISMATCH}")), 0);
}

#[test]
fn uninstantiated_template_method_definition_is_parsed() {
    if crate::libclang_available().is_err() {
        return;
    }
    let dir =
        std::env::temp_dir().join(format!("atlas-cpp-delayed-tpl-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let header = dir.join("box.hpp");
    let source = dir.join("use.cpp");
    std::fs::write(
        &header,
        "namespace demo {\n\
             template <typename T>\n\
             class Box {\n\
              public:\n\
               T used() const { return v_; }\n\
               T unused(T fallback) const { return ok_ ? v_ : fallback; }\n\
               T& unused_ref() { return v_; }\n\
              private:\n\
               T v_;\n\
               bool ok_;\n\
             };\n\
             }\n",
    )
    .expect("write header");
    std::fs::write(
        &source,
        "#include \"box.hpp\"\n\
             int run() { demo::Box<int> b{}; return b.used(); }\n",
    )
    .expect("write source");

    let root = std::fs::canonicalize(&dir).expect("canonical");
    let scope = Scope {
        root: root.clone(),
        ..Scope::default()
    };
    let u = Unit {
        file: std::fs::canonicalize(&source).expect("canonical source"),
        dir: root.clone(),
        args: vec![
            "clang++".into(),
            "-std=c++17".into(),
            format!("-I{}", root.display()),
            "-c".into(),
            source.display().to_string(),
        ],
        outputs: Vec::new(),
    };
    let _guard = crate::lock();
    let parser = Parser::new().expect("libclang");
    let tu = parser.parse(&u, &scope);
    let _ = std::fs::remove_dir_all(&dir);

    assert_eq!(tu.error_count, 0, "{:?}", tu.errors);
    let names: Vec<String> = tu
        .defs
        .iter()
        .map(|d| format!("{}::{}{}", d.scope.join("::"), d.name, d.params))
        .collect();
    assert!(
        names.iter().any(|n| n == "demo::Box::unused(T) const"),
        "missing uninstantiated Box::unused: {names:?}"
    );
    assert!(
        names.iter().any(|n| n == "demo::Box::unused_ref()"),
        "missing uninstantiated Box::unused_ref: {names:?}"
    );
}

#[test]
fn cpp20_rewritten_comparison_temporary_terminates() {
    let dir = std::env::temp_dir().join(format!("atlas-cpp-rewritten-cmp-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let source = dir.join("cmp.cpp");
    std::fs::write(
        &source,
        "#include <compare>\n\
             struct Key {\n\
               int a;\n\
               int b;\n\
               ~Key() {}\n\
               auto operator<=>(const Key&) const = default;\n\
             };\n\
             Key make_key(int a, int b) { return Key{a, b}; }\n\
             bool less_keys(int a, int b) { return make_key(a, b) < make_key(b, a); }\n",
    )
    .expect("write source");
    let root = std::fs::canonicalize(&dir).expect("canonical");
    let scope = Scope {
        root: root.clone(),
        ..Scope::default()
    };
    let u = Unit {
        file: std::fs::canonicalize(&source).expect("canonical source"),
        dir: root,
        args: vec![
            "clang++".into(),
            "-std=c++20".into(),
            "-c".into(),
            source.display().to_string(),
        ],
        outputs: Vec::new(),
    };
    let _guard = crate::lock();
    let parser = Parser::new().expect("libclang");
    let tu = parser.parse(&u, &scope);
    let _ = std::fs::remove_dir_all(&dir);

    assert_eq!(tu.error_count, 0, "{:?}", tu.errors);
    let dtor = tu
        .defs
        .iter()
        .find(|d| d.name == "~Key")
        .expect("~Key definition");
    let less = tu
        .defs
        .iter()
        .find(|d| d.name == "less_keys")
        .expect("less_keys definition");
    assert!(
        less.implicit_dtors.iter().any(|d| d.usr == dtor.usr),
        "expected ~Key temporary dtor in less_keys: {:?}",
        less.implicit_dtors
    );
}
