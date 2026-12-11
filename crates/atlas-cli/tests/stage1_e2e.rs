//! Stage 1 end-to-end CLI + MCP 7-tool + `scripts/eval_cl.py` verification on a real C++ build.
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(1);

fn temp_dir(tag: &str) -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("atlas-stage1-e2e-{tag}-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn write_file(path: &Path, text: &str) {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).expect("mkdir parent");
    }
    fs::write(path, text).expect("write");
}

struct McpProc {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl McpProc {
    fn start(atlas: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
            .args(["mcp", &atlas.to_string_lossy()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn mcp");
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            stdin,
            stdout,
        }
    }

    fn send(&mut self, msg: &Value) {
        writeln!(self.stdin, "{msg}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn recv(&mut self) -> Value {
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).expect("json line")
    }

    fn call_tool(&mut self, id: u64, name: &str, args: Value) -> Value {
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": { "name": name, "arguments": args }
        }));
        let resp = self.recv();
        let res = &resp["result"];
        assert!(
            res["isError"].as_bool() != Some(true),
            "tool {name} errored: {resp}"
        );
        let text = res["content"][0]["text"].as_str().expect("text");
        serde_json::from_str(text).expect("tool json")
    }

    fn finish(mut self) {
        drop(self.stdin);
        let _ = self.child.wait();
    }
}

