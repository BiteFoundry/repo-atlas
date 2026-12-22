//! Stage 2A CLI and MCP: `repo-atlas gate` (exit codes and checks), `repo-atlas update` (a delta of a
//! real C++ build) and `repo-atlas mcp --delta` with `partial` functions, through the binary.
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_repo-atlas");

/// An empty folder of this test's own.
fn tmp(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("stage2a")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_json(path: &Path, v: &Value) -> PathBuf {
    std::fs::write(path, v.to_string()).unwrap();
    path.to_path_buf()
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn func(id: &str, name: &str) -> Value {
    let code = format!("void {name}() {{}}");
    json!({"id": id, "crate": "app", "name": name, "file": "src/a.cc", "line": 1, "summary": id,
           "hash": atlas_model::hash::body_hash(&code), "code": code})
}

fn edge(from: &str, to: &str, kind: &str) -> Value {
    json!({"from": from, "to": to, "kind": kind})
}

fn atlas(functions: Vec<Value>, edges: Vec<Value>) -> Value {
    json!({
        "schema": atlas_model::SCHEMA,
        "repo": {"name": "gate", "lang": "cpp"},
        "crates": [{"id": "app", "name": "app"}],
        "base": {"commit": {"sha": "0000001"}, "functions": functions, "edges": edges,
                 "commands": [{"id": "cmd:main", "group": "CLI", "verb": "CLI", "label": "main", "root": "a::main"}]}
    })
}

/// main -> run -> leaf (dyn); `island` is reached by nothing and two functions are named `dup`.
fn functions() -> Vec<Value> {
    vec![
        func("a::main", "main"),
        func("a::run", "run"),
        func("a::leaf", "leaf"),
        func("a::island", "island"),
        func("a::dup1", "dup"),
        func("a::dup2", "dup"),
    ]
}

/// The previous atlas (one virtual call) and the current one, where two more `dyn` edges and a
/// first `net` edge appeared, with a report of 2 bad units, IR for 8 of 10 and 0.2 unresolved.
fn gate_files(dir: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let before = vec![
        edge("a::main", "a::run", "call"),
        edge("a::run", "a::leaf", "dyn"),
    ];
    let mut after = before.clone();
    after.extend([
        edge("a::run", "a::dup1", "dyn"),
        edge("a::run", "a::dup2", "dyn"),
        edge("a::leaf", "a::dup1", "net"),
    ]);
    let report = json!({"unitsWithErrors": 1, "failedUnits": ["x.cc: boom"], "unitsWithIr": 8,
                        "irEligibleUnits": 10, "unresolvedCallRatio": 0.2});
    (
        write_json(&dir.join("atlas.json"), &atlas(functions(), after)),
        write_json(&dir.join("prev.json"), &atlas(functions(), before)),
        write_json(&dir.join("report.json"), &report),
    )
}

fn gate(atlas: &Path, report: &Path, args: &[&str]) -> (i32, String, String) {
    let out = Command::new(BIN)
        .arg("gate")
        .arg(atlas)
        .arg("--report")
        .arg(report)
        .args(args)
        .output()
        .unwrap();
    (
        out.status.code().unwrap(),
        text(&out.stdout),
        text(&out.stderr),
    )
}

#[test]
fn gate_passes_when_every_configured_check_holds() {
    let dir = tmp("gate-pass");
    let (atlas, prev, report) = gate_files(&dir);
    let prev = prev.to_string_lossy();
    let args = [
        "--max-unit-errors",
        "2",
        "--min-ir-ratio",
        "0.8",
        "--max-unresolved-ratio",
        "0.2",
        "--prev",
        &prev,
        "--max-fn-delta-pct",
        "0",
        "--max-edge-delta-pct",
        "150",
        "--max-kind-delta-pct",
        "call=0",
        "--max-kind-delta-pct",
        "spawn=0",
        "--anchor",
        "a::leaf",
        "--anchor",
        "main=leaf",
        "--anchor",
        "cmd:main=a::dup2",
    ];
    let (code, out, err) = gate(&atlas, &report, &args);
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(out.matches("PASS  ").count(), 10, "{out}");
    assert!(out.contains("toolVersion unavailable"), "{out}");
    assert!(out.trim_end().ends_with("PASS (검사 10)"), "{out}");
    // no check asked for: nothing to fail
    assert_eq!(gate(&atlas, &report, &[]).0, 0);
}

#[test]
fn gate_exits_1_with_the_full_report_when_a_check_fails() {
    let dir = tmp("gate-fail");
    let (atlas, prev, report) = gate_files(&dir);
    let prev = prev.to_string_lossy();
    for (args, failed) in [
        (vec!["--max-unit-errors", "1"], "max-unit-errors"),
        (vec!["--min-ir-ratio", "0.9"], "min-ir-ratio"),
        (
            vec!["--max-unresolved-ratio", "0.1"],
            "max-unresolved-ratio",
        ),
        // the virtual-call regression: 1 -> 3 dyn edges
        (
            vec!["--prev", &prev, "--max-kind-delta-pct", "dyn=5"],
            "max-kind-delta-pct dyn",
        ),
        // from no edge of the kind, any is a failure whatever the percentage
        (
            vec!["--prev", &prev, "--max-kind-delta-pct", "net=1000"],
            "max-kind-delta-pct net",
        ),
        (
            vec!["--prev", &prev, "--max-edge-delta-pct", "100"],
            "max-edge-delta-pct",
        ),
        (vec!["--anchor", "a::gone"], "anchor a::gone"),
        (vec!["--anchor", "nocmd=a::leaf"], "anchor nocmd=a::leaf"),
        (
            vec!["--anchor", "cmd:main=a::island"],
            "anchor cmd:main=a::island",
        ),
    ] {
        // a check that passes beside it is still reported
        let mut all = vec!["--anchor", "a::main", "--format", "json"];
        all.extend(args);
        let (code, out, err) = gate(&atlas, &report, &all);
        assert_eq!(code, 1, "{failed}: {out}{err}");
        let v: Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}"));
        assert_eq!(v["passed"], false, "{failed}");
        let bad: Vec<&str> = (v["checks"].as_array().unwrap().iter())
            .filter(|c| c["passed"] == false)
            .map(|c| c["name"].as_str().unwrap())
            .collect();
        assert_eq!(bad, [failed], "{out}");
        assert!(v["checks"].as_array().unwrap().len() >= 2, "{out}");
    }
    let (code, out, _) = gate(
        &atlas,
        &report,
        &["--prev", &prev, "--max-kind-delta-pct", "net=1000"],
    );
    assert_eq!(code, 1);
    assert!(out.contains("FAIL  max-kind-delta-pct net"), "{out}");
    assert!(out.contains("(0 -> 1)"), "{out}");
    assert!(out.trim_end().ends_with("FAIL (1/1)"), "{out}");
}

#[test]
fn gate_ir_ratio_is_1_without_eligible_units_and_falls_back_to_ir_errors() {
    let dir = tmp("gate-ir");
    let (atlas, _, _) = gate_files(&dir);
    let none = write_json(
        &dir.join("none.json"),
        &json!({"unitsWithIr": 0, "irEligibleUnits": 0}),
    );
    assert_eq!(gate(&atlas, &none, &["--min-ir-ratio", "0.9"]).0, 0);
    // an older report: eligible = unitsWithIr + irErrors
    let old = write_json(
        &dir.join("old.json"),
        &json!({"unitsWithIr": 1, "irErrors": ["b.cc: no IR"]}),
    );
    assert_eq!(gate(&atlas, &old, &["--min-ir-ratio", "0.5"]).0, 0);
    assert_eq!(gate(&atlas, &old, &["--min-ir-ratio", "0.9"]).0, 1);
}

#[test]
fn gate_exits_2_on_a_configuration_error() {
    let dir = tmp("gate-usage");
    let (atlas, prev, report) = gate_files(&dir);
    let prev = prev.to_string_lossy();
    for args in [
        vec!["--anchor", "dup"],
        vec!["--anchor", "cmd:main=dup"],
        vec!["--max-fn-delta-pct", "5"],
        vec!["--max-kind-delta-pct", "dyn=5"],
        vec!["--prev", &prev, "--max-kind-delta-pct", "virtual=5"],
        vec!["--prev", &prev, "--max-kind-delta-pct", "dyn=-1"],
        vec!["--prev", &prev, "--max-kind-delta-pct", "dyn"],
        vec!["--prev", "no-such-file.json"],
    ] {
        let (code, out, err) = gate(&atlas, &report, &args);
        assert_eq!(code, 2, "{args:?}: {out}{err}");
        assert_eq!(out, "", "{args:?}");
    }
    // a check asked of a report without its number, and a report that is not JSON
    let rust = write_json(&dir.join("rust.json"), &json!({"unresolvedCalls": 3}));
    assert_eq!(gate(&atlas, &rust, &["--max-unit-errors", "0"]).0, 2);
    std::fs::write(dir.join("bad.json"), "{").unwrap();
    assert_eq!(gate(&atlas, &dir.join("bad.json"), &[]).0, 2);
}

#[test]
fn gate_json_has_every_field_and_compares_tool_versions() {
    let dir = tmp("gate-json");
    let (atlas_path, prev, report) = gate_files(&dir);
    let prev_s = prev.to_string_lossy().into_owned();
    let args = [
        "--format",
        "json",
        "--max-unit-errors",
        "2",
        "--prev",
        &prev_s,
    ];
    let (code, out, err) = gate(&atlas_path, &report, &args);
    assert_eq!(code, 0, "{out}{err}");
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["passed"], true);
    assert_eq!(v["toolVersion"], "unavailable");
    assert_eq!(v["gateToolVersion"], env!("CARGO_PKG_VERSION"));
    assert_eq!(
        v["summary"],
        json!({"functions": 6, "edges": 5, "commands": 1})
    );
    assert_eq!(
        v["checks"],
        json!([{"name": "max-unit-errors", "passed": true, "actual": 2.0, "threshold": 2,
                "detail": "unitsWithErrors + failedUnits"}])
    );

    let versioned = |file: &str, version: &str| {
        let mut a = atlas(functions(), vec![]);
        a["snapshot"] = json!({"id": "P4:1", "toolVersion": version});
        write_json(&dir.join(file), &a)
            .to_string_lossy()
            .into_owned()
    };
    let (old, new) = (versioned("v1.json", "0.1.0"), versioned("v2.json", "0.2.0"));
    let tool_version = |atlas: &str, prev: Option<&str>| {
        let mut args = vec!["--format", "json"];
        args.extend(prev.into_iter().flat_map(|p| ["--prev", p]));
        let (code, out, err) = gate(Path::new(atlas), &report, &args);
        assert_eq!(code, 0, "{out}{err}");
        serde_json::from_str::<Value>(&out).unwrap()["toolVersion"].clone()
    };
    // T-F01-1. The report fills only the standalone version, never a --prev comparison.
    write_json(&report, &json!({"toolVersion": "0.1.5"}));
    let current = atlas_path.to_str().unwrap();
    assert_eq!(tool_version(current, None), "0.1.5");
    assert_eq!(tool_version(current, Some(&old)), "unavailable");
    assert_eq!(tool_version(&new, None), "0.2.0");
    assert_eq!(tool_version(&new, Some(&new)), "same");
    assert_eq!(tool_version(&new, Some(&old)), "changed: 0.1.0 -> 0.2.0");
    assert_eq!(tool_version(&new, Some(&prev_s)), "unavailable");
}

