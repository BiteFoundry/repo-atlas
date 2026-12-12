//! MCP tool schemas and handlers: `atlas_search`, `atlas_trace`, `atlas_symbol`,
//! `atlas_graph_diff`, `atlas_coverage`, `atlas_impact`, `atlas_tests_for`, `atlas_hotspots`,
//! `atlas_refs`, `atlas_smells`; and which snapshot of `--data NAME=PATH` a call is for.

use super::{ActiveSlot, ProtocolVersion, Session, ToolCallResult};
use atlas_engine::{
    ChangeKind, GraphDiffOptions, HotspotOptions, HotspotSort, HotspotWeights, ImpactCaller,
    ImpactOptions, RefAccessFilter, RefsOptions, SmellKind, SmellOptions, View, build_refs_index,
    extract_signature, graph_diff,
};
use atlas_model::Atlas;
use atlas_model::schema::{Edge, EdgeKind, Function, OverrideRef, RefKind};
use serde_json::{Map, Value, json};
use std::path::Path;

/// The items of one page serialize to at most this many bytes (the first item always goes in).
const PAGE_BYTES: usize = 8192;
/// The largest atlas file `atlas_graph_diff` reads.
const DIFF_FILE_MAX: u64 = 256 << 20;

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
    ("refsOpUnknown", "/refsOpUnknown"),
    ("peakRssBytes", "/peakRssBytes"),
    ("workerPeakRssBytes", "/workerPeakRssBytes"),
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

/// The declaration of `f`: stored in `--no-code` data, else read from its code.
fn signature_of(f: &Function) -> String {
    (f.signature.clone()).unwrap_or_else(|| extract_signature(&f.code))
}

pub(crate) fn definitions(version: ProtocolVersion) -> Value {
    let count = json!({"type": "integer", "minimum": 0});
    let weight = json!({"type": "number", "minimum": 0});
    let mut tools = [
        json!({
            "name": "atlas_search",
            "description": "Find functions of the call graph by name, summary or keywords (Korean or English); ~Foo and operator|= find a destructor or operator by name. Up to 6 hits in the engine's ranking, with the full ids atlas_trace takes. file_prefix keeps only functions in files under that path.",
            "inputSchema": {
                "type": "object",
                "properties": {"query": {"type": "string"}, "file_prefix": {"type": "string"}},
                "required": ["query"],
            },
        }),
        json!({
            "name": "atlas_trace",
            "description": "One function's callers (inbound) and callees (outbound) with every edge's kind, condition, context and call sites, counted as direct and inferred, paged by offset/limit; outbound.completeness says whether the callees are all of them. With command: the shortest call path from that command's handler to the function, or reachable: false. direct_only leaves inferred edges out. target is a function id, a symbol (USR) or a name only one function has; found: false when the snapshot has no such function.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": {"type": "string"},
                    "command": {"type": "string", "description": "command id, such as bin:prod"},
                    "direct_only": {"type": "boolean"},
                    "offset": count,
                    "limit": count,
                },
                "required": ["target"],
            },
        }),
        json!({
            "name": "atlas_symbol",
            "description": "One function's record: signature, file and lines, access and qualifiers, the methods it overrides and the functions that override it (overriddenBy), unresolved and indirect call counts. A pure virtual or declared-only method that others override answers declaredOnly: true with its overriders. target as in atlas_trace.",
            "inputSchema": {
                "type": "object",
                "properties": {"target": {"type": "string"}},
                "required": ["target"],
            },
        }),
        json!({
            "name": "atlas_graph_diff",
            "description": "Compare another atlas file (basePath) or named snapshot (baseSnapshot) with this snapshot, or with headPath or headSnapshot: functions added, removed, bodyChanged and semanticOnly (same body, direct calls changed), edges added and removed, command reachability. hasSemHash: true means both sides carry semantic hashes, and the function sections then also have semChanged, depChanged and cosmeticOnly. items are paged by offset/limit, each with its section; counts has every section's size. renames maps a base symbol or id to its head one. expect: refactor adds refactorCheck: whether the functions kept still reach each other over direct edges.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "basePath": {"type": "string", "description": "exactly one of basePath and baseSnapshot is required"},
                    "baseSnapshot": {"type": "string", "description": "a --data name"},
                    "headPath": {"type": "string"},
                    "headSnapshot": {"type": "string", "description": "a --data name; not with headPath"},
                    "renames": {"type": "object", "additionalProperties": {"type": "string"}},
                    "expect": {"type": "string", "enum": ["refactor"]},
                    "offset": count,
                    "limit": count,
                },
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
        json!({
            "name": "atlas_impact",
            "description": "What a change to one function touches: its direct and transitive callers (up to depth), the commands and public surfaces (Tcl commands, app variables, messages) that reach it, the tests that cover it, and a risk score with the factors behind it. change is the kind of edit: rename, signature, body, delete or move. Every answer has counts for all sections and risk; section picks the list paged by offset/limit (summary pages direct). A pure virtual or declared-only method expands to its overriders (target.declarationOnly, target.expandedTo). completeness as in atlas_trace; callers are always a lower bound. target as in atlas_trace.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": {"type": "string"},
                    "change": {"type": "string", "enum": ["rename", "signature", "body", "delete", "move"]},
                    "depth": {"type": "integer", "minimum": 0, "maximum": 10, "default": 3},
                    "direct_only": {"type": "boolean"},
                    "section": {"type": "string", "enum": IMPACT_SECTIONS, "default": "summary"},
                    "offset": count,
                    "limit": count,
                },
                "required": ["target", "change"],
            },
        }),
        json!({
            "name": "atlas_tests_for",
            "description": "The tests that reach one function: statically, from the tests' entry functions over the call graph, and from a coverage sidecar when one is loaded (hasCoverageSidecar). Each test has its source (static, coverage or static+coverage); counts has total, static and coverage; tests are paged by offset/limit. A pure virtual or declared-only method expands to its overriders, as in atlas_impact. target as in atlas_trace.",
            "inputSchema": {
                "type": "object",
                "properties": {"target": {"type": "string"}, "offset": count, "limit": count},
                "required": ["target"],
            },
        }),
        json!({
            "name": "atlas_hotspots",
            "description": "Functions worth refactoring first, ranked by a weighted score of static complexity (cyclomatic, nesting, lines), fan-in and fan-out and, from a metrics sidecar when one is loaded (hasProfile, hasHistory), profile CPU share and change history. History is per file (historyGranularity: file): every function of a file shares its churn, authors and OWNERS. Each row has its metrics and the factors behind its score. scope_prefix keeps functions in files under that path, crate one crate, min_lines functions at least that long; sort_by orders by the score or one metric; weights replaces the default weights (complexity 0.30, fan_in 0.25, fan_out 0.15, churn 0.15, profile 0.15) factor by factor. Paged by offset/limit, 20 by default.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scope_prefix": {"type": "string"},
                    "crate": {"type": "string"},
                    "min_lines": count,
                    "sort_by": {"type": "string", "enum": HOTSPOT_SORTS, "default": "score"},
                    "weights": {
                        "type": "object",
                        "properties": {
                            "complexity": weight, "fan_in": weight, "fan_out": weight,
                            "churn": weight, "profile": weight,
                        },
                        "additionalProperties": false,
                    },
                    "offset": count,
                    "limit": count,
                },
            },
        }),
        json!({
            "name": "atlas_refs",
            "description": "Functions that reference one non-call C/C++ repository symbol: a type, field, global, enumerator or macro. target is the symbol's key (USR or macro key), its qualified name, or a bare name when only one symbol has it. kind keeps one symbol kind; access keeps the functions that read or write a field or global (all by default). counts has the totals; refs is paged by offset/limit, each row a function with its access and the lines of the references. hasRefs: false means the atlas has no reference index (not C/C++, or built before it existed).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": {"type": "string"},
                    "kind": {"type": "string", "enum": REF_KINDS},
                    "access": {"type": "string", "enum": REF_ACCESS},
                    "offset": count,
                    "limit": count,
                },
                "required": ["target"],
            },
        }),
        json!({
            "name": "atlas_smells",
            "description": "Structural and performance smells found deterministically in the snapshot: god_function (long, complex and widely connected), hub (very high fan-in or fan-out), module_cycle (files or modules that call each other in a cycle), duplicate (functions with the same body), unreached (no command or test reaches it), global_state (many functions write one global), nested_loop (a direct call inside a loop to a function that loops or calls itself) and loop_hot_op (heap allocations, clones, locks or blocking file I/O inside a function's loop body). Each row has its kind, severity, score, target, the reason and the metrics behind it. kind keeps one kind, scope_prefix targets in files under that path, crate one crate. counts has every kind's total; smells is paged by offset/limit, 20 by default.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": {"type": "string", "enum": SmellKind::ALL.map(SmellKind::as_str)},
                    "scope_prefix": {"type": "string"},
                    "crate": {"type": "string"},
                    "offset": count,
                    "limit": count,
                },
            },
        }),
    ];
    for tool in &mut tools {
        tool["inputSchema"]["properties"]["snapshot"] = json!({"type": "string",
            "description": "named snapshot from --data NAME=PATH (defaults to first)"});
        if version == ProtocolVersion::V2025_03_26 {
            tool["annotations"] = json!({"readOnlyHint": true});
        }
    }
    Value::Array(tools.into())
}