/// Test 4: Real Stage 1 C++ build (`--snapshot-id`, `--overlay`) -> `diff-data` -> `eval_cl.py` ->
/// live `repo-atlas mcp` across its 10 tools (`atlas_search`, `atlas_trace`, `atlas_coverage`,
/// `atlas_symbol` incl. pure-virtual `declaredOnly`, `atlas_graph_diff`, `atlas_impact` and
/// `atlas_tests_for` incl. pure-virtual expansion).
#[test]
fn test4_stage1_cli_overlay_eval_cl_and_mcp_five_tools() {
    let root = temp_dir("mcp5");
    let repo = root.join("repo");
    let overlay = root.join("overlay");
    let cache_dir = root.join("cache");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&overlay).unwrap();

    write_file(
        &repo.join("inc/widget.h"),
        "#pragma once\n\
         struct Base {\n\
             virtual ~Base() {}\n\
             virtual int predict(int v) const = 0;\n\
         };\n\
         struct Widget : Base {\n\
             int flags = 0;\n\
             ~Widget();\n\
             Widget& operator|=(int bits);\n\
             int predict(int v) const override;\n\
         };\n\
         int compute_old(int x);\n\
         int compute_new(int x);\n\
         int overloaded(int x);\n\
         int overloaded(double x);\n",
    );
    write_file(
        &repo.join("src/widget.cpp"),
        "#include \"widget.h\"\n\
         Widget::~Widget() {}\n\
         Widget& Widget::operator|=(int bits) { flags |= bits; return *this; }\n\
         int Widget::predict(int v) const { return compute_old(v); }\n\
         int compute_old(int x) { return x + 1; }\n\
         int compute_new(int x) { return x + 2; }\n\
         int overloaded(int x) { return x; }\n\
         int overloaded(double x) { return int(x); }\n\
         int main() { Widget w; w |= 1; return w.predict(3) + overloaded(1) + overloaded(1.5); }\n",
    );
    write_file(
        &repo.join("src/other.cpp"),
        "int other_leaf() { return 9; }\n\
         int other_caller() { return other_leaf(); }\n",
    );

    // Overlay changes Widget::predict to call compute_new instead of compute_old.
    write_file(
        &overlay.join("src/widget.cpp"),
        "#include \"widget.h\"\n\
         Widget::~Widget() {}\n\
         Widget& Widget::operator|=(int bits) { flags |= bits; return *this; }\n\
         int Widget::predict(int v) const { return compute_new(v); }\n\
         int compute_old(int x) { return x + 1; }\n\
         int compute_new(int x) { return x + 2; }\n\
         int overloaded(int x) { return x; }\n\
         int overloaded(double x) { return int(x); }\n\
         int main() { Widget w; w |= 1; return w.predict(3) + overloaded(1) + overloaded(1.5); }\n",
    );

    let repo_s = repo.to_string_lossy().replace('\\', "/");
    let inc_s = format!("-I{repo_s}/inc");
    let cc = repo.join("compile_commands.json");
    let cc_json = json!([
        {
            "directory": repo_s,
            "file": format!("{repo_s}/src/widget.cpp"),
            "arguments": ["clang++", "-std=c++17", inc_s, "-c", format!("{repo_s}/src/widget.cpp")]
        },
        {
            "directory": repo_s,
            "file": format!("{repo_s}/src/other.cpp"),
            "arguments": ["clang++", "-std=c++17", "-c", format!("{repo_s}/src/other.cpp")]
        }
    ]);
    fs::write(&cc, serde_json::to_string_pretty(&cc_json).unwrap()).unwrap();

    let bin = env!("CARGO_BIN_EXE_repo-atlas");
    let base_json = root.join("base.json");
    let head_json = root.join("head.json");

    // 1. Build base + overlay snapshots sharing cache/17.
    let s1 = Command::new(bin)
        .args([
            "build",
            &repo.to_string_lossy(),
            "--compile-commands",
            &cc.to_string_lossy(),
            "--cache-dir",
            &cache_dir.to_string_lossy(),
            "--snapshot-id",
            "P4:200",
            "--snapshot-label",
            "before",
            "--out",
            &base_json.to_string_lossy(),
        ])
        .output()
        .expect("build base");
    assert!(
        s1.status.success(),
        "base build failed: {}",
        String::from_utf8_lossy(&s1.stderr)
    );

    let s2 = Command::new(bin)
        .args([
            "build",
            &repo.to_string_lossy(),
            "--compile-commands",
            &cc.to_string_lossy(),
            "--cache-dir",
            &cache_dir.to_string_lossy(),
            "--overlay",
            &overlay.to_string_lossy(),
            "--snapshot-id",
            "P4:201",
            "--snapshot-label",
            "after",
            "--out",
            &head_json.to_string_lossy(),
        ])
        .output()
        .expect("build overlay");
    assert!(
        s2.status.success(),
        "overlay build failed: {}",
        String::from_utf8_lossy(&s2.stderr)
    );

    // 2. CLI diff-data --expect refactor catches the changed edge with exit code 1.
    let diff_out = Command::new(bin)
        .args([
            "diff-data",
            &base_json.to_string_lossy(),
            &head_json.to_string_lossy(),
            "--format",
            "json",
            "--expect",
            "refactor",
        ])
        .output()
        .expect("diff-data");
    assert_eq!(diff_out.status.code(), Some(1), "behavior change -> exit 1");
    let diff_val: Value = serde_json::from_slice(&diff_out.stdout).expect("diff json");
    assert_eq!(diff_val["refactorCheck"]["ok"], false);
    assert_eq!(diff_val["edges"]["added"].as_array().unwrap().len(), 1);
    assert_eq!(diff_val["edges"]["removed"].as_array().unwrap().len(), 1);

    // 3. End-to-end `scripts/eval_cl.py` with real `--overlay`!
    let eval_script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("scripts/eval_cl.py");
    let python = if Command::new("python3")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        "python3"
    } else {
        "python"
    };
    let eval_out = Command::new(python)
        .arg(&eval_script)
        .args([
            "--base-dir",
            &repo.to_string_lossy(),
            "--overlay-dir",
            &overlay.to_string_lossy(),
            "--compile-commands",
            &cc.to_string_lossy(),
            "--repo-atlas-bin",
            bin,
            "--cache-dir",
            &cache_dir.to_string_lossy(),
        ])
        .output()
        .expect("run eval_cl.py");
    assert!(
        eval_out.status.success(),
        "eval_cl.py failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&eval_out.stdout),
        String::from_utf8_lossy(&eval_out.stderr)
    );
    let eval_val: Value = serde_json::from_slice(&eval_out.stdout).expect("eval_cl json");
    assert_eq!(eval_val["added"]["precision"], json!(1.0), "{eval_val}");
    assert_eq!(eval_val["added"]["recall"], json!(1.0), "{eval_val}");
    assert_eq!(eval_val["removed"]["precision"], json!(1.0), "{eval_val}");
    assert_eq!(eval_val["removed"]["recall"], json!(1.0), "{eval_val}");

    // 4. Live MCP server: tools/list has all 10 tools.
    let mut mcp = McpProc::start(&head_json);
    mcp.send(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": {"name": "e2e", "version": "1"}
        }
    }));
    let init = mcp.recv();
    let instr = init["result"]["instructions"]
        .as_str()
        .expect("instructions");
    assert!(instr.contains("direct_only"), "{instr}");
    mcp.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    mcp.send(&json!({"jsonrpc": "2.0", "id": 20, "method": "tools/list"}));
    let listed = mcp.recv();
    assert_eq!(
        listed["result"]["tools"].as_array().map(Vec::len),
        Some(10),
        "{listed}"
    );

    // atlas_search: ~Widget, operator|=, and file_prefix
    let s_dtor = mcp.call_tool(2, "atlas_search", json!({"query": "~Widget"}));
    assert_eq!(s_dtor["hits"][0]["name"], "Widget::~Widget", "{s_dtor}");
    let s_op = mcp.call_tool(3, "atlas_search", json!({"query": "operator|="}));
    assert_eq!(s_op["hits"][0]["name"], "Widget::operator|=", "{s_op}");
    let s_pref = mcp.call_tool(
        4,
        "atlas_search",
        json!({"query": "other", "file_prefix": "src/other.cpp"}),
    );
    assert!(
        s_pref["hits"]
            .as_array()
            .unwrap()
            .iter()
            .all(|h| h["file"] == "src/other.cpp"),
        "{s_pref}"
    );

    // atlas_trace: direct_only, outbound.completeness, sites, not_in_index
    let trace = mcp.call_tool(
        5,
        "atlas_trace",
        json!({"target": "Widget::predict", "direct_only": true}),
    );
    assert_eq!(trace["snapshot"]["id"], "P4:201");
    assert_eq!(trace["outbound"]["completeness"], "exact_within_scope");
    assert!(trace["inbound"].get("completeness").is_none());
    let miss = mcp.call_tool(6, "atlas_trace", json!({"target": "no_such_fn"}));
    assert_eq!(miss["found"], false);
    assert_eq!(miss["reason"], "not_in_index");

    // atlas_symbol: concrete method + pure-virtual declaredOnly!
    let sym = mcp.call_tool(7, "atlas_symbol", json!({"target": "Widget::predict"}));
    assert_eq!(sym["found"], true);
    assert!(
        sym["function"]["signature"]
            .as_str()
            .unwrap()
            .contains("predict(int v) const")
    );
    assert_eq!(sym["outboundCompleteness"], "exact_within_scope");
    let pv = mcp.call_tool(8, "atlas_symbol", json!({"target": "Base::predict"}));
    assert_eq!(pv["found"], true, "{pv}");
    assert_eq!(pv["declaredOnly"], true, "{pv}");
    assert!(
        pv["overriddenBy"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o["name"] == "Widget::predict"),
        "{pv}"
    );

    // atlas_graph_diff: uses session cache + 8KB byte budget + snapshot headers
    let gd = mcp.call_tool(
        9,
        "atlas_graph_diff",
        json!({"basePath": base_json.to_string_lossy(), "expect": "refactor"}),
    );
    assert_eq!(gd["base"]["snapshot"]["id"], "P4:200", "{gd}");
    assert_eq!(gd["head"]["snapshot"]["id"], "P4:201", "{gd}");
    assert_eq!(gd["refactorCheck"]["ok"], false, "{gd}");

    // atlas_coverage
    let cov = mcp.call_tool(10, "atlas_coverage", json!({}));
    assert_eq!(cov["snapshot"]["id"], "P4:201");

    // atlas_impact and atlas_tests_for: a concrete method, and the pure virtual it overrides
    let widget_predict = sym["function"]["id"].clone();
    let imp = mcp.call_tool(
        11,
        "atlas_impact",
        json!({"target": "Widget::predict", "change": "signature"}),
    );
    assert_eq!(imp["target"]["id"], widget_predict, "{imp}");
    assert_eq!(imp["change"], "signature", "{imp}");
    assert!(imp["direct"].is_array() && imp["risk"]["level"].is_string());
    for (id, tool) in [(12, "atlas_impact"), (13, "atlas_tests_for")] {
        let pv = mcp.call_tool(
            id,
            tool,
            json!({"target": "Base::predict", "change": "body"}),
        );
        assert_eq!(pv["target"]["declarationOnly"], true, "{pv}");
        assert_eq!(pv["target"]["expandedTo"], json!([widget_predict]), "{pv}");
        assert_eq!(pv["snapshot"]["id"], "P4:201", "{pv}");
    }

    mcp.finish();
    let _ = fs::remove_dir_all(&root);
}
