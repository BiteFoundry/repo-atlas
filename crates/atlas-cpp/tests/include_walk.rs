use atlas_cpp::parse::{Parser, Scope, Unit};
use std::{fs, path::PathBuf};

#[test]
fn rooted_includes_and_repo_system_headers() {
    let dir = std::env::temp_dir().join(format!("atlas-cpp-includes-{}", std::process::id()));
    fs::create_dir_all(dir.join("api")).unwrap();
    fs::write(dir.join("unit.cpp"), "#include <server.hpp>\n").unwrap();
    fs::write(dir.join("forced.h"), "#include \"leaf.h\"\n").unwrap();
    fs::write(
        dir.join("leaf.h"),
        "#if ACTIVE\n#include \"missing.h\"\n#endif\n",
    )
    .unwrap();
    fs::write(dir.join("macros.h"), "#define FROM_MACROS 1\n").unwrap();
    fs::write(
        dir.join("api/server.hpp"),
        r#"namespace httplib { struct Server { void Get(const char*, void (*)()); }; }
extern "C" void setup(httplib::Server& s, void (*cb)()) { s.Get("/test", cb); cb(); }
"#,
    )
    .unwrap();

    let scope = Scope {
        root: atlas_cpp::paths::canonical(&dir),
        ..Scope::default()
    };
    let parser = Parser::new().expect("libclang");
    let parse = |search: &str, forced: &str, macros: &str, active: bool| {
        parser.parse(
            &Unit {
                file: dir.join("unit.cpp"),
                dir: dir.clone(),
                args: vec![
                    "clang++".into(),
                    search.into(),
                    "api".into(),
                    "-include".into(),
                    forced.into(),
                    "-imacros".into(),
                    dir.join(macros).display().to_string(),
                    format!("-DACTIVE={}", u8::from(active)),
                ],
                outputs: Vec::new(),
            },
            &scope,
        )
    };
    let system = parse("-isystem", "forced.h", "macros.h", false);
    assert_eq!(system.error_count, 0, "{:?}", system.errors);
    assert!(!system.missing_include);
    let expected: Vec<PathBuf> = [
        "api/server.hpp",
        "forced.h",
        "leaf.h",
        "macros.h",
        "unit.cpp",
    ]
    .map(|name| dir.join(name))
    .into();
    assert_eq!(system.includes, expected);
    let setup = system.defs.iter().find(|d| d.name == "setup").unwrap();
    assert!(system.tests_api.decls.iter().any(|d| d.usr == setup.usr));
    assert!(system.http.routes.is_empty());
    // Repository headers reached via `-isystem` (as CMake gives test targets the repo root) are
    // collected by `indirect` just like `parse` and `tests_api`, so calls through them resolve.
    assert!(!system.indirect.sites.is_empty());

    let ordinary = parse("-I", "forced.h", "macros.h", false);
    assert_eq!(ordinary.http.routes.len(), 1);
    assert!(!ordinary.indirect.sites.is_empty());
    assert!(parse("-isystem", "forced.h", "macros.h", true).missing_include);
    assert!(parse("-isystem", "absent.h", "macros.h", false).missing_include);
    assert!(parse("-isystem", "forced.h", "absent.h", false).missing_include);
    fs::remove_dir_all(dir).unwrap();
}
