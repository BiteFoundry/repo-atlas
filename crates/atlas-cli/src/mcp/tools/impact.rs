use super::*;

use super::trace::names;

/// What `target` names for `atlas_impact` and `atlas_tests_for`: the function ids to analyse, the
/// `target` block of the answer, and the function when it is one. A pure virtual or declared-only
/// method has no record of its own and stands for its overriders. An ambiguous name is a tool
/// error, and a target nothing names answers `not_in_index`.
fn targets<'a>(
    s: &Session<'a>,
    atlas: &Atlas,
    view: &View<'a>,
    target: &str,
) -> Result<(Vec<String>, Value, Option<&'a Function>), ToolCallResult> {
    if let Some((id, f)) = resolve(&s.names, view, target).map_err(ToolCallResult::ToolError)? {
        let mut t = function(f);
        if f.partial == Some(true) {
            t["partial"] = json!(true);
        }
        return Ok((vec![id.into()], t, Some(f)));
    }
    let by = names(&s.names, view).overriders(target, false).1;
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

pub(super) const IMPACT_SECTIONS: [&str; 6] = [
    "summary",
    "direct",
    "transitive",
    "commands",
    "surfaces",
    "tests",
];

/// A caller row, kept short so a page holds 60 or more; `depth` only where it varies.
pub(super) fn caller(c: &ImpactCaller, depth: bool) -> Value {
    let mut v = json!(c);
    if !depth && let Value::Object(m) = &mut v {
        m.shift_remove("depth");
    }
    v
}

pub(super) fn impact<'a>(s: &Session<'a>, atlas: &Atlas, view: &View<'a>, args: &Args) -> Out {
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
    if let Some(reason) = res.zero_tests_reason {
        out["zeroTestsReason"] = json!(reason);
    }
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

pub(super) fn tests_for<'a>(s: &Session<'a>, atlas: &Atlas, view: &View<'a>, args: &Args) -> Out {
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
    if res.file_map_count > 0 {
        out["counts"]["fileMap"] = json!(res.file_map_count);
    }
    out["hasCoverageSidecar"] = json!(res.has_coverage_sidecar);
    if let Some(reason) = res.zero_tests_reason {
        out["zeroTestsReason"] = json!(reason);
    }
    Ok(page(out, &res.tests, offset, limit, "tests", |t| json!(t)))
}
