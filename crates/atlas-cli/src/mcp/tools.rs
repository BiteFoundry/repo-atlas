//! MCP tool schemas and handlers: `atlas_search`, `atlas_trace`, `atlas_coverage`.

use super::{ProtocolVersion, ToolCallResult};
use atlas_engine::View;
use atlas_model::Atlas;
use atlas_model::schema::{Edge, EdgeKind, Function};
use serde_json::{Map, Value, json};
use std::path::Path;

type Out = Result<Value, ToolCallResult>;
type Args = Map<String, Value>;

/// (output key, JSON pointer into the build report). A key ending in `Stored` takes the length of
/// the array there: how many samples the report kept, apart from its full count.
type Field = (&'static str, &'static str);

/// C/C++ report fields (atlas-cpp `BuildReport`).
const CPP: &[Field] = &[
    ("gitState", "/sourceInput/gitState"),
    ("callSitesTotal", "/callSites/total"),
    ("unresolvedCalls", "/callSites/unresolved"),
    ("unresolvedTypeParam", "/callSites/unresolvedTypeParam"),
    ("unresolvedCallRatio", "/unresolvedCallRatio"),
    ("unresolvedCallSitesStored", "/unresolvedCallSites"),
    ("indirectUnresolved", "/indirect/unresolved"),
    ("indirectUnresolvedStored", "/indirect/unresolvedAt"),
    ("failedUnits", "/failedUnits"),
    ("unitsWithErrors", "/unitsWithErrors"),
    ("unitsWithIr", "/unitsWithIr"),
    ("irComplete", "/irComplete"),
    ("unreached", "/unreached"),
];

/// Rust report fields (atlas-extract `BuildReport`).
const RUST: &[Field] = &[
    ("gitState", "/sourceInput/gitState"),
    ("callSitesTotal", "/callSites/total"),
    ("unresolvedCalls", "/unresolvedCalls"),
    ("unresolvedCallRatio", "/unresolvedCallRatio"),
    ("unresolvedCallSitesStored", "/unresolvedCallSites"),
    ("unreached", "/unreached"),
    ("implicitDropMir", "/implicitDropMir"),
];

/// A report with neither, such as the state chart one.
const OTHER: &[Field] = &[("statechart", "/statechart")];

pub(crate) fn definitions(version: ProtocolVersion) -> Value {
    let count = json!({"type": "integer", "minimum": 0});
    let mut tools = [
        json!({
            "name": "atlas_search",
            "description": "Find functions of the call graph by name, summary or keywords (Korean or English). Up to 6 hits in the engine's ranking, with the full ids atlas_trace takes.",
            "inputSchema": {
                "type": "object",
                "properties": {"query": {"type": "string"}},
                "required": ["query"],
            },
        }),
        json!({
            "name": "atlas_trace",
            "description": "One function's direct callers (inbound) and callees (outbound) with every edge's kind, condition and context, paged by offset/limit. With command: the shortest call path from that command's handler to the function, or reachable: false. target is a function id or a name only one function has.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": {"type": "string"},
                    "command": {"type": "string", "description": "command id, such as bin:prod"},
                    "offset": count,
                    "limit": count,
                },
                "required": ["target"],
            },
        }),
        json!({
            "name": "atlas_coverage",
            "description": "Graph totals (functions, edges by kind, inferred and context edges, commands, functions no command reaches) and the build report's unresolved call counts. section: unresolved pages the unresolved call sites the report stores.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "section": {"type": "string", "enum": ["summary", "unresolved"]},
                    "offset": count,
                    "limit": count,
                },
            },
        }),
    ];
    if version == ProtocolVersion::V2025_03_26 {
        for tool in &mut tools {
            tool["annotations"] = json!({"readOnlyHint": true});
        }
    }
    Value::Array(tools.into())
}

pub(crate) fn dispatch(
    atlas: &Atlas,
    view: &View<'_>,
    report_path: Option<&Path>,
    name: &str,
    args: Value,
) -> ToolCallResult {
    let Value::Object(args) = args else {
        return invalid(format!("{name}: arguments must be an object"));
    };
    let out = match name {
        "atlas_search" => search(atlas, view, &args),
        "atlas_trace" => trace(atlas, view, &args),
        "atlas_coverage" => coverage(atlas, view, report_path, &args),
        _ => return invalid(format!("unknown tool: {name}")),
    };
    match out {
        Ok(v) => ToolCallResult::Ok(v),
        Err(e) => e,
    }
}

fn invalid(message: String) -> ToolCallResult {
    ToolCallResult::InvalidParams(message)
}

fn text<'v>(args: &'v Args, key: &str) -> Result<Option<&'v str>, ToolCallResult> {
    match args.get(key) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(invalid(format!("`{key}` must be a string"))),
    }
}

