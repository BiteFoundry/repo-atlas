//! C3-4: an MSVC-style `compile_commands.json` (what CMake's Ninja generator writes for `cl.exe`
//! and `clang-cl` on Windows: `/I`, `/D`, `/std:`, `/EHsc`, `/MD`, `/Fo`, `/TC`, response files,
//! commands split the Windows way, a folder with a space) gives the same data as the plain clang
//! commands of tests/core.rs. Run on Linux with Linux paths: what is tested is the reading and
//! the translation of the commands; libclang then parses them as on any OS.
//! Without libclang the test says so and passes.
use atlas_common::config::Config;
use atlas_model::schema::{BaseCommit, Repo};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/cpp-core")
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("dir");
    for e in std::fs::read_dir(from).expect("read_dir") {
        let e = e.expect("entry");
        let p = e.path();
        if p.is_dir() {
            copy_dir(&p, &to.join(e.file_name()));
        } else {
            std::fs::copy(&p, to.join(e.file_name())).expect("copy");
        }
    }
}

/// A command word quoted for a Windows command line.
fn q(s: &str) -> String {
    format!("\"{s}\"")
}

fn build(dir: &Path, cc: PathBuf) -> atlas_cpp::Built {
    atlas_cpp::build(&atlas_cpp::Options {
        dir: dir.to_path_buf(),
        compile_commands: Some(cc),
        jobs: 1,
        worker: None,
        repo: Repo {
            name: "cpp-core".into(),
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
    .expect("build")
}

fn shown(b: &atlas_cpp::Built) -> Value {
    let base = &b.atlas.base;
    json!({
        "crates": b.atlas.crates.iter().map(|c| c.id.clone()).collect::<Vec<_>>(),
        "functions": base.functions.iter().map(|f| json!([f.id, f.name, f.file, f.line, f.hash])).collect::<Vec<_>>(),
        "edges": base.edges.iter().map(|e| json!([e.from, e.to, e.kind.as_str(), e.conf.is_some()])).collect::<Vec<_>>(),
        "commands": base.commands.iter().map(|c| json!([c.id, c.label, c.root, c.reg])).collect::<Vec<_>>(),
    })
}

#[test]
fn msvc_compile_commands_give_the_same_data() {
    if let Err(e) = atlas_cpp::libclang_available() {
        eprintln!("SKIP: libclang이 없어 MSVC 컴파일 명령 사례를 건너뜀: {e}");
        return;
    }
    let tmp = std::env::temp_dir().join(format!("atlas-cpp-msvc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let repo = tmp.join("My Repo");
    copy_dir(&fixture(), &repo);
    let repo = std::fs::canonicalize(&repo).expect("repo");
    let build_dir = repo.join("build");
    std::fs::create_dir_all(&build_dir).expect("build dir");
    let p = |rel: &str| repo.join(rel).display().to_string();
    let shapes = p("shapes");

    // the plain clang commands, as tests/core.rs writes them
    let gnu = |file: &str, args: &[&str]| {
        let mut a: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        a.extend(["-c".into(), p(file)]);
        json!({"directory": build_dir.display().to_string(), "file": p(file), "arguments": a})
    };
    let inc = format!("-I{shapes}");
    let plain = json!([
        gnu("shapes/shape.cpp", &["c++", "-std=c++17", &inc]),
        gnu("shapes/util.cpp", &["c++", "-std=c++17", &inc]),
        gnu("app/main.cpp", &["c++", "-std=c++17", &inc]),
        gnu("tool/main.c", &["cc"]),
    ]);
    let plain_path = tmp.join("plain.json");
    std::fs::write(&plain_path, plain.to_string()).expect("write");

    // the same as MSVC commands
    std::fs::write(
        build_dir.join("util.rsp"),
        format!("/nologo {} /std:c++17 /EHsc", q(&format!("/I{shapes}"))),
    )
    .expect("rsp");
    let cl = r"C:\PROGRA~1\MICROS~1\2022\COMMUN~1\VC\Tools\MSVC\1440~1.338\bin\Hostx64\x64\cl.exe";
    let msvc = json!([
        {
            "directory": build_dir.display().to_string(),
            "command": format!(
                r"{cl} /nologo /TP -DWIN32 /D_WINDOWS /GR /EHsc /O2 /Ob2 /DNDEBUG -std:c++17 -MD {} /FoCMakeFiles\shapes.dir\shapes\shape.cpp.obj /FdCMakeFiles\shapes.dir\shapes.pdb /FS -c {}",
                q(&format!("-I{shapes}")),
                q(&p("shapes/shape.cpp"))
            ),
            "file": p("shapes/shape.cpp"),
        },
        {
            "directory": build_dir.display().to_string(),
            "arguments": ["clang-cl.exe", "@util.rsp", "/Zc:__cplusplus", "/permissive-", "/utf-8", "/W4", "/Fo:", "util.obj", "/c", p("shapes/util.cpp")],
            "file": p("shapes/util.cpp"),
        },
        {
            "directory": build_dir.display().to_string(),
            "arguments": ["clang++", "--driver-mode=cl", "/std:c++17", "/external:I", shapes, "/external:W0", "/MDd", "/c", p("app/main.cpp")],
            "file": p("app/main.cpp"),
        },
        {
            "directory": build_dir.display().to_string(),
            "command": format!(r"{cl} /nologo /TC /std:c++17 /std:c11 /MT /Fotool.obj /c {}", q(&p("tool/main.c"))),
            "file": p("tool/main.c"),
        },
    ]);
    let msvc_path = tmp.join("msvc.json");
    std::fs::write(&msvc_path, msvc.to_string()).expect("write");

    let a = build(&repo, plain_path);
    let b = build(&repo, msvc_path);
    assert_eq!(a.report.units_with_errors, 0, "{:?}", a.report.errors);
    assert_eq!(b.report.units_with_errors, 0, "{:?}", b.report.errors);
    assert_eq!(
        (b.report.translation_units, b.report.failed_units.len()),
        (4, 0)
    );
    assert_eq!(b.report.lang, "cpp");
    assert!(!a.atlas.base.functions.is_empty());
    assert_eq!(shown(&a), shown(&b));
    let _ = std::fs::remove_dir_all(&tmp);
}
