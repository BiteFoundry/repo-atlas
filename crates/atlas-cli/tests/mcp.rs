//! Black-box stdio JSON-RPC tests of `repo-atlas mcp` (acceptance gates 1-4): the binary
//! runs as a child process and every request and answer goes through its pipes, one JSON per line.
use atlas_engine::compute_delta;
use atlas_model::Atlas;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

const WRAPPER_OPEN: &str = "precise::Wrapper::Open(const char *)";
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
const INITIALIZED: &str = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;

fn fixture(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(rel)
}

fn tmp(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("mcp");
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn write_json(path: &Path, v: &Value) {
    std::fs::write(path, serde_json::to_string_pretty(v).unwrap()).unwrap();
}

/// The fields `keys` (space-separated) of `v`, as one array to compare at once.
fn pick(v: &Value, keys: &str) -> Value {
    keys.split_whitespace().map(|k| v[k].clone()).collect()
}

/// Item field `i` of array `v`, in order.
fn ids(v: &Value, i: impl serde_json::value::Index + Copy) -> Vec<String> {
    let items = v.as_array().unwrap_or_else(|| panic!("not an array: {v}"));
    items
        .iter()
        .map(|x| x[i].as_str().unwrap().into())
        .collect()
}

fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v
}

fn init_params(version: &str) -> Value {
    json!({"protocolVersion": version, "capabilities": {}, "clientInfo": {"name": "mcp-test", "version": "0"}})
}

struct Server {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    /// bytes written to the child's stdin
    sent: u64,
}

impl Server {
    fn start(atlas: &Path, report: Option<&Path>) -> Self {
        Self::start_with(atlas, |cmd| {
            if let Some(r) = report {
                cmd.arg("--report").arg(r);
            }
        })
    }

    /// `setup` adds options and environment variables to `repo-atlas mcp <atlas>`.
    fn start_with(atlas: &Path, setup: impl FnOnce(&mut Command)) -> Self {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_repo-atlas"));
        cmd.arg("mcp").arg(atlas);
        setup(&mut cmd);
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        let (stdin, stdout) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        let stdout = BufReader::new(stdout);
        Self {
            child,
            stdin,
            stdout,
            sent: 0,
        }
    }

    /// Started, initialized at 2025-03-26 and told `notifications/initialized`.
    fn ready(atlas: &Path, report: Option<&Path>) -> Self {
        let mut s = Self::start(atlas, report);
        s.request(json!(0), "initialize", init_params("2025-03-26"));
        s.send(INITIALIZED);
        s
    }

    /// One frame: `line` and a newline (pass a trailing `\r` for CRLF).
    fn send(&mut self, line: &str) {
        let frame = format!("{line}\n");
        self.stdin.write_all(frame.as_bytes()).unwrap();
        self.stdin.flush().unwrap();
        self.sent += frame.len() as u64;
    }

    /// All bytes the child has read so far, files and stdin (Linux).
    fn rchar(&self) -> u64 {
        let io = std::fs::read_to_string(format!("/proc/{}/io", self.child.id())).unwrap();
        let rchar = io.lines().find_map(|l| l.strip_prefix("rchar: "));
        rchar.unwrap().parse().unwrap()
    }

    fn recv(&mut self) -> Value {
        let mut line = String::new();
        let n = self.stdout.read_line(&mut line).unwrap();
        assert!(n > 0, "stdout closed");
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line}"))
    }

    /// Sends one request; the very next frame must answer it (same `id`).
    fn request(&mut self, id: Value, method: &str, params: Value) -> Value {
        let frame = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.send(&frame.to_string());
        let resp = self.recv();
        assert_eq!(resp["id"], id, "{resp}");
        resp
    }

    /// The whole answer to a `tools/call`.
    fn call(&mut self, id: u64, tool: &str, args: Value) -> Value {
        let params = json!({"name": tool, "arguments": args});
        self.request(json!(id), "tools/call", params)
    }

    /// A successful `tools/call`: only `content` with one text block, whose JSON is returned.
    fn tool(&mut self, id: u64, tool: &str, args: Value) -> Value {
        let result = self.call(id, tool, args)["result"].clone();
        let keys: Vec<&String> = result.as_object().expect("result").keys().collect();
        assert_eq!(keys, ["content"], "{result}");
        assert_eq!(result["content"][0]["type"], "text", "{result}");
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    /// EOF on stdin: the server writes nothing more and exits 0.
    fn finish(mut self) {
        drop(self.stdin);
        let mut rest = String::new();
        self.stdout.read_to_string(&mut rest).unwrap();
        assert_eq!(rest, "", "frames after the last answer");
        assert!(self.child.wait().unwrap().success());
    }
}