fn count(args: &Args, key: &str, default: usize) -> Result<usize, ToolCallResult> {
    match args.get(key) {
        None => Ok(default),
        Some(v) => v
            .as_u64()
            .map(|n| usize::try_from(n).unwrap_or(usize::MAX))
            .ok_or_else(|| invalid(format!("`{key}` must be a non-negative integer"))),
    }
}

/// What every answer starts with: which data it comes from.
fn head(atlas: &Atlas) -> Value {
    let commit = atlas
        .commits()
        .last()
        .map_or(atlas.base.commit.sha.as_str(), |c| c.sha.as_str());
    json!({
        "project": atlas.repo.name,
        "lang": atlas.repo.lang.as_deref().unwrap_or("rust"),
        "commit": commit,
    })
}

fn function(f: &Function) -> Value {
    json!({"id": f.id, "name": f.name, "file": f.file, "line": f.line, "crate": f.krate})
}

/// An edge as the data writes it (`cond`, `via`, `conf`, `ctx` only when present), without `drop`.
fn edge(e: &Edge, drop: &[&str]) -> Value {
    let mut v = json!(e);
    if let Value::Object(m) = &mut v {
        for k in drop {
            m.shift_remove(*k);
        }
    }
    v
}

/// `items[offset..offset + limit]` under `key`, added to `p` with where the next page starts.
fn page<T>(
    mut p: Value,
    items: &[T],
    offset: usize,
    limit: usize,
    key: &str,
    item: impl Fn(&T) -> Value,
) -> Value {
    let got: Vec<Value> = items.iter().skip(offset).take(limit).map(item).collect();
    let end = offset.saturating_add(got.len());
    let more = end < items.len();
    p["offset"] = json!(offset);
    p["limit"] = json!(limit);
    p["hasMore"] = json!(more);
    p["nextOffset"] = json!(more.then_some(end));
    p[key] = Value::Array(got);
    p
}

fn search(atlas: &Atlas, view: &View<'_>, args: &Args) -> Out {
    let query = text(args, "query")?.ok_or_else(|| invalid("`query` is required".into()))?;
    let hits: Vec<Value> = view
        .search(query)
        .iter()
        .map(|h| {
            let mut v = function(h.function);
            v["score"] = json!(h.score);
            if let Some(s) = &h.function.summary {
                v["summary"] = json!(s);
            }
            v
        })
        .collect();
    let mut out = head(atlas);
    out["query"] = json!(query);
    out["hits"] = Value::Array(hits);
    Ok(out)
}

/// The function `target` names: its id, else the only function with that name.
fn resolve<'a>(view: &View<'a>, target: &str) -> Result<(&'a str, &'a Function), ToolCallResult> {
    if let Some((&id, &f)) = view.snapshot.functions.get_key_value(target) {
        return Ok((id, f));
    }
    let named: Vec<(&'a str, &'a Function)> = view
        .snapshot
        .functions
        .iter()
        .filter(|(_, f)| f.name == target)
        .map(|(&id, &f)| (id, f))
        .collect();
    match named.as_slice() {
        [] => Err(ToolCallResult::ToolError(format!(
            "해당 함수 없음: {target}"
        ))),
        [one] => Ok(*one),
        all => {
            let lines: Vec<String> = all
                .iter()
                .map(|(id, f)| format!("{id} ({}, {}:{})", f.krate, f.file, f.line))
                .collect();
            Err(ToolCallResult::ToolError(format!(
                "이름이 {target}인 함수 {}개, id로 다시 호출:\n{}",
                all.len(),
                lines.join("\n")
            )))
        }
    }
}

