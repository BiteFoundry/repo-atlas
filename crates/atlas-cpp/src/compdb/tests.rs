use super::*;
use super::{
    args::is_cl,
    read::{export_pair, merge_same},
    stamp::fresh,
};
use crate::parse::Unit;

#[test]
fn commands_split_like_a_shell() {
    assert_eq!(
        split_command(r#"/usr/bin/c++ -DNAME=\"x y\" -I'a b' "-DQ=1 2" -c f.cpp"#),
        [
            "/usr/bin/c++",
            "-DNAME=\"x",
            "y\"",
            "-Ia b",
            "-DQ=1 2",
            "-c",
            "f.cpp"
        ]
    );
    assert_eq!(split_command("  cc  "), ["cc"]);
    assert_eq!(split_command("cc ''"), ["cc", ""]);
}

fn words(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn wrappers_stop_at_the_compiler() {
    let command = "A=B exec time env KEY=1 /bin/ccache sccache.exe distcc libtool --silent --mode=compile g++ -DKEY=1 -c a.c";
    assert_eq!(
        args::strip_wrappers(split_command(command)),
        ["g++", "-DKEY=1", "-c", "a.c"]
    );
}

#[test]
fn cl_mode_preserves_c_unless_overridden() {
    let file = Path::new("util.c");
    let converted = |opts: &str| {
        msvc_to_clang(
            &split_command(&format!("clang++ --driver-mode=cl /std:c11 /c {opts}")),
            file,
        )
    };
    assert_eq!(
        converted("util.c"),
        ["clang++", "util.c", "-x", "c", "-std=c11"]
    );
    for opts in ["/TP util.c", "/Tputil.c"] {
        assert_eq!(converted(opts), ["clang++", "-x", "c++", "util.c"]);
    }
    for opts in ["/TC util.c", "/Tcutil.c"] {
        assert_eq!(
            converted(opts),
            ["clang++", "-x", "c", "util.c", "-std=c11"]
        );
    }
}

#[test]
fn windows_commands_keep_backslashes() {
    // a command CMake's Ninja generator writes on Windows
    let c = r#"C:\PROGRA~1\MICROS~1\2022\COMMUN~1\VC\Tools\MSVC\1440~1.338\bin\Hostx64\x64\cl.exe  /nologo /TP -DAPP_VERSION=\"1.2\" -IC:\src\my repo\include -I"C:\src\my repo\third party" /DWIN32 /EHsc /O2 -std:c++20 -MD /FoCMakeFiles\app.dir\src\main.cpp.obj /FdCMakeFiles\app.dir\ /FS -c "C:\src\my repo\src\main.cpp""#;
    assert_eq!(command_syntax(c), Syntax::Windows);
    assert_eq!(
        split_windows(c),
        words(&[
            r"C:\PROGRA~1\MICROS~1\2022\COMMUN~1\VC\Tools\MSVC\1440~1.338\bin\Hostx64\x64\cl.exe",
            "/nologo",
            "/TP",
            r#"-DAPP_VERSION="1.2""#,
            r"-IC:\src\my",
            r"repo\include",
            r"-IC:\src\my repo\third party",
            "/DWIN32",
            "/EHsc",
            "/O2",
            "-std:c++20",
            "-MD",
            r"/FoCMakeFiles\app.dir\src\main.cpp.obj",
            r"/FdCMakeFiles\app.dir\",
            "/FS",
            "-c",
            r"C:\src\my repo\src\main.cpp",
        ])
    );
    assert_eq!(
        split_windows(r#"a "b ""c"" d" e\\\"f"#),
        [r"a", r#"b "c" d"#, r#"e\"f"#]
    );
    assert_eq!(command_syntax("/usr/bin/c++ -c a.cpp"), Syntax::Gnu);
    assert_eq!(
        command_syntax(r#""C:/Program Files/LLVM/bin/clang++.exe" -c a.cpp"#),
        Syntax::Windows
    );
    assert_eq!(command_syntax("clang-cl /c a.cpp"), Syntax::Windows);
    assert_eq!(
        command_syntax("clang++ -I'/inc dir' -c 'src/a.cpp'"),
        Syntax::Gnu
    );
    assert_eq!(
        command_syntax(r#"cl.exe /I"C:\O'Brien\inc dir" a.cpp"#),
        Syntax::Windows
    );
}

#[test]
fn msvc_options_become_clang_options() {
    let args = words(&[
        r"C:\VC\bin\cl.exe",
        "/nologo",
        "/TP",
        "-DFOO",
        "/DBAR#2",
        "/D",
        "BAZ=3",
        "-IC:\\inc",
        "/I",
        "rel\\inc",
        "/external:I",
        "C:\\ext",
        "/external:W0",
        "-imsvcC:\\sdk",
        "/FIpch.h",
        "/UNDEBUG",
        "/std:c++latest",
        "/std:c17",
        "/EHsc",
        "/GR-",
        "/MDd",
        "/J",
        "/Zc:__cplusplus",
        "/permissive-",
        "/utf-8",
        "/W4",
        "-Wno-unused",
        "/O2",
        "/Fo:",
        "out\\a.obj",
        "/FoCMakeFiles\\a.obj",
        "/Fdx.pdb",
        "/clang:-fno-delayed-template-parsing",
        "-Xclang",
        "-ast-dump",
        "-fms-compatibility-version=19.40",
        "-fp:fast",
        "--target=x86_64-pc-windows-msvc",
        "--driver-mode=cl",
        "/c",
        "C:\\src\\a.cpp",
        "/link",
        "/DEBUG",
    ]);
    assert!(is_msvc(&args));
    let out = msvc_to_clang(&args, Path::new("a.cpp"));
    let want = words(&[
        r"C:\VC\bin\cl.exe",
        "-x",
        "c++",
        "-DFOO",
        "-DBAR=2",
        "-DBAZ=3",
        "-IC:\\inc",
        "-Irel\\inc",
        "-isystem",
        "C:\\ext",
        "-isystem",
        "C:\\sdk",
        "-include",
        "pch.h",
        "-UNDEBUG",
        "-D_MT",
        "-D_DLL",
        "-D_DEBUG",
        "-funsigned-char",
        "-fno-delayed-template-parsing",
        "-Xclang",
        "-ast-dump",
        "-fms-compatibility-version=19.40",
        "--target=x86_64-pc-windows-msvc",
        "C:\\src\\a.cpp",
        "-fexceptions",
        "-fcxx-exceptions",
        "-std=c++2c",
    ]);
    assert_eq!(out, want);
    // C: the C standard, and /Tc names the file
    let c = msvc_to_clang(
        &words(&["clang-cl", "/std:c++20", "/std:c11", "/Tcsrc/a.c", "/MT"]),
        Path::new("src/a.c"),
    );
    assert_eq!(
        c,
        words(&["clang-cl", "-x", "c", "src/a.c", "-D_MT", "-std=c11"])
    );
    assert!(is_msvc(&words(&["clang++", "--driver-mode=cl"])));
    assert!(!is_msvc(&words(&["/usr/bin/c++", "-MD", "-c", "a.cpp"])));
    assert!(is_cl("CL.EXE") && is_cl("clang-cl-18") && !is_cl("clang++"));
}

#[test]
fn response_files_are_read() {
    let dir = std::env::temp_dir().join(format!("atlas-cpp-rsp-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("sub")).expect("dir");
    std::fs::write(
        dir.join("sub/inc.rsp"),
        "/I\"C:\\my inc\" /DX=1 @sub/more.rsp",
    )
    .expect("rsp");
    // UTF-16 with its mark, as MSVC tools may write
    let mut utf16 = vec![0xFF, 0xFE];
    for u in "-DY=2".encode_utf16() {
        utf16.extend(u.to_le_bytes());
    }
    std::fs::write(dir.join("sub/more.rsp"), utf16).expect("rsp");
    std::fs::write(dir.join("gnu.rsp"), "\u{feff}-I'a b' -DZ").expect("rsp");
    let w = expand_response_files(
        words(&["cl.exe", "@sub/inc.rsp", "@missing.rsp", "/c", "a.cpp"]),
        &dir,
        Syntax::Windows,
    );
    assert_eq!(
        w,
        words(&["cl.exe", "/IC:\\my inc", "/DX=1", "-DY=2", "/c", "a.cpp"])
    );
    let g = expand_response_files(words(&["cc", "@gnu.rsp"]), &dir, Syntax::Gnu);
    let database = dir.join("compile_commands.json");
    let entry = serde_json::json!([{
        "directory": dir,
        "file": "a.cpp",
        "arguments": ["/usr/bin/c++", "@gnu.rsp", "-c", "a.cpp"]
    }]);
    std::fs::write(&database, entry.to_string()).expect("compile commands");
    let units = read(&database).expect("read GNU response on either host");
    assert!(units[0].args.iter().any(|arg| arg == "-Ia b"));
    assert_eq!(g, words(&["cc", "-Ia b", "-DZ"]));
    let _ = std::fs::remove_dir_all(&dir);
}

fn unit(args: &[&str], output: &str) -> Unit {
    Unit {
        file: PathBuf::from("a.cpp"),
        dir: PathBuf::from("build"),
        args: words(args),
        outputs: vec![PathBuf::from(output)],
    }
}

#[test]
fn path_map_rewrites_the_folder_the_file_and_the_include_paths() {
    let dir = crate::paths::canonical(&std::env::temp_dir())
        .join(format!("atlas-compdb-map-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let old = if cfg!(windows) {
        "X:/atlas-old"
    } else {
        "/atlas-old"
    };
    let args = |at: &str| {
        let w = |s: &str| s.replace('@', at);
        words(&[
            "clang++",
            &w("-I@/inc"),
            "-I",
            &w("@/inc2"),
            &w("-isystem@/sys"),
            "-isystem",
            &w("@/sys2"),
            "-iquote",
            &w("@/q"),
            "-idirafter",
            &w("@/after"),
            "-include",
            &w("@/pre.h"),
            &format!("-DX={old}/kept"),
            "-Irel",
            "-c",
            &w("@/src/a.cc"),
        ])
    };
    let db = dir.join("compile_commands.json");
    let entry = serde_json::json!([{
        "directory": format!("{old}/build"),
        "file": format!("{old}/src/a.cc"),
        "arguments": args(old),
    }]);
    std::fs::write(&db, entry.to_string()).expect("write");
    let new = dir.to_string_lossy().replace('\\', "/");
    let map = crate::vfs::PathMap::parse(&[format!("{old}={new}")]).expect("map");
    for keep in [false, true] {
        let units = read_with_options(&db, &map, keep).expect("read");
        assert_eq!(units.len(), 1);
        let u = &units[0];
        assert_eq!(
            (&u.dir, &u.file),
            (&dir.join("build"), &dir.join("src/a.cc"))
        );
        assert!(!u.file.to_string_lossy().starts_with(r"\\?\"));
        let expected = args(&new);
        assert_eq!(u.args[..expected.len()], expected[..]);
    }
    std::fs::remove_dir_all(&dir).expect("remove");
}

#[test]
fn a_file_has_one_unit_per_macro_state() {
    // the same macros after a redefinition and a -U, other outputs: one unit with both
    let merged = merge_same(vec![
        unit(
            &["cc", "-DX=2", "-DY", "-o", "t2/a.o", "-c", "a.cpp"],
            "t2/a.o",
        ),
        unit(
            &[
                "cc", "-DX=1", "-D", "Y", "-DX=2", "-DZ", "-UZ", "-o", "t1/a.o", "-c", "a.cpp",
            ],
            "t1/a.o",
        ),
    ]);
    assert_eq!(merged.len(), 1);
    assert_eq!(
        merged[0].outputs,
        [Path::new("t1/a.o"), Path::new("t2/a.o")]
    );
    // another value, standard or include folder: another unit
    let base = ["cc", "-DX=2", "-DY", "-c", "a.cpp"];
    for other in [
        &["cc", "-DX=3", "-DY", "-c", "a.cpp"][..],
        &["cc", "-DX=2", "-DY", "-std=c++17", "-c", "a.cpp"],
        &["cc", "-DX=2", "-DY", "-Iinc", "-c", "a.cpp"],
        &["cc", "-DX=2", "-c", "a.cpp"],
    ] {
        assert_eq!(
            merge_same(vec![unit(&base, "1"), unit(other, "2")]).len(),
            2
        );
    }
}

#[test]
fn only_declared_export_macros_make_a_static_and_shared_pair_one_unit() {
    let target = |name: &str, kind: &str, defines: &[&str]| Target {
        name: name.into(),
        kind: kind.into(),
        sources: vec![PathBuf::from("a.cpp")],
        source_groups: vec![Some(0)],
        compile_defines: vec![words(defines)],
        ..Target::default()
    };
    let targets = [
        target("lib", "STATIC_LIBRARY", &["FEATURE=1"]),
        target(
            "lib-shared",
            "SHARED_LIBRARY",
            &["LIB_DLL", "lib_shared_EXPORTS", "FEATURE=2"],
        ),
        target("app", "EXECUTABLE", &["LIB_DLL"]),
    ];
    let at = |t: &str, args: &[&str]| unit(args, &format!("CMakeFiles/{t}.dir/a.cpp.obj"));
    let s = at("lib", &["cc", "-DFEATURE=1", "-c", "a.cpp"]);
    let pair = |t: &str, args: &[&str]| export_pair(&s, &at(t, args), &targets);
    assert!(pair(
        "lib-shared",
        &[
            "cc",
            "-DFEATURE=1",
            "-DLIB_DLL",
            "-Dlib_shared_EXPORTS",
            "-c",
            "a.cpp"
        ]
    ));
    // /MD's _DLL is no compile group's; FEATURE is no export macro; -O2 is another option
    assert!(!pair(
        "lib-shared",
        &["cc", "-DFEATURE=1", "-DLIB_DLL", "-D_DLL", "-c", "a.cpp"]
    ));
    assert!(!pair(
        "lib-shared",
        &["cc", "-DFEATURE=2", "-DLIB_DLL", "-c", "a.cpp"]
    ));
    assert!(!pair(
        "lib-shared",
        &["cc", "-DFEATURE=1", "-DLIB_DLL", "-O2", "-c", "a.cpp"]
    ));
    // a program is not the shared library
    assert!(!pair(
        "app",
        &["cc", "-DFEATURE=1", "-DLIB_DLL", "-c", "a.cpp"]
    ));
    // Linux CMake adds -fPIC/-fpic to shared library objects
    assert!(pair(
        "lib-shared",
        &[
            "cc",
            "-fPIC",
            "-DFEATURE=1",
            "-DLIB_DLL",
            "-Dlib_shared_EXPORTS",
            "-c",
            "a.cpp"
        ]
    ));
    // Without File API targets, fold only when d adds a *_EXPORTS/*_EXPORT macro
    let shared = at(
        "lib-shared",
        &[
            "cc",
            "-fPIC",
            "-DFEATURE=1",
            "-DLIB_DLL",
            "-Dlib_shared_EXPORTS",
            "-c",
            "a.cpp",
        ],
    );
    assert!(export_pair(&s, &shared, &[]));
    assert!(!export_pair(&shared, &s, &[]));
    assert!(!export_pair(
        &s,
        &at("app", &["cc", "-DFEATURE=1", "-DLIB_DLL", "-c", "a.cpp"]),
        &[]
    ));
    assert!(!export_pair(
        &s,
        &at(
            "lib-shared",
            &[
                "cc",
                "-fPIC",
                "-DFEATURE=2",
                "-Dlib_shared_EXPORTS",
                "-c",
                "a.cpp"
            ]
        ),
        &[]
    ));
}

#[test]
fn macos_sdk_is_added_once() {
    assert_eq!(
        with_sysroot(words(&["c++", "-c", "a.cpp"]), "/SDK"),
        words(&["c++", "-isysroot", "/SDK", "-c", "a.cpp"])
    );
    let has = words(&["c++", "-isysroot", "/Other", "a.cpp"]);
    assert_eq!(with_sysroot(has.clone(), "/SDK"), has);
}

#[test]
fn visual_studio_build_folders_are_found() {
    let dir = std::env::temp_dir().join(format!("atlas-cpp-vs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("out/build/x64-Debug")).expect("dir");
    std::fs::write(dir.join("out/build/x64-Debug/compile_commands.json"), "[]").expect("cc");
    assert_eq!(
        find(&dir, None).expect("find"),
        Some(dir.join("out/build/x64-Debug/compile_commands.json"))
    );
    std::fs::create_dir_all(dir.join("out/build/x64-Release")).expect("dir");
    std::fs::write(
        dir.join("out/build/x64-Release/compile_commands.json"),
        "[]",
    )
    .expect("cc");
    assert!(find(&dir, None).is_err());
    std::fs::write(dir.join("compile_commands.json"), "[]").expect("cc");
    assert_eq!(
        find(&dir, None).expect("find"),
        Some(dir.join("compile_commands.json"))
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wrapper_options_stay_with_their_wrapper() {
    let command = "env -u CCACHE_DISABLE -i A=1 timeout -k 5 -s KILL 300 time -f %e exec -a cc ccache g++ -c a.c";
    assert_eq!(
        args::strip_wrappers(split_command(command)),
        ["g++", "-c", "a.c"]
    );
}

#[test]
fn output_options_leave_the_others() {
    let kept = |a: &str| match output_option(a) {
        Output::No(k) => Some(k.into_owned()),
        _ => None,
    };
    let fortify = "-Wp,-D_FORTIFY_SOURCE=2";
    assert_eq!(
        kept("-Wp,-MD,obj/a.d,-D_FORTIFY_SOURCE=2").as_deref(),
        Some(fortify)
    );
    assert_eq!(kept(fortify).as_deref(), Some(fortify));
    for a in [
        "-Wp,-MMD,obj/a.d",
        "-MFobj/a.d",
        "-MTa.o",
        "-MQa.o",
        "-MD",
        "-oa.o",
    ] {
        assert_eq!(kept(a), None, "{a}");
    }
    assert!(matches!(output_option("-MF"), Output::WithNext));
    assert_eq!(
        kept("-fparse-all-comments").as_deref(),
        Some("-fparse-all-comments")
    );
    // one configuration whatever the dependency file
    let unit = |d: &str| Unit {
        file: PathBuf::from("/r/a.c"),
        dir: PathBuf::from("/r"),
        args: words(&[
            "cc",
            &format!("-Wp,-MD,{d},-DX"),
            &format!("-MF{d}"),
            "-c",
            "a.c",
        ]),
        outputs: vec![],
    };
    assert_eq!(merge_same(vec![unit("a.d"), unit("b.d")]).len(), 1);
}

fn cmake_found() -> bool {
    let found = std::process::Command::new("cmake")
        .arg("--version")
        .output()
        .is_ok();
    if !found {
        eprintln!("SKIP: cmake가 없어 configure 기록 사례를 건너뜀");
    }
    found
}

/// A C project in `src` with this `CMakeLists.txt`, and its build folder.
fn project(name: &str, lists: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("atlas-stamp-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let lists = format!("cmake_minimum_required(VERSION 3.16)\nproject(p C)\n{lists}\n");
    std::fs::write(dir.join("src/CMakeLists.txt"), lists).unwrap();
    std::fs::write(dir.join("src/a.c"), "int a(void) { return 0; }\n").unwrap();
    (dir.join("src"), dir.join("build"))
}

#[test]
fn a_configure_is_skipped_while_nothing_it_read_changed() {
    if !cmake_found() {
        return;
    }
    let (src, build) = project("fresh", "add_library(a a.c)");
    let args = words(&["-DX=1"]);
    let cc = cmake_configure(&src, &build, &args).unwrap();
    assert_eq!(fresh(&src, &build, &args), Some(cc.clone()));
    assert_eq!(fresh(&src, &build, &[]), None, "other arguments");
    std::fs::rename(&cc, build.join("cc.json")).unwrap();
    assert_eq!(fresh(&src, &build, &args), None, "no compile commands");
    std::fs::rename(build.join("cc.json"), &cc).unwrap();
    assert_eq!(fresh(&src, &build, &args), Some(cc.clone()));
    let lists = src.join("CMakeLists.txt");
    let text = std::fs::read_to_string(&lists).unwrap();
    std::fs::write(&lists, format!("{text}# changed\n")).unwrap();
    assert_eq!(fresh(&src, &build, &args), None, "an input changed");
    std::fs::write(&lists, format!("{text}message(FATAL_ERROR broken)\n")).unwrap();
    assert!(cmake_configure(&src, &build, &args).is_err());
    assert!(
        !build.join("atlas-configure.json").exists(),
        "a failed configure"
    );
    let _ = std::fs::remove_dir_all(src.parent().unwrap());
}

#[test]
fn a_configure_that_globs_is_not_recorded() {
    if !cmake_found() {
        return;
    }
    for (name, glob) in [
        ("depends", "file(GLOB s CONFIGURE_DEPENDS *.c)"),
        ("plain", "file(GLOB s *.c)"),
    ] {
        let (src, build) = project(name, &format!("{glob}\nadd_library(a ${{s}})"));
        cmake_configure(&src, &build, &[]).unwrap();
        assert_eq!(fresh(&src, &build, &[]), None, "{name}");
        let _ = std::fs::remove_dir_all(src.parent().unwrap());
    }
}