/// Callees of `target` (neighbors mode), sorted.
fn callees(s: &mut Server, id: u64, target: &str) -> Vec<String> {
    let t = s.tool(id, "atlas_trace", json!({ "target": target }));
    assert_eq!(t["mode"], "neighbors", "{t}");
    sorted(ids(&t["outbound"]["edges"], "to"))
}

fn func(id: &str, name: &str, krate: &str, file: &str, line: u64) -> Value {
    let code = format!("void {name}() {{}}");
    json!({"id": id, "crate": krate, "name": name, "file": file, "line": line, "summary": id,
           "hash": atlas_model::hash::body_hash(&code), "code": code})
}

fn atlas(
    name: &str,
    krate: &str,
    functions: Vec<Value>,
    edges: Vec<Value>,
    commands: Value,
) -> Value {
    json!({
        "schema": atlas_model::SCHEMA,
        "repo": {"name": name},
        "crates": [{"id": krate, "name": krate}],
        "base": {"commit": {"sha": "0000001"}, "functions": functions, "edges": edges, "commands": commands}
    })
}

/// fixtures/cpp-precise as atlas data. Its expected.json is the hand-written answer
/// (`repo-atlas-cpp-expected/1`), not atlas data: its functions keep their keys as ids and get the
/// `Class::method` names the C/C++ extractor gives; its edges keep kind and `conf`.
fn cpp_precise_atlas() -> Value {
    let exp = read_json(&fixture("cpp-precise/expected.json"));
    assert_eq!(exp["schema"], "repo-atlas-cpp-expected/1");
    let functions = exp["functions"].as_array().unwrap().iter().map(|f| {
        let key = f["key"].as_str().unwrap();
        let name = key[..key.find('(').unwrap()].trim_start_matches("precise::");
        let line = f["line"].as_u64().unwrap();
        func(key, name, "precise", f["file"].as_str().unwrap(), line)
    });
    let edges = exp["edges"].as_array().unwrap().iter().map(|e| {
        let mut out = json!({"from": e["from"], "to": e["to"], "kind": e["kind"]});
        if let Some(conf) = e.get("conf") {
            out["conf"] = conf.clone();
        }
        out
    });
    // the program's command (expected.json lists no command names); validate needs one
    let main = json!([{"id": "bin:precise", "group": "bin", "verb": "RUN", "label": "precise", "root": "main(int, char **)"}]);
    let (functions, edges) = (functions.collect(), edges.collect());
    atlas("cpp-precise", "precise", functions, edges, main)
}

/// The shared pipeline of crates/atlas-engine/tests/context.rs: `bin:prod` spawns `dispatch` in
/// context `c0`, `driver_entry` calls it in `c1`; `nested` reaches `BgImpl::run` only in `c0` and
/// (with `inline`) `InlineImpl::run` only in `c1`. Both `run` methods are named `run`.
fn context_atlas(inline: bool) -> Value {
    let ids = "app::prod_main app::driver_entry app::dispatch app::nested app::BgImpl::run \
        app::InlineImpl::run";
    let functions = ids
        .split_whitespace()
        .map(|id| func(id, id.rsplit("::").next().unwrap(), "app", "src/lib.rs", 1))
        .collect();
    let mut edges = vec![
        json!({"from": "app::prod_main", "to": "app::dispatch", "kind": "spawn", "ctx": [{"to": "c0"}]}),
        json!({"from": "app::driver_entry", "to": "app::dispatch", "kind": "call", "ctx": [{"to": "c1"}]}),
        json!({"from": "app::dispatch", "to": "app::nested", "kind": "call",
               "ctx": [{"from": "c0", "to": "c0"}, {"from": "c1", "to": "c1"}]}),
        json!({"from": "app::nested", "to": "app::BgImpl::run", "kind": "dyn", "conf": "inferred",
               "ctx": [{"from": "c0"}]}),
        json!({"from": "app::nested", "to": "app::InlineImpl::run", "kind": "dyn", "conf": "inferred",
               "ctx": [{"from": "c1"}]}),
    ];
    if !inline {
        edges.pop();
    }
    let prod = json!([{"id": "bin:prod", "group": "bin", "verb": "RUN", "label": "prod", "root": "app::prod_main"}]);
    atlas("ctx-demo", "app", functions, edges, prod)
}

