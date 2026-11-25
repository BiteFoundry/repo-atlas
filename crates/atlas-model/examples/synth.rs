//! Writes a synthetic atlas the size of a 1.2M-line Rust repository, for measuring validate and pack.
//! usage: cargo run --release -p atlas-model --example synth -- <out.json> [functions] [commits]
//! Defaults: 56,000 functions, about 200,000 edges, 100 commits. Deterministic for a given size.
use atlas_model::hash::body_hash;
use serde_json::{Value, json};
use std::collections::HashSet;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

const CRATES: usize = 40;
const KINDS: [&str; 6] = ["call", "call", "call", "call", "call", "mw"];
const INDIRECT: [&str; 4] = ["chan", "spawn", "net", "dyn"];

fn code(i: usize, version: usize, rng: &mut Rng) -> String {
    let lines = 12 + rng.below(18);
    let mut s = format!("pub fn f{i}(ctx: &mut Ctx, input: &[u8]) -> Result<u64, Error> {{\n");
    for l in 0..lines {
        match l % 4 {
            0 => s.push_str(&format!(
                "    let v{l} = ctx.read(input, {}).await?; // step {l}\n",
                rng.below(1000)
            )),
            1 => s.push_str(&format!(
                "    if v{} > {} {{ ctx.metrics.inc(\"f{i}.{l}\"); }}\n",
                l - 1,
                version * 7 + rng.below(90)
            )),
            2 => s.push_str(&format!(
                "    /* checked */ let w{l} = v{} .wrapping_mul({});\n",
                l - 2,
                3 + rng.below(50)
            )),
            _ => s.push_str(&format!(
                "    tracing::debug!(\"f{i} {{}}\", w{});\n",
                l - 1
            )),
        }
    }
    s.push_str("    Ok(0)\n}");
    s
}

