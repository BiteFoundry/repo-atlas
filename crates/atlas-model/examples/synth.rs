//! Writes a synthetic atlas, for measuring validate and pack at scale and for exercising the
//! engine on cases the hand-written example lacks: removed functions, added and removed commands,
//! whitespace-only edits, hub functions, couplings and tests added mid-history.
//! usage: cargo run --release -p atlas-model --example synth -- <out.json> [functions] [commits]
//! Defaults: 56,000 functions, about 200,000 edges, 100 commits (a 1.2M-line repository).
//! Deterministic for a given size.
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
const OTHER: [&str; 4] = ["chan", "spawn", "net", "dyn"];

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

fn record(i: usize, code: &str) -> Value {
    let mut f = json!({
        "id": format!("f{i}"), "symbol": format!("rust-analyzer cargo synth-{} 0.1.0 m{}/f{i}().", i % CRATES, i % 97),
        "crate": format!("c{}", i % CRATES), "name": format!("m{}::f{i}", i % 97), "file": format!("crates/c{}/src/m{}.rs", i % CRATES, i % 97),
        "line": 1 + (i * 31) % 4000, "summary": format!("합성 함수 {i}. 입력을 읽어 다음 단계로 넘긴다"),
        "keywords": [format!("k{}", i % 500), format!("m{}", i % 97)], "code": code, "hash": body_hash(code),
    });
    if i % 50 == 7 {
        f["hub"] = json!({"callers": 40 + i % 200});
    }
    f
}

fn edge(from: usize, to: usize, rng: &mut Rng) -> Value {
    let kind = if rng.below(20) == 0 {
        OTHER[rng.below(4)]
    } else {
        KINDS[rng.below(6)]
    };
    let mut e = json!({"from": format!("f{from}"), "to": format!("f{to}"), "kind": kind});
    if matches!(kind, "chan" | "spawn" | "net") {
        e["via"] = json!(format!("{kind} {from} ⇢"));
    }
    e
}

fn command(id: String, c: usize, root: usize) -> Value {
    let (group, verb) = (
        ["HTTP API", "gRPC", "CLI"][c % 3],
        ["GET", "gRPC", "CLI"][c % 3],
    );
    json!({"id": id, "group": group, "verb": verb,
            "label": format!("/v1/synth/{c}"), "root": format!("f{root}"), "reg": format!("crates/c0/src/routes.rs:{}", c + 1)})
}

fn pick_alive(rng: &mut Rng, alive: &[bool], upto: usize) -> usize {
    loop {
        let i = rng.below(upto);
        if alive[i] {
            break i;
        }
    }
}

struct Edges {
    list: Vec<(usize, usize)>,
    live: HashSet<(usize, usize)>,
}

impl Edges {
    fn base(n: usize, island: &[usize], rng: &mut Rng) -> Self {
        // edges go from lower to higher ids, so every function past the handlers has a caller
        let mut list: Vec<(usize, usize)> = Vec::new();
        let mut live: HashSet<(usize, usize)> = HashSet::new();
        for to in 1..n {
            let from = if island.contains(&to) {
                if to == n - 3 {
                    rng.below(n - 3)
                } else {
                    to - 1
                }
            } else {
                rng.below(to)
            };
            live.insert((from, to));
            list.push((from, to));
        }
        while list.len() < n * 36 / 10 {
            let from = rng.below(n - 4);
            let to = from + 1 + rng.below((n - from - 4).min(400));
            if live.insert((from, to)) {
                list.push((from, to));
            }
        }
        Self { list, live }
    }

    fn remove_function(
        &mut self,
        k: usize,
        n: usize,
        alive: &mut [bool],
        protected: &HashSet<usize>,
        rng: &mut Rng,
    ) -> Vec<Value> {
        // Remove one function every other commit (never a handler), with the edges touching it.
        let mut removed_fns = Vec::new();
        if k % 2 == 1 {
            let i = loop {
                let i = pick_alive(rng, alive, n);
                if !protected.contains(&i) {
                    break i;
                }
            };
            alive[i] = false;
            self.live.retain(|&(a, b)| a != i && b != i);
            removed_fns.push(json!(format!("f{i}")));
        }
        removed_fns
    }