/// `n` stored `file:line what` samples, as the build reports keep them.
fn samples(n: usize, what: &str) -> Vec<String> {
    (0..n).map(|i| format!("src/u.cc:{i} {what}_{i}")).collect()
}

/// A C/C++ build report (atlas-cpp `BuildReport`): `unresolved` call sites of which the first 200
/// are stored, and 94 unresolved indirect sites, all stored.
fn cpp_report(unresolved: usize) -> Value {
    json!({
        "lang": "cpp", "compileCommands": "build/compile_commands.json", "targetsFrom": "cmake",
        "failedUnits": [], "unitsWithErrors": 0, "unitsWithIr": 3, "irComplete": true,
        "callSites": {"total": 50000, "repo": 30000, "external": 10016, "indirect": 0, "dependent": 0,
                      "unresolved": unresolved, "copies": 0, "conversions": 0, "unresolvedTypeParam": 1841},
        "unresolvedCallRatio": 0.1629, "unresolvedCallSites": samples(200, "call"), "unreached": 2,
        "indirect": {"sites": 120, "sitesWithTargets": 26, "spawns": 0, "libraryCalls": 0, "channels": 0,
                     "timers": 0, "unresolved": 94, "unresolvedAt": samples(94, "fp"), "inlineTimers": []}
    })
}

/// A Rust build report (atlas-extract `BuildReport`) with a measured 0 unresolved calls.
fn rust_report() -> Value {
    json!({
        "timings": [], "files": 1, "functions": 6,
        "callSites": {"total": 1200, "workspace": 900, "external": 300, "local": 0, "noSymbol": 0,
                      "noDefinition": 0, "noDefinitionDerived": 0},
        "unresolvedCalls": 0, "unresolvedCallRatio": 0.0, "unresolvedCallSites": [],
        "unreached": {"total": 1, "library": 0, "underLibrary": 0, "nowhere": 1}
    })
}

#[test]
fn gate1_cpp_precise_dyn_edges_then_context_paths_after_reload() {
    let path = tmp("gate1-atlas.json");
    write_json(&path, &cpp_precise_atlas());
    let mut s = Server::ready(&path, None);

    let t = s.tool(1, "atlas_trace", json!({"target": "Wrapper::Open"}));
    assert_eq!(t["target"]["id"], WRAPPER_OPEN, "{t}");
    let edges = t["outbound"]["edges"].as_array().unwrap();
    let mut out: Vec<Value> = edges.iter().map(|e| pick(e, "to kind conf")).collect();
    out.sort_by_key(|e| e.to_string());
    assert_eq!(
        out,
        [
            json!(["precise::DiskEnv::Open(const char *)", "dyn", "inferred"]),
            json!(["precise::MemEnv::Open(const char *)", "dyn", "inferred"]),
        ]
    );
    assert!(!out.iter().any(|e| e[0] == WRAPPER_OPEN), "self dyn: {t}");

    // the same process, the same file overwritten with the context-sensitive graph
    write_json(&path, &context_atlas(true));
    let path_to = |s: &mut Server, id, target| {
        let args = json!({"target": target, "command": "bin:prod"});
        let t = s.tool(id, "atlas_trace", args);
        assert_eq!(t["mode"], "command_path", "{t}");
        t
    };
    let bg = path_to(&mut s, 2, "app::BgImpl::run");
    assert_eq!(bg["reachable"], true, "{bg}");
    let steps = "app::prod_main app::dispatch app::nested app::BgImpl::run";
    assert_eq!(ids(&bg["steps"], "id").join(" "), steps);
    let inline = path_to(&mut s, 3, "app::InlineImpl::run");
    assert_eq!(inline["reachable"], false, "{inline}");
    s.finish();
}

