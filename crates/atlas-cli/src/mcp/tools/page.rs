use super::*;

/// The items of one page serialize to at most this many bytes (the first item always goes in).
pub(super) const PAGE_BYTES: usize = 8192;
/// What every answer starts with: which data it comes from (`snapshot`) and what it covers
/// (`scope`).
pub(super) fn head(s: &Session<'_>, atlas: &Atlas) -> Value {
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
pub(super) fn not_found(s: &Session<'_>, atlas: &Atlas, target: &str) -> Value {
    let mut out = head(s, atlas);
    out["found"] = json!(false);
    out["reason"] = json!("not_in_index");
    out["target"] = json!(target);
    out
}

/// Whether the function's listed callees are all of them, for the build configuration and scope
/// indexed.
pub(super) fn completeness(f: &Function) -> &'static str {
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

pub(super) fn function(f: &Function) -> Value {
    json!({"id": f.id, "name": f.name, "file": f.file, "line": f.line, "crate": f.krate})
}

/// An edge as the data writes it (`cond`, `via`, `conf`, `ctx` only when present), without `drop`.
pub(super) fn edge(e: &Edge, drop: &[&str]) -> Value {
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
pub(super) fn page<T>(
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
