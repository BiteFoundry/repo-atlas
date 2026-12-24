//! Stage 3C through the binary: `atlas_smells` (its definition, parameter validation and the
//! answer's envelope; which smells there are is atlas-engine's) and several named snapshots under
//! `--data NAME=PATH`: routing by `snapshot`, `snapshot.name`, `atlas_graph_diff` between two of
//! them, and one snapshot's broken file leaving the others answering.
use serde_json::{Value, json};
use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

fn func(name: &str) -> Value {
    let code = format!("void {name}() {{}}");
    json!({"id": format!("a::{name}"), "crate": "app", "name": name, "file": "src/a.cc", "line": 1,
           "summary": name, "unresolvedCalls": 0, "indirectCalls": 0, "unindexedCalls": 0,
           "hash": atlas_model::hash::body_hash(&code), "code": code})
}

/// main -> run, and the functions named in `more`, which nothing calls.
fn atlas(more: &[&str]) -> Value {
    let mut functions = vec![func("main"), func("run")];
    functions.extend(more.iter().map(|n| func(n)));
    json!({
        "schema": atlas_model::SCHEMA,
        "repo": {"name": "multi", "lang": "cpp"},
        "crates": [{"id": "app", "name": "app"}],
        "base": {
            "commit": {"sha": "0000001"},
            "functions": functions,
            "edges": [{"from": "a::main", "to": "a::run", "kind": "call"}],
            "commands": [{"id": "cmd:main", "group": "CLI", "verb": "CLI", "label": "main", "root": "a::main"}],
        },
    })
}

fn write_atlas(file: &str, more: &[&str]) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("stage3c-mcp");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(file);
    std::fs::write(&path, atlas(more).to_string()).unwrap();
    path
}

/// `NAME=PATH` as one `--data` value.
fn data(name: &str, path: &Path) -> String {
    format!("{name}={}", path.display())
}

struct Server {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next: u64,
}

impl Server {
    /// `repo-atlas mcp <args>`, initialized at `version`.
    fn start(args: &[&dyn AsRef<OsStr>], version: &str) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
            .arg("mcp")
            .args(args)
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
                            "clientInfo": {"name": "stage3c-mcp", "version": "0"}});
        let init = s.request("initialize", params);
        assert_eq!(init["result"]["protocolVersion"], version, "{init}");
        let instructions = init["result"]["instructions"].as_str().unwrap();
        for word in [
            "atlas_smells",
            "redundant_call",
            "--data NAME=PATH",
            "snapshot.name",
            "baseSnapshot",
            "headSnapshot",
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

    /// The ids `atlas_search` finds for `query`, and the name of the snapshot that answered.
    fn search(&mut self, query: &str, snapshot: Option<&str>) -> (Vec<String>, Value) {
        let mut args = json!({"query": query});
        if let Some(name) = snapshot {
            args["snapshot"] = json!(name);
        }
        let out = self.tool("atlas_search", args);
        let ids = out["hits"].as_array().unwrap().iter();
        let ids = ids.map(|h| h["id"].as_str().unwrap().to_string()).collect();
        (ids, out["snapshot"]["name"].clone())
    }

    fn finish(mut self) {
        drop(self.stdin);
        assert!(self.child.wait().unwrap().success());
    }
}

#[test]
fn tools_list_has_ten_tools_with_smells_and_snapshot_param() {
    let path = write_atlas("list.json", &[]);
    for version in ["2025-03-26", "2024-11-05"] {
        let mut s = Server::start(&[&path], version);
        let tools = s.request("tools/list", json!({}))["result"]["tools"].clone();
        let tools = tools.as_array().unwrap();
        assert_eq!(tools.len(), 11, "{tools:?}");
        for t in tools {
            let snapshot = &t["inputSchema"]["properties"]["snapshot"];
            assert_eq!(snapshot["type"], "string", "{t}");
        }
        let smells = tools.iter().find(|t| t["name"] == "atlas_smells").unwrap();
        if version == "2025-03-26" {
            assert_eq!(smells["annotations"]["readOnlyHint"], true, "{smells}");
        } else {
            assert!(smells.get("annotations").is_none(), "{smells}");
        }
        assert!(
            smells["description"]
                .as_str()
                .is_some_and(|d| !d.is_empty())
        );
        let schema = &smells["inputSchema"];
        assert_eq!(schema["type"], "object");
        assert!(schema.get("required").is_none(), "{schema}");
        let properties = schema["properties"].as_object().unwrap();
        let mut keys: Vec<&str> = properties.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "crate",
                "kind",
                "limit",
                "offset",
                "scope_prefix",
                "snapshot"
            ]
        );
        assert_eq!(
            properties["kind"]["enum"],
            json!([
                "god_function",
                "hub",
                "module_cycle",
                "duplicate",
                "unreached",
                "global_state",
                "nested_loop",
                "loop_hot_op",
                "redundant_call"
            ])
        );
        assert_eq!(
            properties["offset"],
            json!({"type": "integer", "minimum": 0})
        );
        assert_eq!(
            properties["limit"],
            json!({"type": "integer", "minimum": 1})
        );
        // a snapshot is by name now: the diff needs a base, but not as a path
        let diff = tools
            .iter()
            .find(|t| t["name"] == "atlas_graph_diff")
            .unwrap();
        assert!(diff["inputSchema"].get("required").is_none(), "{diff}");
        for k in ["basePath", "baseSnapshot", "headPath", "headSnapshot"] {
            let p = &diff["inputSchema"]["properties"][k];
            assert_eq!(p["type"], "string", "{k}: {diff}");
        }
        s.finish();
    }
}

