//! Stage 3B through the binary: `build --no-code` data validates, packs and serves the MCP tools with
//! the stored signature and metrics, and the `--shard` and `cdb` command lines.
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};

fn fixture(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(rel)
}

fn tmp(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("stage3b-cli");
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

fn atlas(args: &[&dyn AsRef<std::ffi::OsStr>]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_repo-atlas"));
    for a in args {
        cmd.arg(a.as_ref());
    }
    cmd.output().unwrap()
}

fn ok(out: &Output) {
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{:?}: {err}", out.status);
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

struct Server {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next: u64,
}

impl Server {
    fn start(atlas: &Path) -> Self {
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
            next: 0,
        };
        let init = json!({"protocolVersion": "2025-03-26", "capabilities": {},
                          "clientInfo": {"name": "stage3b", "version": "0"}});
        s.request("initialize", init);
        writeln!(
            s.stdin,
            r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
        )
        .unwrap();
        s
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let frame = json!({"jsonrpc": "2.0", "id": self.next, "method": method, "params": params});
        writeln!(self.stdin, "{frame}").unwrap();
        self.stdin.flush().unwrap();
        let mut line = String::new();
        assert!(
            self.stdout.read_line(&mut line).unwrap() > 0,
            "stdout closed"
        );
        serde_json::from_str(&line).unwrap()
    }

    /// A successful `tools/call`: the JSON of its one text block.
    fn tool(&mut self, tool: &str, args: Value) -> Value {
        let resp = self.request("tools/call", json!({"name": tool, "arguments": args}));
        let text = resp["result"]["content"][0]["text"].as_str();
        serde_json::from_str(text.unwrap_or_else(|| panic!("{tool}: {resp}"))).unwrap()
    }

    /// Every hotspot row's (lines, cyclomatic, maxNesting, params), by function id.
    fn metrics(&mut self) -> BTreeMap<String, Value> {
        let mut all = BTreeMap::new();
        let mut offset = json!(0);
        while !offset.is_null() {
            let out = self.tool("atlas_hotspots", json!({ "offset": offset }));
            for r in out["hotspots"].as_array().unwrap() {
                let m = &r["metrics"];
                let kept = json!([m["lines"], m["cyclomatic"], m["maxNesting"], m["params"]]);
                all.insert(r["id"].as_str().unwrap().to_string(), kept);
            }
            offset = out["nextOffset"].clone();
        }
        all
    }

    fn finish(mut self) {
        drop(self.stdin);
        assert!(self.child.wait().unwrap().success());
    }
}

#[test]
fn no_code_atlas_validates_packs_and_serves_mcp() {
    let (full, stripped, html) = (tmp("full.json"), tmp("no-code.json"), tmp("no-code.html"));
    let src = fixture("py-core");
    ok(&atlas(&[
        &"build",
        &src,
        &"--lang",
        &"python",
        &"--out",
        &full,
        &"--overwrite",
    ]));
    ok(&atlas(&[
        &"build",
        &src,
        &"--lang",
        &"python",
        &"--no-code",
        &"--overwrite",
        &"--out",
        &stripped,
    ]));

    let (before, after) = (read_json(&full), read_json(&stripped));
    assert!(before.get("noCode").is_none());
    assert_eq!(after["noCode"], true);
    let (was, now) = (&before["base"]["functions"], &after["base"]["functions"]);
    let (was, now) = (was.as_array().unwrap(), now.as_array().unwrap());
    assert!(!now.is_empty() && was.len() == now.len());
    for (w, f) in was.iter().zip(now) {
        assert_eq!(f["id"], w["id"]);
        assert_eq!(f["code"], "", "{f}");
        // the body's hash, and of the body only its first line
        assert_eq!(f["hash"], w["hash"], "{f}");
        let first = w["code"].as_str().unwrap().lines().next().unwrap();
        let first = first.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(!first.is_empty(), "{w}");
        assert_eq!(f["signature"], first.as_str(), "{f}");
        for k in ["cyclomatic", "maxNesting", "params"] {
            assert!(f["metrics"][k].is_u64(), "{k}: {f}");
        }
    }

    let checked = atlas(&[&"validate", &stripped]);
    ok(&checked);
    let text = String::from_utf8_lossy(&checked.stdout);
    assert!(text.contains("PASS") && !text.contains("ERROR"), "{text}");
    ok(&atlas(&[
        &"pack",
        &stripped,
        &"--out",
        &html,
        &"--overwrite",
    ]));
    assert!(std::fs::metadata(&html).unwrap().len() > 0);

    // the tools answer as on the data with code: same hotspot metrics, the stored signature
    let mut s = Server::start(&full);
    let want = s.metrics();
    s.finish();
    let mut s = Server::start(&stripped);
    assert!(!want.is_empty());
    assert_eq!(s.metrics(), want);
    let target = json!({"target": "sample.core::Worker.run"});
    let sym = s.tool("atlas_symbol", target.clone());
    assert_eq!(sym["found"], true, "{sym}");
    let signature = sym["function"]["signature"].as_str().unwrap();
    assert!(signature.starts_with("def run("), "{sym}");
    assert!(sym["function"].get("code").is_none(), "{sym}");
    let hits = s.tool("atlas_search", json!({"query": "Worker"}));
    assert!(hits.to_string().contains("sample.core::Worker"), "{hits}");
    let trace = s.tool("atlas_trace", target.clone());
    assert_eq!(trace["mode"], "neighbors", "{trace}");
    let impact = s.tool(
        "atlas_impact",
        json!({"target": "sample.core::Worker.run", "change": "body"}),
    );
    assert!(impact.get("target").is_some(), "{impact}");
    s.finish();
}

#[test]
fn shard_and_cdb_cli_validation() {
    let src = fixture("cpp-mini");
    let refused = |more: &[&str]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_repo-atlas"));
        cmd.arg("build")
            .arg(&src)
            .args(["--lang", "cpp"])
            .args(more);
        let out = cmd.output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{more:?}");
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    for bad in ["2/2", "1", "a/2", "0/0"] {
        let err = refused(&["--shard", bad]);
        assert!(
            err.contains("--shard") && err.contains("K/N"),
            "{bad}: {err}"
        );
    }
    let err = refused(&["--shard", "0/2", "--no-cache"]);
    assert!(
        err.contains("--shard") && err.contains("--no-cache"),
        "{err}"
    );
    let err = refused(&["--shard", "0/2", "--last", "1"]);
    assert!(err.contains("--shard"), "{err}");
    let py = atlas(&[
        &"build",
        &fixture("py-core"),
        &"--lang",
        &"python",
        &"--shard",
        &"0/2",
    ]);
    assert_eq!(py.status.code(), Some(2));

    for args in [
        &["cdb", "--help"][..],
        &["cdb", "generate", "--help"],
        &["cdb", "audit", "--help"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}");
        assert!(!out.stdout.is_empty(), "{args:?}");
    }
}
