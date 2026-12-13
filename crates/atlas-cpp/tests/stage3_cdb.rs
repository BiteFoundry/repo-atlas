//! B5: `cdb generate` turns a GNU `make -n` log into a compilation database that
//! `compdb::read` takes, and `cdb audit` counts what a database holds.
use atlas_cpp::cdb::{
    GenerateOptions, GenerateReport, audit, compile_dir_marker, generate_from_str,
};
use atlas_cpp::{compdb, paths, vfs::PathMap};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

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
