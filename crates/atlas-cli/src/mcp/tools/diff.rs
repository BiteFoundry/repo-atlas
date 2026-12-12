use super::*;

/// The largest atlas file `atlas_graph_diff` reads.
const DIFF_FILE_MAX: u64 = 256 << 20;

fn options(args: &Args) -> Result<GraphDiffOptions, ToolCallResult> {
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
    Ok(GraphDiffOptions {
        renames,
        expect_refactor,
    })
}

fn fail(e: anyhow::Error) -> ToolCallResult {
    ToolCallResult::ToolError(format!("{e:#}"))
}

fn side_key(path: Option<&str>, name: Option<&str>) -> Result<Option<String>, ToolCallResult> {
    let stamp = |p: &str| {
        let stamp = crate::mcp::file_stamp(Path::new(p)).map_err(fail)?;
        if stamp.len > DIFF_FILE_MAX {
            let msg = format!("{p}: {} bytes, 상한 {DIFF_FILE_MAX} bytes", stamp.len);
            return Err(ToolCallResult::ToolError(msg));
        }
        Ok(format!("{p} {stamp:?}"))
    };
    // a file by its path and stamp; a snapshot by its name, since loading it again ends the session
    match path {
        Some(p) => stamp(p).map(Some),
        None => Ok(name.map(|n| format!("snapshot {n}"))),
    }
}

pub(super) fn diff(slots: &[ActiveSlot<'_>], s: &Session<'_>, atlas: &Atlas, args: &Args) -> Out {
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
    let options = options(args)?;
    let offset = count(args, "offset", 0)?;
    let limit = count(args, "limit", 50)?;
    let (base_key, head_key) = (
        side_key(base_path, base_name)?,
        side_key(head_path, head_name)?,
    );
    let key = format!(
        "{base_key:?} | {head_key:?} | {:?} {}",
        options.renames, options.expect_refactor
    );
    let mut last = s.diff.borrow_mut();
    if last.as_ref().is_none_or(|(k, _)| *k != key) {
        let read = |p: &str| crate::diff_data::read_atlas(Path::new(p)).map_err(fail);
        let (base, head) = (
            base_path.map(read).transpose()?,
            head_path.map(read).transpose()?,
        );
        let base = (base.as_ref().or(base_slot.map(|b| b.atlas))).expect("one base, checked above");
        let head = (head.as_ref().or(head_slot.map(|h| h.atlas))).unwrap_or(atlas);
        *last = Some((key, graph_diff(base, head, &options)));
    }
    let d = &last.as_ref().expect("the comparison made above").1;
    diff_page(s, atlas, d, offset, limit)
}

fn diff_page(s: &Session<'_>, atlas: &Atlas, d: &Value, offset: usize, limit: usize) -> Out {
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
