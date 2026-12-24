//! B5: `cdb generate` turns a GNU `make -n` log into a compilation database that
//! `compdb::read` takes, and `cdb audit` counts what a database holds.
use atlas_cpp::cdb::{
    AuditOptions, GenerateOptions, GenerateReport, SemanticOptions, audit, audit_with,
    compile_dir_marker, generate_from_str,
};
use atlas_cpp::{compdb, parse::Scope, paths, vfs::PathMap};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

fn tree(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = paths::canonical(&std::env::temp_dir())
        .join(format!("atlas-cdb-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    for (file, text) in files {
        fs::create_dir_all(dir.join(file).parent().expect("parent")).expect("dir");
        fs::write(dir.join(file), text).expect("write");
    }
    dir
}

const LOG: &str = r#"make: Entering directory '/build/proj'
mkdir -p obj
make[1]: Entering directory `/build/proj/lib'
CCACHE_DIR=/tmp/cc ccache g++ -std=c++17 -I/build/proj/include \
    -DLIB=1 -c util.cpp -o util.o
ar rcs libutil.a util.o
make[1]: Leaving directory `/build/proj/lib'
(cd sub && x86_64-linux-gnu-g++-13 @flags.rsp -DMSG="a; b && c" -c foo.cpp -o foo.o)
gcc -std=c11 -c main.c -o obj/main.o; echo "done; really && truly"
@gcc -std=c11 -c main.c -o obj/main.o
g++ -o app obj/main.o sub/foo.o lib/libutil.a
make: Leaving directory '/build/proj'
"#;

#[test]
fn a_make_log_becomes_a_database_that_compdb_reads() {
    let dir = tree(
        "generate",
        &[
            ("lib/util.cpp", ""),
            ("sub/foo.cpp", ""),
            ("main.c", ""),
            ("sub/flags.rsp", "-DFROM_RSP -I/build/proj/inc2"),
        ],
    );
    let at = dir.to_string_lossy().replace('\\', "/");
    let opts = GenerateOptions {
        root: PathBuf::from("/build/proj"),
        initial_dir: PathBuf::from("/elsewhere"),
        dir_marker: None,
        path_map: PathMap::parse(&[format!("/build/proj={at}")]).expect("map"),
        extra_args: vec!["-DEXTRA=1".into()],
    };
    let (entries, report) = generate_from_str(&LOG.replace('\n', "\r\n"), &opts).expect("generate");
    assert_eq!(generate_from_str(LOG, &opts).expect("generate").0, entries);
    assert_eq!(
        report,
        GenerateReport {
            entries: 3,
            unique_files: 3,
            lines_scanned: 11,
            skipped_non_compile: 4,
            dir_changes: 5,
            warnings: vec![],
        }
    );
    let words = |w: &[&str]| -> Vec<String> { w.iter().map(|s| s.replace('@', &at)).collect() };
    assert_eq!(
        serde_json::to_value(&entries).expect("json"),
        json!([
            {
                "directory": format!("{at}/lib"), "file": "util.cpp", "output": "util.o",
                "arguments": words(&["g++", "-std=c++17", "-I@/include", "-DLIB=1", "-c",
                    "util.cpp", "-o", "util.o", "-DEXTRA=1"]),
            },
            {
                "directory": format!("{at}/sub"), "file": "foo.cpp", "output": "foo.o",
                "arguments": words(&["x86_64-linux-gnu-g++-13", "-DFROM_RSP", "-I@/inc2",
                    "-DMSG=a; b && c", "-c", "foo.cpp", "-o", "foo.o", "-DEXTRA=1"]),
            },
            {
                "directory": at, "file": "main.c", "output": "obj/main.o",
                "arguments": words(&["gcc", "-std=c11", "-c", "main.c", "-o", "obj/main.o",
                    "-DEXTRA=1"]),
            },
        ])
    );
    let db = dir.join("out/compile_commands.json");
    fs::create_dir_all(db.parent().expect("parent")).expect("dir");
    fs::write(&db, serde_json::to_string_pretty(&entries).expect("json")).expect("write");
    let units = compdb::read(&db).expect("read back");
    let files: Vec<PathBuf> = units.iter().map(|u| u.file.clone()).collect();
    assert_eq!(
        files,
        ["lib/util.cpp", "sub/foo.cpp", "main.c"].map(|f| paths::canonical(&dir.join(f)))
    );
    assert_eq!(units[1].dir, paths::canonical(&dir.join("sub")));
    assert_eq!(units[1].outputs, [PathBuf::from("foo.o")]);
    assert!(units.iter().all(|u| u.args.contains(&"-DEXTRA=1".into())));
    fs::remove_dir_all(&dir).expect("remove");
}

const WRAPPER_LOG: &str = r#"echo "Making proj/lib"
echo "Making proj/lib/a"
echo 'g++ a.cc'
 g++ -I. -I../include -c a.cc -o obj/a.o
echo "Making proj/lib/b"
echo 'g++ b.cc'
 g++ -I. -I../include -c b.cc -o obj/b.o
"#;

#[test]
fn markers_are_relative_to_the_initial_directory() {
    let parent = std::env::temp_dir();
    let root = parent.join("proj");
    let at = root.to_string_lossy().replace('\\', "/");
    for (initial_dir, pattern) in [
        (root.clone(), r"Making proj/(\S+)"),
        (parent, r"Making (\S+)"),
    ] {
        let opts = GenerateOptions {
            root: root.clone(),
            initial_dir,
            dir_marker: Some(compile_dir_marker(pattern).expect("marker")),
            ..Default::default()
        };
        let (entries, report) = generate_from_str(WRAPPER_LOG, &opts).expect("generate");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].directory, format!("{at}/lib/a"));
        assert_eq!(entries[1].directory, format!("{at}/lib/b"));
        assert_eq!(report.dir_changes, 3);
        assert!(report.warnings.is_empty());
    }
}