struct Server {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next: u64,
}

impl Server {
    /// `repo-atlas mcp <atlas> [--delta <delta>]`, and its answer to `initialize`.
    fn start(atlas: &Path, delta: Option<&Path>) -> (Self, Value) {
        let mut cmd = Command::new(BIN);
        cmd.arg("mcp").arg(atlas);
        if let Some(d) = delta {
            cmd.arg("--delta").arg(d);
        }
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        let (stdin, stdout) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        let mut s = Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            next: 1,
        };
        let params = json!({"protocolVersion": "2025-03-26", "capabilities": {},
                            "clientInfo": {"name": "stage2a", "version": "0"}});
        let init = s.request("initialize", params);
        writeln!(
            s.stdin,
            r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
        )
        .unwrap();
        (s, init["result"].clone())
    }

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

    /// The `result` of a `tools/call`.
    fn call(&mut self, tool: &str, args: Value) -> Value {
        self.request("tools/call", json!({"name": tool, "arguments": args}))["result"].clone()
    }

    /// The JSON a successful `tools/call` answers with.
    fn tool(&mut self, tool: &str, args: Value) -> Value {
        let result = self.call(tool, args);
        assert_ne!(result["isError"], true, "{result}");
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    fn finish(mut self) {
        drop(self.stdin);
        assert!(self.child.wait().unwrap().success());
    }
}