    fn remove_edges(&mut self, rng: &mut Rng) -> Vec<Value> {
        // Choose two live edges before this commit adds any (removals apply first).
        let mut gone = Vec::new();
        for _ in 0..2 {
            for _ in 0..20 {
                let (a, b) = self.list[rng.below(self.list.len())];
                if self.live.remove(&(a, b)) {
                    gone.push(json!({"from": format!("f{a}"), "to": format!("f{b}")}));
                    break;
                }
            }
        }
        gone
    }

    fn add_edges(
        &mut self,
        n: usize,
        first_new: usize,
        alive: &[bool],
        rng: &mut Rng,
    ) -> Vec<Value> {
        let mut new_edges = Vec::new();
        for j in first_new..alive.len() {
            let a = pick_alive(rng, alive, n - 3);
            self.live.insert((a, j));
            self.list.push((a, j));
            new_edges.push(edge(a, j, rng));
        }
        for _ in 0..5 {
            let a = pick_alive(rng, alive, n - 4);
            let b = pick_alive(rng, alive, n - 3);
            if a < b && self.live.insert((a, b)) {
                self.list.push((a, b));
                new_edges.push(edge(a, b, rng));
            }
        }
        new_edges
    }
}

fn modify_functions(
    k: usize,
    n: usize,
    codes: &mut [String],
    alive: &[bool],
    protected: &HashSet<usize>,
    rng: &mut Rng,
) -> Vec<Value> {
    let per_mod = (n / 30).clamp(3, 20);
    // Real edits, plus one edit that only changes whitespace (same hash, not "modified").
    let mut modified = Vec::new();
    let mut touched = HashSet::new();
    if k == 1 && alive[n - 50] {
        touched.insert(n - 50);
        codes[n - 50] = code(n - 50, k + 1, rng);
        modified.push(record(n - 50, &codes[n - 50]));
    }
    for _ in 0..per_mod {
        let i = pick_alive(rng, alive, n);
        if !protected.contains(&i) && touched.insert(i) {
            codes[i] = code(i, k + 1, rng);
            modified.push(record(i, &codes[i]));
        }
    }
    let ws = pick_alive(rng, alive, n - 3);
    if touched.insert(ws) {
        codes[ws] = codes[ws].replace("\n    ", "\n        ");
        modified.push(record(ws, &codes[ws]));
    }
    modified
}

fn add_functions(codes: &mut Vec<String>, alive: &mut Vec<bool>, rng: &mut Rng) -> Vec<Value> {
    let mut added = Vec::new();
    for _ in 0..5 {
        let i = codes.len();
        codes.push(code(i, 0, rng));
        alive.push(true);
        added.push(record(i, &codes[i]));
    }
    added
}

fn command_delta(k: usize, first_new: usize, added_cmds: &mut Vec<String>) -> Value {
    let mut cmd_delta = json!({});
    if k % 4 == 2 {
        let id = format!("cmdx{k}");
        cmd_delta["added"] = json!([command(id.clone(), k, first_new)]);
        added_cmds.push(id);
    }
    if k % 6 == 5 && !added_cmds.is_empty() {
        cmd_delta["removed"] = json!([added_cmds.remove(0)]);
    }
    cmd_delta
}

