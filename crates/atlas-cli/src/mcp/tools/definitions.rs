use super::*;

use super::impact::IMPACT_SECTIONS;
use super::metrics::{HOTSPOT_SORTS, REF_ACCESS, REF_KINDS};

fn graph_tools(count: &Value) -> [Value; 5] {
    [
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
    ]
}

fn analysis_tools(count: &Value) -> [Value; 5] {
    let weight = json!({"type": "number", "minimum": 0});
    [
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
    ]
}

pub(crate) fn definitions(version: ProtocolVersion) -> Value {
    let count = json!({"type": "integer", "minimum": 0});
    let mut tools: Vec<_> = graph_tools(&count)
        .into_iter()
        .chain(analysis_tools(&count))
        .collect();
    for tool in &mut tools {
        tool["inputSchema"]["properties"]["snapshot"] = json!({"type": "string",
            "description": "named snapshot from --data NAME=PATH (defaults to first)"});
        if version == ProtocolVersion::V2025_03_26 {
            tool["annotations"] = json!({"readOnlyHint": true});
        }
    }
    Value::Array(tools)
}
