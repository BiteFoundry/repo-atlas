use atlas_common::config::Config;
use atlas_cpp::{Extra, Options, cache::Cache};
use atlas_model::schema::{BaseCommit, Repo};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::{collections::BTreeMap, fs, process::Command, time::Duration};

/// What a cache entry lists of each variant: id, head (file, errors, their diagnostics and counts,
/// whether an `#include` was missing, the failure), read files, excluded ones, where a new file would be read instead, the lengths of the result's frame.
type Meta = (
    [u8; 32],
    (
        String,
        usize,
        Vec<String>,
        Vec<atlas_cpp::parse::DiagRecord>,
        (usize, usize, usize),
        bool,
        Option<String>,
    ),
    Vec<(String, [u8; 16])>,
    Vec<(String, bool)>,
    Vec<String>,
    u32,
    u32,
    bool,
);

/// The next frame of a cache entry, `[u32 raw_len][u32 lz4_len][lz4]`, unpacked.
fn frame(data: &mut &[u8]) -> Vec<u8> {
    let (lens, rest) = data.split_at(8);
    let raw = u32::from_le_bytes(lens[..4].try_into().unwrap()) as usize;
    let (packed, rest) = rest.split_at(u32::from_le_bytes(lens[4..].try_into().unwrap()) as usize);
    *data = rest;
    lz4_flex::block::decompress(packed, raw).unwrap()
}

fn cache_variants(cache: &Cache) -> BTreeMap<String, Value> {
    let mut variants = BTreeMap::new();
    let paths = fs::read_dir(cache.dir())
        .unwrap()
        .map(|e| e.unwrap().path());
    for bucket in paths.filter(|p| p.is_dir()) {
        for entry in fs::read_dir(bucket).unwrap() {
            let bytes = fs::read(entry.unwrap().path()).unwrap();
            let mut data = bytes.strip_prefix(b"AC28").unwrap();
            // the variants first, then the newest one's unit
            let metas: Vec<Meta> = postcard::from_bytes(&frame(&mut data)).unwrap();
            let tu: atlas_cpp::parse::Tu =
                atlas_cpp::cache::decode_cached_tu(&frame(&mut data)).unwrap();
            let tu = serde_json::to_value(tu).unwrap();
            let unit = tu["file"].as_str().unwrap().to_owned();
            let (_, _, deps, excluded_deps, ..) = &metas[0];
            let variant = json!({"deps": deps, "excluded_deps": excluded_deps, "tu": tu});
            variants.insert(unit, variant);
        }
    }
    variants
}

/// The PCHs the real Clang driver generated, as it recorded them in `log`, and the PCH each
/// compile of a unit (file name, LLVM emission) loaded.
type Compiles = (Vec<String>, BTreeMap<(String, bool), Option<String>>);

fn compiles(log: &Path) -> Compiles {
    let mut generated = Vec::new();
    let mut consumers = BTreeMap::new();
    for entry in fs::read_dir(log).unwrap() {
        let record = fs::read_to_string(entry.unwrap().path()).unwrap();
        let record: Value = serde_json::from_str(record.trim_end().trim_end_matches(',')).unwrap();
        let args = record["arguments"].as_array().unwrap();
        if args
            .iter()
            .any(|a| a == "-xc++-header" || a == "-xc-header")
            && record["output"].is_string()
        {
            generated.push(record["output"].as_str().unwrap().to_owned());
        } else {
            let file = Path::new(record["file"].as_str().unwrap())
                .file_name()
                .unwrap()
                .to_str()
                .unwrap();
            let pch = args
                .windows(2)
                .find(|w| w[0] == "-include-pch")
                .map(|w| w[1].as_str().unwrap().to_owned());
            let ir = args.iter().any(|a| a == "-emit-llvm");
            consumers.insert((file.to_owned(), ir), pch);
        }
    }
    generated.sort();
    (generated, consumers)
}