#[test]
fn markers_mix_with_make_directories_and_line_local_cd() {
    let log = "Making lib/a
make[1]: Entering directory 'sub'
cd obj && g++ -c a.cc
g++ -c sub.cc
make[1]: Leaving directory 'sub'
g++ -c parent.cc
Making lib/b
g++ -c b.cc";
    // Also match make notes and commands without a participating group 1.
    let opts = GenerateOptions {
        root: "/proj".into(),
        dir_marker: Some(compile_dir_marker(r"(?:Making|directory) (\S+)|g\+\+").expect("marker")),
        ..Default::default()
    };
    let (entries, report) = generate_from_str(log, &opts).expect("generate");
    let dirs: Vec<_> = entries.iter().map(|e| e.directory.as_str()).collect();
    assert_eq!(
        dirs,
        [
            "/proj/lib/a/sub/obj",
            "/proj/lib/a/sub",
            "/proj/lib/a",
            "/proj/lib/b"
        ]
    );
    assert_eq!(report.dir_changes, 5);
    assert!(report.warnings.is_empty());
}

#[test]
fn missing_directory_changes_warn_once_only_for_relative_files() {
    let opts = GenerateOptions::default();
    let (_, report) = generate_from_str(WRAPPER_LOG, &opts).expect("generate");
    assert_eq!(report.dir_changes, 0);
    assert_eq!(report.warnings.len(), 1);
    assert!(report.warnings[0].contains("--dir-marker"));
    let (_, absolute) = generate_from_str("g++ -c /proj/a.cc", &opts).expect("generate");
    assert!(absolute.warnings.is_empty());
}

#[test]
fn a_marker_requires_a_valid_regex_with_a_capture_group() {
    assert!(compile_dir_marker("(").is_err());
    let err = compile_dir_marker("Making").expect_err("missing capture");
    assert!(err.to_string().contains("캡처 그룹"));
}

#[test]
fn a_log_without_compile_commands_is_an_error() {
    let opts = GenerateOptions::default();
    let log = "mkdir -p obj\ng++ -o app a.o b.o\ngcc -E a.c\ngcc -c -o x.o\n";
    let e = generate_from_str(log, &opts).expect_err("no compile command");
    assert!(e.to_string().contains("lines_scanned=4"), "{e}");
    assert!(generate_from_str("", &opts).is_err());
}

#[test]
fn audit_counts_files_compilers_and_standards() {
    let dir = tree("audit", &[("repo/a.c", ""), ("outside/b.cpp", "")]);
    let repo = dir.join("repo");
    let db = repo.join("compile_commands.json");
    let entries = json!([
        {"directory": repo, "file": "a.c", "arguments": ["gcc", "-std=c11", "-c", "a.c"]},
        {"directory": repo, "file": repo.join("a.c"),
         "arguments": ["/usr/bin/gcc", "-std=c11", "-DX", "-c", "a.c"]},
        {"directory": "/old/repo", "file": "missing.cpp",
         "arguments": ["g++-13", "-std=c++17", "-c", "missing.cpp"]},
        {"directory": repo, "file": "../outside/b.cpp", "command": "clang++ -c ../outside/b.cpp"},
    ]);
    fs::write(&db, entries.to_string()).expect("write");
    let at = |p: &str| dir.join(p).to_string_lossy().replace('\\', "/");
    let map = PathMap::parse(&[format!("/old/repo={}", at("repo"))]).expect("map");
    let report = audit(&db, Some(&repo), &map).expect("audit");
    let counts = |c: &[(&str, usize)]| -> BTreeMap<String, usize> {
        c.iter().map(|(k, n)| (k.to_string(), *n)).collect()
    };
    assert_eq!(
        (report.total_entries, report.unique_files),
        (4, 3),
        "{report:?}"
    );
    assert_eq!(
        (report.duplicate_files, report.duplicate_sample),
        (1, vec![at("repo/a.c")])
    );
    assert_eq!(
        (report.missing_files, report.missing_sample),
        (1, vec![at("repo/missing.cpp")])
    );
    assert_eq!(
        (report.outside_repo, report.outside_sample),
        (1, vec![at("outside/b.cpp")])
    );
    assert_eq!(
        report.compilers,
        counts(&[("clang++", 1), ("g++-13", 1), ("gcc", 2)])
    );
    assert_eq!(
        report.standards,
        counts(&[("c++17", 1), ("c11", 2), ("default", 1)])
    );
    fs::write(&db, "[]").expect("write");
    assert!(audit(&db, None, &map).is_err());
    fs::write(&db, "{").expect("write");
    assert!(audit(&db, None, &map).is_err());
    fs::remove_dir_all(&dir).expect("remove");
}

/// The audit of `commands` (a file, and its arguments or command) in `dir`, parsing here.
fn semantic(
    dir: &Path,
    commands: &[(&str, Value)],
    more: impl FnOnce(&mut SemanticOptions),
) -> Value {
    let entry = |(file, command): &(&str, Value)| {
        let key = if command.is_array() {
            "arguments"
        } else {
            "command"
        };
        json!({"directory": dir, "file": file, key: command})
    };
    let db = dir.join("compile_commands.json");
    let entries: Vec<Value> = commands.iter().map(entry).collect();
    fs::write(&db, json!(entries).to_string()).expect("write");
    let mut options = SemanticOptions {
        scope: Scope {
            root: dir.to_path_buf(),
            no_ir: true,
            ..Scope::default()
        },
        sample_by_config: 1,
        max_samples: None,
        jobs: 1,
        worker: None,
    };
    more(&mut options);
    let report = audit_with(&AuditOptions {
        path: &db,
        root: None,
        path_map: &PathMap::default(),
        semantic: Some(options),
    });
    json!(report.expect("audit"))
}

/// The issues of `class`: the file and what is wrong of each.
fn issues(report: &Value, class: &str) -> Vec<(String, String)> {
    let all = report["issues"].as_array().map_or(&[][..], Vec::as_slice);
    let found = all.iter().find(|i| i["class"] == class);
    let sample = found.map_or(&[][..], |i| i["sample"].as_array().expect("sample"));
    let text = |v: &Value| v.as_str().expect("text").to_owned();
    (sample.iter())
        .map(|s| (text(&s["file"]), text(&s["detail"])))
        .collect()
}

fn confirmed(report: &Value, class: &str) -> bool {
    let all = report["issues"].as_array().expect("issues");
    let found = all.iter().find(|i| i["class"] == class).expect(class);
    found["confirmedBySemantic"] == true
}

