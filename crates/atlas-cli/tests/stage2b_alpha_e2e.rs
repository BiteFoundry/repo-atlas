//! Stage 2B-alpha MCP: `atlas_impact` and `atlas_tests_for` through the binary: the ten tool
//! definitions, parameter validation, how a target resolves (a function, an ambiguous name, nothing,
//! a pure virtual declaration standing for its overriders) and the answer's envelope and paging.
//! What the lists hold is the engine's (atlas-engine's own tests); here only their shape.
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

const CHANGES: [&str; 5] = ["rename", "signature", "body", "delete", "move"];
const SECTIONS: [&str; 6] = [
    "summary",
    "direct",
    "transitive",
    "commands",
    "surfaces",
    "tests",
];
const BASE_RUN: &str = "c:@S@Base@F@run#";

fn func(id: &str, name: &str) -> Value {
    let code = format!("void {name}() {{}}");
    json!({"id": id, "crate": "app", "name": name, "file": "src/a.cc", "line": 1, "summary": id,
           "unresolvedCalls": 0, "indirectCalls": 0, "unindexedCalls": 0,
           "hash": atlas_model::hash::body_hash(&code), "code": code})
}

/// main -> run -> leaf by direct calls; run -> Impl::run and Mid::run by a virtual call on
/// `Base::run`, which is pure virtual and has no record; two functions are named `dup`.
fn atlas_file(test: &str) -> PathBuf {
    let overrider = |id: &str, name: &str, symbol: &str| {
        let mut f = func(id, name);
        f["symbol"] = json!(symbol);
        f["meta"] = json!({"overrides": [{"symbol": BASE_RUN, "name": "Base::run"}]});
        f
    };
    let edge = |from: &str, to: &str, kind: &str| json!({"from": from, "to": to, "kind": kind});
    let mut dyn_impl = edge("a::run", "Impl::run()", "dyn");
    dyn_impl["conf"] = json!("inferred");
    let mut dyn_mid = edge("a::run", "Mid::run()", "dyn");
    dyn_mid["conf"] = json!("inferred");
    let atlas = json!({
        "schema": atlas_model::SCHEMA,
        "repo": {"name": "impact", "lang": "cpp"},
        "surfaces": [{"kind": "tcl_command", "name": "run_all", "handlers": ["a::run"], "reg": "src/a.cc:9"}],
        "crates": [{"id": "app", "name": "app"}],
        "base": {
            "commit": {"sha": "0000001"},
            "functions": [
                func("a::main", "main"), func("a::run", "run"), func("a::leaf", "leaf"),
                overrider("Impl::run()", "Impl::run", "c:@S@Impl@F@run#"),
                overrider("Mid::run()", "Mid::run", "c:@S@Mid@F@run#"),
                func("a::dup1", "dup"), func("a::dup2", "dup"),
            ],
            "edges": [edge("a::main", "a::run", "call"), edge("a::run", "a::leaf", "call"), dyn_impl, dyn_mid],
            "commands": [{"id": "cmd:main", "group": "CLI", "verb": "CLI", "label": "main", "root": "a::main"}],
        },
        "tests": [{"name": "leaf_works", "crate": "app", "entry": ["a::leaf"]}],
    });
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("stage2b-alpha");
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
                            "clientInfo": {"name": "stage2b-alpha", "version": "0"}});
        let init = s.request("initialize", params);
        assert_eq!(init["result"]["protocolVersion"], version, "{init}");
        let instructions = init["result"]["instructions"].as_str().unwrap();
        for word in ["atlas_impact", "atlas_tests_for", "expandedTo"] {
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

/// The fields `keys` (space-separated) of `v`, as one array to compare at once.
fn pick(v: &Value, keys: &str) -> Value {
    keys.split_whitespace().map(|k| v[k].clone()).collect()
}

fn names(tools: &Value) -> Vec<&str> {
    let mut names: Vec<&str> = (tools.as_array().unwrap().iter())
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    names
}

#[test]
fn tools_list_has_eleven_tools_with_object_schemas() {
    let path = atlas_file("list");
    for version in ["2025-03-26", "2024-11-05"] {
        let mut s = Server::start(&path, version);
        let tools = s.request("tools/list", json!({}))["result"]["tools"].clone();
        assert_eq!(
            names(&tools),
            [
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
                "atlas_trace"
            ]
        );
        for t in tools.as_array().unwrap() {
            let schema = &t["inputSchema"];
            assert_eq!(schema["type"], "object", "{t}");
            let properties = schema["properties"].as_object().expect("properties");
            for (name, p) in properties {
                assert!(p["type"].is_string(), "{name}: {t}");
            }
            for r in schema["required"].as_array().into_iter().flatten() {
                assert!(properties.contains_key(r.as_str().unwrap()), "{r}: {t}");
            }
            assert!(t["description"].as_str().is_some_and(|d| !d.is_empty()));
            // read-only like the other tools, and only where the protocol has annotations
            let annotations = (version == "2025-03-26").then(|| json!({"readOnlyHint": true}));
            assert_eq!(t.get("annotations"), annotations.as_ref(), "{t}");
        }
        let by_name = |n: &str| {
            let all = tools.as_array().unwrap();
            all.iter().find(|t| t["name"] == n).unwrap()["inputSchema"].clone()
        };
        let impact = by_name("atlas_impact");
        assert_eq!(impact["required"], json!(["target", "change"]));
        assert_eq!(impact["properties"]["change"]["enum"], json!(CHANGES));
        assert_eq!(impact["properties"]["section"]["enum"], json!(SECTIONS));
        assert_eq!(
            pick(
                &impact["properties"]["depth"],
                "type minimum maximum default"
            ),
            json!(["integer", 0, 10, 3])
        );
        let tests_for = by_name("atlas_tests_for");
        assert_eq!(tests_for["required"], json!(["target"]));
        let mut keys: Vec<&String> = tests_for["properties"]
            .as_object()
            .unwrap()
            .keys()
            .collect();
        keys.sort();
        assert_eq!(keys, ["limit", "offset", "snapshot", "target"]);
        s.finish();
    }
}

#[test]
fn impact_answers_every_change_and_section_with_one_envelope() {
    let mut s = Server::start(&atlas_file("envelope"), "2025-03-26");
    let leaf =
        json!({"id": "a::leaf", "name": "leaf", "file": "src/a.cc", "line": 1, "crate": "app"});
    for change in CHANGES {
        let out = s.tool(
            "atlas_impact",
            json!({"target": "a::leaf", "change": change}),
        );
        // defaults: depth 3, every edge, the summary section, which pages the direct callers
        assert_eq!(
            pick(
                &out,
                "project lang commit target change depth directOnly section offset limit"
            ),
            json!([
                "impact", "cpp", "0000001", leaf, change, 3, false, "summary", 0, 100
            ]),
            "{out}"
        );
        assert!(out["direct"].is_array(), "{out}");
    }
    for section in SECTIONS {
        let args = json!({"target": "leaf", "change": "body", "section": section, "depth": 10,
                          "direct_only": true, "offset": 0, "limit": 2});
        let out = s.tool("atlas_impact", args);
        assert_eq!(
            pick(&out, "depth directOnly section offset limit"),
            json!([10, true, section, 0, 2]),
            "{out}"
        );
        // one list per answer, under its section's name
        let key = if section == "summary" {
            "direct"
        } else {
            section
        };
        let listed: Vec<&str> = (SECTIONS[1..].iter().copied())
            .filter(|k| out.get(k).is_some())
            .collect();
        assert_eq!(listed, [key], "{out}");
        // the page agrees with the section's count
        let (rows, total) = (
            out[key].as_array().unwrap(),
            out["counts"][key].as_u64().unwrap(),
        );
        assert!(rows.len() <= 2, "{out}");
        let more = (rows.len() as u64) < total;
        assert_eq!(out["hasMore"], more, "{out}");
        assert_eq!(
            out["nextOffset"],
            json!(more.then_some(rows.len())),
            "{out}"
        );
        for k in &SECTIONS[1..] {
            assert!(out["counts"][k].is_u64(), "{k}: {out}");
        }
        assert!(out["risk"]["score"].is_u64() && out["risk"]["level"].is_string());
        assert!(out["risk"]["factors"].is_array(), "{out}");
        // every caller of leaf is a direct call and leaf's own calls all resolved
        assert_eq!(out["completeness"], "exact_within_scope", "{out}");
        if matches!(key, "direct" | "transitive") {
            for row in rows {
                assert!(row["id"].is_string() && row["file"].is_string(), "{row}");
                assert!(row["line"].is_u64() && row["sitesCount"].is_u64(), "{row}");
                assert_eq!(row.get("depth").is_some(), key == "transitive", "{row}");
            }
        }
        // past the end: an empty page, the same counts
        let mut past = json!({"target": "leaf", "change": "body", "section": section});
        past["offset"] = json!(1000);
        let past = s.tool("atlas_impact", past);
        assert_eq!(
            pick(&past, "offset hasMore nextOffset"),
            json!([1000, false, null])
        );
        assert_eq!(past[key], json!([]), "{past}");
    }
    s.finish();
}

#[test]
fn bad_impact_and_tests_for_arguments_are_invalid_params() {
    let mut s = Server::start(&atlas_file("invalid"), "2025-03-26");
    let body = |extra: Value| {
        let mut args = json!({"target": "a::leaf", "change": "body"});
        for (k, v) in extra.as_object().unwrap() {
            args[k] = v.clone();
        }
        args
    };
    for (tool, args) in [
        ("atlas_impact", json!({"target": "a::leaf"})),
        ("atlas_impact", json!({"change": "body"})),
        (
            "atlas_impact",
            json!({"target": "a::leaf", "change": "edit"}),
        ),
        ("atlas_impact", json!({"target": "a::leaf", "change": 1})),
        ("atlas_impact", body(json!({"section": "callers"}))),
        ("atlas_impact", body(json!({"section": 1}))),
        ("atlas_impact", body(json!({"depth": 11}))),
        ("atlas_impact", body(json!({"depth": -1}))),
        ("atlas_impact", body(json!({"depth": "3"}))),
        ("atlas_impact", body(json!({"direct_only": "yes"}))),
        ("atlas_impact", body(json!({"limit": 1.5}))),
        // an invalid argument is reported before the target is looked up
        ("atlas_impact", json!({"target": "nope", "change": "edit"})),
        ("atlas_tests_for", json!({})),
        ("atlas_tests_for", json!({"target": ""})),
        (
            "atlas_tests_for",
            json!({"target": "a::leaf", "offset": -1}),
        ),
    ] {
        let resp = s.call(tool, args.clone());
        assert_eq!(resp["error"]["code"], -32602, "{tool} {args}: {resp}");
    }
    s.finish();
}

#[test]
fn targets_resolve_to_a_function_its_overriders_an_error_or_not_in_index() {
    let mut s = Server::start(&atlas_file("targets"), "2025-03-26");
    let expanded = json!(["Impl::run()", "Mid::run()"]);
    for (tool, extra) in [
        ("atlas_impact", json!({"change": "signature"})),
        ("atlas_tests_for", json!({})),
    ] {
        let mut ask = |target: &str| {
            let mut args = extra.clone();
            args["target"] = json!(target);
            (s.call(tool, args.clone()), args)
        };
        // by id, by USR and by a name only one function has
        for target in ["Impl::run()", "c:@S@Impl@F@run#", "Impl::run"] {
            let (resp, args) = ask(target);
            assert_ne!(resp["result"]["isError"], true, "{resp}");
            let out = s_json(&resp);
            assert_eq!(
                out["target"],
                json!({"id": "Impl::run()", "name": "Impl::run", "file": "src/a.cc", "line": 1, "crate": "app"}),
                "{args}"
            );
        }
        // a pure virtual declaration, by name and by USR: all its overriders
        for target in ["Base::run", BASE_RUN] {
            let out = s_json(&ask(target).0);
            assert_eq!(
                out["target"],
                json!({"query": target, "declarationOnly": true, "expandedTo": expanded}),
                "{out}"
            );
            assert!(out.get("found").is_none(), "{out}");
            if tool == "atlas_impact" {
                assert_eq!(out["completeness"], "lower_bound", "{out}");
            }
        }
        let missing = s_json(&ask("a::missing").0);
        assert_eq!(
            pick(&missing, "found reason target scope"),
            json!([false, "not_in_index", "a::missing", {"crates": ["app"]}])
        );
        let (ambiguous, _) = ask("dup");
        assert_eq!(ambiguous["result"]["isError"], true, "{ambiguous}");
        let text = ambiguous["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            text.contains("a::dup1") && text.contains("a::dup2"),
            "{text}"
        );
    }
    s.finish();
}

/// The JSON in a `tools/call` answer's text block.
fn s_json(resp: &Value) -> Value {
    let text = resp["result"]["content"][0]["text"].as_str();
    serde_json::from_str(text.unwrap_or_else(|| panic!("no text: {resp}"))).unwrap()
}

#[test]
fn tests_for_pages_the_tests_with_their_counts() {
    let mut s = Server::start(&atlas_file("tests-for"), "2025-03-26");
    let out = s.tool("atlas_tests_for", json!({"target": "a::leaf"}));
    assert_eq!(
        pick(&out, "project lang commit offset limit hasCoverageSidecar"),
        json!(["impact", "cpp", "0000001", 0, 100, false]),
        "{out}"
    );
    assert_eq!(out["target"]["id"], "a::leaf", "{out}");
    let (tests, counts) = (out["tests"].as_array().unwrap(), &out["counts"]);
    assert_eq!(counts["total"], tests.len(), "{out}");
    // no sidecar: nothing comes from coverage
    assert_eq!(counts["coverage"], 0, "{out}");
    assert!(counts["static"].is_u64(), "{out}");
    for t in tests {
        assert!(t["name"].is_string() && t["source"].is_string(), "{t}");
    }
    let paged = s.tool(
        "atlas_tests_for",
        json!({"target": "Base::run", "offset": 5, "limit": 1}),
    );
    assert_eq!(pick(&paged, "offset limit"), json!([5, 1]), "{paged}");
    assert!(paged["counts"]["total"].is_u64(), "{paged}");
    s.finish();
}