#[test]
fn gate2_reload_edge_change_report_change_and_broken_file() {
    let (path, report) = (tmp("gate2-atlas.json"), tmp("gate2-report.json"));
    write_json(&path, &context_atlas(true));
    write_json(&report, &cpp_report(8143));
    let mut s = Server::ready(&path, Some(&report));
    let both = ["app::BgImpl::run", "app::InlineImpl::run"];
    assert_eq!(callees(&mut s, 1, "app::nested"), both);

    // same SHA, one edge removed: the call that notices answers once, with its own id, from new data
    write_json(&path, &context_atlas(false));
    assert_eq!(callees(&mut s, 2, "app::nested"), ["app::BgImpl::run"]);
    assert_eq!(s.request(json!(3), "ping", json!({}))["result"], json!({}));

    // the report alone changes: the next coverage call reads it
    let unresolved = |s: &mut Server, id| {
        let cov = s.tool(id, "atlas_coverage", json!({"section": "summary"}));
        cov["report"]["unresolvedCalls"].clone()
    };
    assert_eq!(unresolved(&mut s, 4), 8143);
    write_json(&report, &cpp_report(8000));
    assert_eq!(unresolved(&mut s, 5), 8000);

    // a half-written atlas fails that call only; the next call after a full write sees fresh data
    std::fs::write(&path, r#"{"schema": "repo-atlas/1", "base": {"#).unwrap();
    let broken = s.call(6, "atlas_trace", json!({"target": "app::nested"}))["result"].clone();
    assert_eq!(broken["isError"], true, "{broken}");
    write_json(&path, &context_atlas(true));
    assert_eq!(callees(&mut s, 7, "app::nested"), both);
    s.finish();
}

#[test]
fn gate3_stdio_round_trip() {
    let path = tmp("gate3-atlas.json");
    write_json(&path, &context_atlas(true));
    let mut s = Server::start(&path, None);
    let init =
        s.request(json!("init-1"), "initialize", init_params("2025-03-26"))["result"].clone();
    assert_eq!(init["protocolVersion"], "2025-03-26");
    assert_eq!(init["serverInfo"]["name"], "repo-atlas");
    assert!(init["capabilities"]["tools"].is_object(), "{init}");
    let instructions = init["instructions"].as_str().expect("instructions");
    assert!(instructions.contains("lower bound"), "{instructions}");

    // the notification writes nothing: the next frame answers tools/list
    s.send(INITIALIZED);
    let tools = s.request(json!("list-1"), "tools/list", json!({}))["result"]["tools"].clone();
    assert_eq!(sorted(ids(&tools, "name")), TOOLS);
    for t in tools.as_array().unwrap() {
        assert_eq!(t["annotations"]["readOnlyHint"], true, "{t}");
        assert_eq!(pick(t, "outputSchema _meta"), json!([null, null]), "{t}");
    }
    let hits = s.tool(1, "atlas_search", json!({"query": "dispatch"}));
    let hit_ids = ids(&hits["hits"], "id");
    assert!(hit_ids.contains(&"app::dispatch".into()), "{hits}");

    // CRLF framing; an escaped newline inside a string stays in one frame
    s.send("{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\r");
    assert_eq!(s.recv(), json!({"jsonrpc": "2.0", "id": 2, "result": {}}));
    let echoed = s.tool(3, "atlas_search", json!({"query": "dispatch\nnested"}));
    assert_eq!(echoed["query"], "dispatch\nnested");

    // invalid JSON: -32700 with id null, and the next request is still answered
    s.send(r#"{"jsonrpc":"2.0","id":4,"method":"#);
    let bad = s.recv();
    assert_eq!(bad["error"]["code"], -32700, "{bad}");
    assert_eq!(bad.get("id"), Some(&Value::Null), "{bad}");
    assert_eq!(s.request(json!(5), "ping", json!({}))["result"], json!({}));

    // unknown tool is a protocol error; a missing function is an answer, an ambiguous one a tool error
    let unknown = s.call(6, "atlas_nope", json!({}));
    assert_eq!(unknown["error"]["code"], -32602, "{unknown}");
    let missing = s.tool(7, "atlas_trace", json!({"target": "app::missing"}));
    let want = json!([false, "not_in_index", "app::missing", {"crates": ["app"]}]);
    assert_eq!(pick(&missing, "found reason target scope"), want);
    let ambiguous = s.call(8, "atlas_trace", json!({"target": "run"}))["result"].clone();
    assert_eq!(ambiguous["isError"], true, "{ambiguous}");
    let text = ambiguous["content"][0]["text"].as_str().unwrap();
    for id in ["app::BgImpl::run", "app::InlineImpl::run"] {
        assert!(text.contains(id), "{text}");
    }

    // batch [request, notification, request]: one array with the two answers
    let batch = json!([
        {"jsonrpc": "2.0", "id": "b1", "method": "ping"},
        {"jsonrpc": "2.0", "method": "notifications/initialized"},
        {"jsonrpc": "2.0", "id": "b2", "method": "tools/list"}
    ]);
    s.send(&batch.to_string());
    assert_eq!(sorted(ids(&s.recv(), "id")), ["b1", "b2"]);
    s.finish();

    // 2024-11-05: the same eleven tools without annotations
    let mut old = Server::start(&path, None);
    let init = old.request(json!(1), "initialize", init_params("2024-11-05"));
    assert_eq!(init["result"]["protocolVersion"], "2024-11-05");
    old.send(INITIALIZED);
    let tools = old.request(json!(2), "tools/list", json!({}))["result"]["tools"].clone();
    assert_eq!(sorted(ids(&tools, "name")), TOOLS);
    for t in tools.as_array().unwrap() {
        assert!(t.get("annotations").is_none(), "{t}");
    }
    old.finish();
}

#[test]
fn gate3_missing_atlas_fails_at_startup() {
    let missing = tmp("gate3-missing.json");
    let _ = std::fs::remove_file(&missing);
    let out = Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
        .arg("mcp")
        .arg(&missing)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("gate3-missing.json"), "{err}");
}

#[test]
fn repo_must_be_a_folder_and_adds_freshness_to_answers() {
    let atlas = fixture("strata/atlas-data.json");
    let mcp = |repo: &Path| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_repo-atlas"));
        cmd.arg("mcp").arg(&atlas).arg("--repo").arg(repo);
        cmd
    };
    // a missing path or a file is refused at startup
    for bad in [tmp("no-such-repo"), atlas.clone()] {
        let out = mcp(&bad).stdin(Stdio::null()).output().unwrap();
        assert!(!out.status.success() && out.stdout.is_empty());
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("--repo"), "{err}");
    }
    // a folder: every function answered says how its file compares; this atlas has no fileHashes
    let mut child = (mcp(&fixture("strata"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped()))
    .spawn()
    .unwrap();
    let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                      "params": {"name": "atlas_search", "arguments": {"query": "Put 경로"}}});
    let init = json!({"jsonrpc": "2.0", "id": 0, "method": "initialize",
                      "params": init_params("2025-03-26")});
    let frames = format!("{init}\n{INITIALIZED}\n{call}\n");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(frames.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let last = String::from_utf8_lossy(&out.stdout)
        .lines()
        .last()
        .map(str::to_string);
    let answer: Value = serde_json::from_str(&last.expect("answer")).unwrap();
    let text = answer["result"]["content"][0]["text"]
        .as_str()
        .expect("text");
    let hits = serde_json::from_str::<Value>(text).unwrap()["hits"].clone();
    let fresh: Vec<&Value> = hits
        .as_array()
        .unwrap()
        .iter()
        .map(|h| &h["freshness"])
        .collect();
    assert!(
        !fresh.is_empty() && fresh.iter().all(|f| *f == "unknown"),
        "{hits}"
    );
}