#[test]
fn shared_pch_preserves_graph_ir_and_cache_dependencies() {
    let dir = std::env::temp_dir().join(format!("atlas-cpp-pch-test-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let files = [
        "main.cc",
        "one.cc",
        "two.cc",
        "guard.cc",
        "minority.cc",
        "second.cc",
        "unmatched.cc",
        "plain.c",
        "peer.c",
        "fast1.cc",
        "fast2.cc",
    ];
    let shared = "/* license\n */ #include <vector>\n#include <string>\n#include <memory>\n#if 0\n#include <absent_in_this_build>\n#endif\n#ifdef assert\nstatic int early_assert() { return 0; }\n#endif\n#include <cassert>\n#include <assert.h>\n";
    fs::create_dir(dir.join("inc")).unwrap();
    fs::write(dir.join("inc/own.hpp"), "#include \"shared.hpp\"\n").unwrap();
    fs::write(
        dir.join("inc/shared.hpp"),
        format!("#ifndef SHARED_HPP\n#define SHARED_HPP\n{shared}#endif // SHARED_HPP\n"),
    )
    .unwrap();
    fs::write(
        dir.join("platform.h"),
        r#"#ifdef _WIN32
#ifdef FD_SETSIZE
static int injected(void) { return 1; }
#define chosen injected
#else
static int ordinary(void) { return 0; }
#define chosen ordinary
#endif
#include <winsock2.h>
#include <windows.h>
#else
static int chosen(void) { return 0; }
#endif
"#,
    )
    .unwrap();
    for (file, source) in files.iter().zip([
        format!("{shared}#include \"adapter.hpp\"\nint leaf(int n) {{ return n+1; }}\nint main() {{ return adapter<leaf>(2); }}\n"),
        "#include \"own.hpp\"\nint one(int (*f)(int)) { return f(1); }\n".into(),
        "#include \"own.hpp\"\nint two(int (*f)(int)) { return f(2); }\n".into(),
        format!("#define TEST_GUARD 1\n{shared}int guarded(int (*f)(int)) {{ return f(TEST_GUARD); }}\n"),
        "#include <cstddef>\n#ifdef assert\nint injected() { return 0; }\n#endif\nint minority(int (*f)(int)) { return f(3); }\n".into(),
        "#include <cstddef>\nint second(int (*f)(int)) { return f(7); }\n".into(),
        "#include <limits>\nint unmatched(int (*f)(int)) { return f(8); }\n".into(),
        "#include \"platform.h\"\nint plain(int (*f)(int)) { return f(chosen()); }\n".into(),
        "#include \"platform.h\"\nint peer(void) { return chosen(); }\n".into(),
        format!("{shared}int fast1(int (*f)(int)) {{ return f(5); }}\n"),
        format!("{shared}int fast2(int (*f)(int)) {{ return f(6); }}\n"),
    ]) {
        fs::write(dir.join(file), source).unwrap();
    }
    fs::write(
        dir.join("adapter.hpp"),
        "template<int (*F)(int)> int adapter(int n) { return F(n); }\n",
    )
    .unwrap();
    let config = Config::from_toml("[cpp]\nexclude = ['adapter.hpp']\n").unwrap();
    let db = dir.join("compile_commands.json");
    let options = Options {
        dir: dir.clone(),
        compile_commands: Some(db.clone()),
        jobs: 1,
        worker: None,
        repo: Repo {
            name: "pch".into(),
            badge: None,
            example: None,
            version: None,
            lang: None,
            library: None,
        },
        commit: BaseCommit {
            sha: "1234567".into(),
            title: None,
            pr: None,
            merged_at: None,
        },
        config: &config,
    };
    let resources = std::process::Command::new("clang++")
        .arg("-print-resource-dir")
        .output()
        .unwrap();
    let resources = std::str::from_utf8(&resources.stdout).unwrap().trim();
    let write_db = |plain: bool, with_resource_dir: bool, log: &Path| {
        let commands: Vec<_> = files
            .iter()
            .enumerate()
            .map(|(idx, file)| {
                let cpp = !file.ends_with(".c");
                let mut args = vec![if cpp { "clang++" } else { "clang" }];
                if cpp {
                    args.extend(["-std=c++17", "-g", "-iquote", "inc"]);
                    if file.starts_with("fast") {
                        args.push("-O2");
                    }
                }
                if with_resource_dir {
                    args.extend(["-resource-dir", resources]);
                }
                let unique = format!("-U_ATLAS_TEST_NO_PCH_{idx}");
                if plain {
                    args.push(&unique);
                }
                args.extend(["-gen-cdb-fragment-path", log.to_str().unwrap(), "-c", file]);
                json!({"directory": dir, "file": file, "arguments": args})
            })
            .collect();
        fs::write(&db, json!(commands).to_string()).unwrap();
    };
    write_db(true, true, &dir.join("plain-log"));
    let baseline = atlas_cpp::build(&options).unwrap();
    assert!(baseline.report.ir_complete, "{:?}", baseline.report);
    assert!(
        baseline
            .atlas
            .base
            .edges
            .iter()
            .any(|e| e.via.as_deref() == Some("mono"))
    );

    let cached = |cache: &Cache| {
        atlas_cpp::build_with(
            &options,
            &Extra {
                cache: Some(cache),
                cmake_build: None,

                ..Extra::default()
            },
        )
        .unwrap()
    };
    let plain_cache = Cache::open(&dir.join("plain-cache")).unwrap();
    cached(&plain_cache);
    let log = dir.join("pch-log");
    write_db(false, true, &log);
    let cache = Cache::open(&dir.join("cache")).unwrap();
    let cold = cached(&cache);
    assert!(cold.report.ir_complete, "{:?}", cold.report);
    assert_eq!(cold.report.cache.as_ref().unwrap().stored, files.len());
    let (generated, consumers) = compiles(&log);
    assert_eq!(generated.len(), 3);
    assert!(generated.iter().all(|pch| !Path::new(pch).exists()));
    for file in &files {
        let expected = match *file {
            "fast1.cc" | "fast2.cc" => Some(&generated[0]),
            "main.cc" | "one.cc" | "two.cc" => Some(&generated[1]),
            "minority.cc" | "second.cc" => Some(&generated[2]),
            _ => None,
        };
        assert_eq!(
            consumers[&(file.to_string(), false)].as_ref(),
            expected,
            "{file}, IR false"
        );
        if file.ends_with(".c") {
            assert!(!consumers.contains_key(&(file.to_string(), true)));
        } else {
            assert_eq!(
                consumers[&(file.to_string(), true)].as_ref(),
                expected,
                "{file}, IR true"
            );
        }
    }
    let warm = cached(&Cache::open(cache.dir()).unwrap());
    assert_eq!(warm.report.cache.as_ref().unwrap().hits, files.len());
    for actual in [&cold, &warm] {
        assert_eq!(json!(actual.atlas), json!(baseline.atlas));
    }
    let actual = cache_variants(&cache);
    let plain = cache_variants(&plain_cache);
    assert_eq!(actual.len(), plain.len());
    for (unit, expected) in plain {
        assert!(actual[&unit] == expected, "{unit} cache variant differs");
    }
    write_db(true, false, &dir.join("default-baseline"));
    let plain = atlas_cpp::build(&options).unwrap();
    write_db(false, false, &dir.join("default-grouped"));
    let grouped = atlas_cpp::build(&options).unwrap();
    assert!(plain.report.ir_complete && grouped.report.ir_complete);
    assert_eq!(json!(plain.atlas), json!(grouped.atlas));
    fs::remove_dir_all(dir).unwrap();
}

const WORKER: &str = "ATLAS_CPP_TEST_WORKER";

/// A parsing process for the builds with `jobs > 1`: this test binary running `worker_process`
/// alone. The test harness writes to stdout before a test starts, so the process answers on
/// stderr and the shell makes that its stdout.
fn worker() -> Command {
    let exe = std::env::current_exe().unwrap();
    let run = "worker_process --exact --ignored -q 2>&1";
    #[cfg(windows)]
    let mut c = {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("cmd");
        c.raw_arg(format!("/d /s /c \"\"{}\" {run} 1>nul\"", exe.display()));
        c
    };
    #[cfg(not(windows))]
    let mut c = {
        let mut c = Command::new("sh");
        c.args(["-c", &format!("exec \"$0\" {run} >/dev/null")])
            .arg(exe);
        c
    };
    c.env(WORKER, "1").env_remove("ATLAS_CPP_PROFILE");
    c
}

#[test]
#[ignore = "the parsing process of the builds with jobs > 1"]
fn worker_process() {
    if std::env::var_os(WORKER).is_none() {
        return;
    }
    // a unit named `crash_here` ends the process before its result, as a crashing parser would
    let (reader, mut writer) = std::io::pipe().unwrap();
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let mut len = [0u8; 4];
        while stdin.read_exact(&mut len).is_ok() {
            let mut frame = vec![0; u32::from_le_bytes(len) as usize];
            stdin.read_exact(&mut frame).unwrap();
            if frame.windows(10).any(|w| w == b"crash_here") {
                std::process::exit(3);
            }
            writer.write_all(&len).unwrap();
            writer.write_all(&frame).unwrap();
        }
    });
    atlas_cpp::worker_lines(std::io::BufReader::new(reader), std::io::stderr()).unwrap();
}