#[test]
fn valid_commands_have_no_issue() {
    let text = "int f(void);\n";
    let dir = tree(
        "audit-valid",
        &[("a.c", text), ("b.cpp", text), ("c.S", ""), ("d.m", text)],
    );
    let report = semantic(
        &dir,
        &[
            (
                "a.c",
                json!(["gcc", "-DMSG=\"a b\"", "-DESC=\"a\\\"b\"", "-c", "a.c"]),
            ),
            (
                "a.c",
                json!([
                    "gcc",
                    "-D",
                    "MSG=a b",
                    "-DF(x, y)=x",
                    "-DCH='x'",
                    "-c",
                    "a.c"
                ]),
            ),
            ("a.c", json!("gcc '-DMSG=\"it is\"' -DN=\\\"n\\\" -c a.c")),
            (
                "a.c",
                json!(["gcc", "-x", "c++", "-std=gnu++17", "-c", "a.c"]),
            ),
            ("a.c", json!(["g++", "-std=c++17", "-c", "a.c"])),
            (
                "a.c",
                json!([
                    "gcc",
                    "-std=iso9899:2011",
                    "--param",
                    "ssp-buffer-size=4",
                    "-c",
                    "a.c"
                ]),
            ),
            (
                "a.c",
                json!(["gcc", "-fopenmp", "-MF", "a.d", "-o", "a.o", "-c", "a.c"]),
            ),
            ("b.cpp", json!(["g++", "-std=gnu++20", "-c", "b.cpp"])),
            ("c.S", json!(["gcc", "-x", "c", "-c", "c.S"])),
            ("d.m", json!(["clang", "-std=gnu99", "-c", "d.m"])),
        ],
        |o| o.sample_by_config = 9,
    );
    assert_eq!(report.get("issues"), None, "{report:#}");
    let semantic = &report["semantic"];
    assert_eq!(
        semantic["sampledUnits"], semantic["cleanUnits"],
        "{report:#}"
    );
    assert_eq!(semantic["units"], 10);
    fs::remove_dir_all(&dir).expect("remove");
}

#[test]
fn split_macros_and_left_quotes_are_told_apart_from_stray_inputs() {
    let dir = tree("audit-words", &[("a.c", "int a;\n"), ("there.o", "")]);
    let report = semantic(
        &dir,
        &[
            ("a.c", json!(["gcc", "-DA B=1", "-c", "a.c"])),
            ("a.c", json!("gcc -DMSG=hello world -c a.c")),
            ("a.c", json!("gcc -DM=1 there.o -c a.c")),
            ("a.c", json!("cc -c a.c missing.o")),
            (
                "a.c",
                json!(["gcc", "-I\"inc\"", "-DQ=\\\"x\\\"", "'-DY'", "-c", "a.c"]),
            ),
            ("a.c", json!("gcc \"-DX=1 -c a.c")),
            ("lib.a", json!(["ar", "lib.a"])),
            ("start.S", json!(["gcc", "-std=gnu99", "-c", "start.S"])),
        ],
        |_| {},
    );
    let at = |file: &str, details: &[&str]| -> Vec<(String, String)> {
        details
            .iter()
            .map(|d| (file.into(), d.to_string()))
            .collect()
    };
    assert_eq!(
        issues(&report, "whitespace_macro"),
        at("a.c", &["-DA B=1", "world"])
    );
    assert_eq!(
        issues(&report, "shell_quote"),
        at(
            "a.c",
            &["'-DY'", "-DQ=\\\"x\\\"", "-I\"inc\"", "닫히지 않은 따옴표"]
        )
    );
    let mut inputs = at("a.c", &["missing.o", "there.o"]);
    inputs.extend(at("lib.a", &["lib.a"]));
    inputs.extend(at("start.S", &["start.S"]));
    assert_eq!(issues(&report, "non_source_input"), inputs, "{report:#}");
    assert_eq!(issues(&report, "lang_std_mismatch"), []);
    fs::remove_dir_all(&dir).expect("remove");
}

/// An MSVC command's options are looked at as those of any other, and what a response file says
/// counts.
#[test]
fn msvc_words_and_response_files_are_checked_too() {
    let dir = tree(
        "audit-msvc",
        &[
            ("a.c", "int a;\n"),
            ("foo.S", "int s;\n"),
            ("bar.S", ""),
            ("opts.rsp", "-x c -DMSG=\"\\\"a b\\\"\""),
            ("bad.rsp", "\"-DR S=1\""),
        ],
    );
    let report = semantic(
        &dir,
        &[
            (
                "a.c",
                json!([
                    "cl.exe",
                    "/I\"inc dir\"",
                    "/FI\"f.h\"",
                    "/DOK=\"a b\"",
                    "/c",
                    "a.c"
                ]),
            ),
            (
                "a.c",
                json!(["cl.exe", "/DA B=1", "/D", "C D=x/y", "/c", "a.c"]),
            ),
            (
                "a.c",
                json!(["cc", "-D\"NAME=1\"", "-DMSG=\"a b\"", "-c", "a.c"]),
            ),
            ("a.c", json!(["cc", "@bad.rsp", "-c", "a.c"])),
            ("foo.S", json!(["cc", "@opts.rsp", "-c", "foo.S"])),
            ("foo.S", json!("cc @opts.rsp -c foo.S")),
            ("bar.S", json!(["cc", "-c", "bar.S"])),
        ],
        |_| {},
    );
    let of = |file: &str, details: &[&str]| -> Vec<(String, String)> {
        let one = |d: &&str| (file.to_owned(), d.to_string());
        details.iter().map(one).collect()
    };
    assert_eq!(
        issues(&report, "shell_quote"),
        of("a.c", &["-D\"NAME=1\"", "/FI\"f.h\"", "/I\"inc dir\""])
    );
    assert_eq!(
        issues(&report, "whitespace_macro"),
        of("a.c", &["-DR S=1", "/DA B=1", "/DC D=x/y"])
    );
    assert_eq!(
        issues(&report, "non_source_input"),
        of("bar.S", &["bar.S"]),
        "{report:#}"
    );
    fs::remove_dir_all(&dir).expect("remove");
}

