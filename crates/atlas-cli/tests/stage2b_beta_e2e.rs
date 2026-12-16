//! Stage 2B-beta through the binary: `atlas_hotspots` (its definition, parameter validation and the
//! answer's envelope and paging), the `--coverage` and `--metrics` sidecars read again when their
//! files change, and the `ingest-coverage`, `ingest-profile` and `ingest-history` commands' flags.
//! What the rankings hold is the engine's (atlas-engine's own tests); here only their shape.
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

const TOOLS: [&str; 11] = [
    "atlas_coverage",
    "atlas_graph_diff",
    "atlas_hotspots",
    "atlas_impact",
    "atlas_path",
    "atlas_refs",
    "atlas_search",
    "atlas_smells",
    "atlas_symbol",
    "atlas_tests_for",
    "atlas_trace",
];
const SORTS: [&str; 7] = [
    "score",
    "complexity",
    "fan_in",
    "fan_out",
    "churn",
    "profile",
    "lines",
];

fn func(id: &str, name: &str) -> Value {
    let code = format!("void {name}() {{ if (ready) {{ work(); }} }}");
    json!({"id": id, "crate": "app", "name": name, "file": "src/a.cc", "line": 1, "summary": id,
           "unresolvedCalls": 0, "indirectCalls": 0, "unindexedCalls": 0,
           "hash": atlas_model::hash::body_hash(&code), "code": code})
}

/// A fresh directory for one test.
fn temp_dir(test: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("stage2b-beta")
        .join(test);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// main -> run -> leaf by direct calls; the test `leaf_works` enters at leaf.
fn atlas_file(dir: &Path) -> PathBuf {
    let edge = |from: &str, to: &str| json!({"from": from, "to": to, "kind": "call"});
    let atlas = json!({
        "schema": atlas_model::SCHEMA,
        "repo": {"name": "hot", "lang": "cpp"},
        "crates": [{"id": "app", "name": "app"}],
        "base": {
            "commit": {"sha": "0000001"},
            "functions": [func("a::main", "main"), func("a::run", "run"), func("a::leaf", "leaf")],
            "edges": [edge("a::main", "a::run"), edge("a::run", "a::leaf")],
            "commands": [{"id": "cmd:main", "group": "CLI", "verb": "CLI", "label": "main", "root": "a::main"}],
        },
        "tests": [{"name": "leaf_works", "crate": "app", "entry": ["a::leaf"]}],
    });
    let path = dir.join("atlas.json");
    std::fs::write(&path, atlas.to_string()).unwrap();
    path
}

fn write(path: &Path, v: &Value) {
    std::fs::write(path, v.to_string()).unwrap();
}

struct Server {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next: u64,
}

impl Server {
    /// `repo-atlas mcp <atlas> <args>`, initialized at `version`.
    fn start(atlas: &Path, version: &str, args: &[&dyn AsRef<std::ffi::OsStr>]) -> Self {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_repo-atlas"));
        cmd.arg("mcp").arg(atlas);
        for a in args {
            cmd.arg(a);
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (stdin, stdout) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        let mut s = Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            next: 1,
        };
        let params = json!({"protocolVersion": version, "capabilities": {},
                            "clientInfo": {"name": "stage2b-beta", "version": "0"}});
        let init = s.request("initialize", params);
        assert_eq!(init["result"]["protocolVersion"], version, "{init}");
        let instructions = init["result"]["instructions"].as_str().unwrap();
        for word in [
            "atlas_hotspots",
            "historyGranularity",
            "--coverage",
            "--metrics",
        ] {
            assert!(instructions.contains(word), "{word}: {instructions}");
        }
        writeln!(
            s.stdin,
            r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
        )
        .unwrap();
        s
    }

    /// The whole answer to one request.
    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next;
        self.next += 1;
        let frame = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(self.stdin, "{frame}").unwrap();
        self.stdin.flush().unwrap();
        let mut line = String::new();
        assert!(
            self.stdout.read_line(&mut line).unwrap() > 0,
            "stdout closed"
        );
        let resp: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line}"));
        assert_eq!(resp["id"], id, "{resp}");
        resp
    }

    fn call(&mut self, tool: &str, args: Value) -> Value {
        self.request("tools/call", json!({"name": tool, "arguments": args}))
    }

    /// The JSON a successful `tools/call` answers with.
    fn tool(&mut self, tool: &str, args: Value) -> Value {
        let result = self.call(tool, args)["result"].clone();
        assert_ne!(result["isError"], true, "{result}");
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    /// The message of a `tools/call` that failed as a tool error (`isError: true`).
    fn tool_error(&mut self, tool: &str, args: Value) -> String {
        let result = self.call(tool, args)["result"].clone();
        assert_eq!(result["isError"], true, "{result}");
        result["content"][0]["text"].as_str().unwrap().into()
    }

    fn finish(mut self) {
        drop(self.stdin);
        assert!(self.child.wait().unwrap().success());
    }
}