fn trace(atlas: &Atlas, view: &View<'_>, args: &Args) -> Out {
    let target = text(args, "target")?
        .filter(|t| !t.is_empty())
        .ok_or_else(|| invalid("`target` is required".into()))?;
    let command = text(args, "command")?;
    let offset = count(args, "offset", 0)?;
    let limit = count(args, "limit", 50)?;
    let (id, f) = resolve(view, target)?;
    let mut t = function(f);
    if let Some(h) = &f.hub {
        t["hub"] = json!(h);
    }
    if let Some(l) = &f.lib_trait {
        t["libTrait"] = json!(l);
    }
    let mut out = head(atlas);
    let Some(command) = command else {
        let inbound = view.callers(id);
        let outbound: Vec<&Edge> = view
            .graph
            .node(id)
            .map(|n| view.graph.out(n).map(|(_, e)| e).collect())
            .unwrap_or_default();
        out["mode"] = json!("neighbors");
        out["target"] = t;
        out["inbound"] = page(
            json!({"total": inbound.len()}),
            &inbound,
            offset,
            limit,
            "edges",
            |&(_, _, e)| edge(e, &["to"]),
        );
        out["outbound"] = page(
            json!({"total": outbound.len()}),
            &outbound,
            offset,
            limit,
            "edges",
            |e| edge(e, &["from"]),
        );
        return Ok(out);
    };
    if !view.snapshot.commands.iter().any(|c| c.id == command) {
        return Err(ToolCallResult::ToolError(format!(
            "해당 커맨드 없음: {command}"
        )));
    }
    let path = view.path_to(command, id);
    out["mode"] = json!("command_path");
    out["command"] = json!(command);
    out["target"] = t;
    out["reachable"] = json!(path.is_some());
    let (ids, edges) = path.unwrap_or_default();
    out["steps"] = ids
        .iter()
        .map(|s| {
            view.snapshot
                .functions
                .get(s)
                .map_or_else(|| json!({"id": s}), |f| function(f))
        })
        .collect();
    out["edges"] = edges.iter().map(|e| edge(e, &[])).collect();
    Ok(out)
}

fn coverage(atlas: &Atlas, view: &View<'_>, report: Option<&Path>, args: &Args) -> Out {
    let section = text(args, "section")?.unwrap_or("summary");
    let offset = count(args, "offset", 0)?;
    let limit = count(args, "limit", 50)?;
    if !matches!(section, "summary" | "unresolved") {
        return Err(invalid(format!(
            "unknown section: {section} (summary | unresolved)"
        )));
    }
    let mut out = head(atlas);
    out["section"] = json!(section);
    let (mut shown, data) = load_report(report);
    if section == "summary" {
        out["graph"] = graph(atlas, view);
        if let Some(v) = &data {
            for &(key, ptr) in kind(v).1 {
                let stored = key.ends_with("Stored");
                shown[key] = match v.pointer(ptr) {
                    Some(Value::Array(a)) if stored => json!(a.len()),
                    Some(x) if !stored => x.clone(),
                    _ => continue,
                };
            }
        }
        out["report"] = shown;
        return Ok(out);
    }
    out["report"] = shown;
    let Some(v) = &data else {
        return Ok(out);
    };
    if let Some(sites) = v.get("unresolvedCallSites").and_then(Value::as_array) {
        let total = if kind(v).0 == "cpp" {
            v.pointer("/callSites/unresolved")
        } else {
            v.get("unresolvedCalls")
        };
        out["callSites"] = samples(total, sites, offset, limit);
    }
    if let Some(at) = v
        .pointer("/indirect/unresolvedAt")
        .and_then(Value::as_array)
    {
        out["indirect"] = samples(v.pointer("/indirect/unresolved"), at, offset, limit);
    }
    Ok(out)
}

/// The `report` block's status, and the report when it reads as JSON. Read on every call: a build
/// writes the report after the atlas.
fn load_report(path: Option<&Path>) -> (Value, Option<Value>) {
    let Some(p) = path else {
        return (json!({"status": "not_provided"}), None);
    };
    let read = std::fs::read_to_string(p)
        .map_err(|e| e.to_string())
        .and_then(|t| serde_json::from_str::<Value>(&t).map_err(|e| e.to_string()));
    let shown = p.display().to_string();
    match read {
        Ok(v) => (
            json!({"status": "ok", "path": shown, "kind": kind(&v).0}),
            Some(v),
        ),
        Err(message) => (
            json!({"status": "error", "path": shown, "message": message}),
            None,
        ),
    }
}

/// Which extractor wrote the report, and the fields to show from it.
fn kind(v: &Value) -> (&'static str, &'static [Field]) {
    if v.pointer("/callSites/unresolved").is_some() || v.get("translationUnits").is_some() {
        ("cpp", CPP)
    } else if v.get("unresolvedCalls").is_some() {
        ("rust", RUST)
    } else {
        ("other", OTHER)
    }
}

/// A page of stored samples, with the report's full count (`total`, only when the report has it)
/// apart from how many it kept.
fn samples(total: Option<&Value>, items: &[Value], offset: usize, limit: usize) -> Value {
    let mut p = json!({});
    if let Some(t) = total {
        p["total"] = t.clone();
    }
    p["storedSamples"] = json!(items.len());
    page(p, items, offset, limit, "items", Value::clone)
}

