//! C2-2 (tests, public API, signal handlers) against the hand-written answers: fixtures/cpp-tests
//! in full (functions, edges, commands, tests, FFI and SIGNAL commands; test code left out of the
//! graph) and the `test_macros` tests of fixtures/cpp-mini. Both go through a CMake configure,
//! since test targets, install rules and ctest come from the build tree. The answers name
//! functions by key and definition line; the data's ids are matched to them by file and line.
//! Without libclang or cmake the test says so and passes.
use atlas_common::config::Config;
use atlas_model::schema::{BaseCommit, Repo};
use pretty_assertions::assert_eq;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(name)
}

fn skip() -> bool {
    if let Err(e) = atlas_cpp::libclang_available() {
        eprintln!("SKIP: libclang이 없어 C/C++ 고정 사례를 건너뜀: {e}");
        return true;
    }
    if std::process::Command::new("cmake")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("SKIP: cmake가 없어 CMake configure 사례를 건너뜀");
        return true;
    }
    false
}

/// Builds the fixture with its atlas.toml (if any), configured into a fresh build folder.
fn build(name: &str, build_dir: &Path) -> atlas_cpp::Built {
    let dir = fixture(name);
    let text = std::fs::read_to_string(dir.join("atlas.toml")).unwrap_or_default();
    let mut config = Config::from_toml(&text).expect("config");
    config.cpp.get_or_insert_with(Default::default).build_dir =
        Some(build_dir.display().to_string());
    atlas_cpp::build(&atlas_cpp::Options {
        dir,
        compile_commands: None,
        jobs: 1,
        worker: None,
        repo: Repo {
            name: name.into(),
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
        config: &config,
    })
    .expect("build")
}

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("atlas-cpp-c22-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).expect("temp dir");
    d
}

fn expected(name: &str) -> Value {
    let text = std::fs::read_to_string(fixture(name).join("expected.json")).expect("expected.json");
    serde_json::from_str(&text).expect("expected.json JSON")
}

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_string()
}

/// The answers' functions (and test code) by key, and the data's ids turned into those keys.
struct Keys {
    id_key: BTreeMap<String, String>,
}

impl Keys {
    fn new(exp: &Value, data: &Value) -> Self {
        let mut spots = Vec::new();
        for list in ["functions", "testCode"] {
            for f in exp[list].as_array().into_iter().flatten() {
                let line = f["line"].as_u64().expect("line");
                let start = f["start"].as_u64().unwrap_or(line);
                spots.push((s(f, "key"), s(f, "file"), start, line));
            }
        }
        let mut id_key = BTreeMap::new();
        for f in data["base"]["functions"].as_array().expect("functions") {
            let (file, line, name) = (s(f, "file"), f["line"].as_u64().unwrap(), s(f, "name"));
            let found: Vec<&String> = spots
                .iter()
                .filter(|(k, sf, a, b)| {
                    *sf == file && (*a..=*b).contains(&line) && {
                        let bare = k.split('(').next().unwrap_or(k);
                        name.contains(bare.rsplit("::").next().unwrap_or(bare))
                    }
                })
                .map(|x| &x.0)
                .collect();
            if let [k] = found[..] {
                id_key.insert(s(f, "id"), k.clone());
            }
        }
        Keys { id_key }
    }

    fn key(&self, id: &str) -> String {
        self.id_key
            .get(id)
            .cloned()
            .unwrap_or_else(|| format!("{id} (정답 key 없음)"))
    }
}

/// The answer's tests as (name, target, framework, sorted entry keys).
fn tests_of(exp: &Value) -> BTreeSet<(String, String, String, Vec<String>)> {
    exp["tests"]
        .as_array()
        .expect("tests")
        .iter()
        .map(|t| {
            let mut entry: Vec<String> = t["entry"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|k| k.as_str().unwrap().to_string())
                .collect();
            entry.sort();
            (s(t, "name"), s(t, "target"), s(t, "framework"), entry)
        })
        .collect()
}

fn tests_in(data: &Value, keys: &Keys) -> BTreeSet<(String, String, String, Vec<String>)> {
    data["tests"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|t| {
            let mut entry: Vec<String> = t["entry"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|id| keys.key(id.as_str().unwrap()))
                .collect();
            entry.sort();
            (s(t, "name"), s(t, "crate"), s(t, "framework"), entry)
        })
        .collect()
}

/// FFI commands as (verb, label, root key, reg), from the answer's api list or from the data.
fn api_of(exp: &Value) -> BTreeSet<(String, String, String, String)> {
    exp["api"]
        .as_array()
        .expect("api")
        .iter()
        .map(|a| (s(a, "verb"), s(a, "label"), s(a, "key"), s(a, "reg")))
        .collect()
}

fn commands_in(
    data: &Value,
    keys: &Keys,
    group: &str,
) -> BTreeSet<(String, String, String, String)> {
    data["base"]["commands"]
        .as_array()
        .expect("commands")
        .iter()
        .filter(|c| c["group"] == group)
        .map(|c| {
            (
                s(c, "verb"),
                s(c, "label"),
                keys.key(&s(c, "root")),
                s(c, "reg"),
            )
        })
        .collect()
}

fn validate(b: &atlas_cpp::Built) -> Value {
    let data = serde_json::to_value(&b.atlas).expect("data");
    let report = atlas_model::validate(&data);
    assert!(report.ok(), "{:?}", report.errors);
    assert_eq!(b.report.units_with_errors, 0, "{:?}", b.report.errors);
    assert!(b.report.failed_units.is_empty());
    data
}