/// The slot `name` picks, the first without one. A slot whose changed file could not be loaded
/// is a tool error until the file is fixed.
fn slot<'s, 'a>(
    slots: &'s [ActiveSlot<'a>],
    name: Option<&str>,
) -> Result<&'s ActiveSlot<'a>, ToolCallResult> {
    let found = match name {
        None => slots.first(),
        Some(n) => slots.iter().find(|s| s.name == Some(n)),
    };
    let Some(slot) = found else {
        let names: Vec<&str> = slots.iter().filter_map(|s| s.name).collect();
        let known = match names.as_slice() {
            [] => "the server has no named snapshots; start it with --data NAME=PATH".into(),
            names => names.join(" | "),
        };
        let name = name.unwrap_or_default();
        return Err(invalid(format!("unknown snapshot: {name} ({known})")));
    };
    match &*slot.reload_err.borrow() {
        Some(msg) => Err(ToolCallResult::ToolError(msg.clone())),
        None => Ok(slot),
    }
}

/// One tool call on the snapshot its `snapshot` argument names.
pub(crate) fn call(slots: &[ActiveSlot<'_>], name: &str, args: Value) -> ToolCallResult {
    let picked = match args.get("snapshot") {
        None => slot(slots, None),
        Some(Value::String(n)) => slot(slots, Some(n)),
        Some(_) => Err(invalid("`snapshot` must be a string".into())),
    };
    match picked {
        Ok(p) => run(
            slots,
            &p.session,
            p.atlas,
            &p.view,
            p.report_path,
            name,
            args,
        ),
        Err(e) => e,
    }
}

/// One tool call on one atlas, with no other snapshots to name.
#[cfg(test)]
pub(crate) fn dispatch<'a>(
    s: &Session<'a>,
    atlas: &Atlas,
    view: &View<'a>,
    report_path: Option<&Path>,
    name: &str,
    args: Value,
) -> ToolCallResult {
    run(&[], s, atlas, view, report_path, name, args)
}

fn run<'a>(
    slots: &[ActiveSlot<'_>],
    s: &Session<'a>,
    atlas: &Atlas,
    view: &View<'a>,
    report_path: Option<&Path>,
    name: &str,
    args: Value,
) -> ToolCallResult {
    let Value::Object(args) = args else {
        return invalid(format!("{name}: arguments must be an object"));
    };
    let out = match name {
        "atlas_search" => search(s, atlas, view, &args),
        "atlas_trace" => trace(s, atlas, view, &args),
        "atlas_symbol" => symbol(s, atlas, view, &args),
        "atlas_graph_diff" => diff(slots, s, atlas, &args),
        "atlas_coverage" => coverage(s, atlas, view, report_path, &args),
        "atlas_impact" => impact(s, atlas, view, &args),
        "atlas_tests_for" => tests_for(s, atlas, view, &args),
        "atlas_hotspots" => hotspots(s, atlas, view, &args),
        "atlas_refs" => refs_tool(s, atlas, view, &args),
        "atlas_smells" => smells_tool(s, atlas, view, &args),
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

fn flag(args: &Args, key: &str) -> Result<bool, ToolCallResult> {
    match args.get(key) {
        None => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(invalid(format!("`{key}` must be a boolean"))),
    }
}

fn required<'v>(args: &'v Args, key: &str) -> Result<&'v str, ToolCallResult> {
    let given = text(args, key)?.filter(|t| !t.is_empty());
    given.ok_or_else(|| invalid(format!("`{key}` is required")))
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

/// What every answer starts with: which data it comes from (`snapshot`) and what it covers
/// (`scope`).
fn head(s: &Session<'_>, atlas: &Atlas) -> Value {
    let commit = atlas
        .commits()
        .last()
        .map_or(atlas.base.commit.sha.as_str(), |c| c.sha.as_str());
    let mut snapshot = json!(
        atlas
            .snapshot
            .as_ref()
            .map_or_else(|| json!({}), |m| json!(m))
    );
    snapshot["commit"] = json!(commit);
    if let Some(at) = s.loaded_at {
        snapshot["loadedAt"] = json!(at);
    }
    if let Some(overlay) = &s.overlay {
        snapshot["overlay"] = overlay.clone();
    }
    if let Some(name) = &s.slot_name {
        snapshot["name"] = json!(name);
    }
    json!({
        "project": atlas.repo.name,
        "lang": atlas.repo.lang.as_deref().unwrap_or("rust"),
        "commit": commit,
        "snapshot": snapshot,
        "scope": {"crates": atlas.crates.iter().map(|c| &c.id).collect::<Vec<_>>()},
    })
}

/// The answer for a `target` no function of the snapshot has.
fn not_found(s: &Session<'_>, atlas: &Atlas, target: &str) -> Value {
    let mut out = head(s, atlas);
    out["found"] = json!(false);
    out["reason"] = json!("not_in_index");
    out["target"] = json!(target);
    out
}

/// Whether the function's listed callees are all of them, for the build configuration and scope
/// indexed.
fn completeness(f: &Function) -> &'static str {
    // seen only in translation units with errors: calls may be missing whatever the counts say
    if f.partial == Some(true) {
        return "lower_bound";
    }
    match (f.unresolved_calls, f.indirect_calls) {
        (Some(0), Some(0)) => "exact_within_scope",
        (Some(_), Some(_)) => "lower_bound",
        _ => "unknown",
    }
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

/// `items[offset..offset + limit]` under `key`, added to `p` with where the next page starts. The
/// page ends early at [`PAGE_BYTES`].
fn page<T>(
    mut p: Value,
    items: &[T],
    offset: usize,
    limit: usize,
    key: &str,
    item: impl Fn(&T) -> Value,
) -> Value {
    let mut got: Vec<Value> = Vec::new();
    let mut bytes = 0;
    for v in items.iter().skip(offset).take(limit).map(item) {
        bytes += v.to_string().len();
        if bytes > PAGE_BYTES && !got.is_empty() {
            break;
        }
        got.push(v);
    }
    let end = offset.saturating_add(got.len());
    let more = end < items.len();
    p["offset"] = json!(offset);
    p["limit"] = json!(limit);
    p["hasMore"] = json!(more);
    p["nextOffset"] = json!(more.then_some(end));
    p[key] = Value::Array(got);
    p
}

fn search(s: &Session<'_>, atlas: &Atlas, view: &View<'_>, args: &Args) -> Out {
    let query = text(args, "query")?.ok_or_else(|| invalid("`query` is required".into()))?;
    let prefix = text(args, "file_prefix")?.unwrap_or("");
    let hits: Vec<Value> = view
        .search_in(query, |f| f.file.starts_with(prefix))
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
    let mut out = head(s, atlas);
    out["query"] = json!(query);
    out["hits"] = Value::Array(hits);
    Ok(out)
}

/// The function `target` names: its id, else the only function with that symbol (USR), else the
/// only one with that name. None when no function has it; the error lists the functions of one
/// name.
pub(crate) fn resolve<'a>(
    view: &View<'a>,
    target: &str,
) -> Result<Option<(&'a str, &'a Function)>, String> {
    let functions = &view.snapshot.functions;
    if let Some((&id, &f)) = functions.get_key_value(target) {
        return Ok(Some((id, f)));
    }
    let having = |is: &dyn Fn(&Function) -> bool| -> Vec<(&'a str, &'a Function)> {
        (functions
            .iter()
            .filter(|(_, f)| is(f))
            .map(|(&id, &f)| (id, f)))
        .collect()
    };
    let mut found = having(&|f| f.symbol.as_deref() == Some(target));
    if found.is_empty() {
        found = having(&|f| f.name == target);
    }
    match found.as_slice() {
        [] => Ok(None),
        [one] => Ok(Some(*one)),
        all => {
            let lines: Vec<String> = all
                .iter()
                .map(|(id, f)| {
                    let signature = signature_of(f);
                    format!("{id} ({}, {}:{}) {signature}", f.krate, f.file, f.line)
                })
                .collect();
            Err(format!(
                "이름이 {target}인 함수 {}개, id로 다시 호출:\n{}",
                all.len(),
                lines.join("\n")
            ))
        }
    }
}