fn graph(atlas: &Atlas, view: &View<'_>) -> Value {
    use EdgeKind::{Call, Chan, Dyn, Mw, Net, Spawn};
    let edges: Vec<&Edge> = view.snapshot.edges.values().flatten().copied().collect();
    let mut by_kind = Map::new();
    for k in [Call, Mw, Dyn, Chan, Spawn, Net] {
        let n = edges.iter().filter(|e| e.kind == k).count();
        by_kind.insert(k.as_str().into(), json!(n));
    }
    let inferred = edges.iter().filter(|e| e.conf.is_some()).count();
    let ratio = if edges.is_empty() {
        0.0
    } else {
        (inferred as f64 / edges.len() as f64 * 10_000.0).round() / 10_000.0
    };
    let functions = view.snapshot.functions.len();
    let u = view.unreached();
    let mut g = json!({
        "functions": functions,
        "edges": edges.len(),
        "edgesByKind": by_kind,
        "inferredEdges": inferred,
        "inferredEdgeRatio": ratio,
        "ctxEdges": edges.iter().filter(|e| e.ctx.is_some()).count(),
        "commands": view.snapshot.commands.len(),
        "unreached": {
            "command": functions - u.library.len() - u.under_library.len() - u.nowhere.len(),
            "library": u.library.len(),
            "underLibrary": u.under_library.len(),
            "nowhere": u.nowhere.len(),
            "traits": u.traits,
        },
    });
    if let Some(ix) = &atlas.index {
        g["index"] = json!(ix);
    }
    g
}

#[cfg(test)]
mod tests {
    use super::*;
    use atlas_engine::Engine;
    use atlas_model::schema::{BaseCommit, Repo};
    use pretty_assertions::assert_eq;
    use std::path::PathBuf;

    fn fixture(rel: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures")
            .join(rel)
    }

    fn read(rel: &str) -> Value {
        let text = std::fs::read_to_string(fixture(rel)).expect(rel);
        serde_json::from_str(&text).expect(rel)
    }