#[test]
fn gate4_strata_search_matches_golden_and_absent_report_is_not_provided() {
    let golden = read_json(&fixture("strata/golden/search.json"));
    let golden = golden.as_array().unwrap();
    let mut s = Server::ready(&fixture("strata/atlas-data.json"), None);
    // from queries.json; the second has no hits in the golden answer
    let queries = ["삭제하면 어디서 처리돼?", "레이트리밋은 어디야", "Put 경로"];
    for (id, q) in (1..).zip(queries) {
        let want = &golden.iter().find(|g| g["q"] == q).expect(q)["results"];
        let got = s.tool(id, "atlas_search", json!({ "query": q }));
        assert_eq!(ids(&got["hits"], "id"), ids(want, 0), "{q}");
    }
    let cov = s.tool(4, "atlas_coverage", json!({}));
    assert_eq!(cov["report"], json!({"status": "not_provided"}), "{cov}");
    s.finish();
}

#[test]
fn gate4_coverage_keeps_cpp_rust_and_statechart_reports_apart() {
    let (path, report) = (tmp("gate4-atlas.json"), tmp("gate4-report.json"));
    write_json(&path, &context_atlas(true));
    write_json(&report, &cpp_report(8143));
    let mut s = Server::ready(&path, Some(&report));
    let summary = |s: &mut Server, id| {
        s.tool(id, "atlas_coverage", json!({"section": "summary"}))["report"].clone()
    };

    // (a) C/C++: every unresolved count apart from the samples stored
    let cpp = summary(&mut s, 1);
    let keys = "status kind callSitesTotal unresolvedCalls unresolvedTypeParam \
        unresolvedCallSitesStored indirectUnresolved indirectUnresolvedStored unitsWithIr irComplete";
    let want = json!(["ok", "cpp", 50000, 8143, 1841, 200, 94, 94, 3, true]);
    assert_eq!(pick(&cpp, keys), want);
    let page = |s: &mut Server, id, offset| {
        let args = json!({"section": "unresolved", "offset": offset, "limit": 50});
        s.tool(id, "atlas_coverage", args)
    };
    let first = page(&mut s, 2, 0);
    let paging = "total storedSamples offset limit hasMore nextOffset";
    let want = json!([8143, 200, 0, 50, true, 50]);
    assert_eq!(pick(&first["callSites"], paging), want);
    assert_eq!(
        pick(&first["indirect"], paging),
        json!([94, 94, 0, 50, true, 50])
    );
    let last = page(&mut s, 3, 190);
    let paging = "total storedSamples offset limit hasMore";
    assert_eq!(
        pick(&last["callSites"], paging),
        json!([8143, 200, 190, 50, false])
    );
    let items = last["callSites"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 10, "{last}");
    assert!(items[0].to_string().contains("call_190"), "{last}");

    // (b) Rust: a measured 0 is reported as 0, and C/C++-only numbers are absent
    write_json(&report, &rust_report());
    let rust = summary(&mut s, 4);
    let keys = "status kind callSitesTotal unresolvedCalls unresolvedCallSitesStored";
    assert_eq!(pick(&rust, keys), json!(["ok", "rust", 1200, 0, 0]));
    assert!(rust.get("indirectUnresolved").is_none(), "{rust}");

    // (d) statechart only: no compiler numbers at all, not zeros
    let chart = json!({"statechart": {"machines": 1, "states": 4, "transitions": 5}});
    write_json(&report, &chart);
    let other = summary(&mut s, 5);
    assert_eq!(pick(&other, "status kind"), json!(["ok", "other"]));
    let compiler = "callSitesTotal unresolvedCalls unresolvedCallSitesStored indirectUnresolved";
    for k in compiler.split(' ') {
        assert!(other.get(k).is_none(), "{k}: {other}");
    }
    s.finish();
}