#[test]
#[cfg_attr(windows, ignore = "fixture uses POSIX sigaction/siginfo_t")]
fn cpp_tests_fixture() {
    if skip() {
        return;
    }
    let dir = temp("tests");
    let b = build("cpp-tests", &dir.join("build"));
    assert_eq!(b.report.targets_from, "cmake");
    let data = validate(&b);
    let exp = expected("cpp-tests");
    let keys = Keys::new(&exp, &data);

    // functions: all of the answer's, none of the test code, nothing else
    let want: BTreeSet<String> = exp["functions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| s(f, "key"))
        .collect();
    let got: BTreeSet<String> = data["base"]["functions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| keys.key(&s(f, "id")))
        .collect();
    assert_eq!(got, want);

    let want: BTreeSet<(String, String, String)> = exp["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (s(e, "from"), s(e, "to"), s(e, "kind")))
        .collect();
    let got: BTreeSet<(String, String, String)> = data["base"]["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (keys.key(&s(e, "from")), keys.key(&s(e, "to")), s(e, "kind")))
        .collect();
    assert_eq!(got, want);
    assert_eq!(data["base"]["edges"].as_array().unwrap().len(), want.len());

    assert_eq!(tests_in(&data, &keys), tests_of(&exp));
    assert_eq!(tests_of(&exp).len(), 24);
    assert_eq!(commands_in(&data, &keys, "FFI"), api_of(&exp));
    assert_eq!(api_of(&exp).len(), 13);

    let mut want_bin = BTreeSet::new();
    let mut want_signal = BTreeSet::new();
    for c in exp["commands"].as_array().unwrap() {
        if c["verb"] == "SIGNAL" {
            want_signal.insert((
                "SIGNAL".to_string(),
                s(c, "path"),
                s(c, "root"),
                s(c, "reg"),
            ));
        } else {
            want_bin.insert((s(c, "path"), s(c, "root")));
        }
    }
    assert_eq!(commands_in(&data, &keys, "내부 트리거"), want_signal);
    let got_bin: BTreeSet<(String, String)> = data["base"]["commands"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["verb"] == "BIN")
        .map(|c| (s(c, "label"), keys.key(&s(c, "root"))))
        .collect();
    assert_eq!(got_bin, want_bin);
    assert_eq!(
        data["base"]["commands"].as_array().unwrap().len(),
        want_bin.len() + want_signal.len() + exp["api"].as_array().unwrap().len()
    );

    let r = &b.report.tests_api;
    assert_eq!(r.tests_without_entry, 0);
    assert!(r.unmatched.is_empty(), "{:?}", r.unmatched);
    assert_eq!(
        r.test_targets,
        [
            "tests_catch",
            "tests_doctest",
            "tests_gtest",
            "tests_gtest2",
            "tk_selfcheck"
        ]
    );
    assert_eq!((r.api, r.signal_handlers), (13, 3));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cpp_mini_test_macros() {
    if skip() {
        return;
    }
    let dir = temp("mini");
    let b = build("cpp-mini", &dir.join("build"));
    let data = validate(&b);
    let exp = expected("cpp-mini");
    let keys = Keys::new(&exp, &data);
    assert_eq!(tests_in(&data, &keys), tests_of(&exp));
    assert_eq!(tests_of(&exp).len(), 3);
    assert_eq!(commands_in(&data, &keys, "FFI"), api_of(&exp));
    assert_eq!(api_of(&exp).len(), 5);
    // the test code (MINI_TEST bodies, the registry, the test main) is not in the graph
    let test_code: BTreeSet<String> = exp["testCode"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| s(f, "key"))
        .collect();
    for f in data["base"]["functions"].as_array().unwrap() {
        assert!(!test_code.contains(&keys.key(&s(f, "id"))), "{f}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[cfg_attr(windows, ignore = "fixture uses POSIX <pthread.h>")]
fn cpp_indirect_api_is_the_extern_c_function_only() {
    if skip() {
        return;
    }
    let dir = temp("indirect");
    let b = build("cpp-indirect", &dir.join("build"));
    let data = validate(&b);
    let exp = expected("cpp-indirect");
    let keys = Keys::new(&exp, &data);
    // cpool_demo (extern "C" in include/ind/cpool.h) and not the six C++ declarations of
    // include/ind/demos.hpp, which main.cpp (first declaration `int main()`) once made C API
    assert_eq!(commands_in(&data, &keys, "FFI"), api_of(&exp));
    assert_eq!(api_of(&exp).len(), 1);
    let not: BTreeSet<String> = exp["notApi"]
        .as_array()
        .expect("notApi")
        .iter()
        .map(|n| s(n, "key"))
        .collect();
    assert_eq!(not.len(), 6);
    for c in data["base"]["commands"].as_array().unwrap() {
        assert!(!not.contains(&keys.key(&s(c, "root"))), "{c}");
    }
    assert_eq!(b.report.lang, "cpp");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A unit's language is the one libclang parses it as: the last `-x`, else the file name ending.
#[test]
fn unit_language_from_the_command_not_from_a_declaration() {
    let c = |f: &str, a: &[&str]| {
        atlas_cpp::parse::is_c(
            Path::new(f),
            &a.iter().map(|x| x.to_string()).collect::<Vec<_>>(),
        )
    };
    assert!(c("src/a.c", &["-std=c11"]));
    assert!(c("include/a.h", &[]));
    assert!(!c("src/main.cpp", &[]));
    assert!(!c("src/a.cc", &["-std=c++17"]));
    assert!(!c("src/a.C", &[]));
    assert!(!c("src/a.c", &["-x", "c++"]));
    assert!(!c("include/a.h", &["-xc++-header"]));
    assert!(c("src/a.cc", &["-x", "c"]));
    assert!(!c("src/a.c", &["-x", "c++", "-I/x"]));
}
