use atlas_common::config::Config;
use atlas_cpp::{Extra, Options, cache::Cache};
use atlas_model::schema::{BaseCommit, Repo};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::{collections::BTreeMap, fs, process::Command, time::Duration};

fn cache_variants(cache: &Cache) -> BTreeMap<String, Value> {
    let mut variants = BTreeMap::new();
    for bucket in fs::read_dir(cache.dir()).unwrap() {
        for entry in fs::read_dir(bucket.unwrap().path()).unwrap() {
            let file = fs::File::open(entry.unwrap().path()).unwrap();
            let mut data = String::new();
            flate2::read::GzDecoder::new(file)
                .read_to_string(&mut data)
                .unwrap();
            let entry: Value = serde_json::from_str(&data).unwrap();
            let mut variant = entry["variants"][0].clone();
            let tu: Value = serde_json::from_str(variant["tu"].as_str().unwrap()).unwrap();
            let unit = tu["file"].as_str().unwrap().to_owned();
            variant["tu"] = tu;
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
        if args.iter().any(|a| a == "-xc++-header") && record["output"].is_string() {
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
    let write_db = |explicit_language: bool, with_resource_dir: bool, log: &Path| {
        let commands: Vec<_> = files
            .iter()
            .map(|file| {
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
                if explicit_language {
                    args.extend(["-x", if cpp { "c++" } else { "c" }]);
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
        for line in std::io::stdin().lines() {
            let line = line.unwrap();
            if line.contains("crash_here") {
                std::process::exit(3);
            }
            writeln!(writer, "{line}").unwrap();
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

/// Builds `units` of `dir` (file, more arguments), each compiled as `clang++ -std=c++17 ...`:
/// with `-x c++` when `plain`, so that none shares a PCH; in `jobs` processes when `jobs > 1`.
/// The compiles are recorded in `log`.
fn build_units(
    dir: &Path,
    units: &[(&str, &[&str])],
    (plain, jobs, cache): (bool, usize, Option<&Cache>),
    log: &Path,
) -> anyhow::Result<atlas_cpp::Built> {
    let commands: Vec<_> = units
        .iter()
        .map(|(file, more)| {
            let mut args = vec!["clang++", "-std=c++17"];
            args.extend_from_slice(more);
            if plain {
                args.extend(["-x", "c++"]);
            }
            args.extend(["-gen-cdb-fragment-path", log.to_str().unwrap(), "-c", file]);
            json!({"directory": dir, "file": file, "arguments": args})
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

/// A process that ends without its result stops the others, also one waiting while a group's
/// PCH builds, and the build returns that process's error; the PCHs' folder goes with the build.
#[test]
fn a_failed_process_stops_the_waiting_ones() {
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
    std::thread::spawn(move || tx.send(build_units(&d, &units, (false, 2, None), &l).map(|_| ())));
    let error = rx
        .recv_timeout(Duration::from_secs(120))
        .expect("the build ends")
        .unwrap_err();
    assert!(format!("{error:#}").contains("crash_here.cc"), "{error:#}");
    let (generated, _) = compiles(&log);
    assert!(generated.iter().all(|pch| !Path::new(pch).exists()));
    fs::remove_dir_all(dir).unwrap();
}
