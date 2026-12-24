//! MCP tool schemas and handlers: `atlas_search`, `atlas_trace`, `atlas_path`, `atlas_symbol`,
//! `atlas_graph_diff`, `atlas_coverage`, `atlas_impact`, `atlas_tests_for`, `atlas_hotspots`,
//! `atlas_refs`, `atlas_smells`; and which snapshot of `--data NAME=PATH` a call is for.

mod args;
mod definitions;
mod diff;
mod impact;
mod metrics;
mod page;
mod report;
mod trace;

#[cfg(test)]
mod tests;

use args::*;
pub(crate) use definitions::definitions;
use diff::diff;
use impact::{impact, tests_for};
use metrics::{hotspots, refs_tool, smells_tool};
use page::*;
use report::coverage;
pub(crate) use trace::{NameIndex, resolve};
use trace::{path_tool, search, symbol, trace};

use super::{ActiveSlot, ProtocolVersion, Session, ToolCallResult};
use atlas_engine::{
    ChangeKind, GraphDiffOptions, HotspotOptions, HotspotSort, HotspotWeights, ImpactCaller,
    ImpactOptions, RefAccessFilter, RefsOptions, SmellKind, SmellOptions, View, build_refs_index,
    compare_graphs, extract_signature,
};
use atlas_model::fx::FxHashMap;
use atlas_model::schema::{Edge, EdgeKind, Function, OverrideRef, RefKind};
use atlas_model::{Atlas, CallGraph};
use serde_json::{Map, Value, json};
use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

type Out = Result<Value, ToolCallResult>;
type Args = Map<String, Value>;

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
        "atlas_path" => path_tool(s, atlas, view, &args),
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