/// A path of a file written that still has its quotes, joined to its option.
#[test]
fn quotes_left_in_output_paths_are_found() {
    let dir = tree("audit-outputs", &[("a.c", "int a;\n")]);
    let report = semantic(
        &dir,
        &[
            (
                "a.c",
                json!([
                    "cl.exe",
                    "/Fo\"obj dir/a.obj\"",
                    "/Fd\"a b.pdb\"",
                    "/Fe\"a b.exe\"",
                    "/Fp\"a b.pch\"",
                    "/c",
                    "a.c"
                ]),
            ),
            (
                "a.c",
                json!([
                    "cc",
                    "-o\"out dir/a.o\"",
                    "-MD",
                    "-MF\"out dir/a.d\"",
                    "-MT\"a b.o\"",
                    "-MQ\"a b.o\"",
                    "-c",
                    "a.c"
                ]),
            ),
            ("a.c", json!(["cl.exe", "/Foobj dir/a.obj", "/c", "a.c"])),
            ("a.c", json!(["cc", "-oout dir/a.o", "-c", "a.c"])),
        ],
        |_| {},
    );
    let words: Vec<String> = issues(&report, "shell_quote")
        .into_iter()
        .map(|(_, word)| word)
        .collect();
    assert_eq!(
        words,
        [
            "-MF\"out dir/a.d\"",
            "-MQ\"a b.o\"",
            "-MT\"a b.o\"",
            "-o\"out dir/a.o\"",
            "/Fd\"a b.pdb\"",
            "/Fe\"a b.exe\"",
            "/Fo\"obj dir/a.obj\"",
            "/Fp\"a b.pch\"",
        ],
        "{report:#}"
    );
    fs::remove_dir_all(&dir).expect("remove");
}

/// The same words in two folders are two configurations when they name a file in the folder, and
/// each is parsed with the file of its own.
#[test]
fn a_file_of_the_commands_folder_makes_a_configuration_of_its_own() {
    let dir = tree(
        "audit-dirs",
        &[
            ("one/config.h", "#define N 1\n"),
            ("two/config.h", "#error two\n"),
            ("one/inc/found.h", "#define N 1\n"),
            ("two/inc/found.h", "#error found\n"),
            ("one/module.modulemap", "module One {}\n"),
            ("two/module.modulemap", "module Two {\n"),
            ("one/a.c", "int a = N;\n"),
            ("two/b.c", "int b;\n"),
        ],
    );
    let modules = "-DN=1 -fmodules -fmodule-map-file=module.modulemap";
    let forwarded_modules = "-DN=1 -fmodules -Xclang -fmodule-map-file=module.modulemap";
    let two = Some("two/config.h:1: two");
    for (option, groups, error) in [
        ("-imacros config.h", 2, Some("two/config.h:1: two")),
        ("-imacrosconfig.h", 2, Some("two/config.h:1: two")),
        ("-include config.h", 2, Some("two/config.h:1: two")),
        (modules, 2, Some("two/module.modulemap:2: ")),
        ("-Wp,-imacros,config.h", 2, two),
        ("-Wp,-include,config.h", 2, two),
        ("-Wp,-imacrosconfig.h", 2, two),
        ("-Xpreprocessor -imacros -Xpreprocessor config.h", 2, two),
        ("-Xclang -imacros -Xclang config.h", 2, two),
        ("-Xclang -include -Xclang config.h", 2, two),
        (forwarded_modules, 2, Some("two/module.modulemap:2: ")),
        // from the search folder, given either way
        (
            "-Wp,-I,inc -Wp,-imacros,found.h",
            2,
            Some("two/inc/found.h:1: found"),
        ),
        (
            "-Xclang -Iinc -Xclang -imacros -Xclang found.h",
            2,
            Some("two/inc/found.h:1: found"),
        ),
        ("-DN=1 -Dconfig=h", 1, None),
        ("-Wp,-DN=1 -Xclang -Dconfig=h", 1, None),
    ] {
        let commands = [("one", "a.c"), ("two", "b.c")]
            .map(|(d, f)| (f, json!(format!("cc {option} -c {f}")), dir.join(d)));
        let entries =
            commands.map(|(f, command, d)| json!({"directory": d, "file": f, "command": command}));
        let db = dir.join("compile_commands.json");
        fs::write(&db, json!(entries).to_string()).expect("write");
        let report = audit_with(&AuditOptions {
            path: &db,
            root: None,
            path_map: &PathMap::default(),
            semantic: Some(SemanticOptions {
                scope: Scope {
                    root: dir.clone(),
                    no_ir: true,
                    ..Scope::default()
                },
                sample_by_config: 1,
                max_samples: None,
                jobs: 1,
                worker: None,
            }),
        });
        let semantic = report.expect("audit").semantic.expect("semantic");
        assert_eq!(semantic.config_groups, groups, "{option}");
        let errors = usize::from(error.is_some());
        assert_eq!(
            (semantic.clean_units, semantic.error_units),
            (groups - errors, errors),
            "{option}: {semantic:?}"
        );
        let told: Vec<_> = (semantic.sample.iter())
            .map(|s| (s.file.as_str(), s.detail.as_str()))
            .collect();
        match (&told[..], error) {
            ([], None) => {}
            ([("two/b.c", detail)], Some(error)) if detail.starts_with(error) => {}
            _ => panic!("{option}: {told:?}"),
        }
    }
    fs::remove_dir_all(&dir).expect("remove");
}

/// A folder of GCC's headers is only confirmed as the cause of an error that goes without it.
#[test]
fn an_error_that_stays_without_the_folder_confirms_no_collision() {
    let gcc = "lib/gcc/x/13/include";
    let dir = tree(
        "audit-suspect",
        &[
            (
                "name.c",
                "int a = __builtin_not_there;\nint my_openmp_flag = x_openmp;\n",
            ),
            ("missing.c", "#include <stddef.h>\n"),
            ("bad.c", "#include <stddef.h>\n"),
            ("bad/stddef.h", ""),
            (&format!("{gcc}/other.h"), ""),
            (&format!("bad/{gcc}/stddef.h"), "#error of gcc\n"),
        ],
    );
    let audit = |file: &str, options: &str| {
        let command = json!(format!("cc {options} -c {file}"));
        let report = semantic(&dir, &[(file, command)], |_| {});
        assert_eq!(report["semantic"]["errorUnits"], 1, "{report:#}");
        assert_eq!(issues(&report, "resource_header_collision").len(), 1);
        assert_eq!(issues(&report, "openmp_issue"), []);
        confirmed(&report, "resource_header_collision")
    };
    assert!(!audit("name.c", &format!("-isystem {gcc}")));
    // the headers are missing for -nostdinc, with the folder or without
    assert!(!audit("missing.c", &format!("-nostdinc -isystem {gcc}")));
    assert!(audit(
        "bad.c",
        &format!("-nostdinc -isystem bad/{gcc} -isystem bad")
    ));
    fs::remove_dir_all(&dir).expect("remove");
}

