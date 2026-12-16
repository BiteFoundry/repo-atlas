use super::*;

pub(super) const HOTSPOT_SORTS: [&str; 7] = [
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
pub(super) fn weights(args: &Args) -> Result<HotspotWeights, ToolCallResult> {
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

pub(super) fn hotspots(s: &Session<'_>, atlas: &Atlas, view: &View<'_>, args: &Args) -> Out {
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
pub(super) fn smells_tool(s: &Session<'_>, atlas: &Atlas, view: &View<'_>, args: &Args) -> Out {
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

pub(super) const REF_KINDS: [&str; 5] = ["type", "field", "global", "enumerator", "macro"];
pub(super) const REF_ACCESS: [&str; 4] = ["all", "read", "write", "may_write"];

fn refs_options(args: &Args) -> Result<RefsOptions, ToolCallResult> {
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
    let file_prefix = text(args, "file_prefix")?.map(str::to_string);
    Ok(RefsOptions {
        kind,
        access,
        file_prefix,
    })
}

/// `atlas_refs`: the functions that reference one non-call symbol of `Atlas.refs`.
pub(super) fn refs_tool(s: &Session<'_>, atlas: &Atlas, view: &View<'_>, args: &Args) -> Out {
    let target = required(args, "target")?;
    let options = refs_options(args)?;
    let offset = count(args, "offset", 0)?;
    let limit = count(args, "limit", 50)?;
    let index = s.refs_index.get_or_init(|| build_refs_index(atlas));
    let res = atlas_engine::refs(atlas, view, index, target, &options);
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
    let render = Render::new(s, atlas, false);
    Ok(page(out, &res.rows, offset, limit, "refs", |r| {
        let mut row = json!(r);
        if let Some(fresh) = render.freshness(&r.file) {
            row["freshness"] = json!(fresh);
        }
        row
    }))
}