fn generate(n: usize, commits_n: usize) -> (Value, usize) {
    let (n_cmd, n_tests, n_groups) = (
        (n / 15).clamp(5, 300),
        (n / 28).max(30),
        (n / 40).clamp(2, 20),
    );
    // an island: one command whose handler reaches only the last three functions, the last of which
    // shares data with f{n-50}. Editing f{n-50} then reaches that command through the coupling alone.
    let island: Vec<usize> = vec![n - 3, n - 2, n - 1];
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    let crates: Vec<Value> = (0..CRATES)
        .map(|c| json!({"id": format!("c{c}"), "name": format!("synth-{c}")}))
        .collect();
    let mut codes: Vec<String> = (0..n).map(|i| code(i, 0, &mut rng)).collect();
    let functions: Vec<Value> = (0..n).map(|i| record(i, &codes[i])).collect();
    let mut alive = vec![true; n];

    let mut edges = Edges::base(n, &island, &mut rng);
    let base_edges: Vec<Value> = edges
        .list
        .iter()
        .map(|&(a, b)| edge(a, b, &mut rng))
        .collect();
    let roots: Vec<usize> = (0..n_cmd).map(|c| c * 3 % n).collect();
    let commands: Vec<Value> = roots
        .iter()
        .enumerate()
        .map(|(c, &r)| command(format!("cmd{c}"), c, r))
        .collect();
    let mut commands = commands;
    commands.push(command("cmd_island".into(), n_cmd, island[0]));
    let protected: HashSet<usize> = roots.iter().chain(&island).copied().collect();

    let mut commits = Vec::new();
    let mut tests = Vec::new();
    let mut added_cmds: Vec<String> = Vec::new();
    for k in 0..commits_n {
        let removed_fns = edges.remove_function(k, n, &mut alive, &protected, &mut rng);
        let modified = modify_functions(k, n, &mut codes, &alive, &protected, &mut rng);
        let gone = edges.remove_edges(&mut rng);
        // New functions, called from old ones.
        let first_new = codes.len();
        let added = add_functions(&mut codes, &mut alive, &mut rng);
        let new_edges = edges.add_edges(n, first_new, &alive, &mut rng);
        let cmd_delta = command_delta(k, first_new, &mut added_cmds);
        let mut files: Vec<Value> = (0..8)
            .map(|_| json!({"path": format!("crates/c{}/src/m{}.rs", rng.below(CRATES), rng.below(97)), "add": rng.below(40), "del": rng.below(40)}))
            .collect();
        if k % 25 == 0 {
            files.push(json!({"path": "Cargo.lock", "add": 12, "del": 9}));
        }
        let sha = format!("{:07x}", 0x100_0000 + k * 7919);
        if k % 10 == 3 || k + 1 == commits_n {
            tests.push(json!({"name": format!("new_test_{k}"), "crate": "c0", "kind": "unit", "entry": [format!("f{first_new}")], "since": sha}));
        }
        let mut delta = json!({"functions": {"added": added, "modified": modified}, "edges": {"added": new_edges, "removed": gone}});
        if !removed_fns.is_empty() {
            delta["functions"]["removed"] = json!(removed_fns);
        }
        if cmd_delta.as_object().is_some_and(|m| !m.is_empty()) {
            delta["commands"] = cmd_delta;
        }
        commits.push(json!({"sha": sha, "title": format!("합성 커밋 {k}"), "mergedAt": "2026-11-01", "files": files, "delta": delta}));
    }
    for t in 0..n_tests {
        let entry: Vec<String> = (0..1 + t % 2)
            .map(|_| format!("f{}", rng.below(n)))
            .collect();
        tests.push(json!({"name": format!("test_{t}"), "crate": format!("c{}", t % CRATES), "kind": "unit", "entry": entry}));
    }
    tests.push(json!({"name": "island_reads_shared_record", "crate": "c0", "kind": "integration", "entry": [format!("f{}", n - 2)]}));
    let mut couplings: Vec<Value> = vec![
        json!({"id": "g_island", "label": "섬 공유 형식", "functions": [format!("f{}", n - 50), format!("f{}", n - 1)], "note": "f{n-50}가 쓰고 섬이 읽음."}),
    ];
    couplings.extend((0..n_groups)
        .map(|g| json!({"id": format!("g{g}"), "label": format!("공유 형식 {g}"), "functions": [format!("f{}", rng.below(n)), format!("f{}", rng.below(n))], "note": "같은 레코드 형식을 읽고 씀."})));
    let atlas = json!({
        "schema": "repo-atlas/1", "repo": {"name": "synth", "example": true, "version": "0.1.0"}, "crates": crates,
        "base": {"commit": {"sha": "0000001", "title": "base", "mergedAt": "2026-10-01"}, "functions": functions, "edges": base_edges, "commands": commands},
        "commits": commits, "tests": tests, "couplings": couplings,
        "policy": {"fullRunPaths": ["(^|/)(Cargo\\.lock|Cargo\\.toml|build\\.rs)$", "\\.proto$"]},
        "ui": {"start": {"command": "cmd0", "function": "f0"}, "samples": ["합성 함수 입력을 읽어", "k7 m3", "f12 단계", "다음 단계로 넘긴다"]},
    });
    (atlas, edges.list.len())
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
    let (atlas, edge_count) = generate(n, commits_n);
    let text = serde_json::to_string_pretty(&atlas).expect("serialize");
    std::fs::write(out, &text).expect("write");
    eprintln!(
        "{out}: functions {n}, edges {edge_count}, commits {commits_n}, {} KB",
        text.len() / 1000
    );
}