#[test]
fn gate5_symbol_graph_diff_and_direct_only() {
    let (path, base) = (tmp("gate5-atlas.json"), tmp("gate5-base.json"));
    write_json(&path, &context_atlas(true));
    write_json(&base, &context_atlas(false));
    let mut s = Server::ready(&path, None);

    let sym = s.tool(1, "atlas_symbol", json!({"target": "app::dispatch"}));
    assert_eq!(
        pick(&sym, "found outboundCompleteness"),
        json!([true, "unknown"])
    );
    assert_eq!(sym["function"]["signature"], "void dispatch()");
    assert!(sym["function"].get("code").is_none(), "{sym}");
    assert!(sym["snapshot"]["loadedAt"].is_u64(), "{sym}");
    let none = s.tool(2, "atlas_symbol", json!({"target": "app::missing"}));
    assert_eq!(pick(&none, "found reason"), json!([false, "not_in_index"]));

    // the file served against the one without the InlineImpl edge: one inferred edge added
    let diff = s.tool(
        3,
        "atlas_graph_diff",
        json!({"basePath": base, "expect": "refactor"}),
    );
    assert_eq!(
        pick(
            &diff["counts"],
            "edges.added edges.removed functions.semanticOnly"
        ),
        json!([1, 0, 0])
    );
    assert_eq!(
        pick(&diff["base"], "commit functionCount edgeCount"),
        json!(["0000001", 6, 4])
    );
    assert_eq!(
        pick(&diff["head"], "commit functionCount edgeCount"),
        json!(["0000001", 6, 5])
    );
    assert_eq!(diff["refactorCheck"]["ok"], true, "{diff}");
    let added = &diff["items"][0];
    assert_eq!(added["section"], "edges.added", "{diff}");
    assert_eq!(
        pick(&added["item"], "to conf"),
        json!(["app::InlineImpl::run", "inferred"])
    );
    let page = s.tool(
        4,
        "atlas_graph_diff",
        json!({"basePath": base, "expect": "refactor", "offset": 2}),
    );
    assert_eq!(pick(&page, "items hasMore"), json!([[], false]));

    let args = json!({"target": "app::BgImpl::run", "command": "bin:prod", "direct_only": true});
    let direct = s.tool(5, "atlas_trace", args);
    assert_eq!(
        pick(&direct, "reachable reachableWithInferred"),
        json!([false, true])
    );
    let near = s.tool(
        6,
        "atlas_trace",
        json!({"target": "app::nested", "direct_only": true}),
    );
    assert_eq!(
        pick(&near["outbound"], "direct inferred total completeness"),
        json!([0, 2, 0, "unknown"])
    );
    assert!(near["inbound"].get("completeness").is_none(), "{near}");
    s.finish();
}