fn function(i: usize, version: usize, rng: &mut Rng) -> Value {
    let c = code(i, version, rng);
    let hash = body_hash(&c);
    json!({
        "id": format!("f{i}"), "symbol": format!("rust-analyzer cargo synth-{} 0.1.0 m{}/f{i}().", i % CRATES, i % 97),
        "crate": format!("c{}", i % CRATES), "name": format!("m{}::f{i}", i % 97), "file": format!("crates/c{}/src/m{}.rs", i % CRATES, i % 97),
        "line": 1 + (i * 31) % 4000, "summary": format!("합성 함수 {i}. 입력을 읽어 다음 단계로 넘긴다"),
        "keywords": [format!("k{}", i % 500), format!("m{}", i % 97)], "code": c, "hash": hash,
    })
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let out = args
        .get(1)
        .expect("usage: synth <out.json> [functions] [commits]");
    let n: usize = args
        .get(2)
        .map_or(56_000, |s| s.parse().expect("functions"));
    let commits_n: usize = args.get(3).map_or(100, |s| s.parse().expect("commits"));
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    let crates: Vec<Value> = (0..CRATES)
        .map(|c| json!({"id": format!("c{c}"), "name": format!("synth-{c}")}))
        .collect();
    let functions: Vec<Value> = (0..n).map(|i| function(i, 0, &mut rng)).collect();
    // edges go from lower to higher ids, so every function past the handlers has a caller
    let mut edges = Vec::new();
    let mut seen = HashSet::new();
    for to in 1..n {
        let from = rng.below(to);
        seen.insert((from, to));
        edges.push((from, to));
    }
    while edges.len() < n * 36 / 10 {
        let from = rng.below(n - 1);
        let to = from + 1 + rng.below((n - from - 1).min(400));
        if seen.insert((from, to)) {
            edges.push((from, to));
        }
    }
    let edge = |from: usize, to: usize, rng: &mut Rng| -> Value {
        let kind = if rng.below(20) == 0 {
            INDIRECT[rng.below(4)]
        } else {
            KINDS[rng.below(6)]
        };
        let mut e = json!({"from": format!("f{from}"), "to": format!("f{to}"), "kind": kind});
        if kind != "call" && kind != "mw" && kind != "dyn" {
            e["via"] = json!(format!("{kind} {from} ⇢"));
        }
        e
    };
    let base_edges: Vec<Value> = edges.iter().map(|&(a, b)| edge(a, b, &mut rng)).collect();
    let commands: Vec<Value> = (0..300)
        .map(|c| (c, ["HTTP API", "gRPC", "CLI"][c % 3], ["GET", "gRPC", "CLI"][c % 3]))
        .map(|(c, group, verb)| json!({"id": format!("cmd{c}"), "group": group, "verb": verb,
            "label": format!("/v1/synth/{c}"), "root": format!("f{}", c * (n / 300).max(1) / 50), "reg": format!("crates/c0/src/routes.rs:{}", c + 1)}))
        .collect();
    let mut next_id = n;
    let mut removed: HashSet<usize> = HashSet::new();
    let mut commits = Vec::new();
    let mut tests = Vec::new();
    for k in 0..commits_n {
        let modified: Vec<Value> = (0..20)
            .map(|_| function(rng.below(n), k + 1, &mut rng))
            .collect();
        let added: Vec<Value> = (0..5)
            .map(|_| {
                next_id += 1;
                function(next_id - 1, 0, &mut rng)
            })
            .collect();
        let mut new_edges: Vec<Value> = (0..5)
            .map(|j| edge(rng.below(n), next_id - 5 + j, &mut rng))
            .collect();
        new_edges.extend((0..5).map(|_| {
            let a = rng.below(n - 1);
            edge(a, a + 1 + rng.below(n - a - 1), &mut rng)
        }));
        let gone: Vec<Value> = (0..2)
            .filter_map(|_| { let j = rng.below(edges.len()); removed.insert(j).then(|| json!({"from": format!("f{}", edges[j].0), "to": format!("f{}", edges[j].1)})) })
            .collect();
        let mut files: Vec<Value> = (0..8).map(|_| json!({"path": format!("crates/c{}/src/m{}.rs", rng.below(CRATES), rng.below(97)), "add": rng.below(40), "del": rng.below(40)})).collect();
        if k % 25 == 0 {
            files.push(json!({"path": "Cargo.lock", "add": 12, "del": 9}));
        }
        let sha = format!("{:07x}", 0x100_0000 + k * 7919);
        if k % 10 == 0 {
            tests.push(json!({"name": format!("new_test_{k}"), "crate": "c0", "kind": "unit", "entry": [format!("f{}", next_id - 1)], "since": sha}));
        }
        commits.push(json!({"sha": sha, "title": format!("합성 커밋 {k}"), "mergedAt": "2026-11-01", "files": files,
            "delta": {"functions": {"added": added, "modified": modified}, "edges": {"added": new_edges, "removed": gone}}}));
    }
    for t in 0..2000 {
        tests.push(json!({"name": format!("test_{t}"), "crate": format!("c{}", t % CRATES), "kind": "unit", "entry": [format!("f{}", rng.below(n))]}));
    }
    let couplings: Vec<Value> = (0..20).map(|g| json!({"id": format!("g{g}"), "label": format!("공유 형식 {g}"), "functions": [format!("f{}", rng.below(n)), format!("f{}", rng.below(n))]})).collect();
    let atlas = json!({
        "schema": "repo-atlas/1", "repo": {"name": "synth", "example": true, "version": "0.1.0"}, "crates": crates,
        "base": {"commit": {"sha": "0000001", "title": "base", "mergedAt": "2026-10-01"}, "functions": functions, "edges": base_edges, "commands": commands},
        "commits": commits, "tests": tests, "couplings": couplings,
        "policy": {"fullRunPaths": ["(^|/)(Cargo\\.lock|Cargo\\.toml|build\\.rs)$", "\\.proto$"]},
        "ui": {"start": {"command": "cmd0", "function": "f0"}},
    });
    let text = serde_json::to_string(&atlas).expect("serialize");
    std::fs::write(out, &text).expect("write");
    eprintln!(
        "{out}: functions {n}, edges {}, commits {commits_n}, {} MB",
        edges.len(),
        text.len() / 1_000_000
    );
}