/// A new folder with `files` (path, text) in it.
fn project(name: &str, files: &[(&str, String)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("atlas-cpp-pch-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    for (path, text) in files {
        fs::create_dir_all(dir.join(path).parent().unwrap()).unwrap();
        fs::write(dir.join(path), text).unwrap();
    }
    dir
}

/// Builds each file from its own directory. A unique unused -U keeps plain units separate.
/// The compiles are recorded in `log`.
fn build_units(
    dir: &Path,
    units: &[(&str, &[&str])],
    (plain, jobs, cache): (bool, usize, Option<&Cache>),
    log: &Path,
) -> anyhow::Result<atlas_cpp::Built> {
    let commands: Vec<_> = units
        .iter()
        .enumerate()
        .map(|(idx, (file, more))| {
            let path = dir.join(file);
            let mut args = match more.first().copied() {
                Some("clang" | "g++") => Vec::new(),
                _ => vec!["clang++", "-std=c++17"],
            };
            args.extend_from_slice(more);
            let unique = format!("-U_ATLAS_TEST_NO_PCH_{idx}");
            if plain {
                args.push(&unique);
            }
            args.extend([
                "-gen-cdb-fragment-path",
                log.to_str().unwrap(),
                "-c",
                path.to_str().unwrap(),
            ]);
            json!({"directory": path.parent(), "file": path, "arguments": args})
        })
        .collect();
    let db = dir.join("compile_commands.json");
    fs::write(&db, json!(commands).to_string()).unwrap();
    let config = Config::default();
    let options = Options {
        dir: dir.to_owned(),
        compile_commands: Some(db),
        jobs,
        worker: (jobs > 1).then_some(&worker),
        repo: Repo {
            name: "pch".into(),
            badge: None,
            example: None,
            version: None,
            lang: None,
            library: None,
        },
        commit: BaseCommit {
            sha: "1234567".into(),
            title: None,
            pr: None,
            merged_at: None,
        },
        config: &config,
    };
    let extra = Extra {
        cache,
        cmake_build: None,
        ..Extra::default()
    };
    atlas_cpp::build_with(&options, &extra)
}

fn check_shared(
    dir: &Path,
    units: &[(&str, &[&str])],
    shared: &[&str],
    language: &str,
    suffix: &str,
) -> Value {
    // On Windows the SDK and Clang both ship stddef.h. Check the default graph,
    // then use the same Clang resource headers on both sides for dependency hashes.
    let plain = build_units(dir, units, (true, 1, None), &dir.join("default-plain")).unwrap();
    let actual = build_units(dir, units, (false, 1, None), &dir.join("default-pch")).unwrap();
    assert_eq!(json!(actual.atlas), json!(plain.atlas));
    let resource = atlas_cpp::parse::detect_resource_dir().unwrap();
    let flags: Vec<_> = units
        .iter()
        .map(|(f, args)| {
            let mut args = args.to_vec();
            args.extend(["-resource-dir", resource.to_str().unwrap()]);
            (*f, args)
        })
        .collect();
    let units: Vec<_> = flags
        .iter()
        .map(|(f, args)| (*f, args.as_slice()))
        .collect();
    let plain_cache = Cache::open(&dir.join("plain-cache")).unwrap();
    let cache = Cache::open(&dir.join("cache")).unwrap();
    let plain_log = dir.join("plain-log");
    let log = dir.join("log");
    let plain = build_units(dir, &units, (true, 1, Some(&plain_cache)), &plain_log).unwrap();
    let actual = build_units(dir, &units, (false, 2, Some(&cache)), &log).unwrap();
    assert!(compiles(&plain_log).0.is_empty());
    assert_eq!(actual.report.cache.as_ref().unwrap().stored, units.len());
    assert_eq!(json!(actual.atlas), json!(plain.atlas));
    let variants = cache_variants(&cache);
    assert_eq!(variants, cache_variants(&plain_cache));
    let (generated, consumers) = compiles(&log);
    assert_eq!(generated.len(), 1, "{generated:?}");
    assert!(generated[0].ends_with(suffix));
    assert!(fs::read_dir(log).unwrap().any(|entry| {
        let record = fs::read_to_string(entry.unwrap().path()).unwrap();
        record.contains(language) && record.contains(suffix)
    }));
    for (file, _) in &units {
        let name = Path::new(file).file_name().unwrap().to_str().unwrap();
        assert_eq!(
            consumers[&(name.to_owned(), false)].as_ref(),
            shared.contains(file).then_some(&generated[0]),
            "{file}"
        );
    }
    fs::remove_dir_all(dir).unwrap();
    json!(variants)
}

#[test]
fn cpp_driver_c_and_cc_share_pch_across_subdirs() {
    let files = [
        (
            "sub_a/a.c",
            "#include <cstddef>\nint a() { return sizeof(nullptr); }\n".into(),
        ),
        (
            "sub_b/b.cc",
            "#include <cstddef>\nint b() { return sizeof(nullptr); }\n".into(),
        ),
    ];
    let dir = project("cpp-driver", &files);
    let args: &[&str] = &["g++", "-std=c++17", "-I", dir.to_str().unwrap()];
    let units = files.each_ref().map(|(f, _)| (*f, args));
    check_shared(
        &dir,
        &units,
        &["sub_a/a.c", "sub_b/b.cc"],
        "-xc++-header",
        "_0.pch",
    );
}

#[test]
fn c_units_share_system_pch() {
    let files = [
        (
            "a.c",
            "#include <stddef.h>\nsize_t a(void) { return 1; }\n".into(),
        ),
        (
            "b.c",
            "#include <stddef.h>\nsize_t b(void) { return 2; }\n".into(),
        ),
    ];
    let dir = project("pure-c", &files);
    let res_flag =
        atlas_cpp::parse::detect_resource_dir().map(|d| format!("-resource-dir={}", d.display()));
    let mut args = vec!["clang", "-std=c11"];
    if let Some(flag) = res_flag.as_deref() {
        args.push(flag);
    }
    check_shared(
        &dir,
        &[("a.c", &args), ("b.c", &args)],
        &["a.c", "b.c"],
        "-xc-header",
        "_0.pch",
    );
}

#[test]
fn verbatim_leading_prefix_pch_and_negative_guards() {
    let common = r#"#ifndef COMMON_H
#define COMMON_H
#ifndef B
#define B primary
#endif
static int primary() { return 1; }
static int alt() { return 2; }
static int chosen() { return B(); }
#endif // COMMON_H
"#;
    let positive = |name| {
        format!(
            "/* license\n */ #include \"common.h\"\n#include \"detail.h\"\n#include \"repeat.h\"\nint {name}() {{ return detail() + repeated(); }}\n"
        )
    };
    let files = [
        ("inc/common.h", common.into()),
        ("inc/detail.h", "#pragma once\nstatic int detail() { return chosen(); }\n".into()),
        ("inc/repeat.h", "/* #pragma once */\nstatic int repeated() { return 3; }\n".into()),
        ("a.cc", positive("a")),
        ("b.cc", positive("b")),
        ("c.cc", positive("c")),
        ("macro.cc", "#define B alt\n#define WIN32_LEAN_AND_MEAN\n#define FD_SETSIZE 128\n#include \"common.h\"\nint macro() { return chosen(); }\n".into()),
        ("linkage.cc", "extern \"C\" {\n#include \"common.h\"\n}\nint linkage() { return chosen(); }\n".into()),
        ("unguarded.cc", "#include \"repeat.h\"\nint plain() { return repeated(); }\n".into()),
    ];
    let dir = project("prefix", &files);
    let args: &[&str] = &["-Iinc"];
    let units: Vec<_> = files[3..].iter().map(|(f, _)| (*f, args)).collect();
    let variants = check_shared(
        &dir,
        &units,
        &["a.cc", "b.cc", "c.cc"],
        "-xc++-header",
        "_p.pch",
    );
    assert!(variants["a.cc"]["deps"].to_string().contains("common.h"));
    assert!(variants["macro.cc"]["tu"].to_string().contains("alt"));
}

#[test]
fn repo_isystem_header_not_marked_external_only() {
    let files = [
        (
            "inc/real.hpp",
            "#pragma once\ninline int secret() { return 42; }\n".into(),
        ),
        (
            "a.cc",
            "#include <real.hpp>\nint a() { return secret(); }\n".into(),
        ),
        (
            "b.cc",
            "#include <real.hpp>\nint b() { return secret(); }\n".into(),
        ),
    ];
    let dir = project("isystem", &files);
    let args: &[&str] = &["-isystem", "inc"];
    let variants = check_shared(
        &dir,
        &[("a.cc", args), ("b.cc", args)],
        &["a.cc", "b.cc"],
        "-xc++-header",
        "_0.pch",
    );
    assert!(variants["a.cc"]["tu"].to_string().contains("secret"));
    assert!(variants["b.cc"]["deps"].to_string().contains("real.hpp"));
}

/// Review P0: a group's second PCH serves units only after its first one does. Here the first
/// (`<project.hpp>`, found with -I) is refused for exposing a project header, so the group's
/// units are parsed without PCHs: none loads a second one (`<switch.hpp>`) whose macro would
/// change what `s1.cc` and `s2.cc` define, and the processes give a build without PCHs.
#[test]
fn processes_wait_for_the_first_pch_of_a_group() {
    let switch = |n| {
        format!(
            "#ifdef FEATURE_FLAG\nint injected_{n}() {{ return 1; }}\n#else\nint ordinary_{n}() {{ return 0; }}\n#endif\n#include <switch.hpp>\n"
        )
    };
    let project_unit = |n| format!("#include <project.hpp>\nint p{n}() {{ return project(); }}\n");
    let mut files = vec![
        (
            "proj/project.hpp",
            "inline int project() { return 1; }\n".to_owned(),
        ),
        ("sys/switch.hpp", "#define FEATURE_FLAG 1\n".to_owned()),
        ("s1.cc", switch(1)),
        ("s2.cc", switch(2)),
    ];
    let names = ["p1.cc", "p2.cc", "p3.cc", "p4.cc"];
    files.extend(names.iter().zip(1..).map(|(&f, n)| (f, project_unit(n))));
    let dir = project("passes", &files);
    let args: &[&str] = &["-I", "proj", "-isystem", "sys"];
    let units: Vec<_> = files[2..].iter().map(|(f, _)| (*f, args)).collect();
    let plain = build_units(&dir, &units, (true, 1, None), &dir.join("plain-log")).unwrap();
    let log = dir.join("log");
    let actual = build_units(&dir, &units, (false, 2, None), &log).unwrap();
    assert_eq!(json!(actual.atlas), json!(plain.atlas));
    let atlas = json!(actual.atlas).to_string();
    assert!(atlas.contains("ordinary_1") && !atlas.contains("injected_1"));
    let (generated, consumers) = compiles(&log);
    // the first PCH was built and refused; the second was not built
    assert!(!generated.is_empty());
    assert!(
        generated.iter().all(|pch| pch.ends_with("_0.pch")),
        "{generated:?}"
    );
    assert!(consumers.values().all(Option::is_none), "{consumers:?}");
    fs::remove_dir_all(dir).unwrap();
}

/// A process parses units with a PCH and units without one in turn: `c.cc` has the group's
/// command but not its headers, so it joins the queue after the units of the group's PCH (and
/// `d.cc`, in no group, before them). Each unit's includes and cache entry are those of the same
/// build in this process.
#[test]
fn processes_keep_each_units_includes() {
    let unit = |name: &str, headers: &[&str]| {
        let mut text: String = headers
            .iter()
            .map(|h| format!("#include <{h}>\n"))
            .collect();
        text.push_str(&format!("int {name}(int (*f)(int)) {{ return f(1); }}\n"));
        (format!("{name}.cc"), text)
    };
    let files = [
        unit("a", &["vector", "string"]),
        unit("b", &["vector", "string"]),
        unit("c", &["limits"]),
        unit("d", &["map"]),
    ];
    let files: Vec<_> = files.iter().map(|(f, t)| (f.as_str(), t.clone())).collect();
    let dir = project("turns", &files);
    let units: [(&str, &[&str]); 4] = [
        ("a.cc", &[]),
        ("b.cc", &[]),
        ("c.cc", &[]),
        ("d.cc", &["-O1"]),
    ];
    let here_cache = Cache::open(&dir.join("here-cache")).unwrap();
    let here = (false, 1, Some(&here_cache));
    let here = build_units(&dir, &units, here, &dir.join("here-log")).unwrap();
    let cache = Cache::open(&dir.join("cache")).unwrap();
    let log = dir.join("log");
    let actual = build_units(&dir, &units, (false, 2, Some(&cache)), &log).unwrap();
    assert_eq!(actual.report.cache.as_ref().unwrap().stored, units.len());
    assert_eq!(json!(actual.atlas), json!(here.atlas));
    let (actual, here) = (cache_variants(&cache), cache_variants(&here_cache));
    assert_eq!(actual.len(), here.len());
    for (unit, expected) in here {
        assert!(actual[&unit] == expected, "{unit} cache variant differs");
    }
    let (generated, consumers) = compiles(&log);
    assert_eq!(generated.len(), 1);
    for ((file, _), pch) in consumers {
        let shared = matches!(file.as_str(), "a.cc" | "b.cc");
        assert_eq!(pch.as_ref(), shared.then_some(&generated[0]), "{file}");
    }
    fs::remove_dir_all(dir).unwrap();
}

/// A process that ends without its result fails that unit alone: the units waiting while their
/// group's PCH builds are parsed, the failure is not stored, and the PCHs' folder goes with the
/// build.
#[test]
fn a_failed_process_fails_its_unit_alone() {
    let heavy = "#include <regex>\n#include <iostream>\n#include <functional>\n#include <map>\n";
    let files = [
        ("crash_here.cc", "int crash() { return 0; }\n".to_owned()),
        ("g1.cc", format!("{heavy}int g1() {{ return 1; }}\n")),
        ("g2.cc", format!("{heavy}int g2() {{ return 2; }}\n")),
    ];
    let dir = project("stop", &files);
    let units: [(&str, &[&str]); 3] = [
        ("crash_here.cc", &["-DCRASH"]),
        ("g1.cc", &[]),
        ("g2.cc", &[]),
    ];
    let log = dir.join("log");
    // a build that never ends fails the test instead of holding it
    let (tx, rx) = std::sync::mpsc::channel();
    let (d, l) = (dir.clone(), log.clone());
    std::thread::spawn(move || {
        let cache = Cache::open(&d.join("cache")).unwrap();
        let built =
            [(); 2].map(|()| build_units(&d, &units, (false, 2, Some(&cache)), &l).unwrap());
        let _ = tx.send(built);
    });
    let [cold, warm] = rx
        .recv_timeout(Duration::from_secs(120))
        .expect("the builds end");
    for (built, counts) in [(&cold, (0, 3, 2)), (&warm, (2, 1, 0))] {
        let failed = &built.report.failed_units;
        assert_eq!(failed.len(), 1, "{failed:?}");
        assert!(failed[0].starts_with("crash_here.cc: worker failed ("));
        assert!(failed[0].contains("3)"), "its exit code: {failed:?}");
        let names: Vec<_> = (built.atlas.base.functions.iter())
            .map(|f| f.name.as_str())
            .collect();
        assert!(names.contains(&"g1") && names.contains(&"g2") && !names.contains(&"crash"));
        let stats = built.report.cache.as_ref().unwrap();
        assert_eq!((stats.hits, stats.parsed, stats.stored), counts);
    }
    let (generated, _) = compiles(&log);
    assert!(generated.iter().all(|pch| !Path::new(pch).exists()));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn recursive_prefix_pch_preserves_atlas_and_cache_variants() {
    let files = [
        (
            "inc/common.h",
            "#pragma once\nstatic inline int helper(int x) { return x + 1; }\n".into(),
        ),
        (
            "inc/a.h",
            "#ifndef A_H\n#define A_H\n#include \"common.h\"\nint fn_a(void);\n#endif\n".into(),
        ),
        (
            "inc/b.h",
            "#pragma once\n#include \"common.h\"\nint fn_b(void);\n".into(),
        ),
        (
            "inc/dirty.h",
            "#pragma once\nstatic int prior = 1;\n#include \"common.h\"\n".into(),
        ),
        (
            "a.c",
            "#include \"a.h\"\nint fn_a(void) { return helper(1); }\n".into(),
        ),
        (
            "b.c",
            "#include \"b.h\"\nint fn_b(void) { return helper(2); }\n".into(),
        ),
        (
            "c.c",
            "#include \"common.h\"\nint fn_c(void) { return helper(3); }\n".into(),
        ),
        (
            "dirty.c",
            "#include \"dirty.h\"\nint fn_d(void) { return helper(prior); }\n".into(),
        ),
    ];
    let dir = project("rec-prefix", &files);
    let args: &[&str] = &["clang", "-std=c11", "-Iinc"];
    let units: Vec<_> = files[4..].iter().map(|(f, _)| (*f, args)).collect();
    let variants = check_shared(&dir, &units, &["a.c", "b.c", "c.c"], "-xc-header", "_p.pch");
    assert!(variants["a.c"]["deps"].to_string().contains("common.h"));
}

#[test]
fn project_pch_preserves_mono_ir_through_inline_and_template_functions() {
    let files = [
        (
            "inc/hdr.hpp",
            "#pragma once\n\
            inline int leaf(int x) { return x + 1; }\n\
            template <class T> inline T id(T x) { return leaf(x); }\n\
            inline int foo(int x) { return id(x); }\n"
                .into(),
        ),
        (
            "a.cc",
            "#include \"hdr.hpp\"\n\
            template <class F> int indirect_call(F fn, int x) { return fn(x); }\n\
            int here_a(int x) { return indirect_call([](int v) { return foo(v); }, x); }\n"
                .into(),
        ),
        (
            "b.cc",
            "#include \"hdr.hpp\"\n\
            template <class F> int indirect_call(F fn, int x) { return fn(x); }\n\
            int here_b(int x) { return indirect_call([](int v) { return foo(v); }, x); }\n"
                .into(),
        ),
    ];
    let dir = project("pch-ir", &files);
    let args: &[&str] = &["-Iinc"];
    let units: Vec<_> = files[1..].iter().map(|(f, _)| (*f, args)).collect();
    check_shared(&dir, &units, &["a.cc", "b.cc"], "-xc++-header", "_p.pch");
}

#[test]
fn fast_pch_cluster_builds_isolates_cache_and_retries_errored_consumer() {
    let pad = "// ".to_owned() + &"z".repeat(70 * 1024) + "\n";
    let files = [
        (
            "inc/core.hpp",
            format!("#pragma once\n{pad}struct CoreType {{ int x; }};\ninline int core_val() {{ return 7; }}\n"),
        ),
        (
            "inc/pre.hpp",
            "#pragma once\n\
            struct CoreType;\n\
            template <class T, int = sizeof(T)> constexpr bool is_complete(int) { return true; }\n\
            template <class T> constexpr bool is_complete(...) { return false; }\n\
            static_assert(!is_complete<CoreType>(0), \"order check\");\n\
            inline int only_err() { return 4; }\n"
                .into(),
        ),
        ("inc/a.hpp", "#pragma once\ninline int only_a() { return 1; }\n".into()),
        ("inc/b.hpp", "#pragma once\ninline int only_b() { return 2; }\n".into()),
        ("inc/c.hpp", "#pragma once\ninline int only_c() { return 3; }\n".into()),
        (
            "a.cc",
            "#include \"a.hpp\"\n#include \"core.hpp\"\nint fa() { return only_a() + core_val(); }\n"
                .into(),
        ),
        (
            "b.cc",
            "#include \"b.hpp\"\n#include \"core.hpp\"\nint fb() { return only_b() + core_val(); }\n"
                .into(),
        ),
        (
            "c.cc",
            "#include \"c.hpp\"\n#include \"core.hpp\"\nint fc() { return only_c() + core_val(); }\n"
                .into(),
        ),
        (
            "err.cc",
            "#include \"pre.hpp\"\n#include \"core.hpp\"\nint ferr() { return only_err() + core_val(); }\n"
                .into(),
        ),
    ];
    let dir = project("fast-cluster", &files);
    let log = dir.join("fast-log");
    fs::create_dir(&log).unwrap();
    let cc = dir.join("compile_commands.json");
    let entries: Vec<_> = ["a.cc", "b.cc", "c.cc", "err.cc"]
        .into_iter()
        .map(|f| {
            json!({
                "directory": dir.to_str().unwrap(),
                "file": dir.join(f).to_str().unwrap(),
                "arguments": [
                    "clang++", "-std=c++17", "-Iinc",
                    "-gen-cdb-fragment-path", log.to_str().unwrap(),
                    "-c", f
                ]
            })
        })
        .collect();
    fs::write(&cc, serde_json::to_string(&entries).unwrap()).unwrap();
    let config = Config::default();
    let opts = Options {
        dir: dir.clone(),
        compile_commands: Some(cc),
        jobs: 2,
        worker: Some(&worker),
        repo: Repo {
            name: "fast-cluster".into(),
            badge: None,
            example: None,
            version: None,
            lang: None,
            library: None,
        },
        commit: BaseCommit {
            sha: "1234567".into(),
            title: None,
            pr: None,
            merged_at: None,
        },
        config: &config,
    };
    let shared_cache = Cache::open(&dir.join("shared-cache")).unwrap();
    let plain = atlas_cpp::build_with(
        &opts,
        &Extra {
            cache: Some(&shared_cache),
            ..Extra::default()
        },
    )
    .unwrap();
    // Clear log before --fast-pch run so compile fragments reflect only --fast-pch.
    fs::remove_dir_all(&log).unwrap();
    fs::create_dir(&log).unwrap();
    let fast = atlas_cpp::build_with(
        &opts,
        &Extra {
            cache: Some(&shared_cache),
            fast_pch: true,
            ..Extra::default()
        },
    )
    .unwrap();
    assert_eq!(fast.report.units_with_errors, 0);
    assert_eq!(json!(fast.atlas), json!(plain.atlas));
    // Verify cluster PCH (_c0.pch) was built and err.cc retried cleanly without PCH.
    let (generated, _) = compiles(&log);
    assert!(
        generated.iter().any(|p| p.ends_with("_c0.pch")),
        "expected cluster PCH _c0.pch, got {generated:?}"
    );
    let mut err_with_pch = false;
    let mut err_without_pch = false;
    for entry in fs::read_dir(&log).unwrap() {
        let raw = fs::read_to_string(entry.unwrap().path()).unwrap();
        let rec: Value = serde_json::from_str(raw.trim_end().trim_end_matches(',')).unwrap();
        let args = rec["arguments"].as_array().unwrap();
        if rec["file"].as_str().is_some_and(|f| f.ends_with("err.cc"))
            && !args.iter().any(|a| a == "-emit-llvm")
        {
            if args.iter().any(|a| a == "-include-pch") {
                err_with_pch = true;
            } else {
                err_without_pch = true;
            }
        }
    }
    assert!(
        err_with_pch && err_without_pch,
        "expected err.cc to fail under cluster PCH and retry plain: with={err_with_pch}, without={err_without_pch}"
    );
    // Cache keys for default and --fast-pch are isolated (0 hits on first --fast-pch run).
    assert_eq!(fast.report.cache.as_ref().unwrap().hits, 0);
    assert_eq!(fast.report.cache.as_ref().unwrap().stored, 4);
    // Second --fast-pch run hits all 4 cached entries.
    let fast_warm = atlas_cpp::build_with(
        &opts,
        &Extra {
            cache: Some(&shared_cache),
            fast_pch: true,
            ..Extra::default()
        },
    )
    .unwrap();
    assert_eq!(fast_warm.report.cache.as_ref().unwrap().hits, 4);
    assert_eq!(json!(fast_warm.atlas), json!(fast.atlas));
    fs::remove_dir_all(dir).unwrap();
}

/// Builds `files` of `dir`, each compiled there with `flags`.
fn build_flat(
    dir: &Path,
    (files, flags): (&[&str], &[&str]),
    config: &Config,
    extra: &Extra,
) -> atlas_cpp::Built {
    let entry = |file: &&str| {
        let args = [&["clang++", "-std=c++17"], flags, &["-c", *file]].concat();
        json!({"directory": dir, "file": file, "arguments": args})
    };
    let db = dir.join("compile_commands.json");
    let entries: Vec<_> = files.iter().map(entry).collect();
    fs::write(&db, json!(entries).to_string()).unwrap();
    let options = Options {
        dir: dir.to_owned(),
        compile_commands: Some(db),
        jobs: 1,
        worker: None,
        repo: Repo {
            name: "flat".into(),
            badge: None,
            example: None,
            version: None,
            lang: None,
            library: None,
        },
        commit: BaseCommit {
            sha: "1234567".into(),
            title: None,
            pr: None,
            merged_at: None,
        },
        config,
    };
    atlas_cpp::build_with(&options, extra).unwrap()
}

/// Whether `from` calls `to`, by the ends of their ids.
fn calls(built: &atlas_cpp::Built, from: &str, to: &str) -> bool {
    let mut edges = built.atlas.base.edges.iter();
    edges.any(|e| e.from.ends_with(from) && e.to.ends_with(to))
}

/// A header `CPATH` alone finds sets the macro a shared header tests: the cluster PCH reads both.
/// This process runs itself with the variable set.
#[test]
fn fast_pch_calls_what_a_cpath_header_picks() {
    const NAME: &str = "fast_pch_calls_what_a_cpath_header_picks";
    let Some(dir) = std::env::var_os("ATLAS_CPP_TEST_CPATH").map(PathBuf::from) else {
        let pad = "// ".to_owned() + &"z".repeat(70 * 1024) + "\n";
        let mut files = vec![
            (
                "env/flags.h".to_owned(),
                "#pragma once\n#define __PROJECT_FLAG 1\n".to_owned(),
            ),
            (
                "inc/api.hpp".to_owned(),
                format!(
                    "#pragma once\n{pad}inline int picked_real() {{ return 1; }}\ninline int picked_fake() {{ return 2; }}\n#ifdef __PROJECT_FLAG\ninline int pick() {{ return picked_real(); }}\n#else\ninline int pick() {{ return picked_fake(); }}\n#endif\n"
                ),
            ),
        ];
        for i in 0..4 {
            // a header of its own first: the units share no leading includes
            files.push((
                format!("inc/own{i}.hpp"),
                format!("#pragma once\nint own{i}();\n"),
            ));
            files.push((
                format!("u{i}.cc"),
                format!("#include \"own{i}.hpp\"\n#include <flags.h>\n#include \"api.hpp\"\nint use{i}() {{ return pick(); }}\n"),
            ));
        }
        let files: Vec<_> = files.iter().map(|(p, t)| (p.as_str(), t.clone())).collect();
        let dir = project("cpath", &files);
        let ran = Command::new(std::env::current_exe().unwrap())
            .args([NAME, "--exact", "--nocapture"])
            .env("ATLAS_CPP_TEST_CPATH", &dir)
            .env("CPATH", dir.join("env"))
            .output()
            .unwrap();
        let text = [ran.stdout, ran.stderr].map(|b| String::from_utf8_lossy(&b).into_owned());
        assert!(ran.status.success(), "{}{}", text[0], text[1]);
        fs::remove_dir_all(dir).unwrap();
        return;
    };
    let units: &[&str] = &["u0.cc", "u1.cc", "u2.cc", "u3.cc"];
    let log = dir.join("log");
    fs::create_dir(&log).unwrap();
    let flags = ["-Iinc", "-gen-cdb-fragment-path", log.to_str().unwrap()];
    let build = |fast_pch| {
        let extra = Extra {
            fast_pch,
            ..Extra::default()
        };
        build_flat(&dir, (units, &flags), &Config::default(), &extra)
    };
    let plain = build(false);
    fs::remove_dir_all(&log).unwrap();
    fs::create_dir(&log).unwrap();
    let fast = build(true);
    let (generated, _) = compiles(&log);
    assert!(
        generated.iter().any(|p| p.ends_with("_c0.pch")),
        "{generated:?}"
    );
    assert_eq!(
        plain.report.units_with_errors, 0,
        "{:?}",
        plain.report.errors
    );
    assert!(calls(&plain, "::pick", "::picked_real"));
    assert_eq!(json!(fast.atlas), json!(plain.atlas));
}

/// A header added to a folder searched before the one that has it: neither the units' stored
/// results nor the stored PCH that read the other one are used.
#[test]
fn a_header_added_earlier_in_the_search_order_is_read() {
    let which = |name: &str| {
        format!(
            "#pragma once\ninline int {name}() {{ return 1; }}\ninline int which() {{ return {name}(); }}\n"
        )
    };
    let unit = |n: &str, more: &str| {
        format!("#include \"which.h\"\n{more}int use_{n}() {{ return which(); }}\n")
    };
    let dir = project(
        "shadow",
        &[
            ("late/which.h", which("from_late")),
            ("a.cc", unit("a", "")),
            ("b.cc", unit("b", "")),
        ],
    );
    let build = |cache: &str| {
        let cache = Cache::open(&dir.join(cache)).unwrap();
        let extra = Extra {
            cache: Some(&cache),
            ..Extra::default()
        };
        let flags = ["-Iearly", "-Ilate"];
        build_flat(
            &dir,
            (&["a.cc", "b.cc"], &flags),
            &Config::default(),
            &extra,
        )
    };
    let hits = |b: &atlas_cpp::Built| b.report.cache.as_ref().unwrap().hits;
    let stored = |cache: &str| {
        fs::read_dir(dir.join(format!("{cache}-pch")))
            .unwrap()
            .count()
    };
    for cache in ["units", "pchs"] {
        assert!(calls(&build(cache), "::which", "::from_late"));
        assert!(stored(cache) > 0, "a stored PCH");
        assert_eq!(hits(&build(cache)), 2);
    }
    // what is searched later changes nothing
    fs::create_dir(dir.join("early")).unwrap();
    fs::write(dir.join("early/other.h"), "").unwrap();
    assert_eq!(hits(&build("units")), 2);

    fs::write(dir.join("early/which.h"), which("from_early")).unwrap();
    let units = build("units");
    assert_eq!(hits(&units), 0);
    assert!(calls(&units, "::which", "::from_early"));
    // the units parse again whatever their results say: the PCH alone decides
    for n in ["a", "b"] {
        let text = unit(n, "// edited\n");
        fs::write(dir.join(format!("{n}.cc")), text).unwrap();
    }
    let pchs = build("pchs");
    assert!(calls(&pchs, "::which", "::from_early"));
    assert!(!calls(&pchs, "::which", "::from_late"));
    fs::remove_dir_all(dir).unwrap();
}

/// `exclude` of an `--include-root`'s files is part of what a stored result holds for.
#[test]
fn excluding_an_include_root_parses_its_units_again() {
    let dir = project(
        "ext-exclude",
        &[
            (
                "ext/ext.h",
                "#pragma once\ninline int ext_fn() { return 1; }\n".into(),
            ),
            (
                "repo/a.cc",
                "#include <ext.h>\nint main() { return ext_fn(); }\n".into(),
            ),
        ],
    );
    let (repo, ext) = (dir.join("repo"), dir.join("ext"));
    let cache = Cache::open(&dir.join("cache")).unwrap();
    let build = |exclude: &str| {
        let config = Config::from_toml(&format!("[cpp]\nexclude = [{exclude}]\n")).unwrap();
        let extra = Extra {
            cache: Some(&cache),
            include_roots: vec![format!("ext={}", ext.display())],
            ..Extra::default()
        };
        let built = build_flat(&repo, (&["a.cc"], &["-I../ext"]), &config, &extra);
        let shown = (built.atlas.base.functions.iter()).any(|f| f.file == "@ext/ext.h");
        (built.report.cache.unwrap().hits, shown)
    };
    assert_eq!(build(""), (0, true));
    assert_eq!(build("'tools/'"), (1, true), "an unrelated exclude");
    assert_eq!(build("'@ext/'"), (0, false));
    assert_eq!(build("'@ext/', 'tools/'"), (1, false));
    assert_eq!(build(""), (1, true));
    fs::remove_dir_all(dir).unwrap();
}

/// A macro-expanded quoted include (`#include F`) searches the including file's own folder first:
/// adding a shadowing header beside the includer must invalidate both TU and persistent PCH caches.
#[test]
fn macro_quoted_include_shadow_invalidates_tu_and_pch_caches() {
    let which = |callee: &str| {
        format!(
            "#pragma once\ninline void {callee}() {{}}\ninline void which() {{ {callee}(); }}\n"
        )
    };
    let unit = |name: &str, extra: &str| {
        format!("{extra}#include \"wrap.h\"\nint {name}() {{ which(); return 0; }}\n")
    };
    let dir = project(
        "macro-shadow",
        &[
            ("late/which.h", which("from_late")),
            (
                "inc/wrap.h",
                "#pragma once\n#define F \"which.h\"\n#include F\n".into(),
            ),
            ("a.cc", unit("a", "")),
            ("b.cc", unit("b", "")),
        ],
    );
    let build = |cache: &str| {
        let cache = Cache::open(&dir.join(cache)).unwrap();
        let extra = Extra {
            cache: Some(&cache),
            ..Extra::default()
        };
        let flags = ["-Ilate", "-Iinc"];
        build_flat(
            &dir,
            (&["a.cc", "b.cc"], &flags),
            &Config::default(),
            &extra,
        )
    };
    let hits = |b: &atlas_cpp::Built| b.report.cache.as_ref().unwrap().hits;
    for cache in ["units", "pchs"] {
        assert!(calls(&build(cache), "::which", "::from_late"));
        assert_eq!(hits(&build(cache)), 2);
    }
    fs::write(dir.join("inc/which.h"), which("from_inc")).unwrap();
    let units = build("units");
    assert_eq!(hits(&units), 0);
    assert!(calls(&units, "::which", "::from_inc"));
    for n in ["a", "b"] {
        fs::write(dir.join(format!("{n}.cc")), unit(n, "// edited\n")).unwrap();
    }
    let pchs = build("pchs");
    assert!(calls(&pchs, "::which", "::from_inc"));
    assert!(!calls(&pchs, "::which", "::from_late"));

    // Indented computed include resolving to a default compiler system header (`iso646.h`)
    // must also invalidate both TU and persistent PCH caches when shadowed beside the includer.
    let sys_dir = project(
        "macro-sys-shadow",
        &[
            (
                "inc/wrap.h",
                "#pragma once\n#define SYS_F \"iso646.h\"\n  #include SYS_F\ninline void wrap_call() {}\n".into(),
            ),
            (
                "a.cc",
                "#include \"wrap.h\"\nint a() { wrap_call(); return 0; }\n".into(),
            ),
            (
                "b.cc",
                "#include \"wrap.h\"\nint b() { wrap_call(); return 0; }\n".into(),
            ),
        ],
    );
    let build_sys = |cache: &str| {
        let cache = Cache::open(&sys_dir.join(cache)).unwrap();
        let extra = Extra {
            cache: Some(&cache),
            ..Extra::default()
        };
        build_flat(
            &sys_dir,
            (&["a.cc", "b.cc"], &["-Iearly", "-Iinc"]),
            &Config::default(),
            &extra,
        )
    };
    fs::create_dir(sys_dir.join("early")).unwrap();
    for cache in ["units", "pchs", "early-units", "early-pchs"] {
        let cold = build_sys(cache);
        assert!(
            !cold
                .atlas
                .base
                .functions
                .iter()
                .any(|f| f.name == "shadowed_iso646")
        );
        assert_eq!(hits(&build_sys(cache)), 2);
    }
    // Adding `early/iso646.h` (before `inc` in `-I` search order) must also invalidate both.
    fs::write(
        sys_dir.join("early/iso646.h"),
        "#pragma once\ninline void shadowed_iso646() {}\n",
    )
    .unwrap();
    let early_units = build_sys("early-units");
    assert_eq!(hits(&early_units), 0);
    assert!(
        early_units
            .atlas
            .base
            .functions
            .iter()
            .any(|f| f.name == "shadowed_iso646")
    );
    fs::remove_file(sys_dir.join("early/iso646.h")).unwrap();
    // Adding `inc/iso646.h` beside the includer must invalidate both TU and persistent PCH caches.
    fs::write(
        sys_dir.join("inc/iso646.h"),
        "#pragma once\ninline void shadowed_iso646() {}\n",
    )
    .unwrap();
    let units = build_sys("units");
    assert_eq!(hits(&units), 0);
    assert!(
        units
            .atlas
            .base
            .functions
            .iter()
            .any(|f| f.name == "shadowed_iso646")
    );
    for n in ["a", "b"] {
        fs::write(
            sys_dir.join(format!("{n}.cc")),
            format!("// edited\n#include \"wrap.h\"\nint {n}() {{ wrap_call(); return 0; }}\n"),
        )
        .unwrap();
    }
    let pchs = build_sys("pchs");
    assert!(
        pchs.atlas
            .base
            .functions
            .iter()
            .any(|f| f.name == "shadowed_iso646")
    );
    fs::remove_dir_all(sys_dir).unwrap();
    fs::remove_dir_all(dir).unwrap();
}