#[test]
fn multi_index_routing_snapshot_name_and_graph_diff_by_snapshot() {
    let (a, b) = (
        write_atlas("route-a.json", &[]),
        write_atlas("route-b.json", &["extra"]),
    );
    let (base, head) = (data("base", &a), data("head", &b));
    let mut s = Server::start(&[&"--data", &base, &"--data", &head], "2025-03-26");

    // no snapshot: the first --data; a name: that one
    assert_eq!(s.search("extra", None), (vec![], json!("base")));
    assert_eq!(s.search("extra", Some("base")), (vec![], json!("base")));
    let found = (vec!["a::extra".to_string()], json!("head"));
    assert_eq!(s.search("extra", Some("head")), found);

    let unknown = s.call("atlas_search", json!({"query": "run", "snapshot": "nope"}));
    assert_eq!(unknown["error"]["code"], -32602, "{unknown}");
    let message = unknown["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("nope") && message.contains("base") && message.contains("head"),
        "{message}"
    );
    let not_text = s.call("atlas_search", json!({"query": "run", "snapshot": 1}));
    assert_eq!(not_text["error"]["code"], -32602, "{not_text}");

    // the two loaded snapshots compared, no file read; the answer is the default snapshot's
    let by_name = json!({"baseSnapshot": "base", "headSnapshot": "head"});
    let diff = s.tool("atlas_graph_diff", by_name.clone());
    assert_eq!(diff["snapshot"]["name"], "base", "{diff}");
    assert_eq!(diff["base"]["functionCount"], 2, "{diff}");
    assert_eq!(diff["head"]["functionCount"], 3, "{diff}");
    assert_eq!(diff["counts"]["functions.added"], 1, "{diff}");
    assert_eq!(diff["items"][0]["section"], "functions.added", "{diff}");
    assert_eq!(s.tool("atlas_graph_diff", by_name), diff);
    // a base by name with this call's snapshot as the head, and a file with a snapshot
    let routed = json!({"baseSnapshot": "base", "snapshot": "head"});
    let routed = s.tool("atlas_graph_diff", routed);
    assert_eq!(routed["snapshot"]["name"], "head", "{routed}");
    assert_eq!(routed["counts"], diff["counts"], "{routed}");
    let mixed = json!({"basePath": b.to_string_lossy(), "headSnapshot": "base"});
    let mixed = s.tool("atlas_graph_diff", mixed);
    assert_eq!(mixed["counts"]["functions.removed"], 1, "{mixed}");
    assert_eq!(mixed["counts"]["functions.added"], 0, "{mixed}");

    for args in [
        json!({}),
        json!({"basePath": a.to_string_lossy(), "baseSnapshot": "base"}),
        json!({"baseSnapshot": "base", "headPath": b.to_string_lossy(), "headSnapshot": "head"}),
        json!({"baseSnapshot": "nope"}),
        json!({"baseSnapshot": "base", "headSnapshot": "nope"}),
    ] {
        let resp = s.call("atlas_graph_diff", args.clone());
        assert_eq!(resp["error"]["code"], -32602, "{args}: {resp}");
    }
    s.finish();

    // one unnamed file: no snapshot.name, and no name to ask for
    let mut single = Server::start(&[&a], "2025-03-26");
    assert_eq!(single.search("run", None).1, Value::Null);
    let named = single.call("atlas_search", json!({"query": "run", "snapshot": "base"}));
    assert_eq!(named["error"]["code"], -32602, "{named}");
    single.finish();
}