#[test]
fn unchanged_files_are_not_read_again() {
    let dir = tmp("unchanged");
    let _ = std::fs::remove_dir_all(&dir); // of a failed run
    let cache = dir.join("cache");
    std::fs::create_dir_all(&cache).unwrap();
    let [path, coverage, metrics, delta] =
        ["atlas", "coverage", "metrics", "delta"].map(|n| dir.join(format!("{n}.json")));
    std::fs::copy(fixture("synth-small/atlas-data.json"), &path).unwrap();
    let atlas = Atlas::from_json(&std::fs::read_to_string(&path).unwrap()).unwrap();
    write_json(
        &coverage,
        &json!({"schema": "repo-atlas-coverage/1", "symbols": ["f0"],
                "tests": [{"id": "t0", "symbolIndices": [0]}]}),
    );
    write_json(
        &metrics,
        &json!({"schema": "repo-atlas-metrics/1", "profile": {"f0": {"selfPct": 5.0}}}),
    );
    write_json(&delta, &json!(compute_delta(&atlas, &atlas, None)));

    let mut s = Server::start_with(&path, |cmd| {
        cmd.arg("--coverage").arg(&coverage);
        cmd.arg("--metrics").arg(&metrics);
        cmd.arg("--delta").arg(&delta);
        cmd.env("XDG_CACHE_HOME", &cache);
    });
    s.request(json!(0), "initialize", init_params("2025-03-26"));
    s.send(INITIALIZED);
    s.request(json!(1), "tools/list", json!({}));
    let linux = cfg!(target_os = "linux");
    if linux {
        let (read, len) = (s.rchar(), std::fs::metadata(&path).unwrap().len());
        assert!(read < 3 * len, "{read} bytes read to load {len}");
    }

    let round = |s: &mut Server| {
        let found = s.tool(2, "atlas_search", json!({"query": "f0"}));
        assert_eq!(found["snapshot"]["overlay"]["applied"], true, "{found}");
        s.tool(3, "atlas_trace", json!({"target": "f0"}));
        s.tool(4, "atlas_tests_for", json!({"target": "f0"}));
        s.tool(5, "atlas_hotspots", json!({}));
        for offset in [0, 1] {
            let args = json!({"basePath": path, "offset": offset});
            s.tool(6, "atlas_graph_diff", args);
        }
    };
    round(&mut s);
    let before = linux.then(|| (s.rchar(), s.sent));
    for _ in 0..30 {
        round(&mut s);
    }
    if let Some((rchar, sent)) = before {
        assert_eq!(s.rchar() - rchar, s.sent - sent, "bytes read, bytes sent");
    }
    s.finish();
    // no `.abin`, nor a folder for one
    assert_eq!(std::fs::read_dir(&cache).unwrap().count(), 0);
    std::fs::remove_dir_all(dir).unwrap();
}