/// The fields `keys` (space-separated) of `v`, as one array to compare at once.
fn pick(v: &Value, keys: &str) -> Value {
    keys.split_whitespace().map(|k| v[k].clone()).collect()
}

/// The `name` of every item of `list`, with its `source`.
fn tests(list: &Value) -> Vec<(String, String)> {
    let items = list
        .as_array()
        .unwrap_or_else(|| panic!("not an array: {list}"));
    items
        .iter()
        .map(|t| {
            (
                t["name"].as_str().unwrap().into(),
                t["source"].as_str().unwrap().into(),
            )
        })
        .collect()
}

fn keys(v: &Value) -> Vec<&str> {
    let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    keys
}

#[test]
fn tools_list_has_ten_read_only_tools_with_the_hotspots_schema() {
    let dir = temp_dir("list");
    let path = atlas_file(&dir);
    for version in ["2025-03-26", "2024-11-05"] {
        let mut s = Server::start(&path, version, &[]);
        let tools = s.request("tools/list", json!({}))["result"]["tools"].clone();
        let tools = tools.as_array().unwrap();
        let mut names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        names.sort_unstable();
        assert_eq!(names, TOOLS);
        let annotations = (version == "2025-03-26").then(|| json!({"readOnlyHint": true}));
        for t in tools {
            assert_eq!(t.get("annotations"), annotations.as_ref(), "{t}");
        }
        let hotspots = tools
            .iter()
            .find(|t| t["name"] == "atlas_hotspots")
            .unwrap();
        let schema = &hotspots["inputSchema"];
        assert_eq!(schema["type"], "object");
        assert!(schema.get("required").is_none(), "{schema}");
        let properties = &schema["properties"];
        assert_eq!(
            keys(properties),
            [
                "crate",
                "limit",
                "min_lines",
                "offset",
                "scope_prefix",
                "snapshot",
                "sort_by",
                "weights"
            ]
        );
        assert_eq!(properties["sort_by"]["enum"], json!(SORTS));
        assert_eq!(
            pick(&properties["min_lines"], "type minimum"),
            json!(["integer", 0])
        );
        let weights = &properties["weights"];
        assert_eq!(weights["type"], "object");
        assert_eq!(
            keys(&weights["properties"]),
            ["churn", "complexity", "fan_in", "fan_out", "profile"]
        );
        for (name, w) in weights["properties"].as_object().unwrap() {
            assert_eq!(w["type"], "number", "{name}");
        }
        s.finish();
    }
}

#[test]
fn hotspots_answers_in_pages_and_bad_parameters_are_invalid() {
    let dir = temp_dir("hotspots");
    let mut s = Server::start(&atlas_file(&dir), "2025-03-26", &[]);
    let out = s.tool("atlas_hotspots", json!({}));
    assert_eq!(
        pick(
            &out,
            "project commit scope sortBy hasProfile hasHistory offset limit"
        ),
        json!(["hot", "0000001", {"crates": ["app"]}, "score", false, false, 0, 20])
    );
    assert!(out.get("historyGranularity").is_none(), "{out}");
    assert!(
        out["totalCandidates"].is_u64() && out["hasMore"].is_boolean(),
        "{out}"
    );
    let rows = out["hotspots"].as_array().expect("hotspots");
    assert_eq!(out["total"].as_u64(), Some(rows.len() as u64), "{out}");
    for row in rows {
        for k in ["id", "name", "file", "score", "metrics", "factors"] {
            assert!(row.get(k).is_some(), "{k}: {row}");
        }
    }

    // a sort's other spelling answers with the listed one; every filter and weight is accepted
    let args = json!({"sort_by": "fanIn", "scope_prefix": "src/", "crate": "app", "min_lines": 1,
                      "weights": {"complexity": 1, "fan_in": 0.5, "fan_out": 0, "churn": 0, "profile": 0},
                      "offset": 0, "limit": 1});
    let out = s.tool("atlas_hotspots", args);
    assert_eq!(pick(&out, "sortBy limit"), json!(["fan_in", 1]));
    assert!(out["hotspots"].as_array().unwrap().len() <= 1, "{out}");
    for sort in SORTS {
        let out = s.tool("atlas_hotspots", json!({"sort_by": sort}));
        assert_eq!(out["sortBy"], sort);
    }

    for args in [
        json!({"sort_by": "size"}),
        json!({"sort_by": 1}),
        json!({"weights": {"complexity": -0.5}}),
        json!({"weights": {"churn": "1"}}),
        json!({"weights": {"size": 1}}),
        json!({"weights": [1]}),
        json!({"min_lines": -1}),
        json!({"scope_prefix": 7}),
        json!({"crate": true}),
        json!({"limit": "20"}),
    ] {
        let resp = s.call("atlas_hotspots", args.clone());
        assert_eq!(resp["error"]["code"], -32602, "{args}: {resp}");
    }
    s.finish();
}

