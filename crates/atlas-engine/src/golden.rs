//! The golden file format (fixtures/<name>/golden/*.json). The engine is the reference: these
//! functions write the files, and scripts/golden.mjs checks the viewer's engine against them.

use crate::diff::{Diff, Engine, Evidence, Reason, RuleId, RuleLevel};
use crate::view::View;
use serde_json::{Map, Value, json};

/// `JSON.stringify(v, null, 1)` plus a final newline: the bytes of a golden file.
pub fn to_text(v: &Value) -> String {
    let mut buf = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(
        &mut buf,
        serde_json::ser::PrettyFormatter::with_indent(b" "),
    );
    serde::Serialize::serialize(v, &mut ser).expect("serializing to memory");
    let mut s = String::from_utf8(buf).expect("serde_json writes UTF-8");
    s.push('\n');
    s
}

/// Every snapshot: functions, edges, commands, shortest paths per command, kinship per function.
pub fn snapshots(engine: &Engine<'_>) -> Value {
    let h = engine.history();
    let all = h.snapshots();
    Value::Array(
        all.iter()
            .enumerate()
            .map(|(i, snap)| {
                let view = View::new(snap.clone());
                let g = &view.graph;
                let mut shortest = Map::new();
                for (ci, c) in snap.commands.iter().enumerate() {
                    let rows: Vec<Value> = match view.shortest_at(ci) {
                        Some(r) => g
                            .functions()
                            .filter_map(|n| {
                                r.get(n)
                                    .map(|s| json!([g.id(n), s.d, s.ind, s.prev.map(|p| g.id(p))]))
                            })
                            .collect(),
                        None => Vec::new(),
                    };
                    shortest.insert(c.id.clone(), Value::Array(rows));
                }
                let mut kinship = Map::new();
                for id in snap.functions.keys() {
                    let rows: Vec<Value> = view
                        .kinship(id)
                        .iter()
                        .map(|k| json!([k.command.id, k.d, k.ind, k.via]))
                        .collect();
                    kinship.insert(id.to_string(), Value::Array(rows));
                }
                json!({
                    "commit": h.sha(i),
                    "functions": snap.functions.keys().collect::<Vec<_>>(),
                    "edges": snap.edge_keys(),
                    "commands": snap.commands.iter().map(|c| &c.id).collect::<Vec<_>>(),
                    "shortest": shortest,
                    "kinship": kinship,
                })
            })
            .collect(),
    )
}

pub fn reason(r: &Reason) -> Value {
    match r {
        Reason::Coverage => json!({"kind": "coverage"}),
        Reason::New => json!({"kind": "new"}),
        Reason::Call { function, d } => json!({"kind": "call", "fn": function, "d": d}),
        Reason::Dep { id, kind } => json!({"kind": "dep", "depKind": kind.as_str(), "id": id}),
        Reason::InputFile { path } => json!({"kind": "inputFile", "path": path}),
        Reason::Data { group, function } => json!({"kind": "data", "group": group, "fn": function}),
    }
}

/// One comparison in the golden format. Also what `repo-atlas diff --format json` prints.
pub fn diff(d: &Diff<'_>) -> Value {
    let impact: Vec<Value> = d
        .impact
        .iter()
        .map(|x| {
            let mut v = json!({
                "command": x.command, "kind": x.kind.as_str(), "d": x.d, "ind": x.ind, "via": x.via, "path": x.path,
                "edgeKinds": x.edges.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
            });
            if let Some(g) = &x.group {
                v["group"] = json!(g);
            }
            v
        })
        .collect();
    let rules: Vec<Value> = d
        .rules
        .iter()
        .map(|r| {
            let id = match r.id {
                RuleId::Deps => "deps",
                RuleId::Coupling => "coupling",
                RuleId::Hub => "hub",
                RuleId::Coverage => "coverage",
                RuleId::Dyn => "dyn",
            };
            let level = match r.level {
                RuleLevel::Full => "full",
                RuleLevel::Widen => "widen",
                RuleLevel::Info => "info",
            };
            let evidence = match &r.evidence {
                Evidence::Deps { paths } => json!({"paths": paths}),
                Evidence::Coupling { groups } => json!({"groups": groups}),
                Evidence::Hub { functions, crates } => json!({"fns": functions, "crates": crates}),
                Evidence::Coverage { gaps, paths, binaries, packages } =>
                    json!({"gaps": gaps, "paths": paths, "binaries": binaries, "packages": packages}),
                Evidence::Dyn => json!({}),
            };
            json!({"id": id, "level": level, "hit": r.hit, "evidence": evidence})
        })
        .collect();
    json!({
        "base": d.base_sha, "head": d.head_sha,
        "functions": {"added": d.added, "modified": d.modified, "removed": d.removed},
        "edges": {"added": d.edges_added, "removed": d.edges_removed},
        "commandsAdded": d.commands_added,
        "files": d.files.iter().map(|f| json!({"path": f.path, "add": f.add, "del": f.del, "sha": f.sha})).collect::<Vec<_>>(),
        "impact": impact,
        "tests": d.tests.iter().map(|t| {
            let mut v = json!({"name": t.name, "reason": reason(&t.reason)});
            if let Some(id) = &t.id {
                v["id"] = json!(id);
            }
            v
        }).collect::<Vec<_>>(),
        "skipped": d.skipped.iter().map(|t| &t.name).collect::<Vec<_>>(),
        "rules": rules,
        "verdict": d.verdict.as_str(),
    })
}

/// Every pair base < head.
pub fn diffs(engine: &Engine<'_>) -> Value {
    let n = engine.history().len();
    Value::Array(
        (0..n)
            .flat_map(|bi| (bi + 1..n).map(move |hi| (bi, hi)))
            .map(|(bi, hi)| diff(&engine.diff(bi, hi)))
            .collect(),
    )
}

/// Search on the last snapshot: the data's `ui.samples`, then `extra`.
pub fn search(engine: &Engine<'_>, extra: &[String]) -> Value {
    let h = engine.history();
    let view = View::new(h.snapshot(h.len() - 1));
    let samples = engine
        .atlas()
        .ui
        .as_ref()
        .and_then(|u| u.samples.clone())
        .unwrap_or_default();
    Value::Array(
        samples
            .iter()
            .chain(extra)
            .map(|q| {
                let hits: Vec<Value> = view
                    .search(q)
                    .iter()
                    .map(|hit| json!([hit.function.id, hit.score]))
                    .collect();
                json!({"q": q, "tokens": crate::search::tokens(q), "results": hits})
            })
            .collect(),
    )
}