/// Not every error of a directive says OpenMP: its line does.
#[test]
fn an_error_in_an_openmp_directive_is_an_openmp_issue() {
    let body = |pragma: &str, statement: &str| {
        format!("void f(void) {{\n  int x = 0;\n{pragma}\n  {statement}\n}}\n")
    };
    let files = [
        (
            "threads.c",
            body("#pragma omp parallel num_threads(0)", "{ x = 1; }"),
            true,
        ),
        (
            "shared.c",
            body("#pragma omp parallel shared(x) private(x)", "{ x = 1; }"),
            true,
        ),
        (
            "lines.c",
            body(
                "  # pragma omp parallel \\\n    num_threads(0)",
                "{ x = 1; }",
            ),
            true,
        ),
        // a name the code does not have, in the directive and after it, and another error
        (
            "name.c",
            body(
                "#pragma omp parallel num_threads(my_openmp_flag)",
                "{ x = 1; }",
            ),
            false,
        ),
        (
            "after.c",
            body("#pragma omp parallel", "{ x = my_openmp_flag; }"),
            false,
        ),
        (
            "other.c",
            body("#pragma omp parallel", "{ int *p = 1.5; }"),
            false,
        ),
    ];
    let texts: Vec<(&str, &str)> = files.iter().map(|(f, t, _)| (*f, &**t)).collect();
    let dir = tree("audit-omp", &texts);
    for (file, _, openmp) in &files {
        let command = json!(["cc", "-fopenmp", "-c", file]);
        let report = semantic(&dir, &[(file, command)], |_| {});
        assert_eq!(report["semantic"]["errorUnits"], 1, "{report:#}");
        let found = issues(&report, "openmp_issue");
        assert_eq!(found.len(), usize::from(*openmp), "{report:#}");
        if *openmp {
            assert_eq!(found[0].0, *file);
            assert!(!found[0].1.to_lowercase().contains("openmp"), "{found:?}");
            assert!(confirmed(&report, "openmp_issue"));
        }
    }
    fs::remove_dir_all(&dir).expect("remove");
}

/// An error of the statement a directive governs is on the line of the statement.
#[test]
fn an_error_of_the_statement_after_an_openmp_directive_is_an_openmp_issue() {
    let body = |code: &str| format!("void f(void) {{\n  int x = 0;\n{code}\n}}\n");
    let files = [
        (
            "loop.c",
            body("#pragma omp parallel for\n  for (int i = 0; i < x; i--) {}"),
            Some("increment expression must cause 'i' to increase"),
        ),
        (
            "atomic.c",
            body("#pragma omp atomic\n  x = 1;"),
            Some("the statement for 'atomic' must be"),
        ),
        // no word of OpenMP's, and not on the next line
        (
            "type.c",
            body(
                "#pragma omp parallel \\\n  for\n\n  // one\n  /* two\n     three */\n  for (float i = 0; i < 9; i++) {}",
            ),
            Some("variable must be of integer or"),
        ),
        (
            "multiline_loop.c",
            body("#pragma omp parallel for\n  for (\n    float i = 0; i < 9; i++) {}"),
            Some("variable must be of integer or"),
        ),
        (
            "commented_loop.c",
            body("#pragma omp parallel for\n  /* outer */ for (float i = 0; i < 9; i++) {}"),
            Some("variable must be of integer or"),
        ),
        (
            "commented_multiline_loop.c",
            body("#pragma omp parallel for\n  /* outer */ for (\n    float i = 0; i < 9; i++) {}"),
            Some("variable must be of integer or"),
        ),
        (
            "macro_loop.c",
            "#define MY_FOR(init) for (init; i < 9; i++)\n".to_owned()
                + &body("#pragma omp parallel for\n  MY_FOR(float i = 0) {}"),
            Some("variable must be of integer or"),
        ),
        (
            "undeclared.c",
            body("#pragma omp parallel\n  undeclared_var = 1;"),
            None,
        ),
        (
            "undeclared_loop.c",
            body("#pragma omp parallel for\n  for (int i = 0; i < x; i++) { x = my_openmp_flag; }"),
            None,
        ),
        (
            "ordinary.c",
            "int take1(int);\n".to_owned() + &body("#pragma omp atomic\n  x += take1();"),
            None,
        ),
        // a statement further on
        (
            "later.c",
            body("#pragma omp parallel\n  { x = 1; }\n  int *p = 1.5;"),
            None,
        ),
    ];
    let texts: Vec<(&str, &str)> = files.iter().map(|(f, t, _)| (*f, &**t)).collect();
    let dir = tree("audit-omp-statement", &texts);
    for (file, _, openmp) in &files {
        let command = json!(["cc", "-fopenmp", "-c", file]);
        let report = semantic(&dir, &[(file, command)], |_| {});
        assert_eq!(report["semantic"]["errorUnits"], 1, "{report:#}");
        let found = issues(&report, "openmp_issue");
        assert_eq!(found.len(), usize::from(openmp.is_some()), "{report:#}");
        if let Some(text) = openmp {
            assert_eq!(found[0].0, *file);
            assert!(found[0].1.starts_with(text), "{found:?}");
            assert!(confirmed(&report, "openmp_issue"));
        }
    }
    // Missing header whose name starts with `omp ` is not an OpenMP diagnostic (A22).
    fs::write(dir.join("helpers.c"), "#include \"omp helpers.h\"\n").expect("write");
    let report = semantic(
        &dir,
        &[("helpers.c", json!(["cc", "-c", "helpers.c"]))],
        |_| {},
    );
    assert_eq!(report["semantic"]["errorUnits"], 1, "{report:#}");
    assert_eq!(issues(&report, "openmp_issue"), [], "{report:#}");
    fs::remove_dir_all(&dir).expect("remove");
}