#[test]
fn per_slot_reload_error_isolation() {
    let (a, b) = (
        write_atlas("reload-a.json", &[]),
        write_atlas("reload-b.json", &[]),
    );
    let (base, head) = (data("base", &a), data("head", &b));
    let mut s = Server::start(&[&"--data", &base, &"--data", &head], "2025-03-26");
    let run = vec!["a::run".to_string()];
    assert_eq!(s.search("run", Some("head")).0, run);

    // head half-written: its calls are tool errors, the other snapshot answers
    std::fs::write(&b, r#"{"schema": "repo-atlas/1", "base": {"#).unwrap();
    for _ in 0..2 {
        let args = json!({"query": "run", "snapshot": "head"});
        let broken = s.call("atlas_search", args)["result"].clone();
        assert_eq!(broken["isError"], true, "{broken}");
        let message = broken["content"][0]["text"].as_str().unwrap();
        assert!(message.contains("reload-b.json"), "{message}");
        assert_eq!(s.search("run", Some("base")), (run.clone(), json!("base")));
        assert_eq!(s.search("run", None), (run.clone(), json!("base")));
    }
    let diff = s.call(
        "atlas_graph_diff",
        json!({"baseSnapshot": "base", "headSnapshot": "head"}),
    );
    assert_eq!(diff["result"]["isError"], true, "{diff}");

    // the other snapshot changes while head is broken: it is read again, head stays an error
    std::fs::write(&a, atlas(&["newer"]).to_string()).unwrap();
    assert_eq!(s.search("newer", None).0, ["a::newer"]);
    let args = json!({"query": "run", "snapshot": "head"});
    let still = s.call("atlas_search", args)["result"].clone();
    assert_eq!(still["isError"], true, "{still}");

    // head written whole, with one more function: the next call sees it
    std::fs::write(&b, atlas(&["fresh"]).to_string()).unwrap();
    let found = (vec!["a::fresh".to_string()], json!("head"));
    assert_eq!(s.search("fresh", Some("head")), found);
    assert_eq!(s.search("fresh", None).0, Vec::<String>::new());
    s.finish();
}

#[test]
fn cli_data_flag_validation() {
    let a = write_atlas("cli-a.json", &[]);
    let one = data("a", &a);
    let cases: [(&[&dyn AsRef<OsStr>], &str); 5] = [
        (&[&"--data", &one, &"--data", &one], "중복된 스냅샷 이름: a"),
        (&[], "FILE 또는 --data NAME=PATH가 필요함"),
        (&[&a, &"--data", &one], "FILE과 --data는 함께 쓸 수 없음"),
        (&[&"--data", &"=x.json"], "NAME=PATH"),
        (&[&"--data", &"a"], "NAME=PATH"),
    ];
    for (args, want) in cases {
        let out = Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
            .arg("mcp")
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{want}: {stderr}");
        assert!(out.stdout.is_empty(), "{want}");
        assert!(stderr.contains(want), "{want}: {stderr}");
    }
}

#[test]
fn atlas_smells_params_and_envelope() {
    let path = write_atlas("smells.json", &["extra"]);
    let mut s = Server::start(&[&path], "2025-03-26");
    for args in [
        json!({"kind": "god"}),
        json!({"kind": 1}),
        json!({"scope_prefix": 1}),
        json!({"crate": false}),
        json!({"offset": -1}),
        json!({"limit": "20"}),
    ] {
        let resp = s.call("atlas_smells", args.clone());
        assert_eq!(resp["error"]["code"], -32602, "{args}: {resp}");
    }
    for args in [
        json!({}),
        json!({"kind": "unreached", "scope_prefix": "src/", "crate": "app"}),
        json!({"kind": "god_function", "offset": 1, "limit": 1}),
        json!({"kind": "redundant_call"}),
    ] {
        let out = s.tool("atlas_smells", args.clone());
        assert_eq!(out["project"], "multi", "{out}");
        assert!(out["snapshot"].get("name").is_none(), "{out}");
        assert_eq!(out["counts"].as_object().unwrap().len(), 9, "{out}");
        for (kind, n) in out["counts"].as_object().unwrap() {
            assert!(n.is_u64(), "counts.{kind}: {out}");
        }
        let rows = out["smells"].as_array().unwrap_or_else(|| panic!("{out}"));
        assert!(out["total"].as_u64().unwrap() >= rows.len() as u64, "{out}");
        assert_eq!(
            out["offset"],
            args.get("offset").cloned().unwrap_or(json!(0))
        );
        assert_eq!(
            out["limit"],
            args.get("limit").cloned().unwrap_or(json!(20))
        );
        let more = out["hasMore"].as_bool().unwrap();
        assert_eq!(out["nextOffset"].is_u64(), more, "{out}");
        for r in rows {
            for k in ["kind", "severity", "target", "reason"] {
                assert!(r[k].is_string(), "{k}: {r}");
            }
            assert!(r["score"].is_number(), "{r}");
            if let Some(kind) = args.get("kind") {
                assert_eq!(&r["kind"], kind, "{r}");
            }
        }
    }
    s.finish();
}
