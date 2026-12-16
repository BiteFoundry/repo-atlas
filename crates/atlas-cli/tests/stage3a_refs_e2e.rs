//! Stage 3A through the binary: `atlas_refs` (its definition, parameter validation and the answer's
//! envelope and paging, on an atlas with a reference index and on one without) and `semHash` and
//! `depHash` in `atlas_symbol`. Which functions reference a symbol is the engine's (atlas-engine's
//! own tests); here only the shape.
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

fn func(id: &str, name: &str) -> Value {
    let code = format!("void {name}() {{ g_flag = LIMIT; }}");
    json!({"id": id, "crate": "app", "name": name, "file": "src/a.cc", "line": 1, "summary": id,
           "unresolvedCalls": 0, "indirectCalls": 0, "unindexedCalls": 0,
           "hash": atlas_model::hash::body_hash(&code), "code": code})
}

/// main -> run; with `refs`, run writes the global `g_flag` and both read the macro `LIMIT`, and
/// run has `semHash` and `depHash` (main has neither).
fn atlas_file(test: &str, refs: bool) -> PathBuf {
    let mut run = func("a::run", "run");
    run["semHash"] = json!("0123456789abcdef");
    run["depHash"] = json!("fedcba9876543210");
    let mut atlas = json!({
        "schema": atlas_model::SCHEMA,
        "repo": {"name": "refs", "lang": "cpp"},
        "crates": [{"id": "app", "name": "app"}],
        "base": {
            "commit": {"sha": "0000001"},
            "functions": [func("a::main", "main"), run],
            "edges": [{"from": "a::main", "to": "a::run", "kind": "call"}],
            "commands": [{"id": "cmd:main", "group": "CLI", "verb": "CLI", "label": "main", "root": "a::main"}],
        },
    });
    if refs {
        atlas["refs"] = json!({
            "symbols": [
                {"symbol": "c:@g_flag", "name": "g_flag", "kind": "global", "file": "src/a.h", "line": 3},
                {"symbol": "macro:src/a.h:5:LIMIT", "name": "LIMIT", "kind": "macro", "file": "src/a.h", "line": 5},
            ],
            "byFn": {
                "a::main": [{"sym": 1, "lines": [1]}],
                "a::run": [{"sym": 0, "access": 2, "lines": [1]}, {"sym": 1, "lines": [1]}],
            },
        });
    }
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("stage3a-refs");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{test}.json"));
    std::fs::write(&path, atlas.to_string()).unwrap();
    path
}

struct Server {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next: u64,
}

impl Server {
    /// `repo-atlas mcp <atlas>`, initialized at `version`.
    fn start(atlas: &Path, version: &str) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
            .arg("mcp")
            .arg(atlas)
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
                            "clientInfo": {"name": "stage3a-refs", "version": "0"}});
        let init = s.request("initialize", params);
        assert_eq!(init["result"]["protocolVersion"], version, "{init}");
        let instructions = init["result"]["instructions"].as_str().unwrap();
        for word in [
            "atlas_refs",
            "hasRefs",
            "semHash",
            "depHash",
            "cosmeticOnly",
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

    fn finish(mut self) {
        drop(self.stdin);
        assert!(self.child.wait().unwrap().success());
    }
}

fn keys(v: &Value) -> Vec<&str> {
    let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    keys
}

/// What every `atlas_refs` answer has, whatever the engine found: the counts and one page.
fn assert_envelope(out: &Value) {
    for k in ["total", "reads", "writes", "mayWrites"] {
        assert!(out["counts"][k].is_u64(), "counts.{k}: {out}");
    }
    let rows = out["refs"].as_array().unwrap_or_else(|| panic!("{out}"));
    assert!(out["total"].as_u64().unwrap() >= rows.len() as u64, "{out}");
    assert!(out["offset"].is_u64() && out["limit"].is_u64(), "{out}");
    let more = out["hasMore"].as_bool().unwrap();
    assert_eq!(out["nextOffset"].is_u64(), more, "{out}");
    for r in rows {
        for k in ["id", "name", "file", "crate"] {
            assert!(r[k].is_string(), "{k}: {r}");
        }
        assert!(r["line"].is_u64(), "{r}");
    }
}

