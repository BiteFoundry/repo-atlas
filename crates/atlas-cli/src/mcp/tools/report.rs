use super::*;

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

pub(super) fn coverage(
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