#[test]
fn coverage_sidecar_is_read_again_when_its_file_changes() {
    let dir = temp_dir("coverage");
    let cov = dir.join("coverage.json");
    let first = json!({"schema": "repo-atlas-coverage/1", "symbols": ["a::run"],
                       "tests": [{"id": "cov_run", "kind": "gtest", "symbolIndices": [0]}]});
    write(&cov, &first);
    let mut s = Server::start(&atlas_file(&dir), "2025-03-26", &[&"--coverage", &cov]);
    let run = json!({"target": "a::run"});
    let impact = json!({"target": "a::run", "change": "body", "section": "tests"});

    let out = s.tool("atlas_tests_for", run.clone());
    assert_eq!(out["hasCoverageSidecar"], true, "{out}");
    assert_eq!(
        tests(&out["tests"]),
        [("cov_run".into(), "coverage".into())]
    );
    let out = s.tool("atlas_impact", impact.clone());
    assert_eq!(out["hasCoverageSidecar"], true, "{out}");
    assert_eq!(
        tests(&out["tests"]),
        [("cov_run".into(), "coverage".into())]
    );

    // a new file: the next call reads it
    let second = json!({"schema": "repo-atlas-coverage/1", "symbols": ["a::run", "a::leaf"],
                        "tests": [{"id": "cov_run", "kind": "gtest", "symbolIndices": [0]},
                                  {"id": "both", "name": "suite.both", "symbolIndices": [0, 1]}]});
    write(&cov, &second);
    let out = s.tool("atlas_tests_for", run.clone());
    let want: [(String, String); 2] = [
        ("cov_run".into(), "coverage".into()),
        ("suite.both".into(), "coverage".into()),
    ];
    assert_eq!(tests(&out["tests"]), want);
    // a test that reaches leaf statically and covers it too
    let out = s.tool("atlas_tests_for", json!({"target": "a::leaf"}));
    let leaf = tests(&out["tests"]);
    assert!(
        leaf.contains(&("leaf_works".into(), "static".into())),
        "{out}"
    );
    assert!(
        leaf.contains(&("suite.both".into(), "coverage".into())),
        "{out}"
    );

    // a file that does not parse is a tool error for the calls that use it, until it is fixed
    std::fs::write(&cov, "{\"schema\": \"repo-atlas-coverage/1\", \"tests\": [").unwrap();
    for (tool, args) in [("atlas_tests_for", &run), ("atlas_impact", &impact)] {
        let msg = s.tool_error(tool, args.clone());
        assert!(msg.contains("coverage.json"), "{tool}: {msg}");
    }
    let search = s.tool("atlas_search", json!({"query": "run"}));
    assert!(search["hits"].is_array(), "{search}");
    write(&cov, &first);
    let out = s.tool("atlas_tests_for", run.clone());
    assert_eq!(
        tests(&out["tests"]),
        [("cov_run".into(), "coverage".into())]
    );

    // without the file there is no sidecar
    std::fs::remove_file(&cov).unwrap();
    let out = s.tool("atlas_tests_for", run);
    assert_eq!(pick(&out, "hasCoverageSidecar tests"), json!([false, []]));
    let out = s.tool("atlas_impact", impact);
    assert_eq!(out["hasCoverageSidecar"], false, "{out}");
    s.finish();
}