    /// The tools on the last snapshot, as `mcp::run` serves them.
    fn with_view<R>(atlas: &Atlas, f: impl FnOnce(&View<'_>) -> R) -> R {
        let engine = Engine::new(atlas).expect("engine");
        let view = engine.view(engine.history().len() - 1);
        f(&view)
    }

    fn ok(r: ToolCallResult) -> Value {
        match r {
            ToolCallResult::Ok(v) => v,
            other => panic!("not Ok: {other:?}"),
        }
    }

    fn tool_error(r: ToolCallResult) -> String {
        match r {
            ToolCallResult::ToolError(m) => m,
            other => panic!("not ToolError: {other:?}"),
        }
    }

    /// Functions named after the last `::` part of their id, in crate `app`.
    fn small(ids: &[&str], edges: Value, commands: &[(&str, &str)]) -> Atlas {
        let functions: Vec<Value> = ids
            .iter()
            .map(|id| {
                json!({"id": id, "crate": "app", "name": id.rsplit("::").next(), "file": "src/lib.rs",
                       "line": 1, "code": "", "hash": ""})
            })
            .collect();
        let commands: Vec<Value> = commands
            .iter()
            .map(|(id, root)| json!({"id": id, "group": "bin", "verb": "RUN", "label": id, "root": root}))
            .collect();
        Atlas::from_value(json!({
            "schema": atlas_model::SCHEMA,
            "repo": {"name": "t"},
            "crates": [{"id": "app", "name": "app"}],
            "base": {"commit": {"sha": "abc"}, "functions": functions, "edges": edges, "commands": commands},
        }))
        .expect("atlas")
    }

    /// atlas-engine's context case: `nested` goes on to `BgImpl::run` only in the product context
    /// (c0) and to `InlineImpl::run` only in the driver context (c1).
    fn context_atlas() -> Atlas {
        small(
            &[
                "app::prod_main",
                "app::driver_entry",
                "app::dispatch",
                "app::nested",
                "app::BgImpl::run",
                "app::InlineImpl::run",
            ],
            json!([
                {"from": "app::prod_main", "to": "app::dispatch", "kind": "spawn", "ctx": [{"to": "c0"}]},
                {"from": "app::driver_entry", "to": "app::dispatch", "kind": "call", "ctx": [{"to": "c1"}]},
                {"from": "app::dispatch", "to": "app::nested", "kind": "call",
                 "ctx": [{"from": "c0", "to": "c0"}, {"from": "c1", "to": "c1"}]},
                {"from": "app::nested", "to": "app::BgImpl::run", "kind": "dyn", "conf": "inferred",
                 "ctx": [{"from": "c0"}]},
                {"from": "app::nested", "to": "app::InlineImpl::run", "kind": "dyn", "conf": "inferred",
                 "ctx": [{"from": "c1"}]},
            ]),
            &[("bin:prod", "app::prod_main")],
        )
    }

    #[test]
    fn definitions_list_three_tools_and_annotate_only_2025_03_26() {
        for version in [ProtocolVersion::V2024_11_05, ProtocolVersion::V2025_03_26] {
            let tools = definitions(version);
            let tools = tools.as_array().expect("array");
            let names: Vec<&Value> = tools.iter().map(|t| &t["name"]).collect();
            assert_eq!(names, ["atlas_search", "atlas_trace", "atlas_coverage"]);
            for t in tools {
                assert_eq!(t["inputSchema"]["type"], "object");
                assert!(t["description"].as_str().is_some_and(|d| !d.is_empty()));
                assert!(t.get("outputSchema").is_none() && t.get("_meta").is_none());
                let annotations = (version == ProtocolVersion::V2025_03_26)
                    .then(|| json!({"readOnlyHint": true}));
                assert_eq!(t.get("annotations"), annotations.as_ref());
            }
        }
    }

    #[test]
    fn search_follows_the_strata_golden_order() {
        let raw = read("strata/atlas-data.json");
        let last_sha = raw["commits"]
            .as_array()
            .and_then(|c| c.last())
            .expect("commits")["sha"]
            .clone();
        let atlas = Atlas::from_value(raw).expect("strata");
        let golden = read("strata/golden/search.json");
        with_view(&atlas, |view| {
            for g in golden.as_array().expect("golden") {
                let out = ok(dispatch(
                    &atlas,
                    view,
                    None,
                    "atlas_search",
                    json!({"query": g["q"]}),
                ));
                let got: Vec<Value> = out["hits"]
                    .as_array()
                    .expect("hits")
                    .iter()
                    .map(|h| json!([h["id"], h["score"]]))
                    .collect();
                assert_eq!(Value::Array(got), g["results"], "{}", g["q"]);
                assert_eq!(
                    (&out["project"], &out["lang"], &out["commit"], &out["query"]),
                    (&json!("strata"), &json!("rust"), &last_sha, &g["q"])
                );
            }
            let out = ok(dispatch(
                &atlas,
                view,
                None,
                "atlas_search",
                json!({"query": "객체를 삭제하면 디스크에서 실제로 지워지는 곳이 어디야?"}),
            ));
            let first = &out["hits"][0];
            let f = view.snapshot.functions["purge"];
            assert_eq!(
                first,
                &json!({"id": "purge", "name": f.name, "file": f.file, "line": f.line, "crate": f.krate,
                        "score": 1774, "summary": f.summary})
            );
        });
    }

    #[test]
    fn bad_arguments_are_invalid_params() {
        let atlas = small(&["app::a"], json!([]), &[]);
        with_view(&atlas, |view| {
            for (name, args) in [
                ("atlas_search", json!({})),
                ("atlas_search", json!({"query": 1})),
                ("atlas_search", json!(["q"])),
                ("atlas_trace", json!({})),
                ("atlas_trace", json!({"target": ""})),
                ("atlas_trace", json!({"target": "a", "command": 1})),
                ("atlas_trace", json!({"target": "a", "offset": -1})),
                ("atlas_trace", json!({"target": "a", "limit": 1.5})),
                ("atlas_coverage", json!({"section": "all"})),
                ("atlas_coverage", json!({"offset": "1"})),
            ] {
                let r = dispatch(&atlas, view, None, name, args.clone());
                assert!(
                    matches!(r, ToolCallResult::InvalidParams(_)),
                    "{name} {args}: {r:?}"
                );
            }
            assert_eq!(
                dispatch(&atlas, view, None, "atlas_nope", json!({})),
                ToolCallResult::InvalidParams("unknown tool: atlas_nope".into())
            );
            // no upper bound on limit
            let all = ok(dispatch(
                &atlas,
                view,
                None,
                "atlas_trace",
                json!({"target": "a", "limit": u64::MAX}),
            ));
            assert_eq!(all["inbound"]["limit"], u64::MAX);
        });
    }

    #[test]
    fn target_resolves_by_id_then_unique_name_and_lists_every_namesake() {
        let mut ids = vec!["app::solo".to_string()];
        ids.extend((0..12).map(|i| format!("m{i}::dup")));
        let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
        let atlas = small(&ids, json!([]), &[]);
        with_view(&atlas, |view| {
            let trace = |target: &str| {
                dispatch(&atlas, view, None, "atlas_trace", json!({"target": target}))
            };
            assert_eq!(ok(trace("m3::dup"))["target"]["id"], "m3::dup");
            assert_eq!(ok(trace("solo"))["target"]["id"], "app::solo");
            let all = tool_error(trace("dup"));
            assert!(all.contains("12개"), "{all}");
            for i in 0..12 {
                assert!(
                    all.contains(&format!("m{i}::dup (app, src/lib.rs:1)")),
                    "{all}"
                );
            }
            assert_eq!(tool_error(trace("nope")), "해당 함수 없음: nope");
        });
    }

    #[test]
    fn neighbors_page_both_directions_with_every_edge_field() {
        let atlas = context_atlas();
        with_view(&atlas, |view| {
            let trace = |args: Value| ok(dispatch(&atlas, view, None, "atlas_trace", args));
            assert_eq!(
                trace(json!({"target": "app::dispatch", "limit": 1})),
                json!({
                    "project": "t", "lang": "rust", "commit": "abc", "mode": "neighbors",
                    "target": {"id": "app::dispatch", "name": "dispatch", "file": "src/lib.rs", "line": 1, "crate": "app"},
                    "inbound": {"total": 2, "offset": 0, "limit": 1, "hasMore": true, "nextOffset": 1,
                                "edges": [{"from": "app::prod_main", "kind": "spawn", "ctx": [{"to": "c0"}]}]},
                    "outbound": {"total": 1, "offset": 0, "limit": 1, "hasMore": false, "nextOffset": null,
                                 "edges": [{"to": "app::nested", "kind": "call",
                                            "ctx": [{"from": "c0", "to": "c0"}, {"from": "c1", "to": "c1"}]}]},
                })
            );
            let next = trace(json!({"target": "app::dispatch", "offset": 1, "limit": 1}));
            assert_eq!(
                next["inbound"]["edges"],
                json!([{"from": "app::driver_entry", "kind": "call", "ctx": [{"to": "c1"}]}])
            );
            assert_eq!(
                (&next["inbound"]["hasMore"], &next["inbound"]["nextOffset"]),
                (&json!(false), &Value::Null)
            );
            assert_eq!(next["outbound"]["edges"], json!([]));
        });
    }

    #[test]
    fn command_path_follows_call_contexts() {
        let atlas = context_atlas();
        with_view(&atlas, |view| {
            let trace = |args: Value| dispatch(&atlas, view, None, "atlas_trace", args);
            let bg = ok(trace(
                json!({"target": "app::BgImpl::run", "command": "bin:prod"}),
            ));
            assert_eq!(
                (&bg["mode"], &bg["command"], &bg["reachable"]),
                (&json!("command_path"), &json!("bin:prod"), &json!(true))
            );
            let steps: Vec<&Value> = bg["steps"]
                .as_array()
                .expect("steps")
                .iter()
                .map(|s| &s["id"])
                .collect();
            assert_eq!(
                steps,
                [
                    "app::prod_main",
                    "app::dispatch",
                    "app::nested",
                    "app::BgImpl::run"
                ]
            );
            assert_eq!(
                bg["steps"][3],
                json!({"id": "app::BgImpl::run", "name": "run", "file": "src/lib.rs", "line": 1, "crate": "app"})
            );
            assert_eq!(
                bg["edges"],
                json!([
                    {"from": "app::prod_main", "to": "app::dispatch", "kind": "spawn", "ctx": [{"to": "c0"}]},
                    {"from": "app::dispatch", "to": "app::nested", "kind": "call",
                     "ctx": [{"from": "c0", "to": "c0"}, {"from": "c1", "to": "c1"}]},
                    {"from": "app::nested", "to": "app::BgImpl::run", "kind": "dyn", "conf": "inferred",
                     "ctx": [{"from": "c0"}]},
                ])
            );
            let inline = ok(trace(
                json!({"target": "app::InlineImpl::run", "command": "bin:prod"}),
            ));
            assert_eq!(
                (&inline["reachable"], &inline["steps"], &inline["edges"]),
                (&json!(false), &json!([]), &json!([]))
            );
            assert_eq!(
                tool_error(trace(
                    json!({"target": "app::BgImpl::run", "command": "bin:nope"})
                )),
                "해당 커맨드 없음: bin:nope"
            );
        });
    }

    /// fixtures/cpp-precise from the C/C++ extractor: `target_->Open(…)` in `Wrapper::Open` is an
    /// inferred dyn edge to each definition, never to `Wrapper::Open` itself. Built from compile
    /// commands of a copy without CMakeLists.txt (atlas-cpp's `folder_targets_name_a_program_after_its_file`),
    /// so only libclang is needed; without it the test says so and passes, as atlas-cpp's own tests do.
    #[test]
    fn trace_shows_cpp_precise_open_targets_without_itself() {
        if let Err(e) = atlas_cpp::libclang_available() {
            eprintln!("SKIP: libclang 없음: {e}");
            return;
        }
        let dir =
            std::env::temp_dir().join(format!("atlas-mcp-tools-{}-precise", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["include/precise", "src"] {
            std::fs::create_dir_all(dir.join(sub)).expect("dir");
            for e in std::fs::read_dir(fixture("cpp-precise").join(sub)).expect("read") {
                let p = e.expect("entry").path();
                std::fs::copy(&p, dir.join(sub).join(p.file_name().expect("name"))).expect("copy");
            }
        }
        let include = format!("-I{}", dir.join("include").display());
        let cc: Vec<Value> = [
            "src/env.cpp",
            "src/precise.cpp",
            "src/scope.cpp",
            "src/text.cpp",
        ]
        .iter()
        .map(|f| {
            let file = dir.join(f).display().to_string();
            json!({"directory": dir.display().to_string(), "file": file,
                       "arguments": ["c++", "-std=c++17", include, "-c", file]})
        })
        .collect();
        let cc_path = dir.join("compile_commands.json");
        std::fs::write(&cc_path, Value::Array(cc).to_string()).expect("write compile commands");
        let built = atlas_cpp::build(&atlas_cpp::Options {
            dir: dir.clone(),
            compile_commands: Some(cc_path),
            jobs: 2,
            worker: None,
            repo: Repo {
                name: "cpp-precise".into(),
                badge: None,
                example: None,
                version: None,
                lang: None,
            },
            commit: BaseCommit {
                sha: "0000000".into(),
                title: None,
                pr: None,
                merged_at: None,
            },
            config: &atlas_extract::config::Config::default(),
        });
        let _ = std::fs::remove_dir_all(&dir);
        let atlas = built.expect("cpp-precise build").atlas;
        let at = |file: &str, line: u32| {
            atlas
                .base
                .functions
                .iter()
                .find(|f| f.file == file && f.line == line)
                .map(|f| f.id.clone())
                .unwrap_or_else(|| panic!("no function at {file}:{line}"))
        };
        let (wrapper, disk, mem) = (
            at("include/precise/env.h", 21),
            at("src/env.cpp", 13),
            at("src/env.cpp", 17),
        );
        let out = with_view(&atlas, |view| {
            ok(dispatch(
                &atlas,
                view,
                None,
                "atlas_trace",
                json!({"target": wrapper}),
            ))
        });
        assert_eq!(
            (&out["lang"], &out["target"]["id"]),
            (&json!("cpp"), &json!(wrapper))
        );
        let dyns: Vec<&Value> = out["outbound"]["edges"]
            .as_array()
            .expect("edges")
            .iter()
            .filter(|e| e["kind"] == "dyn")
            .collect();
        assert_eq!(
            dyns,
            [
                &json!({"to": disk, "kind": "dyn", "conf": "inferred"}),
                &json!({"to": mem, "kind": "dyn", "conf": "inferred"})
            ]
        );
        assert!(
            out["outbound"]["edges"]
                .as_array()
                .expect("edges")
                .iter()
                .all(|e| e["to"] != json!(wrapper)),
            "{out}"
        );
    }

    #[test]
    fn coverage_summary_counts_the_graph() {
        let atlas = context_atlas();
        let out = with_view(&atlas, |view| {
            ok(dispatch(&atlas, view, None, "atlas_coverage", json!({})))
        });
        assert_eq!(
            out,
            json!({
                "project": "t", "lang": "rust", "commit": "abc", "section": "summary",
                "graph": {
                    "functions": 6, "edges": 5,
                    "edgesByKind": {"call": 2, "mw": 0, "dyn": 2, "chan": 0, "spawn": 1, "net": 0},
                    "inferredEdges": 2, "inferredEdgeRatio": 0.4, "ctxEdges": 5, "commands": 1,
                    "unreached": {"command": 4, "library": 0, "underLibrary": 0, "nowhere": 2, "traits": []},
                },
                "report": {"status": "not_provided"},
            })
        );
    }

    fn temp_report(name: &str, text: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "atlas-mcp-tools-{}-{name}.json",
            std::process::id()
        ));
        std::fs::write(&p, text).expect("write report");
        p
    }

    #[test]
    fn coverage_projects_each_report_kind_without_inventing_numbers() {
        let atlas = small(&["app::a"], json!([]), &[]);
        let cpp = temp_report(
            "cpp",
            &json!({
                "sourceInput": {"gitState": "clean", "filesRead": 3},
                "lang": "cpp", "translationUnits": 4, "failedUnits": [], "unitsWithErrors": 0,
                "unitsWithIr": 4, "irComplete": true,
                "callSites": {"total": 50000, "unresolved": 8143, "unresolvedTypeParam": 1841},
                "unresolvedCallRatio": 0.1629,
                "unresolvedCallSites": ["a.cc:1 f", "a.cc:2 g", "a.cc:3 h"],
                "unreached": 12,
                "indirect": {"unresolved": 94, "unresolvedAt": ["b.cc:7 cb", "b.cc:9 fp"]},
            })
            .to_string(),
        );
        let rust_report = |unresolved: u64| {
            json!({
                "callSites": {"total": 900, "workspace": 700},
                "unresolvedCalls": unresolved, "unresolvedCallRatio": 0.0033,
                "unresolvedCallSites": ["src/a.rs:1 f", "src/a.rs:2 g", "src/a.rs:3 h"],
                "unreached": {"total": 5, "library": 1, "underLibrary": 0, "nowhere": 4},
            })
            .to_string()
        };
        let rust = temp_report("rust", &rust_report(3));
        let chart = temp_report("chart", &json!({"statechart": {"actions": 2}}).to_string());
        let corrupt = temp_report("corrupt", "{\"callSites\": ");
        let missing = std::env::temp_dir().join(format!(
            "atlas-mcp-tools-{}-missing.json",
            std::process::id()
        ));
        let shown = |p: &Path| json!(p.display().to_string());
        with_view(&atlas, |view| {
            let cov = |report: Option<&Path>, args: Value| {
                ok(dispatch(&atlas, view, report, "atlas_coverage", args))
            };
            let summary = |p: &Path| cov(Some(p), json!({}))["report"].clone();
            assert_eq!(
                summary(&cpp),
                json!({
                    "status": "ok", "path": shown(&cpp), "kind": "cpp", "gitState": "clean",
                    "callSitesTotal": 50000, "unresolvedCalls": 8143, "unresolvedTypeParam": 1841,
                    "unresolvedCallRatio": 0.1629, "unresolvedCallSitesStored": 3,
                    "indirectUnresolved": 94, "indirectUnresolvedStored": 2, "failedUnits": [],
                    "unitsWithErrors": 0, "unitsWithIr": 4, "irComplete": true, "unreached": 12,
                })
            );
            assert_eq!(
                summary(&rust),
                json!({
                    "status": "ok", "path": shown(&rust), "kind": "rust", "callSitesTotal": 900,
                    "unresolvedCalls": 3, "unresolvedCallRatio": 0.0033, "unresolvedCallSitesStored": 3,
                    "unreached": {"total": 5, "library": 1, "underLibrary": 0, "nowhere": 4},
                })
            );
            assert_eq!(
                summary(&chart),
                json!({"status": "ok", "path": shown(&chart), "kind": "other", "statechart": {"actions": 2}})
            );
            for bad in [&corrupt, &missing] {
                let r = summary(bad);
                assert_eq!((&r["status"], &r["path"]), (&json!("error"), &shown(bad)));
                assert!(r["message"].as_str().is_some_and(|m| !m.is_empty()), "{r}");
            }
            assert_eq!(
                cov(None, json!({}))["report"],
                json!({"status": "not_provided"})
            );
            // read again on each call
            std::fs::write(&rust, rust_report(4)).expect("rewrite report");
            assert_eq!(summary(&rust)["unresolvedCalls"], 4);

            // unresolved: the report's full count apart from the samples it kept, call sites apart
            // from indirect calls
            let cpp_page = cov(
                Some(&cpp),
                json!({"section": "unresolved", "offset": 1, "limit": 1}),
            );
            assert_eq!(
                cpp_page["report"],
                json!({"status": "ok", "path": shown(&cpp), "kind": "cpp"})
            );
            assert_eq!(
                cpp_page["callSites"],
                json!({"total": 8143, "storedSamples": 3, "offset": 1, "limit": 1, "hasMore": true,
                       "nextOffset": 2, "items": ["a.cc:2 g"]})
            );
            assert_eq!(
                cpp_page["indirect"],
                json!({"total": 94, "storedSamples": 2, "offset": 1, "limit": 1, "hasMore": false,
                       "nextOffset": null, "items": ["b.cc:9 fp"]})
            );
            let rust_page = cov(Some(&rust), json!({"section": "unresolved"}));
            assert_eq!(
                rust_page["callSites"],
                json!({"total": 4, "storedSamples": 3, "offset": 0, "limit": 50, "hasMore": false,
                       "nextOffset": null, "items": ["src/a.rs:1 f", "src/a.rs:2 g", "src/a.rs:3 h"]})
            );
            assert!(rust_page.get("indirect").is_none());
            for p in [&chart, &corrupt] {
                let out = cov(Some(p), json!({"section": "unresolved"}));
                assert!(
                    out.get("callSites").is_none() && out.get("indirect").is_none(),
                    "{out}"
                );
            }
            assert_eq!(
                cov(None, json!({"section": "unresolved"})),
                json!({"project": "t", "lang": "rust", "commit": "abc", "section": "unresolved",
                       "report": {"status": "not_provided"}})
            );
        });
        for p in [cpp, rust, chart, corrupt] {
            let _ = std::fs::remove_file(p);
        }
    }
}