#[test]
fn tools_list_has_eleven_tools_with_the_refs_schema() {
    let path = atlas_file("list", true);
    for version in ["2025-03-26", "2024-11-05"] {
        let mut s = Server::start(&path, version);
        let tools = s.request("tools/list", json!({}))["result"]["tools"].clone();
        let tools = tools.as_array().unwrap();
        let mut names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        names.sort_unstable();
        assert_eq!(names, TOOLS);
        let refs = tools.iter().find(|t| t["name"] == "atlas_refs").unwrap();
        if version == "2025-03-26" {
            assert_eq!(refs["annotations"]["readOnlyHint"], true, "{refs}");
        } else {
            assert!(refs.get("annotations").is_none(), "{refs}");
        }
        let schema = &refs["inputSchema"];
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["required"], json!(["target"]));
        let properties = &schema["properties"];
        assert_eq!(
            keys(properties),
            [
                "access",
                "file_prefix",
                "kind",
                "limit",
                "offset",
                "snapshot",
                "target"
            ]
        );
        assert_eq!(
            properties["kind"]["enum"],
            json!(["type", "field", "global", "enumerator", "macro"])
        );
        assert_eq!(
            properties["access"]["enum"],
            json!(["all", "read", "write", "may_write"])
        );
        s.finish();
    }
}

#[test]
fn refs_parameters_are_checked() {
    let mut s = Server::start(&atlas_file("params", true), "2025-03-26");
    for args in [
        json!({}),
        json!({"target": ""}),
        json!({"target": 1}),
        json!({"target": "g_flag", "kind": "function"}),
        json!({"target": "g_flag", "kind": 1}),
        json!({"target": "g_flag", "access": "rw"}),
        json!({"target": "g_flag", "access": true}),
        json!({"target": "g_flag", "offset": -1}),
        json!({"target": "g_flag", "limit": "5"}),
    ] {
        let resp = s.call("atlas_refs", args.clone());
        assert_eq!(resp["error"]["code"], -32602, "{args}: {resp}");
    }
    // every listed kind and access is accepted
    for kind in ["type", "field", "global", "enumerator", "macro"] {
        for access in ["all", "read", "write"] {
            let args = json!({"target": "g_flag", "kind": kind, "access": access});
            assert_envelope(&s.tool("atlas_refs", args));
        }
    }
    s.finish();
}

#[test]
fn an_atlas_without_refs_answers_has_refs_false() {
    let mut s = Server::start(&atlas_file("none", false), "2025-03-26");
    let out = s.tool("atlas_refs", json!({"target": "g_flag"}));
    assert_eq!(out["hasRefs"], false, "{out}");
    assert_eq!(out["found"], false, "{out}");
    assert_eq!(out["reason"], "no_refs_in_atlas", "{out}");
    assert_eq!(out["target"], "g_flag", "{out}");
    assert_eq!(
        out["counts"],
        json!({"total": 0, "reads": 0, "writes": 0, "mayWrites": 0})
    );
    assert_eq!(out["refs"], json!([]), "{out}");
    assert_envelope(&out);
    // the envelope every tool answers with
    assert_eq!(out["project"], "refs", "{out}");
    assert_eq!(out["scope"]["crates"], json!(["app"]), "{out}");
    s.finish();
}

#[test]
fn an_atlas_with_refs_answers_counts_and_a_page() {
    let mut s = Server::start(&atlas_file("some", true), "2025-03-26");
    for args in [
        json!({"target": "g_flag"}),
        json!({"target": "c:@g_flag", "kind": "global", "access": "write"}),
        json!({"target": "LIMIT", "kind": "macro", "limit": 1}),
        json!({"target": "LIMIT", "offset": 1, "limit": 1}),
    ] {
        let out = s.tool("atlas_refs", args.clone());
        assert_eq!(out["hasRefs"], true, "{args}: {out}");
        assert_eq!(out["found"], true, "{args}: {out}");
        assert_envelope(&out);
        let target = &out["target"];
        assert_eq!(
            keys(target),
            ["file", "kind", "line", "name", "symbol"],
            "{out}"
        );
        assert!(out.get("reason").is_none(), "{out}");
    }
    // a name no symbol has
    let out = s.tool("atlas_refs", json!({"target": "no_such_symbol"}));
    assert_eq!(out["hasRefs"], true, "{out}");
    assert_eq!(out["found"], false, "{out}");
    assert_eq!(out["reason"], "not_in_index", "{out}");
    assert_eq!(out["refs"], json!([]), "{out}");
    s.finish();
}

#[test]
fn symbol_has_sem_hash_and_dep_hash_only_when_the_function_has_them() {
    let mut s = Server::start(&atlas_file("symbol", true), "2025-03-26");
    let out = s.tool("atlas_symbol", json!({"target": "a::run"}));
    assert_eq!(out["function"]["semHash"], "0123456789abcdef", "{out}");
    assert_eq!(out["function"]["depHash"], "fedcba9876543210", "{out}");
    let out = s.tool("atlas_symbol", json!({"target": "a::main"}));
    let function = out["function"].as_object().unwrap();
    assert!(!function.contains_key("semHash"), "{out}");
    assert!(!function.contains_key("depHash"), "{out}");
    s.finish();
}