/// A delta of nothing for a base of `functions` and `edges`.
fn empty_delta(functions: usize, edges: usize, label: &str) -> String {
    json!({"schema": "repo-atlas-delta/1", "base": {"functions": functions, "edges": edges}, "label": label})
        .to_string()
}

#[test]
fn mcp_delta_is_hot_reloaded_and_a_corrupt_one_keeps_the_last_state() {
    let dir = tmp("mcp-delta");
    let (atlas, _, _) = gate_files(&dir);
    let delta = dir.join("delta.json");
    let (mut s, init) = Server::start(&atlas, Some(&delta));
    let instructions = init["instructions"].as_str().expect("instructions");
    for word in ["candidates", "macro:", "callback:", "partial", "overlay"] {
        assert!(instructions.contains(word), "{word}: {instructions}");
    }
    let overlay =
        |s: &mut Server| s.tool("atlas_coverage", json!({}))["snapshot"]["overlay"].clone();

    // no delta file yet: the base alone, as without --delta
    assert_eq!(overlay(&mut s), Value::Null);

    std::fs::write(&delta, empty_delta(6, 5, "ws-1")).unwrap();
    let applied = overlay(&mut s);
    assert_eq!(applied["applied"], true, "{applied}");
    assert_eq!(applied["label"], "ws-1", "{applied}");
    for key in ["functionsChanged", "functionsRemoved", "edgeSourcesChanged"] {
        assert!(applied[key].is_u64(), "{key}: {applied}");
    }
    // every tool's answer carries it
    let trace = s.tool("atlas_trace", json!({"target": "a::run"}));
    assert_eq!(trace["snapshot"]["overlay"], applied, "{trace}");

    // half-written: this call fails, the server and what it had loaded stay
    std::fs::write(&delta, r#"{"schema": "repo-atlas-delta/1", "base": {"#).unwrap();
    let failed = s.call("atlas_coverage", json!({}));
    assert_eq!(failed["isError"], true, "{failed}");
    let message = failed["content"][0]["text"].as_str().unwrap();
    assert!(message.contains("delta.json"), "{message}");
    assert_eq!(s.call("atlas_coverage", json!({}))["isError"], true);

    std::fs::write(&delta, empty_delta(6, 5, "ws-2")).unwrap();
    assert_eq!(overlay(&mut s)["label"], "ws-2");

    // not this schema: refused like a corrupt file
    std::fs::write(
        &delta,
        json!({"schema": "repo-atlas-delta/9", "base": {"functions": 6, "edges": 5}}).to_string(),
    )
    .unwrap();
    assert_eq!(s.call("atlas_coverage", json!({}))["isError"], true);

    // the file goes away: back to the base
    std::fs::remove_file(&delta).unwrap();
    assert_eq!(overlay(&mut s), Value::Null);
    s.finish();

    // without --delta no answer has the key
    let (mut plain, _) = Server::start(&atlas, None);
    let head = plain.tool("atlas_coverage", json!({}));
    assert!(head["snapshot"].get("overlay").is_none(), "{head}");
    plain.finish();
}

#[test]
fn a_partial_function_is_a_lower_bound_whatever_its_counts() {
    let dir = tmp("mcp-partial");
    let counted = |id: &str, name: &str, partial: Option<bool>| {
        let mut f = func(id, name);
        f["unresolvedCalls"] = json!(0);
        f["indirectCalls"] = json!(0);
        f["unindexedCalls"] = json!(0);
        if let Some(p) = partial {
            f["partial"] = json!(p);
        }
        f
    };
    let functions = vec![
        func("a::main", "main"),
        counted("a::broken", "broken", Some(true)),
        counted("a::whole", "whole", None),
        counted("a::clean", "clean", Some(false)),
    ];
    let path = write_json(&dir.join("atlas.json"), &atlas(functions, vec![]));
    let (mut s, _) = Server::start(&path, None);

    let trace = s.tool("atlas_trace", json!({"target": "a::broken"}));
    assert_eq!(trace["outbound"]["completeness"], "lower_bound", "{trace}");
    assert_eq!(trace["target"]["partial"], true, "{trace}");
    let symbol = s.tool("atlas_symbol", json!({"target": "a::broken"}));
    assert_eq!(symbol["outboundCompleteness"], "lower_bound", "{symbol}");
    assert_eq!(symbol["function"]["partial"], true, "{symbol}");
    assert_eq!(symbol["function"]["unresolvedCalls"], 0, "{symbol}");
    assert_eq!(symbol["function"]["indirectCalls"], 0, "{symbol}");

    for id in ["a::whole", "a::clean"] {
        let trace = s.tool("atlas_trace", json!({"target": id}));
        assert_eq!(
            trace["outbound"]["completeness"], "exact_within_scope",
            "{trace}"
        );
        assert!(trace["target"].get("partial").is_none(), "{trace}");
        let symbol = s.tool("atlas_symbol", json!({"target": id}));
        assert_eq!(
            symbol["outboundCompleteness"], "exact_within_scope",
            "{symbol}"
        );
        assert!(symbol["function"].get("partial").is_none(), "{symbol}");
    }
    s.finish();
}

fn run(args: &[&std::ffi::OsStr]) -> Output {
    Command::new(BIN).args(args).output().unwrap()
}

#[test]
fn commandless_cpp_library_builds_validates_packs_and_serves_smells() {
    if let Err(e) = atlas_cpp::libclang_available() {
        eprintln!("SKIP: libclang: {e}");
        return;
    }
    let dir = tmp("library");
    let file = dir.join("lib.cpp");
    std::fs::write(
        &file,
        "int leaf() { return 1; }\nint api() { return leaf(); }\n",
    )
    .unwrap();
    write_json(
        &dir.join("compile_commands.json"),
        &json!([{"directory": dir, "file": file, "arguments": ["clang++", "-c", file]}]),
    );
    let cli = |args: &[&str]| {
        let out = Command::new(BIN)
            .current_dir(&dir)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        text(&out.stdout)
    };
    cli(&["build", ".", "--lang", "cpp", "--library", "--no-ir"]);
    let path = dir.join("atlas-data.json");
    let atlas: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(atlas["repo"]["library"], true);
    assert_eq!(atlas["base"]["commands"], json!([]));
    assert_eq!(atlas["base"]["functions"].as_array().unwrap().len(), 2);
    assert!(cli(&["validate", "atlas-data.json"]).contains("cmd_none"));
    cli(&["pack", "atlas-data.json", "--out", "library.html"]);
    let html = std::fs::read_to_string(dir.join("library.html")).unwrap();
    assert!(html.contains("id=\"atlas-data\""));

    let (mut server, _) = Server::start(&path, None);
    let smells = server.tool("atlas_smells", json!({}));
    assert_eq!(smells["counts"]["unreached"], 0, "{smells}");
    server.finish();

    cli(&[
        "update",
        "atlas-data.json",
        ".",
        "--out",
        "delta.json",
        "--no-ir",
    ]);
    std::fs::write(dir.join("atlas.toml"), "[repo]\nlibrary = true\n").unwrap();
    cli(&["build", ".", "--lang", "cpp", "--no-ir", "--overwrite"]);
    assert!(cli(&["validate", "atlas-data.json"]).contains("cmd_none"));
}

/// `update` after one file of a two-unit C++ repository changed: the delta file, the cache
/// numbers, the warning for a listed file the index does not have, and `mcp --delta` reading it.
#[test]
fn update_writes_a_delta_of_the_working_tree() {
    let dir = tmp("update");
    let repo = dir.join("repo");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(
        repo.join("src/main.cpp"),
        "int helper(int x);\nint main() { return helper(1); }\n",
    )
    .unwrap();
    std::fs::write(
        repo.join("src/helper.cpp"),
        "int leaf(int x) { return x + 1; }\nint helper(int x) { return leaf(x); }\n",
    )
    .unwrap();
    let root = repo.to_string_lossy().replace('\\', "/");
    let unit = |file: &str| {
        let file = format!("{root}/src/{file}");
        json!({"directory": root, "file": file, "arguments": ["clang++", "-std=c++17", "-c", file]})
    };
    let cc = write_json(
        &repo.join("compile_commands.json"),
        &json!([unit("main.cpp"), unit("helper.cpp")]),
    );
    let (base, delta, cache) = (
        dir.join("base.json"),
        dir.join("delta.json"),
        dir.join("cache"),
    );
    let os = std::ffi::OsStr::new;
    let common = [
        os("--compile-commands"),
        cc.as_os_str(),
        os("--cache-dir"),
        cache.as_os_str(),
    ];

    let mut build = vec![os("build"), repo.as_os_str(), os("--out"), base.as_os_str()];
    build.extend(common);
    let built = run(&build);
    if !built.status.success() && text(&built.stderr).contains("libclang") {
        eprintln!("SKIP: libclang이 없음: {}", text(&built.stderr));
        return;
    }
    assert!(built.status.success(), "{}", text(&built.stderr));
    let base_atlas: Value = serde_json::from_str(&std::fs::read_to_string(&base).unwrap()).unwrap();

    // helper() stops calling leaf() and a function is added
    std::fs::write(
        repo.join("src/helper.cpp"),
        "int leaf(int x) { return x + 1; }\nint added(int x) { return x; }\nint helper(int x) { return added(x); }\n",
    )
    .unwrap();
    let changed = dir.join("changed.txt");
    std::fs::write(
        &changed,
        "# my change\n\n.\\src\\helper.cpp\n  docs/notes.md  \n",
    )
    .unwrap();
    let mut update = vec![
        os("update"),
        base.as_os_str(),
        repo.as_os_str(),
        os("--out"),
        delta.as_os_str(),
    ];
    update.extend(common);
    update.extend([
        os("--changed-files"),
        changed.as_os_str(),
        os("--label"),
        os("my-ws"),
    ]);

    // the second run replaces the first's file
    for round in 0..2 {
        if round == 1 {
            update.push(os("--overwrite"));
        }
        let out = run(&update);
        let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
        assert!(out.status.success(), "{stdout}{stderr}");
        assert!(stdout.contains("delta.json"), "{stdout}");
        // main.cpp did not change: its unit comes from the cache
        let cache_line = if round == 0 {
            "캐시: 적중 1, 파싱 1"
        } else {
            "캐시: 적중 2, 파싱 0"
        };
        assert!(stdout.contains(cache_line), "{stdout}");
        for key in [
            "functionsChanged ",
            "functionsRemoved ",
            "edgeSourcesChanged ",
        ] {
            assert!(stdout.contains(key), "{key}: {stdout}");
        }
        let warned: Vec<&str> = stderr.lines().filter(|l| l.starts_with("WARN")).collect();
        assert_eq!(warned.len(), 1, "{stderr}");
        assert!(warned[0].contains("docs/notes.md"), "{stderr}");
    }
    let leftovers: Vec<_> = (std::fs::read_dir(&dir).unwrap().flatten())
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");

    let d: Value = serde_json::from_str(&std::fs::read_to_string(&delta).unwrap()).unwrap();
    assert_eq!(d["schema"], "repo-atlas-delta/1");
    assert_eq!(d["label"], "my-ws");
    assert_eq!(
        d["base"]["functions"],
        base_atlas["base"]["functions"].as_array().unwrap().len()
    );
    assert_eq!(
        d["base"]["edges"],
        base_atlas["base"]["edges"].as_array().unwrap().len()
    );

    let (mut s, _) = Server::start(&base, Some(&delta));
    let head = s.tool("atlas_coverage", json!({}));
    assert_eq!(head["snapshot"]["overlay"]["applied"], true, "{head}");
    assert_eq!(head["snapshot"]["overlay"]["label"], "my-ws", "{head}");
    s.finish();
}