#[test]
fn standards_builtin_headers_and_openmp_are_checked_by_a_parse() {
    let dir = tree(
        "audit-semantic",
        &[
            ("a.c", "int a;\n"),
            ("b.cpp", "int b;\n"),
            ("class.h", "class C {};\n"),
            ("omp.c", "#include <omp.h>\n"),
            ("gcc.c", "#include <stddef.h>\n"),
            ("other.c", "#include <stddef.h>\n"),
            (
                "lib/gcc/x/13/include/stddef.h",
                "int x = __builtin_of_another();\n#error no\n",
            ),
            ("lib/clang/1/include/stddef.h", ""),
        ],
    );
    let at = dir.to_string_lossy().replace('\\', "/");
    let (gcc, clang) = (
        format!("{at}/lib/gcc/x/13/include"),
        format!("{at}/lib/clang/1/include"),
    );
    let commands = [
        ("a.c", json!(["gcc", "-std=c++17", "-c", "a.c"])),
        ("b.cpp", json!(["g++", "-std=c11", "-c", "b.cpp"])),
        ("class.h", json!(["gcc", "-c", "class.h"])),
        (
            "omp.c",
            json!(["gcc", "-nostdinc", "-fopenmp", "-c", "omp.c"]),
        ),
        ("gcc.c", json!(["gcc", "-isystem", gcc, "-c", "gcc.c"])),
        (
            "other.c",
            json!(["gcc", format!("-I{clang}"), "-c", "other.c"]),
        ),
    ];
    let report = semantic(&dir, &commands, |o| {
        o.scope.clang_resource_dir = Some(dir.join("lib/clang/2"));
    });
    let one = |file: &str, detail: &str| (file.to_owned(), detail.to_owned());
    let found = issues(&report, "lang_std_mismatch");
    assert_eq!(
        found[..2],
        [one("a.c", "C: -std=c++17"), one("b.cpp", "C++: -std=c11")],
        "{report:#}"
    );
    assert_eq!(found[2].0, "class.h");
    assert!(confirmed(&report, "lang_std_mismatch"));
    assert_eq!(
        issues(&report, "resource_header_collision"),
        [one("gcc.c", &gcc), one("other.c", &clang)]
    );
    assert!(confirmed(&report, "resource_header_collision"));
    let openmp = issues(&report, "openmp_issue");
    assert_eq!(openmp.len(), 1, "{report:#}");
    assert_eq!(openmp[0].0, "omp.c");

    // without --semantic the report is as it was
    let db = dir.join("compile_commands.json");
    let plain = json!(audit(&db, None, &PathMap::default()).expect("audit"));
    assert!(plain.get("issues").is_none() && plain.get("semantic").is_none());
    assert_eq!(plain["totalEntries"], 6);
    fs::remove_dir_all(&dir).expect("remove");
}

#[test]
fn each_configuration_is_sampled_the_largest_first() {
    let files = ["a.c", "b.c", "c.c", "d.c"].map(|f| (f, "int x;\n"));
    let dir = tree("audit-groups", &files);
    let commands: Vec<_> = (files.iter().enumerate())
        .map(|(i, (f, _))| {
            let define = if i == 0 { "-DONE" } else { "-DMANY" };
            (*f, json!(["gcc", define, "-o", format!("{f}.o"), "-c", f]))
        })
        .collect();
    for (each, max, sampled) in [
        (1, None, 2),
        (2, None, 3),
        (9, None, 4),
        (9, Some(3), 3),
        (1, Some(1), 1),
    ] {
        let report = semantic(&dir, &commands, |o| {
            (o.sample_by_config, o.max_samples) = (each, max);
        });
        let s = &report["semantic"];
        assert_eq!((&s["units"], &s["configGroups"]), (&json!(4), &json!(2)));
        assert_eq!(s["sampledUnits"], sampled, "{each} {max:?}");
    }
    // the file that fails is in the smaller group
    fs::write(dir.join("a.c"), "int x\n").expect("write");
    let errors =
        |max| semantic(&dir, &commands, |o| o.max_samples = max)["semantic"]["errorUnits"].clone();
    assert_eq!((errors(Some(1)), errors(None)), (json!(0), json!(1)));
    fs::remove_dir_all(&dir).expect("remove");
}