#[test]
fn metrics_sidecar_is_read_again_when_its_file_changes() {
    let dir = temp_dir("metrics");
    let metrics = dir.join("metrics.json");
    let full = json!({
        "schema": "repo-atlas-metrics/1",
        "profileSource": "perf",
        "historySource": "git",
        "historyGranularity": "file",
        "profile": {"a::run": {"selfPct": 40.0, "totalPct": 55.5, "samples": 400}},
        "history": {"src/a.cc": {"commits": 12, "linesAdded": 300, "linesDeleted": 120, "authors": 3,
                                 "lastChanged": "2026-11-30", "owners": ["alice"]}},
        "profileStats": {"totalRecords": 2, "mappedRecords": 1, "unmappedRecords": 1, "unmappedSample": ["libc"]},
        "historyStats": {"totalRecords": 1, "mappedRecords": 1, "unmappedRecords": 0},
    });
    write(&metrics, &full);
    let mut s = Server::start(&atlas_file(&dir), "2025-03-26", &[&"--metrics", &metrics]);
    let shape = "hasProfile hasHistory historyGranularity sortBy";

    let out = s.tool("atlas_hotspots", json!({}));
    assert_eq!(pick(&out, shape), json!([true, true, "file", "score"]));

    // profile only: no history, so no granularity either
    let profile_only = json!({"schema": "repo-atlas-metrics/1", "profileSource": "json",
                              "profile": {"a::run": {"selfPct": 40.0}, "a::leaf": {"selfPct": 12.25}}});
    write(&metrics, &profile_only);
    let out = s.tool("atlas_hotspots", json!({"sort_by": "profile"}));
    assert_eq!(pick(&out, shape), json!([true, false, null, "profile"]));

    // another schema is a tool error until the file is fixed; other tools go on answering
    let other = json!({"schema": "repo-atlas-metrics/9", "profile": {}, "history": {}});
    write(&metrics, &other);
    let msg = s.tool_error("atlas_hotspots", json!({}));
    assert!(
        msg.contains("metrics.json") && msg.contains("repo-atlas-metrics/1"),
        "{msg}"
    );
    let out = s.tool("atlas_tests_for", json!({"target": "a::leaf"}));
    assert_eq!(out["hasCoverageSidecar"], false, "{out}");
    write(&metrics, &full);
    let out = s.tool("atlas_hotspots", json!({}));
    assert_eq!(pick(&out, shape), json!([true, true, "file", "score"]));

    std::fs::remove_file(&metrics).unwrap();
    let out = s.tool("atlas_hotspots", json!({}));
    assert_eq!(pick(&out, shape), json!([false, false, null, "score"]));
    s.finish();
}

fn repo_atlas(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn ingest_commands_and_mcp_sidecar_flags_parse() {
    let help = repo_atlas(&["--help"]);
    assert!(help.status.success());
    let text = String::from_utf8_lossy(&help.stdout);
    for command in ["ingest-coverage", "ingest-profile", "ingest-history"] {
        assert!(text.contains(command), "{command}: {text}");
    }
    let mcp = repo_atlas(&["mcp", "--help"]);
    let text = String::from_utf8_lossy(&mcp.stdout);
    for flag in [
        "--coverage <COVERAGE>",
        "--metrics <METRICS>",
        "--delta <DELTA>",
    ] {
        assert!(text.contains(flag), "{flag}: {text}");
    }

    for (command, flags) in [
        (
            "ingest-coverage",
            &[
                "--test <ID=PATH>",
                "--input <INPUT>",
                "--strip-prefix <PREFIX>",
            ][..],
        ),
        (
            "ingest-profile",
            &[
                "--input <INPUT>",
                "--strip-prefix <PREFIX>",
                "--merge <MERGE>",
            ][..],
        ),
        (
            "ingest-history",
            &[
                "--input <INPUT>",
                "--strip-prefix <PREFIX>",
                "--owners-root <OWNERS_ROOT>",
                "--merge <MERGE>",
            ][..],
        ),
    ] {
        let out = repo_atlas(&[command, "--help"]);
        assert!(out.status.success(), "{command}");
        let text = String::from_utf8_lossy(&out.stdout);
        for flag in flags.iter().chain(&[
            "-o, --out <OUT>",
            "--format <FORMAT>",
            "[default: auto]",
            "<ATLAS>",
        ]) {
            assert!(text.contains(flag), "{command} {flag}: {text}");
        }
        // -o is required: a usage error before anything runs
        let out = repo_atlas(&[command, "atlas.json", "--input", "in.json"]);
        assert_eq!(out.status.code(), Some(2), "{command}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("--out <OUT>"), "{command}: {err}");
    }
    // --input is required for profile and history, not for coverage
    for command in ["ingest-profile", "ingest-history"] {
        let out = repo_atlas(&[command, "atlas.json", "-o", "out.json"]);
        assert_eq!(out.status.code(), Some(2), "{command}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("--input <INPUT>"), "{command}: {err}");
    }
}
