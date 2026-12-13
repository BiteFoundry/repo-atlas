//! fixtures/cpp-indirect against its hand-written answer (expected.json, C2-1): every function,
//! every edge with its kind, `via` and `conf` (the direct calls of C1 and the indirect edges of
//! C2), the edges that must not be there, the commands (`main` and the internal trigger of a
//! spawned periodic loop) and the report's counts. Data functions are matched to the answer's
//! keys by file and line, as scripts/cpp-compare.mjs does. The fixture is configured with
//! CMake (C++20 for `std::jthread`); without libclang or cmake the test says so and passes.
use atlas_common::config::Config;
use atlas_model::schema::{BaseCommit, Repo};
use pretty_assertions::assert_eq;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/cpp-indirect")
}

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("atlas-cpp-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).expect("temp dir");
    d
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
        eprintln!("SKIP: cmake가 없어 cpp-indirect 사례를 건너뜀");
        return true;
    }
    false
}

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_string()
}

#[test]
#[cfg_attr(windows, ignore = "fixture uses POSIX <pthread.h>")]
fn indirect_edges_match_the_answer() {
    if skip() {
        return;
    }
    let dir = temp("indirect");
    let config = Config::from_toml(&format!(
        "[cpp]\nbuild_dir = {}\n",
        serde_json::to_string(&dir.join("build").display().to_string()).expect("string")
    ))
    .expect("config");
    let b = atlas_cpp::build(&atlas_cpp::Options {
        dir: fixture(),
        compile_commands: None,
        jobs: 2,
        worker: None,
        repo: Repo {
            name: "cpp-indirect".into(),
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
    .expect("build");
    let _ = std::fs::remove_dir_all(&dir);
    let text = std::fs::read_to_string(fixture().join("expected.json")).expect("expected.json");
    let exp: Value = serde_json::from_str(&text).expect("expected.json JSON");

    let data = serde_json::to_value(&b.atlas).expect("data");
    let report = atlas_model::validate(&data);
    assert!(report.ok(), "{:?}", report.errors);
    assert_eq!(b.report.units_with_errors, 0, "{:?}", b.report.errors);

    // functions: the answer's keys by file and line
    let mut by_place: HashMap<(String, u64), String> = HashMap::new();
    for f in exp["functions"].as_array().expect("functions") {
        let place = (s(f, "file"), f["line"].as_u64().expect("line"));
        assert!(by_place.insert(place, s(f, "key")).is_none(), "{f}");
    }
    let mut key: HashMap<&str, String> = HashMap::new();
    for f in &b.atlas.base.functions {
        let k = by_place
            .get(&(f.file.clone(), u64::from(f.line)))
            .unwrap_or_else(|| panic!("정답에 없는 함수 {} ({}:{})", f.id, f.file, f.line));
        key.insert(f.id.as_str(), k.clone());
    }
    let got: BTreeSet<&String> = key.values().collect();
    let want: BTreeSet<&String> = by_place.values().collect();
    assert_eq!(got, want);

    // edges: (from, to) → (kind, via, conf), all of them
    let shown = |v: Option<&str>| v.unwrap_or("-").to_string();
    let mut got: BTreeMap<(String, String), (String, String, String)> = BTreeMap::new();
    for e in &b.atlas.base.edges {
        let pair = (key[e.from.as_str()].clone(), key[e.to.as_str()].clone());
        let v = (
            e.kind.as_str().to_string(),
            shown(e.via.as_deref()),
            shown(e.conf.map(|_| "inferred")),
        );
        assert!(
            got.insert(pair, v).is_none(),
            "두 번 나온 쌍 {} -> {}",
            e.from,
            e.to
        );
    }
    let mut want: BTreeMap<(String, String), (String, String, String)> = BTreeMap::new();
    for e in exp["edges"].as_array().expect("edges") {
        // C1's dependent-call edges carry `conf` in the data but not in the answer
        let conf = match e["kind"].as_str() {
            Some("call") if e.get("conf").is_none() => got
                .get(&(s(e, "from"), s(e, "to")))
                .map_or("-".into(), |g| g.2.clone()),
            _ => shown(e["conf"].as_str()),
        };
        want.insert(
            (s(e, "from"), s(e, "to")),
            (s(e, "kind"), shown(e["via"].as_str()), conf),
        );
    }
    // G2 attributes these synchronous calls to the function supplying the callable.
    for (helper, caller, callback) in [
        (
            "ind::fp::apply(int (*)(int), int)",
            "ind::fp::run_fnptr()",
            "ind::fp::twice(int)",
        ),
        (
            "ind::fp::apply(int (*)(int), int)",
            "ind::fp::run_fnptr()",
            "ind::fp::triple(int)",
        ),
        (
            "ind::cb::apply_fn(const std::function<int (int)> &, int)",
            "ind::cb::run_callbacks()",
            "ind::cb::scale(int, int) @src/callbacks.cpp",
        ),
    ] {
        let edge = want.remove(&(helper.into(), callback.into())).unwrap();
        assert!(
            want.insert((caller.into(), callback.into()), edge)
                .is_none()
        );
    }
    assert_eq!(got, want);
    for n in exp["notEdges"].as_array().expect("notEdges") {
        let g = got.get(&(s(n, "from"), s(n, "to")));
        assert!(
            g.is_none_or(|g| g.0 != s(n, "kind")),
            "있으면 안 되는 엣지 {n}"
        );
    }

    // the commands (each executable's main, the spawned periodic loop) and the report. The FFI
    // group is C2-2's
    let cmds: Vec<(&str, &str, &str, Option<&str>)> = b
        .atlas
        .base
        .commands
        .iter()
        .filter(|c| matches!(c.verb.as_str(), "BIN" | "TIMER"))
        .map(|c| {
            (
                c.verb.as_str(),
                c.label.as_str(),
                key[c.root.as_str()].as_str(),
                c.reg.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        cmds,
        [
            ("BIN", "indirect", "main()", Some("src/main.cpp:6")),
            (
                "TIMER",
                "heartbeat (5ms)",
                "ind::timer::heartbeat() @src/timer.cpp",
                Some("src/timer.cpp:47")
            ),
        ]
    );
    let r = &b.report.indirect;
    assert_eq!(
        (
            r.sites,
            r.sites_with_targets,
            r.spawns,
            r.library_calls,
            r.channels,
            r.timers
        ),
        (17, 16, 14, 2, 4, 1)
    );
    assert_eq!(r.unresolved_at, ["src/fnptr.cpp:63 g_hook"]);
    assert_eq!(r.inline_timers, ["TIMER src/timer.cpp:50"]);
}