/// Exercises the real in-process (`worker: None`) Row 4 `EmptyWorkDir` + native env replay path
/// (A14, A33, A37, A38, A42), relative `-Xclang -internal-isystem`/`-internal-externc-isystem`
/// (A26), and `probe_needs_resource_dir` isolation (A30) in a child invocation with custom CWD
/// (`sdk_cwd/include`) and relative `CPATH`/`C_INCLUDE_PATH`/`CPLUS_INCLUDE_PATH`.
#[test]
fn in_process_forced_headers_preserve_precedence_with_relative_cpath() {
    const CHILD_ENV: &str = "ATLAS_IN_PROCESS_CWD_CHILD";
    if let Ok(res_root) = std::env::var("ATLAS_IN_PROCESS_RES_ONLY_CHILD") {
        let res_root = std::path::PathBuf::from(res_root);
        let db = res_root.join("compile_commands.json");
        let report = audit_with(&AuditOptions {
            path: &db,
            root: Some(res_root.parent().unwrap()),
            path_map: &PathMap::default(),
            semantic: Some(SemanticOptions {
                scope: Scope {
                    root: res_root.parent().unwrap().to_path_buf(),
                    no_ir: true,
                    ..Scope::default()
                },
                sample_by_config: 5,
                max_samples: None,
                jobs: 1,
                worker: None,
            }),
        })
        .expect("res-only audit");
        let sem = report.semantic.expect("semantic");
        assert_eq!(sem.error_units, 0, "{sem:?}");
        assert_eq!(sem.failed_units, 0, "{sem:?}");
        assert_eq!(sem.clean_units, 1, "{sem:?}");
        return;
    }
    if let Ok(root_str) = std::env::var(CHILD_ENV) {
        let root = std::path::PathBuf::from(root_str);
        let db = root.join("compile_commands.json");
        let report = audit_with(&AuditOptions {
            path: &db,
            root: Some(&root.join("repo")),
            path_map: &PathMap::default(),
            semantic: Some(SemanticOptions {
                scope: Scope {
                    root: root.join("repo"),
                    no_ir: true,
                    ..Scope::default()
                },
                sample_by_config: 20,
                max_samples: None,
                jobs: 1,
                worker: None,
            }),
        })
        .expect("in-process audit");
        let sem = report.semantic.expect("semantic");
        assert_eq!(sem.error_units, 0, "{sem:?}");
        assert_eq!(sem.failed_units, 0, "{sem:?}");
        assert_eq!(sem.clean_units, 12, "{sem:?}");

        // A38: external IR generation (when `clang++` driver is present) uses unguarded
        // `external_args` so C++ source-relative sibling includes in process CWD succeed in both
        // AST and `emit_ir`.
        let unit_dir = root.join("repo/sub");
        let a38_src = root.join("sdk_cwd/include/a38_ir.cpp");
        let a38_unit = atlas_cpp::parse::Unit {
            file: a38_src.clone(),
            dir: unit_dir.clone(),
            args: vec![
                "c++".into(),
                "-fno-ms-compatibility".into(),
                "-Igen".into(),
                "-Wp,-include,local_pair.h".into(),
                "-c".into(),
                a38_src.to_string_lossy().into_owned(),
            ],
            outputs: Vec::new(),
        };
        let ir_scope = Scope {
            root: root.clone(),
            no_ir: false,
            ..Scope::default()
        };
        let tu_ir = atlas_cpp::parse::Parser::new()
            .expect("libclang")
            .parse(&a38_unit, &ir_scope);
        assert_eq!(tu_ir.error_count, 0, "{:?}", tu_ir.errors);
        assert!(
            !tu_ir.ir_skipped
                && ((tu_ir.ir.is_some() && tu_ir.ir_error.is_none())
                    || tu_ir
                        .ir_error
                        .as_deref()
                        .is_some_and(|e| e.contains("clang++ driver missing"))),
            "A38: expected clean external IR emission or explicit missing-driver outcome, got skipped={} ir_some={} ir_error={:?}",
            tu_ir.ir_skipped,
            tu_ir.ir.is_some(),
            tu_ir.ir_error
        );

        // A30: probe_needs_resource_dir ignores CWD-poisoned `-Wp,-include,probe_poison.h`
        // containing `#include "vendor/stddef.h"`.
        let clean_unit = atlas_cpp::parse::Unit {
            file: unit_dir.join("a.c"),
            dir: unit_dir.clone(),
            args: vec!["cc".into(), "-Ireal".into(), "-c".into(), "a.c".into()],
            outputs: Vec::new(),
        };
        let poisoned_unit = atlas_cpp::parse::Unit {
            file: unit_dir.join("a.c"),
            dir: unit_dir,
            args: vec![
                "cc".into(),
                "-Ireal".into(),
                "-Wp,-include,probe_poison.h".into(),
                "-c".into(),
                "a.c".into(),
            ],
            outputs: Vec::new(),
        };
        assert_eq!(
            atlas_cpp::parse::probe_needs_resource_dir(&poisoned_unit, false),
            atlas_cpp::parse::probe_needs_resource_dir(&clean_unit, false)
        );
        return;
    }

    let dir = tree(
        "inproc-cwd-guard",
        &[
            ("sdk_cwd/parent_sibling.h", "#define PARENT_SIB 23\n"),
            ("sdk_cwd/include/config.h", "#error poison_config\n"),
            ("sdk_cwd/include/only_cwd.h", "#define ONLY_CWD 7\n"),
            ("sdk_cwd/include/lang_pref.h", "#define LANG_CWD_OK 11\n"),
            ("sdk_cwd/include/local_pair.h", "#define LOCAL_PAIR 13\n"),
            ("sdk_cwd/include/res_choice.h", "#define RES_OK 29\n"),
            (
                "sdk_cwd/include/probe_poison.h",
                "#include \"vendor/stddef.h\"\n",
            ),
            (
                "sdk_cwd/include/a38_ir.cpp",
                "#include \"local_pair.h\"\ntypedef int (*Fn)();\nstatic int target() { return GEN_PAIR + LOCAL_PAIR; }\nint call_fp(Fn fn) { return fn(); }\nint use_fp() { return call_fp(target); }\n",
            ),
            ("other_lang/lang_pref.h", "#error wrong_other_lang\n"),
            ("repo/sub/pp_c/lang_pref.h", "#define PP_C_WINS 31\n"),
            ("repo/sub/pp_cxx/lang_pref.h", "#define PP_CXX_WINS 37\n"),
            ("repo/sub/fallback/res_choice.h", "#error fallback_res\n"),
            ("repo/sub/real/config.h", "#define FROM_REAL 1\n"),
            ("repo/sub/gen/local_pair.h", "#define GEN_PAIR 17\n"),
            ("repo/sub/int1/int_hdr.h", "#define INT_OK 2\n"),
            ("repo/sub/int2/extc_hdr.h", "#define EXTC_OK 3\n"),
            ("repo/sub/a.c", "int fa(void) { return FROM_REAL; }\n"),
            ("repo/sub/b.c", "int fb(void) { return ONLY_CWD; }\n"),
            ("repo/sub/c.c", "int fc(void) { return INT_OK; }\n"),
            ("repo/sub/d.c", "int fd(void) { return EXTC_OK; }\n"),
            (
                "repo/sub/e.cpp",
                "#include <ciso646>\nint fe() { return FROM_REAL; }\n",
            ),
            (
                "repo/sub/f_lang_c.c",
                "int flc(void) { return LANG_CWD_OK; }\n",
            ),
            (
                "repo/sub/g_lang_cpp.cpp",
                "int flcpp() { return LANG_CWD_OK; }\n",
            ),
            (
                "repo/sub/h_pp_c.c",
                "int fhpc(void) { return PP_C_WINS; }\n",
            ),
            (
                "repo/sub/i_pp_cxx.cpp",
                "int fhpcpp() { return PP_CXX_WINS; }\n",
            ),
            ("repo/sub/j_res.c", "int fjres(void) { return RES_OK; }\n"),
            (
                "repo/sub/k_direct_inc.c",
                "int fkdir(void) { return FROM_REAL; }\n",
            ),
        ],
    );
    let sdk_cwd = dir.join("sdk_cwd");
    let env_cwd = sdk_cwd.join("include");
    let abs_local_pair = env_cwd
        .join("local_pair.h")
        .to_string_lossy()
        .replace('\\', "/");
    // A33 + A37: source in process CWD uses sibling `#include "local_pair.h"`, parent-relative
    // `#include "../parent_sibling.h"`, and absolute `#include "<env_cwd>/local_pair.h"` while
    // forced `-Wp,-include,local_pair.h` resolves to `gen/local_pair.h`.
    let a33_src = env_cwd.join("a33_src.c");
    fs::write(
        &a33_src,
        format!(
            "#include \"local_pair.h\"\n#include \"../parent_sibling.h\"\n#include \"{abs_local_pair}\"\nint f33(void) {{ return GEN_PAIR + LOCAL_PAIR + PARENT_SIB; }}\n"
        ),
    )
    .expect("write a33_src");
    let sub = dir.join("repo/sub");
    let sdk_cwd_str = sdk_cwd.to_string_lossy().replace('\\', "/");
    let entries = json!([
        // A14: CPATH=. + -Ireal + conflicting poison_cwd/config.h -> -Ireal wins!
        {"directory": &sub, "file": "a.c", "command": "cc -Ireal -Wp,-include,config.h -c a.c"},
        // A14: CPATH=. fallback when header exists ONLY in process CWD -> still found!
        {"directory": &sub, "file": "b.c", "command": "cc -Ireal -Wp,-include,only_cwd.h -c b.c"},
        // A26: relative -Xclang -internal-isystem & -internal-externc-isystem resolve against unit.dir!
        {"directory": &sub, "file": "c.c", "command": "cc -Xclang -internal-isystem -Xclang int1 -Wp,-imacros,int_hdr.h -c c.c"},
        {"directory": &sub, "file": "d.c", "command": "cc -Xclang -internal-externc-isystem -Xclang int2 -Wp,-imacros,extc_hdr.h -c d.c"},
        // A14 + C++ stdlib under Row 4 in-process isolation
        {"directory": &sub, "file": "e.cpp", "command": "c++ -Ireal -Wp,-include,config.h -c e.cpp"},
        // A14: C_INCLUDE_PATH=.:other_lang & CPLUS_INCLUDE_PATH=.:other_lang keep `.` ahead of `other_lang`!
        {"directory": &sub, "file": "f_lang_c.c", "command": "cc -nostdinc -Wp,-include,lang_pref.h -c f_lang_c.c"},
        {"directory": &sub, "file": "g_lang_cpp.cpp", "command": "c++ -nostdinc++ -Wp,-include,lang_pref.h -c g_lang_cpp.cpp"},
        // A14: `-Wp,-c-isystem,pp_c` and `-Wp,-cxx-isystem,pp_cxx` stay strictly AHEAD of C*_INCLUDE_PATH!
        {"directory": &sub, "file": "h_pp_c.c", "command": "cc -nostdinc -Wp,-c-isystem,pp_c -Wp,-include,lang_pref.h -c h_pp_c.c"},
        {"directory": &sub, "file": "i_pp_cxx.cpp", "command": "c++ -nostdinc++ -Wp,-cxx-isystem,pp_cxx -Wp,-include,lang_pref.h -c i_pp_cxx.cpp"},
        // A33: physical `-resource-dir` succeeds even when process CWD IS `<resource-dir>/include`!
        {"directory": &sub, "file": "j_res.c", "command": format!("cc -resource-dir {sdk_cwd_str} -idirafter fallback -Wp,-include,res_choice.h -c j_res.c")},
        // A42: direct `-include config.h` resolves via `-Ireal` instead of nonexistent `<unit.dir>/config.h`!
        {"directory": &sub, "file": "k_direct_inc.c", "command": "cc -Ireal -include config.h -c k_direct_inc.c"},
        // A33 + A37: source in process CWD with sibling, parent-relative, and absolute includes!
        {"directory": &sub, "file": &a33_src, "command": format!("cc -fno-ms-compatibility -Igen -Wp,-include,local_pair.h -c {}", a33_src.to_string_lossy().replace('\\', "/"))}
    ]);
    fs::write(dir.join("compile_commands.json"), entries.to_string()).expect("write");
    let lang_list = std::env::join_paths([std::path::Path::new("."), &dir.join("other_lang")])
        .expect("join_paths");
    let out = std::process::Command::new(std::env::current_exe().expect("exe"))
        .current_dir(&env_cwd)
        .env("CPATH", ".")
        .env("C_INCLUDE_PATH", &lang_list)
        .env("CPLUS_INCLUDE_PATH", &lang_list)
        .env(CHILD_ENV, &dir)
        .args([
            "--exact",
            "in_process_forced_headers_preserve_precedence_with_relative_cpath",
            "--nocapture",
        ])
        .output()
        .expect("spawn child");
    // Advisory: isolate A33 physical `-resource-dir` check in a second child with `CPATH=../other_lang`
    // (NOT `CPATH=.` or `C_INCLUDE_PATH=.`) so ONLY `-resource-dir` can resolve `res_choice.h`.
    let res_only_db = json!([
        {"directory": &sub, "file": "j_res.c", "command": format!("cc -resource-dir {sdk_cwd_str} -idirafter fallback -Wp,-include,res_choice.h -c j_res.c")}
    ]);
    let res_dir = dir.join("res_only_check");
    fs::create_dir_all(&res_dir).expect("mkdir");
    fs::write(
        res_dir.join("compile_commands.json"),
        res_only_db.to_string(),
    )
    .expect("write");
    let res_out = std::process::Command::new(std::env::current_exe().expect("exe"))
        .current_dir(&env_cwd)
        .env("CPATH", "../other_lang")
        .env_remove("C_INCLUDE_PATH")
        .env_remove("CPLUS_INCLUDE_PATH")
        .env("ATLAS_IN_PROCESS_RES_ONLY_CHILD", &res_dir)
        .args([
            "--exact",
            "in_process_forced_headers_preserve_precedence_with_relative_cpath",
            "--nocapture",
        ])
        .output()
        .expect("spawn res-only child");
    fs::remove_dir_all(&dir).expect("remove");
    assert!(
        out.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        res_out.status.success(),
        "res-only stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&res_out.stdout),
        String::from_utf8_lossy(&res_out.stderr)
    );
}