fn trace<'a>(s: &Session<'a>, atlas: &Atlas, view: &View<'a>, args: &Args) -> Out {
    let target = required(args, "target")?;
    let command = text(args, "command")?;
    let direct_only = flag(args, "direct_only")?;
    let offset = count(args, "offset", 0)?;
    let limit = count(args, "limit", 50)?;
    let Some((id, f)) = resolve(view, target).map_err(ToolCallResult::ToolError)? else {
        return Ok(not_found(s, atlas, target));
    };
    let mut t = function(f);
    if let Some(h) = &f.hub {
        t["hub"] = json!(h);
    }
    if let Some(l) = &f.lib_trait {
        t["libTrait"] = json!(l);
    }
    if f.partial == Some(true) {
        t["partial"] = json!(true);
    }
    let mut out = head(s, atlas);
    let Some(command) = command else {
        let inbound: Vec<&Edge> = view.callers(id).into_iter().map(|(_, _, e)| e).collect();
        let outbound: Vec<&Edge> = view
            .graph
            .node(id)
            .map(|n| view.graph.out(n).map(|(_, e)| e).collect())
            .unwrap_or_default();
        // the edges of one direction: how many are direct and inferred, and a page of those shown
        let listed = |edges: &[&Edge], end: &str| {
            let direct = edges.iter().filter(|e| e.conf.is_none()).count();
            let shown: Vec<&Edge> = (edges.iter().copied())
                .filter(|e| !direct_only || e.conf.is_none())
                .collect();
            let counts =
                json!({"direct": direct, "inferred": edges.len() - direct, "total": shown.len()});
            page(counts, &shown, offset, limit, "edges", |e| edge(e, &[end]))
        };
        out["mode"] = json!("neighbors");
        out["target"] = t;
        out["inbound"] = listed(&inbound, "to");
        out["outbound"] = listed(&outbound, "from");
        out["outbound"]["completeness"] = json!(completeness(f));
        return Ok(out);
    };
    if !view.snapshot.commands.iter().any(|c| c.id == command) {
        return Err(ToolCallResult::ToolError(format!(
            "해당 커맨드 없음: {command}"
        )));
    }
    let path = if direct_only {
        let direct = (s.direct)
            .get_or_init(|| View::with_hidden(view.snapshot.clone(), |e| e.conf.is_some()));
        direct.path_to(command, id)
    } else {
        view.path_to(command, id)
    };
    out["mode"] = json!("command_path");
    out["command"] = json!(command);
    out["target"] = t;
    out["reachable"] = json!(path.is_some());
    if direct_only && path.is_none() {
        out["reachableWithInferred"] = json!(view.path_to(command, id).is_some());
    }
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

/// The functions whose `meta.overrides` has a method `is` passes, and the first such method.
fn overriders<'a>(
    view: &View<'a>,
    is: impl Fn(&OverrideRef) -> bool,
) -> (Option<&'a OverrideRef>, Vec<Value>) {
    let (mut method, mut by) = (None, Vec::new());
    for &f in view.snapshot.functions.values() {
        let overrides = f.meta.as_ref().and_then(|m| m.overrides.as_deref());
        if let Some(o) = overrides.unwrap_or_default().iter().find(|o| is(o)) {
            method.get_or_insert(o);
            by.push(json!({"id": f.id, "symbol": f.symbol, "name": f.name, "file": f.file, "line": f.line}));
        }
    }
    (method, by)
}

fn symbol(s: &Session<'_>, atlas: &Atlas, view: &View<'_>, args: &Args) -> Out {
    let target = required(args, "target")?;
    let mut out = head(s, atlas);
    out["found"] = json!(true);
    let Some((_, f)) = resolve(view, target).map_err(ToolCallResult::ToolError)? else {
        // a pure virtual or declared-only method has no record, only the overrides naming it
        let (Some(o), by) = overriders(view, |o| o.symbol == target || o.name == target) else {
            return Ok(not_found(s, atlas, target));
        };
        out["declaredOnly"] = json!(true);
        out["symbol"] = json!(o.symbol);
        out["name"] = json!(o.name);
        out["overriddenBy"] = Value::Array(by);
        return Ok(out);
    };
    let mut record = json!(f);
    for k in ["code", "hash", "keywords", "doc"] {
        record.as_object_mut().expect("a function").shift_remove(k);
    }
    if f.partial == Some(false) {
        record
            .as_object_mut()
            .expect("a function")
            .shift_remove("partial");
    }
    record["signature"] = json!(signature_of(f));
    out["function"] = record;
    out["overriddenBy"] =
        Value::Array(overriders(view, |o| Some(&o.symbol) == f.symbol.as_ref()).1);
    out["outboundCompleteness"] = json!(completeness(f));
    Ok(out)
}

