use atlas_cpp::{Extra, Options, cache::Cache};
use atlas_extract::config::Config;
use atlas_model::schema::{BaseCommit, Repo};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, io::Read, path::Path};

fn dependencies(cache: &Cache) -> BTreeMap<String, Value> {
    let mut deps = BTreeMap::new();
    for bucket in fs::read_dir(cache.dir()).unwrap() {
        for entry in fs::read_dir(bucket.unwrap().path()).unwrap() {
            let file = fs::File::open(entry.unwrap().path()).unwrap();
            let mut data = String::new();
            flate2::read::GzDecoder::new(file)
                .read_to_string(&mut data)
                .unwrap();
            let entry: Value = serde_json::from_str(&data).unwrap();
            let variant = &entry["variants"][0];
            let tu: Value = serde_json::from_str(variant["tu"].as_str().unwrap()).unwrap();
            deps.insert(
                tu["file"].as_str().unwrap().to_owned(),
                variant["deps"].clone(),
            );
        }
    }
    deps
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
        "plain.c",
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
    for (file, source) in files.iter().zip([
        format!("{shared}#include \"adapter.hpp\"\nint leaf(int n) {{ return n+1; }}\nint main() {{ return adapter<leaf>(2); }}\n"),
        "#include \"own.hpp\"\nint one(int (*f)(int)) { return f(1); }\n".into(),
        "#include \"own.hpp\"\nint two(int (*f)(int)) { return f(2); }\n".into(),
        format!("#define TEST_GUARD 1\n{shared}int guarded(int (*f)(int)) {{ return f(TEST_GUARD); }}\n"),
        "#include <cstddef>\n#ifdef assert\nint injected() { return 0; }\n#endif\nint minority(int (*f)(int)) { return f(3); }\n".into(),
        "int plain(int (*f)(int)) { return f(4); }\n".into(),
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
                    if with_resource_dir {
                        args.extend(["-resource-dir", resources]);
                    }
                    if file.starts_with("fast") {
                        args.push("-O2");
                    }
                    if explicit_language {
                        args.extend(["-x", "c++"]);
                    }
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
    // The real Clang driver records both PCH generation and every LLVM emission.
    let mut generated = Vec::new();
    let mut consumers = BTreeMap::new();
    for entry in fs::read_dir(&log).unwrap() {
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
    assert_eq!(generated.len(), 1);
    assert!(!Path::new(&generated[0]).exists());
    for (i, file) in files.iter().enumerate() {
        assert_eq!(
            consumers[&(file.to_string(), false)].as_ref(),
            (i < 3).then_some(&generated[0]),
            "{file}, IR false"
        );
        if *file == "plain.c" {
            assert!(!consumers.contains_key(&(file.to_string(), true)));
        } else {
            assert_eq!(
                consumers[&(file.to_string(), true)].as_ref(),
                (i < 3).then_some(&generated[0]),
                "{file}, IR true"
            );
        }
    }
    let warm = cached(&Cache::open(cache.dir()).unwrap());
    assert_eq!(warm.report.cache.as_ref().unwrap().hits, files.len());
    for actual in [&cold, &warm] {
        assert_eq!(json!(actual.atlas), json!(baseline.atlas));
    }
    let actual = dependencies(&cache);
    for (unit, expected) in dependencies(&plain_cache) {
        let deps = actual[&unit].as_array().unwrap();
        for entry in expected.as_array().unwrap() {
            assert!(deps.contains(entry), "{unit} lost {entry}");
        }
    }
    write_db(true, false, &dir.join("default-baseline"));
    let plain = atlas_cpp::build(&options).unwrap();
    write_db(false, false, &dir.join("default-grouped"));
    let grouped = atlas_cpp::build(&options).unwrap();
    assert!(plain.report.ir_complete && grouped.report.ir_complete);
    assert_eq!(json!(plain.atlas), json!(grouped.atlas));
    fs::remove_dir_all(dir).unwrap();
}