fn diff(slots: &[ActiveSlot<'_>], s: &Session<'_>, atlas: &Atlas, args: &Args) -> Out {
    let given = |key| Ok(text(args, key)?.filter(|t| !t.is_empty()));
    let (base_path, base_name) = (given("basePath")?, given("baseSnapshot")?);
    let (head_path, head_name) = (given("headPath")?, given("headSnapshot")?);
    if base_path.is_some() == base_name.is_some() {
        let msg = "exactly one of `basePath` and `baseSnapshot` is required";
        return Err(invalid(msg.into()));
    }
    if head_path.is_some() && head_name.is_some() {
        let msg = "`headPath` and `headSnapshot` cannot both be given";
        return Err(invalid(msg.into()));
    }
    let named = |name: Option<&str>| name.map(|n| slot(slots, Some(n))).transpose();
    let (base_slot, head_slot) = (named(base_name)?, named(head_name)?);
    let renames = match args.get("renames") {
        None => Default::default(),
        Some(v) => serde_json::from_value(v.clone())
            .map_err(|_| invalid("`renames` must be an object of strings".into()))?,
    };
    let expect_refactor = match text(args, "expect")? {
        None => false,
        Some("refactor") => true,
        Some(other) => return Err(invalid(format!("unknown expect: {other} (refactor)"))),
    };
    let offset = count(args, "offset", 0)?;
    let limit = count(args, "limit", 50)?;
    let fail = |e: anyhow::Error| ToolCallResult::ToolError(format!("{e:#}"));
    let stamp = |p: &str| {
        let stamp = super::file_stamp(Path::new(p)).map_err(fail)?;
        if stamp.len > DIFF_FILE_MAX {
            let msg = format!("{p}: {} bytes, 상한 {DIFF_FILE_MAX} bytes", stamp.len);
            return Err(ToolCallResult::ToolError(msg));
        }
        Ok(format!("{p} {stamp:?}"))
    };
    // a file by its path and stamp; a snapshot by its name, since loading it again ends the session
    let side = |path: Option<&str>, name: Option<&str>| match path {
        Some(p) => stamp(p).map(Some),
        None => Ok(name.map(|n| format!("snapshot {n}"))),
    };
    let (base_key, head_key) = (side(base_path, base_name)?, side(head_path, head_name)?);
    let key = format!("{base_key:?} | {head_key:?} | {renames:?} {expect_refactor}");
    let mut last = s.diff.borrow_mut();
    if last.as_ref().is_none_or(|(k, _)| *k != key) {
        let read = |p: &str| crate::diff_data::read_atlas(Path::new(p)).map_err(fail);
        let (base, head) = (
            base_path.map(read).transpose()?,
            head_path.map(read).transpose()?,
        );
        let base = (base.as_ref().or(base_slot.map(|b| b.atlas))).expect("one base, checked above");
        let head = (head.as_ref().or(head_slot.map(|h| h.atlas))).unwrap_or(atlas);
        let o = GraphDiffOptions {
            renames,
            expect_refactor,
        };
        *last = Some((key, graph_diff(base, head, &o)));
    }
    let d = &last.as_ref().expect("the comparison made above").1;
    // every list as items of one paged list, each with its section
    let (mut items, mut counts) = (Vec::new(), Map::new());
    let mut section = |name: String, list: &Value| {
        let list = list.as_array().map(Vec::as_slice).unwrap_or_default();
        counts.insert(name.clone(), json!(list.len()));
        items.extend(list.iter().map(|v| json!({"section": name, "item": v})));
    };
    for group in ["functions", "edges", "commands"] {
        for (k, list) in d[group].as_object().into_iter().flatten() {
            section(format!("{group}.{k}"), list);
        }
    }
    let mut out = head(s, atlas);
    if let Some(check) = d.get("refactorCheck") {
        section("refactorCheck.violations".into(), &check["violations"]);
        out["refactorCheck"] = json!({"checked": check["checked"], "ok": check["ok"]});
    }
    for k in ["base", "head", "commonFileCount", "edgeMetadataChanged"] {
        out[k] = d[k].clone();
    }
    if let Some(v) = d.get("hasSemHash") {
        out["hasSemHash"] = v.clone();
    }
    out["counts"] = Value::Object(counts);
    Ok(page(out, &items, offset, limit, "items", Value::clone))
}

fn coverage(
    s: &Session<'_>,
    atlas: &Atlas,
    view: &View<'_>,
    report: Option<&Path>,
    args: &Args,
) -> Out {
    let section = text(args, "section")?.unwrap_or("summary");
    let offset = count(args, "offset", 0)?;
    let limit = count(args, "limit", 50)?;
    if !matches!(section, "summary" | "unresolved") {
        return Err(invalid(format!(
            "unknown section: {section} (summary | unresolved)"
        )));
    }
    let mut out = head(s, atlas);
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

/// What `target` names for `atlas_impact` and `atlas_tests_for`: the function ids to analyse, the
/// `target` block of the answer, and the function when it is one. A pure virtual or declared-only
/// method has no record of its own and stands for its overriders. An ambiguous name is a tool
/// error, and a target nothing names answers `not_in_index`.
fn targets<'a>(
    s: &Session<'_>,
    atlas: &Atlas,
    view: &View<'a>,
    target: &str,
) -> Result<(Vec<String>, Value, Option<&'a Function>), ToolCallResult> {
    if let Some((id, f)) = resolve(view, target).map_err(ToolCallResult::ToolError)? {
        let mut t = function(f);
        if f.partial == Some(true) {
            t["partial"] = json!(true);
        }
        return Ok((vec![id.into()], t, Some(f)));
    }
    let by = overriders(view, |o| o.symbol == target || o.name == target).1;
    if by.is_empty() {
        return Err(ToolCallResult::Ok(not_found(s, atlas, target)));
    }
    let ids: Vec<String> = by
        .iter()
        .filter_map(|o| o["id"].as_str())
        .map(String::from)
        .collect();
    let shown = json!({"query": target, "declarationOnly": true, "expandedTo": ids});
    Ok((ids, shown, None))
}

const IMPACT_SECTIONS: [&str; 6] = [
    "summary",
    "direct",
    "transitive",
    "commands",
    "surfaces",
    "tests",
];

/// A caller row, kept short so a page holds 60 or more; `depth` only where it varies.
fn caller(c: &ImpactCaller, depth: bool) -> Value {
    let mut v = json!(c);
    if !depth && let Value::Object(m) = &mut v {
        m.shift_remove("depth");
    }
    v
}

fn impact(s: &Session<'_>, atlas: &Atlas, view: &View<'_>, args: &Args) -> Out {
    let target = required(args, "target")?;
    let change = required(args, "change")?;
    let change = ChangeKind::parse(change).ok_or_else(|| {
        invalid(format!(
            "unknown change: {change} (rename | signature | body | delete | move)"
        ))
    })?;
    let depth = count(args, "depth", 3)?;
    if depth > 10 {
        return Err(invalid(format!("`depth` is at most 10, got {depth}")));
    }
    let direct_only = flag(args, "direct_only")?;
    let section = text(args, "section")?.unwrap_or("summary");
    if !IMPACT_SECTIONS.contains(&section) {
        let known = IMPACT_SECTIONS.join(" | ");
        return Err(invalid(format!("unknown section: {section} ({known})")));
    }
    let offset = count(args, "offset", 0)?;
    let limit = count(args, "limit", 100)?;
    let (ids, shown, f) = targets(s, atlas, view, target)?;
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    let options = ImpactOptions {
        change,
        depth,
        direct_only,
    };
    s.ensure_coverage().map_err(ToolCallResult::ToolError)?;
    let sidecar = s.coverage_cache.borrow();
    let sidecar = sidecar.as_ref().map(|(_, c)| c);
    let res = atlas_engine::impact(atlas, view, &ids, &options, sidecar);
    // callers of a declaration's overriders, or found through inferred edges, are candidates
    let complete = match f {
        Some(f) if !res.has_inferred_callers => completeness(f),
        _ => "lower_bound",
    };
    let mut out = head(s, atlas);
    out["target"] = shown;
    out["change"] = json!(res.change);
    out["depth"] = json!(depth);
    out["directOnly"] = json!(direct_only);
    out["section"] = json!(section);
    out["completeness"] = json!(complete);
    out["counts"] = json!({
        "direct": res.direct.len(), "transitive": res.transitive.len(),
        "commands": res.commands.len(), "surfaces": res.surfaces.len(), "tests": res.tests.len(),
    });
    out["risk"] = json!(res.risk);
    out["hasCoverageSidecar"] = json!(sidecar.is_some());
    Ok(match section {
        "transitive" => page(out, &res.transitive, offset, limit, section, |c| {
            caller(c, true)
        }),
        "commands" => page(out, &res.commands, offset, limit, section, |c| json!(c)),
        "surfaces" => page(out, &res.surfaces, offset, limit, section, |x| json!(x)),
        "tests" => page(out, &res.tests, offset, limit, section, |t| json!(t)),
        // summary and direct
        _ => page(out, &res.direct, offset, limit, "direct", |c| {
            caller(c, false)
        }),
    })
}

fn tests_for(s: &Session<'_>, atlas: &Atlas, view: &View<'_>, args: &Args) -> Out {
    let target = required(args, "target")?;
    let offset = count(args, "offset", 0)?;
    let limit = count(args, "limit", 100)?;
    let (ids, shown, _) = targets(s, atlas, view, target)?;
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    s.ensure_coverage().map_err(ToolCallResult::ToolError)?;
    let sidecar = s.coverage_cache.borrow();
    let res = atlas_engine::tests_for(atlas, view, &ids, sidecar.as_ref().map(|(_, c)| c));
    let mut out = head(s, atlas);
    out["target"] = shown;
    out["counts"] = json!({"total": res.tests.len(), "static": res.static_count, "coverage": res.coverage_count});
    out["hasCoverageSidecar"] = json!(res.has_coverage_sidecar);
    Ok(page(out, &res.tests, offset, limit, "tests", |t| json!(t)))
}

const HOTSPOT_SORTS: [&str; 7] = [
    "score",
    "complexity",
    "fan_in",
    "fan_out",
    "churn",
    "profile",
    "lines",
];
const WEIGHTS: [&str; 5] = ["complexity", "fan_in", "fan_out", "churn", "profile"];

/// The default weights with the ones `weights` gives in their place.
fn weights(args: &Args) -> Result<HotspotWeights, ToolCallResult> {
    let mut w = HotspotWeights::default();
    let Some(given) = args.get("weights") else {
        return Ok(w);
    };
    let given = given
        .as_object()
        .ok_or_else(|| invalid("`weights` must be an object".into()))?;
    for (k, v) in given {
        let slot = match k.as_str() {
            "complexity" => &mut w.complexity,
            "fan_in" => &mut w.fan_in,
            "fan_out" => &mut w.fan_out,
            "churn" => &mut w.churn,
            "profile" => &mut w.profile,
            _ => {
                let known = WEIGHTS.join(" | ");
                return Err(invalid(format!("unknown weight: {k} ({known})")));
            }
        };
        *slot = v
            .as_f64()
            .filter(|x| x.is_finite() && *x >= 0.0)
            .ok_or_else(|| invalid(format!("weight `{k}` must be a number >= 0, got {v}")))?;
    }
    Ok(w)
}

fn hotspots(s: &Session<'_>, atlas: &Atlas, view: &View<'_>, args: &Args) -> Out {
    let sort = text(args, "sort_by")?.unwrap_or("score");
    let sort_by = HotspotSort::parse(sort).ok_or_else(|| {
        let known = HOTSPOT_SORTS.join(" | ");
        invalid(format!("unknown sort_by: {sort} ({known})"))
    })?;
    let min_lines = match args.get("min_lines") {
        None => None,
        Some(_) => Some(u32::try_from(count(args, "min_lines", 0)?).unwrap_or(u32::MAX)),
    };
    let opts = HotspotOptions {
        scope_prefix: text(args, "scope_prefix")?.map(String::from),
        krate: text(args, "crate")?.map(String::from),
        min_lines,
        sort_by,
        weights: weights(args)?,
    };
    let offset = count(args, "offset", 0)?;
    let limit = count(args, "limit", 20)?;
    let index = s
        .static_metrics
        .get_or_init(|| atlas_engine::compute_static_metrics(atlas, view));
    s.ensure_metrics().map_err(ToolCallResult::ToolError)?;
    let sidecar = s.metrics_cache.borrow();
    let metrics = sidecar.as_ref().map(|(_, m)| m);
    let res = atlas_engine::hotspots(atlas, view, index, metrics, &opts);
    let mut out = head(s, atlas);
    out["sortBy"] = json!(sort_by.as_str());
    out["totalCandidates"] = json!(res.total_candidates);
    out["hasProfile"] = json!(res.has_profile);
    out["hasHistory"] = json!(res.has_history);
    if let Some(g) = &res.history_granularity {
        out["historyGranularity"] = json!(g);
    }
    out["total"] = json!(res.rows.len());
    Ok(page(out, &res.rows, offset, limit, "hotspots", |r| {
        json!(r)
    }))
}

/// `atlas_smells`: the structural smells of the snapshot, one kind or all.
fn smells_tool(s: &Session<'_>, atlas: &Atlas, view: &View<'_>, args: &Args) -> Out {
    let kind = match text(args, "kind")? {
        None => None,
        Some(k) => Some(SmellKind::parse(k).ok_or_else(|| {
            let known = SmellKind::ALL.map(SmellKind::as_str).join(" | ");
            invalid(format!("unknown kind: {k} ({known})"))
        })?),
    };
    let opts = SmellOptions {
        kind,
        scope_prefix: text(args, "scope_prefix")?.map(String::from),
        krate: text(args, "crate")?.map(String::from),
    };
    let offset = count(args, "offset", 0)?;
    let limit = count(args, "limit", 20)?;
    let metrics = s
        .static_metrics
        .get_or_init(|| atlas_engine::compute_static_metrics(atlas, view));
    let refs = (atlas.refs.as_ref()).map(|_| s.refs_index.get_or_init(|| build_refs_index(atlas)));
    let res = atlas_engine::smells(atlas, view, metrics, refs, &opts);
    let mut out = head(s, atlas);
    out["counts"] = json!(res.counts);
    out["total"] = json!(res.total);
    Ok(page(out, &res.items, offset, limit, "smells", |x| json!(x)))
}

const REF_KINDS: [&str; 5] = ["type", "field", "global", "enumerator", "macro"];
const REF_ACCESS: [&str; 3] = ["all", "read", "write"];

/// `atlas_refs`: the functions that reference one non-call symbol of `Atlas.refs`.
fn refs_tool(s: &Session<'_>, atlas: &Atlas, view: &View<'_>, args: &Args) -> Out {
    let target = required(args, "target")?;
    let kind = match text(args, "kind")? {
        None => None,
        Some(k) => Some(
            RefKind::parse(k)
                .ok_or_else(|| invalid(format!("unknown kind: {k} ({})", REF_KINDS.join(" | "))))?,
        ),
    };
    let access = match text(args, "access")? {
        None => RefAccessFilter::All,
        Some(a) => RefAccessFilter::parse(a)
            .ok_or_else(|| invalid(format!("unknown access: {a} ({})", REF_ACCESS.join(" | "))))?,
    };
    let offset = count(args, "offset", 0)?;
    let limit = count(args, "limit", 50)?;
    let index = s.refs_index.get_or_init(|| build_refs_index(atlas));
    let res = atlas_engine::refs(atlas, view, index, target, &RefsOptions { kind, access });
    if !res.ambiguous.is_empty() {
        let lines: Vec<String> = (res.ambiguous.iter())
            .map(|c| {
                let kind = c.kind.as_str();
                format!("{} ({kind}, {}, {}:{})", c.symbol, c.name, c.file, c.line)
            })
            .collect();
        return Err(ToolCallResult::ToolError(format!(
            "이름이 {target}인 심볼 {}개, symbol이나 kind로 다시 호출:\n{}",
            lines.len(),
            lines.join("\n")
        )));
    }
    let mut out = head(s, atlas);
    out["hasRefs"] = json!(res.has_refs);
    out["found"] = json!(res.found);
    if let Some(t) = &res.target {
        out["target"] = json!(t);
    }
    if !res.found {
        out["target"] = json!(target);
        let reason = if res.has_refs {
            "not_in_index"
        } else {
            "no_refs_in_atlas"
        };
        out["reason"] = json!(reason);
    }
    out["counts"] = json!(res.counts);
    out["total"] = json!(res.rows.len());
    Ok(page(out, &res.rows, offset, limit, "refs", |r| json!(r)))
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
    fn definitions_list_ten_tools_and_annotate_only_2025_03_26() {
        for version in [ProtocolVersion::V2024_11_05, ProtocolVersion::V2025_03_26] {
            let tools = definitions(version);
            let tools = tools.as_array().expect("array");
            let names: Vec<&Value> = tools.iter().map(|t| &t["name"]).collect();
            assert_eq!(
                names,
                [
                    "atlas_search",
                    "atlas_trace",
                    "atlas_symbol",
                    "atlas_graph_diff",
                    "atlas_coverage",
                    "atlas_impact",
                    "atlas_tests_for",
                    "atlas_hotspots",
                    "atlas_refs",
                    "atlas_smells"
                ]
            );
            for t in tools {
                assert_eq!(t["inputSchema"]["type"], "object");
                assert_eq!(t["inputSchema"]["properties"]["snapshot"]["type"], "string");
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
                    &Session::default(),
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
                &Session::default(),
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
                ("atlas_search", json!({"query": "a", "file_prefix": 1})),
                ("atlas_trace", json!({"target": "a", "direct_only": "yes"})),
                ("atlas_symbol", json!({})),
                ("atlas_graph_diff", json!({})),
                (
                    "atlas_graph_diff",
                    json!({"basePath": "x", "expect": "rename"}),
                ),
                (
                    "atlas_graph_diff",
                    json!({"basePath": "x", "renames": {"a": 1}}),
                ),
                ("atlas_coverage", json!({"section": "all"})),
                ("atlas_coverage", json!({"offset": "1"})),
                ("atlas_impact", json!({"change": "body"})),
                ("atlas_impact", json!({"target": "a"})),
                ("atlas_impact", json!({"target": "a", "change": "edit"})),
                (
                    "atlas_impact",
                    json!({"target": "a", "change": "body", "depth": 11}),
                ),
                (
                    "atlas_impact",
                    json!({"target": "a", "change": "body", "depth": -1}),
                ),
                (
                    "atlas_impact",
                    json!({"target": "a", "change": "body", "section": "all"}),
                ),
                (
                    "atlas_impact",
                    json!({"target": "a", "change": "body", "direct_only": 1}),
                ),
                ("atlas_tests_for", json!({})),
                ("atlas_tests_for", json!({"target": "a", "limit": "1"})),
                ("atlas_hotspots", json!({"sort_by": "size"})),
                ("atlas_hotspots", json!({"sort_by": 1})),
                ("atlas_hotspots", json!({"min_lines": -1})),
                ("atlas_hotspots", json!({"scope_prefix": 1})),
                ("atlas_hotspots", json!({"crate": false})),
                ("atlas_hotspots", json!({"weights": [1]})),
                ("atlas_hotspots", json!({"weights": {"complexity": -0.1}})),
                ("atlas_hotspots", json!({"weights": {"churn": "1"}})),
                ("atlas_hotspots", json!({"weights": {"fanIn": 1}})),
                ("atlas_hotspots", json!({"offset": 1.5})),
                ("atlas_refs", json!({})),
                ("atlas_refs", json!({"target": "g", "kind": "function"})),
                ("atlas_refs", json!({"target": "g", "access": "rw"})),
                ("atlas_refs", json!({"target": "g", "limit": -1})),
                ("atlas_smells", json!({"kind": "god"})),
                ("atlas_smells", json!({"kind": 1})),
                ("atlas_smells", json!({"scope_prefix": 1})),
                ("atlas_smells", json!({"crate": false})),
                ("atlas_smells", json!({"offset": -1})),
                ("atlas_smells", json!({"limit": "20"})),
                ("atlas_graph_diff", json!({})),
                (
                    "atlas_graph_diff",
                    json!({"basePath": "a.json", "baseSnapshot": "a"}),
                ),
                (
                    "atlas_graph_diff",
                    json!({"basePath": "a.json", "headPath": "b.json", "headSnapshot": "b"}),
                ),
                ("atlas_graph_diff", json!({"baseSnapshot": "a"})),
            ] {
                let r = dispatch(&Session::default(), &atlas, view, None, name, args.clone());
                assert!(
                    matches!(r, ToolCallResult::InvalidParams(_)),
                    "{name} {args}: {r:?}"
                );
            }
            assert_eq!(
                dispatch(
                    &Session::default(),
                    &atlas,
                    view,
                    None,
                    "atlas_nope",
                    json!({})
                ),
                ToolCallResult::InvalidParams("unknown tool: atlas_nope".into())
            );
            // no upper bound on limit
            let all = ok(dispatch(
                &Session::default(),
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
                dispatch(
                    &Session::default(),
                    &atlas,
                    view,
                    None,
                    "atlas_trace",
                    json!({"target": target}),
                )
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
            assert_eq!(
                ok(trace("nope")),
                json!({"project": "t", "lang": "rust", "commit": "abc", "snapshot": {"commit": "abc"},
                       "scope": {"crates": ["app"]}, "found": false, "reason": "not_in_index", "target": "nope"})
            );
        });
    }

    /// An atlas of the function records given (crate app), with edges and no command.
    fn records(functions: Value, edges: Value) -> Atlas {
        Atlas::from_value(json!({
            "schema": atlas_model::SCHEMA,
            "repo": {"name": "t"},
            "crates": [{"id": "app", "name": "app"}],
            "base": {"commit": {"sha": "abc"}, "functions": functions, "edges": edges, "commands": []},
        }))
        .expect("atlas")
    }

    fn record(id: &str, symbol: &str, code: &str) -> Value {
        json!({"id": id, "symbol": symbol, "crate": "app", "name": id.split('(').next(), "file": "src/a.cc",
               "line": 3, "code": code, "hash": "h"})
    }

    /// `Impl::run` and `Mid::run` override the pure virtual `Base::run`, which has no record;
    /// `Leaf::run` overrides `Mid::run`.
    fn override_atlas() -> Atlas {
        let overrides = |symbol: &str, name: &str| json!([{"symbol": symbol, "name": name}]);
        let mut run = record(
            "Impl::run()",
            "c:@S@Impl@F@run#",
            "void Impl::run()\n    const override\n{ go(); }",
        );
        run["endLine"] = json!(5);
        run["unresolvedCalls"] = json!(0);
        run["indirectCalls"] = json!(0);
        run["meta"] = json!({"access": "public", "qualifiers": ["virtual", "const"],
                             "overrides": overrides("c:@S@Base@F@run#", "Base::run")});
        let mut mid = record("Mid::run()", "c:@S@Mid@F@run#", "void Mid::run() {}");
        mid["meta"] = json!({"overrides": overrides("c:@S@Base@F@run#", "Base::run")});
        let mut leaf = record("Leaf::run()", "c:@S@Leaf@F@run#", "void Leaf::run() {}");
        leaf["unresolvedCalls"] = json!(2);
        leaf["indirectCalls"] = json!(0);
        leaf["meta"] = json!({"overrides": overrides("c:@S@Mid@F@run#", "Mid::run")});
        let over = |n: u32, arg: &str| {
            record(
                &format!("over({arg})"),
                &format!("c:@F@over#{n}"),
                &format!("int over({arg} a)\n{{ return 0; }}"),
            )
        };
        records(
            json!([run, mid, leaf, over(1, "int"), over(2, "double")]),
            json!([]),
        )
    }

    #[test]
    fn every_answer_names_its_snapshot_and_scope() {
        let mut atlas = small(&["app::a"], json!([]), &[]);
        atlas.snapshot = Some(atlas_model::schema::SnapshotMeta {
            id: "P4:14679153".into(),
            label: Some("post-fix".into()),
            tool_version: Some("0.2.0".into()),
        });
        with_view(&atlas, |view| {
            let session = Session {
                loaded_at: Some(1_700_000_000),
                ..Session::default()
            };
            for (tool, args) in [
                ("atlas_search", json!({"query": "a"})),
                ("atlas_trace", json!({"target": "a"})),
                ("atlas_trace", json!({"target": "nope"})),
                ("atlas_symbol", json!({"target": "a"})),
                ("atlas_coverage", json!({})),
                ("atlas_hotspots", json!({})),
            ] {
                let out = ok(dispatch(&session, &atlas, view, None, tool, args));
                assert_eq!(
                    (&out["snapshot"], &out["scope"]),
                    (
                        &json!({"id": "P4:14679153", "label": "post-fix", "toolVersion": "0.2.0", "commit": "abc",
                                "loadedAt": 1_700_000_000}),
                        &json!({"crates": ["app"]})
                    ),
                    "{tool}"
                );
            }
        });
    }

    #[test]
    fn search_keeps_only_files_under_the_prefix() {
        let mut functions: Vec<Value> = (0..30)
            .map(|i| record(&format!("flush{i}()"), &format!("s{i}"), ""))
            .collect();
        for f in &mut functions {
            f["name"] = json!("flush");
        }
        let mut lib = record("flush_all_of_the_pending_buffers()", "lib", "");
        lib["file"] = json!("lib/b.cc");
        functions.push(lib);
        let atlas = records(Value::Array(functions), json!([]));
        with_view(&atlas, |view| {
            let files = |args: Value| -> Vec<Value> {
                let out = ok(dispatch(
                    &Session::default(),
                    &atlas,
                    view,
                    None,
                    "atlas_search",
                    args,
                ));
                out["hits"]
                    .as_array()
                    .expect("hits")
                    .iter()
                    .map(|h| h["file"].clone())
                    .collect()
            };
            assert_eq!(files(json!({"query": "flush"})), vec![json!("src/a.cc"); 6]);
            assert_eq!(
                files(json!({"query": "flush", "file_prefix": "lib/"})),
                [json!("lib/b.cc")]
            );
            assert_eq!(
                files(json!({"query": "flush", "file_prefix": "nowhere/"})),
                [] as [Value; 0]
            );
        });
    }

    #[test]
    fn a_page_ends_at_the_byte_budget_and_always_holds_one_item() {
        let callers: Vec<String> = (0..300)
            .map(|i| format!("app::{}::caller{i}", "m".repeat(100)))
            .collect();
        let mut ids: Vec<&str> = callers.iter().map(String::as_str).collect();
        ids.push("app::hub");
        let mut edges: Vec<Value> = callers
            .iter()
            .map(|c| json!({"from": c, "to": "app::hub", "kind": "call"}))
            .collect();
        edges.push(
            json!({"from": "app::hub", "to": callers[0], "kind": "call", "via": "v".repeat(9000)}),
        );
        edges.push(json!({"from": "app::hub", "to": callers[1], "kind": "call"}));
        let atlas = small(&ids, Value::Array(edges), &[]);
        with_view(&atlas, |view| {
            let page_at = |offset: usize| {
                let args = json!({"target": "app::hub", "offset": offset, "limit": 1000});
                ok(dispatch(
                    &Session::default(),
                    &atlas,
                    view,
                    None,
                    "atlas_trace",
                    args,
                ))
            };
            let (mut offset, mut seen) = (0, 0);
            loop {
                let inbound = page_at(offset)["inbound"].clone();
                let edges = inbound["edges"].as_array().expect("edges");
                let bytes: usize = edges.iter().map(|e| e.to_string().len()).sum();
                assert!(
                    bytes <= PAGE_BYTES && !edges.is_empty() && edges.len() < 100,
                    "{}",
                    edges.len()
                );
                assert_eq!(
                    (&inbound["total"], &inbound["limit"]),
                    (&json!(300), &json!(1000))
                );
                seen += edges.len();
                assert_eq!(inbound["hasMore"], json!(seen < 300));
                let Some(next) = inbound["nextOffset"].as_u64() else {
                    break;
                };
                assert_eq!(next as usize, seen);
                offset = seen;
            }
            assert_eq!(seen, 300);
            // an item over the budget still goes out, alone
            let outbound = page_at(0)["outbound"].clone();
            assert_eq!(
                (
                    outbound["edges"].as_array().map(Vec::len),
                    &outbound["hasMore"],
                    &outbound["nextOffset"]
                ),
                (Some(1), &json!(true), &json!(1))
            );
        });
    }

    #[test]
    fn direct_only_leaves_inferred_edges_out_of_neighbors_and_command_paths() {
        let atlas = context_atlas();
        with_view(&atlas, |view| {
            let session = Session::default();
            let trace =
                |args: Value| ok(dispatch(&session, &atlas, view, None, "atlas_trace", args));
            let nested = trace(json!({"target": "app::nested", "direct_only": true}));
            assert_eq!(
                nested["outbound"],
                json!({"direct": 0, "inferred": 2, "total": 0, "completeness": "unknown", "offset": 0,
                       "limit": 50, "hasMore": false, "nextOffset": null, "edges": []})
            );
            assert_eq!(
                pick(&nested["inbound"], "direct inferred total"),
                json!([1, 0, 1])
            );
            assert_eq!(
                trace(json!({"target": "app::nested"}))["outbound"]["total"],
                2
            );

            assert!(session.direct.get().is_none());
            let path = |target: &str| {
                trace(json!({"target": target, "command": "bin:prod", "direct_only": true}))
            };
            let bg = path("app::BgImpl::run");
            assert_eq!(
                pick(&bg, "reachable reachableWithInferred steps"),
                json!([false, true, []])
            );
            assert!(session.direct.get().is_some());
            let inline = path("app::InlineImpl::run");
            assert_eq!(
                pick(&inline, "reachable reachableWithInferred"),
                json!([false, false])
            );
            let direct = path("app::nested");
            assert_eq!(
                pick(&direct, "reachable reachableWithInferred"),
                json!([true, null])
            );
            assert_eq!(direct["steps"].as_array().map(Vec::len), Some(3));
        });
    }

    /// The fields `keys` (space-separated) of `v`, as one array.
    fn pick(v: &Value, keys: &str) -> Value {
        keys.split_whitespace().map(|k| v[k].clone()).collect()
    }

    #[test]
    fn symbol_shows_the_record_its_overriders_and_declared_only_methods() {
        let atlas = override_atlas();
        with_view(&atlas, |view| {
            let symbol = |target: &str| {
                dispatch(
                    &Session::default(),
                    &atlas,
                    view,
                    None,
                    "atlas_symbol",
                    json!({"target": target}),
                )
            };
            let envelope = |mut v: Value| {
                for (k, x) in [
                    ("project", json!("t")),
                    ("lang", json!("rust")),
                    ("commit", json!("abc")),
                    ("snapshot", json!({"commit": "abc"})),
                    ("scope", json!({"crates": ["app"]})),
                ] {
                    v[k] = x;
                }
                v
            };
            // by USR; the signature is the code before the body on one line
            assert_eq!(
                ok(symbol("c:@S@Impl@F@run#")),
                envelope(json!({
                    "found": true,
                    "function": {
                        "id": "Impl::run()", "symbol": "c:@S@Impl@F@run#", "crate": "app", "name": "Impl::run",
                        "file": "src/a.cc", "line": 3, "endLine": 5, "unresolvedCalls": 0, "indirectCalls": 0,
                        "meta": {"access": "public", "qualifiers": ["virtual", "const"],
                                 "overrides": [{"symbol": "c:@S@Base@F@run#", "name": "Base::run"}]},
                        "signature": "void Impl::run() const override",
                    },
                    "overriddenBy": [],
                    "outboundCompleteness": "exact_within_scope",
                }))
            );
            let leaf = json!({"id": "Leaf::run()", "symbol": "c:@S@Leaf@F@run#", "name": "Leaf::run", "file": "src/a.cc", "line": 3});
            let mid = ok(symbol("Mid::run"));
            assert_eq!(
                pick(&mid, "overriddenBy outboundCompleteness"),
                json!([[leaf], "unknown"])
            );
            assert_eq!(
                ok(symbol("Leaf::run()"))["outboundCompleteness"],
                "lower_bound"
            );
            // Base::run has no record: found through the overrides that name it, by name or USR
            for target in ["Base::run", "c:@S@Base@F@run#"] {
                assert_eq!(
                    ok(symbol(target)),
                    envelope(json!({
                        "found": true, "declaredOnly": true, "symbol": "c:@S@Base@F@run#", "name": "Base::run",
                        "overriddenBy": [
                            {"id": "Impl::run()", "symbol": "c:@S@Impl@F@run#", "name": "Impl::run", "file": "src/a.cc", "line": 3},
                            {"id": "Mid::run()", "symbol": "c:@S@Mid@F@run#", "name": "Mid::run", "file": "src/a.cc", "line": 3},
                        ],
                    })),
                    "{target}"
                );
            }
            assert_eq!(
                ok(symbol("Nope::run")),
                envelope(json!({"found": false, "reason": "not_in_index", "target": "Nope::run"}))
            );
            // overloads: each candidate with its signature
            let all = tool_error(symbol("over"));
            for line in [
                "over(int) (app, src/a.cc:3) int over(int a)",
                "over(double) (app, src/a.cc:3) int over(double a)",
            ] {
                assert!(all.contains(line), "{all}");
            }
            let by_usr = dispatch(
                &Session::default(),
                &atlas,
                view,
                None,
                "atlas_trace",
                json!({"target": "c:@F@over#2"}),
            );
            assert_eq!(ok(by_usr)["target"]["id"], "over(double)");
        });
    }

    #[test]
    fn graph_diff_pages_one_cached_comparison_with_both_headers() {
        let write = |name: &str, atlas: &Atlas| {
            let p = std::env::temp_dir().join(format!(
                "atlas-mcp-tools-{}-{name}.json",
                std::process::id()
            ));
            std::fs::write(&p, json!(atlas).to_string()).expect("write atlas");
            p
        };
        let ids = ["app::f", "app::a", "app::b"];
        let base = small(
            &ids,
            json!([{"from": "app::f", "to": "app::a", "kind": "call"}]),
            &[],
        );
        let base_path = write("diff-base", &base);
        let other_path = write("diff-other", &small(&ids, json!([]), &[]));
        let atlas = small(
            &["app::f", "app::a", "app::b", "app::g"],
            json!([{"from": "app::f", "to": "app::b", "kind": "call"}]),
            &[],
        );
        with_view(&atlas, |view| {
            let session = Session::default();
            let diff =
                |args: Value| dispatch(&session, &atlas, view, None, "atlas_graph_diff", args);
            let side = |functions: u32, edges: u32| {
                json!({"snapshot": null, "commit": "abc", "functionCount": functions, "edgeCount": edges,
                       "fileCount": 1, "crates": ["app"]})
            };
            let first = ok(diff(json!({"basePath": base_path, "limit": 2})));
            assert_eq!(
                first,
                json!({
                    "project": "t", "lang": "rust", "commit": "abc", "snapshot": {"commit": "abc"},
                    "scope": {"crates": ["app"]},
                    "base": side(3, 1), "head": side(4, 1), "commonFileCount": 1, "edgeMetadataChanged": 0,
                    "hasSemHash": false,
                    "counts": {"functions.added": 1, "functions.removed": 0, "functions.bodyChanged": 0,
                               "functions.semanticOnly": 3, "edges.added": 1, "edges.removed": 1,
                               "commands.added": 0, "commands.removed": 0, "commands.reachabilityChanged": 0},
                    "offset": 0, "limit": 2, "hasMore": true, "nextOffset": 2,
                    "items": [
                        {"section": "functions.added", "item": {"id": "app::g", "name": "g", "file": "src/lib.rs", "line": 1}},
                        {"section": "functions.semanticOnly", "item": {"id": "app::f", "name": "f", "file": "src/lib.rs", "line": 1}},
                    ],
                })
            );
            // the next page comes from the comparison kept, not from the files again
            session.diff.borrow_mut().as_mut().expect("kept").1["commonFileCount"] = json!(999);
            let last = ok(diff(json!({"basePath": base_path, "offset": 4})));
            assert_eq!(
                pick(&last, "commonFileCount base head hasMore"),
                json!([999, side(3, 1), side(4, 1), false])
            );
            let sections: Vec<&Value> = last["items"]
                .as_array()
                .expect("items")
                .iter()
                .map(|i| &i["section"])
                .collect();
            assert_eq!(sections, ["edges.added", "edges.removed"]);
            // other options or files: compared again, and that one kept instead
            let checked = ok(diff(
                json!({"basePath": base_path, "expect": "refactor", "renames": {"app::a": "app::b"}}),
            ));
            assert_eq!(
                pick(&checked, "commonFileCount refactorCheck"),
                json!([1, {"checked": "call-graph (direct edges)", "ok": true}])
            );
            assert_eq!(checked["counts"]["refactorCheck.violations"], 0);
            let failed = ok(diff(json!({"basePath": base_path, "expect": "refactor"})));
            assert_eq!(failed["refactorCheck"]["ok"], false);
            let two = ok(diff(json!({"basePath": other_path, "headPath": base_path})));
            assert_eq!(pick(&two, "base head"), json!([side(3, 0), side(3, 1)]));
            assert_eq!(
                two["items"][2],
                json!({"section": "edges.added", "item": {"from": "app::f", "to": "app::a", "kind": "call"}})
            );

            let missing = std::env::temp_dir().join("atlas-mcp-tools-no-such-atlas.json");
            assert!(tool_error(diff(json!({"basePath": missing}))).contains("no-such-atlas.json"));
            std::fs::write(&other_path, "{").expect("rewrite");
            assert!(tool_error(diff(json!({"basePath": other_path}))).contains("diff-other"));
        });
        for p in [base_path, other_path] {
            let _ = std::fs::remove_file(p);
        }
    }

    #[test]
    fn neighbors_page_both_directions_with_every_edge_field() {
        let atlas = context_atlas();
        with_view(&atlas, |view| {
            let trace = |args: Value| {
                ok(dispatch(
                    &Session::default(),
                    &atlas,
                    view,
                    None,
                    "atlas_trace",
                    args,
                ))
            };
            assert_eq!(
                trace(json!({"target": "app::dispatch", "limit": 1})),
                json!({
                    "project": "t", "lang": "rust", "commit": "abc", "snapshot": {"commit": "abc"}, "scope": {"crates": ["app"]}, "mode": "neighbors",
                    "target": {"id": "app::dispatch", "name": "dispatch", "file": "src/lib.rs", "line": 1, "crate": "app"},
                    "inbound": {"direct": 2, "inferred": 0, "total": 2, "offset": 0, "limit": 1, "hasMore": true, "nextOffset": 1,
                                "edges": [{"from": "app::prod_main", "kind": "spawn", "ctx": [{"to": "c0"}]}]},
                    "outbound": {"direct": 1, "inferred": 0, "total": 1, "completeness": "unknown",
                                 "offset": 0, "limit": 1, "hasMore": false, "nextOffset": null,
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
            let trace = |args: Value| {
                dispatch(&Session::default(), &atlas, view, None, "atlas_trace", args)
            };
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
                &Session::default(),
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
                &json!({"to": disk, "kind": "dyn", "conf": "inferred", "sites": [{"line": 21, "col": 48}], "candidates": 2}),
                &json!({"to": mem, "kind": "dyn", "conf": "inferred", "sites": [{"line": 21, "col": 48}], "candidates": 2})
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
    fn impact_and_tests_for_answer_for_a_function_a_declaration_and_nothing() {
        let atlas = override_atlas();
        with_view(&atlas, |view| {
            let call = |name: &str, args: Value| {
                dispatch(&Session::default(), &atlas, view, None, name, args)
            };
            let overriders = json!(["Impl::run()", "Mid::run()"]);
            for (target, shown, complete) in [
                (
                    "Impl::run()",
                    json!({"id": "Impl::run()", "name": "Impl::run", "file": "src/a.cc", "line": 3, "crate": "app"}),
                    "exact_within_scope",
                ),
                (
                    "Leaf::run()",
                    json!({"id": "Leaf::run()", "name": "Leaf::run", "file": "src/a.cc", "line": 3, "crate": "app"}),
                    "lower_bound",
                ),
                (
                    "Base::run",
                    json!({"query": "Base::run", "declarationOnly": true, "expandedTo": overriders}),
                    "lower_bound",
                ),
                (
                    "c:@S@Base@F@run#",
                    json!({"query": "c:@S@Base@F@run#", "declarationOnly": true, "expandedTo": overriders}),
                    "lower_bound",
                ),
            ] {
                let out = ok(call(
                    "atlas_impact",
                    json!({"target": target, "change": "delete", "section": "transitive", "limit": 7}),
                ));
                assert_eq!(
                    pick(
                        &out,
                        "target change depth directOnly section completeness offset limit"
                    ),
                    json!([shown, "delete", 3, false, "transitive", complete, 0, 7]),
                    "{target}"
                );
                assert!(out["transitive"].is_array() && out["risk"]["level"].is_string());
                for k in ["direct", "transitive", "commands", "surfaces", "tests"] {
                    assert!(out["counts"][k].is_u64(), "{k}: {out}");
                }
                let tests = ok(call("atlas_tests_for", json!({"target": target})));
                assert_eq!(tests["target"], shown, "{target}");
                assert_eq!(
                    pick(&tests, "hasCoverageSidecar limit"),
                    json!([false, 100])
                );
                assert!(tests["tests"].is_array() && tests["counts"]["total"].is_u64());
            }
            for name in ["atlas_impact", "atlas_tests_for"] {
                let missing = ok(call(name, json!({"target": "Nope::run", "change": "body"})));
                assert_eq!(
                    pick(&missing, "found reason target"),
                    json!([false, "not_in_index", "Nope::run"])
                );
                let ambiguous = tool_error(call(name, json!({"target": "over", "change": "body"})));
                assert!(ambiguous.contains("over(int)") && ambiguous.contains("over(double)"));
            }
        });
    }

    #[test]
    fn refs_build_the_index_once_and_say_when_the_atlas_has_none() {
        let atlas = small(&["app::a"], json!([]), &[]);
        with_view(&atlas, |view| {
            let session = Session::default();
            assert!(session.refs_index.get().is_none());
            let args = json!({"target": "g_flag", "kind": "global", "access": "write"});
            let out = ok(dispatch(&session, &atlas, view, None, "atlas_refs", args));
            assert!(session.refs_index.get().is_some());
            assert_eq!(
                pick(
                    &out,
                    "hasRefs found reason target total offset limit hasMore refs"
                ),
                json!([
                    false,
                    false,
                    "no_refs_in_atlas",
                    "g_flag",
                    0,
                    0,
                    50,
                    false,
                    []
                ])
            );
            assert_eq!(out["counts"], json!({"total": 0, "reads": 0, "writes": 0}));
        });
    }

    #[test]
    fn hotspots_compute_static_metrics_once_and_answer_the_sort_by_its_listed_name() {
        let edges = json!([{"from": "app::a", "to": "app::b", "kind": "call"}]);
        let atlas = small(&["app::a", "app::b"], edges, &[]);
        with_view(&atlas, |view| {
            let session = Session::default();
            let call = |args: Value| {
                ok(dispatch(
                    &session,
                    &atlas,
                    view,
                    None,
                    "atlas_hotspots",
                    args,
                ))
            };
            assert!(session.static_metrics.get().is_none());
            let out = call(json!({}));
            assert!(session.static_metrics.get().is_some());
            assert_eq!(
                pick(&out, "sortBy hasProfile hasHistory offset limit"),
                json!(["score", false, false, 0, 20])
            );
            assert!(out.get("historyGranularity").is_none(), "{out}");
            assert!(out["totalCandidates"].is_u64(), "{out}");
            let rows = out["hotspots"].as_array().expect("hotspots").len();
            assert_eq!(out["total"].as_u64(), Some(rows as u64));
            let out = call(json!({"sort_by": "fanOut", "min_lines": 0, "limit": 1}));
            assert_eq!(pick(&out, "sortBy limit"), json!(["fan_out", 1]));
        });
    }

    #[test]
    fn weights_replace_the_defaults_one_by_one() {
        let args = |v: Value| v.as_object().expect("object").clone();
        assert_eq!(weights(&args(json!({}))), Ok(HotspotWeights::default()));
        let w = weights(&args(json!({"weights": {"churn": 1, "profile": 0}})));
        let want = HotspotWeights {
            churn: 1.0,
            profile: 0.0,
            ..HotspotWeights::default()
        };
        assert_eq!(w, Ok(want));
        for bad in [
            json!({"weights": {"churn": -1}}),
            json!({"weights": {"lines": 1}}),
            json!({"weights": {"fan_in": null}}),
            json!({"weights": 1}),
        ] {
            let got = weights(&args(bad.clone()));
            assert!(
                matches!(got, Err(ToolCallResult::InvalidParams(_))),
                "{bad}"
            );
        }
    }

    /// A path in the temp folder with no file there yet.
    fn sidecar_path(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "atlas-mcp-sidecar-{}-{name}.json",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&p);
        p
    }

    #[test]
    fn sidecars_follow_their_file_and_keep_the_last_good_one() {
        let atlas = small(&["app::a"], json!([]), &[]);
        let (cov, met) = (sidecar_path("coverage"), sidecar_path("metrics"));
        let coverage = |tests: &[&str]| {
            let tests: Vec<Value> = (tests.iter())
                .map(|t| json!({"id": t, "symbolIndices": [0]}))
                .collect();
            json!({"schema": "repo-atlas-coverage/1", "symbols": ["app::a"], "tests": tests})
                .to_string()
        };
        with_view(&atlas, |view| {
            let session = Session {
                coverage_path: Some(cov.clone()),
                metrics_path: Some(met.clone()),
                ..Session::default()
            };
            let call = |name: &str, args: Value| dispatch(&session, &atlas, view, None, name, args);
            let a = json!({"target": "app::a"});
            let cached = || {
                let cache = session.coverage_cache.borrow();
                cache
                    .as_ref()
                    .map(|(_, c)| c.tests.iter().map(|t| t.id.clone()).collect::<Vec<_>>())
            };

            // no file yet: no sidecar
            assert_eq!(session.ensure_coverage(), Ok(()));
            assert_eq!(cached(), None);
            assert_eq!(
                ok(call("atlas_tests_for", a.clone()))["hasCoverageSidecar"],
                false
            );

            std::fs::write(&cov, coverage(&["t1"])).unwrap();
            let out = ok(call("atlas_tests_for", a.clone()));
            assert_eq!(
                pick(&out, "hasCoverageSidecar counts"),
                json!([true, {"total": 1, "static": 0, "coverage": 1}])
            );
            assert_eq!(cached(), Some(vec!["t1".to_string()]));
            std::fs::write(&cov, coverage(&["t1", "t22"])).unwrap();
            let out = ok(call(
                "atlas_impact",
                json!({"target": "app::a", "change": "body"}),
            ));
            assert_eq!(pick(&out, "hasCoverageSidecar"), json!([true]));
            assert_eq!(out["counts"]["tests"], 2, "{out}");

            // a broken file is an error that keeps the last good sidecar, until it is fixed
            std::fs::write(&cov, "{").unwrap();
            let err = tool_error(call("atlas_tests_for", a.clone()));
            assert!(
                err.contains("coverage JSON") && err.contains("coverage.json"),
                "{err}"
            );
            assert_eq!(cached(), Some(vec!["t1".to_string(), "t22".to_string()]));
            std::fs::write(&cov, coverage(&["t333"])).unwrap();
            assert_eq!(
                ok(call("atlas_tests_for", a.clone()))["counts"]["coverage"],
                1
            );
            assert_eq!(cached(), Some(vec!["t333".to_string()]));
            std::fs::remove_file(&cov).unwrap();
            assert_eq!(
                ok(call("atlas_tests_for", a.clone()))["hasCoverageSidecar"],
                false
            );
            assert_eq!(cached(), None);

            // the metrics sidecar the same way, through atlas_hotspots
            let shape = "hasProfile hasHistory historyGranularity";
            let full = json!({"schema": "repo-atlas-metrics/1", "historyGranularity": "file",
                              "profile": {"app::a": {"selfPct": 50.0}},
                              "history": {"src/lib.rs": {"commits": 4, "owners": ["bob"]}}});
            std::fs::write(&met, full.to_string()).unwrap();
            let out = ok(call("atlas_hotspots", json!({})));
            assert_eq!(pick(&out, shape), json!([true, true, "file"]));
            std::fs::write(&met, r#"{"schema": "repo-atlas-metrics/1", "bogus": 1}"#).unwrap();
            let err = tool_error(call("atlas_hotspots", json!({})));
            assert!(err.contains("metrics JSON"), "{err}");
            let kept = session
                .metrics_cache
                .borrow()
                .as_ref()
                .map(|(_, m)| m.history.len());
            assert_eq!(kept, Some(1));
            std::fs::write(
                &met,
                r#"{"schema": "repo-atlas-metrics/1", "profile": {"app::a": {"selfPct": 5.5}}}"#,
            )
            .unwrap();
            let out = ok(call("atlas_hotspots", json!({})));
            assert_eq!(pick(&out, shape), json!([true, false, null]));
            std::fs::remove_file(&met).unwrap();
            assert_eq!(session.ensure_metrics(), Ok(()));
            assert!(session.metrics_cache.borrow().is_none());
        });
    }

    #[test]
    fn sixty_four_direct_callers_fit_one_page() {
        let callers: Vec<ImpactCaller> = (0..64)
            .map(|i| ImpactCaller {
                id: format!("engine::Scheduler{i}::dispatch(const Task &)"),
                file: format!("src/engine/scheduler{i}.cc"),
                line: 1000 + i,
                conf: None,
                via: None,
                sites_count: 2,
                depth: 1,
            })
            .collect();
        let p = page(json!({}), &callers, 0, 100, "direct", |c| caller(c, false));
        assert_eq!(p["direct"].as_array().map(Vec::len), Some(64), "{p}");
        assert_eq!(
            p["direct"][0],
            json!({"id": "engine::Scheduler0::dispatch(const Task &)", "file": "src/engine/scheduler0.cc",
                   "line": 1000, "sitesCount": 2})
        );
        assert_eq!(caller(&callers[0], true)["depth"], 1);
    }

    #[test]
    fn coverage_summary_counts_the_graph() {
        let atlas = context_atlas();
        let out = with_view(&atlas, |view| {
            ok(dispatch(
                &Session::default(),
                &atlas,
                view,
                None,
                "atlas_coverage",
                json!({}),
            ))
        });
        assert_eq!(
            out,
            json!({
                "project": "t", "lang": "rust", "commit": "abc", "snapshot": {"commit": "abc"}, "scope": {"crates": ["app"]}, "section": "summary",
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
                ok(dispatch(
                    &Session::default(),
                    &atlas,
                    view,
                    report,
                    "atlas_coverage",
                    args,
                ))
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
                json!({"project": "t", "lang": "rust", "commit": "abc", "snapshot": {"commit": "abc"}, "scope": {"crates": ["app"]}, "section": "unresolved",
                       "report": {"status": "not_provided"}})
            );
        });
        for p in [cpp, rust, chart, corrupt] {
            let _ = std::fs::remove_file(p);
        }
    }
}
