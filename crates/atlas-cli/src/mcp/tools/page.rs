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
/// indexed. Calls to functions declared outside the repository (`externalCalls`) do not count.
pub(super) fn completeness(f: &Function) -> &'static str {
    // seen only in translation units with errors: calls may be missing whatever the counts say
    if f.partial == Some(true) {
        return "lower_bound";
    }
    let counts = [f.unresolved_calls, f.indirect_calls, f.unindexed_calls];
    if counts.iter().all(|n| *n == Some(0)) {
        "exact_within_scope"
    } else if counts.iter().any(|n| n.is_some_and(|n| n > 0)) {
        "lower_bound"
    } else {
        "unknown"
    }
}

/// Whether calls of `f` are known to be missing from its listed callees.
pub(super) fn is_incomplete(f: &Function) -> bool {
    completeness(f) == "lower_bound"
}

/// The counts behind `completeness(f)`, each when the data has it.
fn call_counts(f: &Function) -> [(&'static str, Option<u32>); 3] {
    [
        ("unresolvedCalls", f.unresolved_calls),
        ("indirectCalls", f.indirect_calls),
        ("unindexedCalls", f.unindexed_calls),
    ]
}

/// `completeness(f)` with the call counts it rests on, `externalCalls` and `partial: true`.
pub(super) fn outbound_meta(f: &Function) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("completeness".into(), json!(completeness(f)));
    let external = [("externalCalls", f.external_calls)];
    for (k, n) in call_counts(f).into_iter().chain(external) {
        if let Some(n) = n {
            m.insert(k.into(), json!(n));
        }
    }
    if f.partial == Some(true) {
        m.insert("partial".into(), json!(true));
    }
    m
}

/// Adds to `v` the `completeness` of `f` with its non-zero call counts and `partial: true`, unless
/// every callee of `f` is listed.
pub(super) fn attach_incomplete(f: &Function, v: &mut Value) {
    let c = completeness(f);
    if c == "exact_within_scope" {
        return;
    }
    v["completeness"] = json!(c);
    for (k, n) in call_counts(f) {
        if let Some(n) = n.filter(|&n| n > 0) {
            v[k] = json!(n);
        }
    }
    if f.partial == Some(true) {
        v["partial"] = json!(true);
    }
}

pub(super) fn function(f: &Function) -> Value {
    json!({"id": f.id, "name": f.name, "file": f.file, "line": f.line, "crate": f.krate})
}

/// How one tool call writes functions and edges: whole or `compact`, and under `--repo` with
/// each function's file `freshness`, every file read at most once per call.
pub(super) struct Render<'r, 'a> {
    pub(super) s: &'r Session<'a>,
    pub(super) atlas: &'r Atlas,
    pub(super) compact: bool,
    seen: RefCell<HashMap<String, &'static str>>,
}

impl<'r, 'a> Render<'r, 'a> {
    pub(super) fn new(s: &'r Session<'a>, atlas: &'r Atlas, compact: bool) -> Self {
        let seen = RefCell::default();
        Self {
            s,
            atlas,
            compact,
            seen,
        }
    }

    /// [`head`], without `project`, `lang` and `scope` when compact.
    pub(super) fn head(&self) -> Value {
        let mut out = head(self.s, self.atlas);
        if self.compact {
            let m = out.as_object_mut().expect("an answer");
            for k in ["project", "lang", "scope"] {
                m.shift_remove(k);
            }
        }
        out
    }

    /// Under `--repo`, whether `file` still has the bytes it was indexed from.
    pub(super) fn freshness(&self, file: &str) -> Option<&'static str> {
        (self.s).freshness(self.atlas, file, &mut self.seen.borrow_mut())
    }

    /// [`function`], without `crate` when compact, with its file's `freshness` under `--repo`.
    pub(super) fn function(&self, f: &Function) -> Value {
        let mut v = function(f);
        if self.compact {
            v.as_object_mut().expect("a function").shift_remove("crate");
        }
        if let Some(fresh) = self.freshness(&f.file) {
            v["freshness"] = json!(fresh);
        }
        v
    }

    /// [`edge`] without `drop`; when compact also without `ctx`, `candidates` and the call
    /// sites' `col` and `loopDepth`.
    pub(super) fn edge(&self, e: &Edge, drop: &[&str]) -> Value {
        let mut v = edge(e, drop);
        if !self.compact {
            return v;
        }
        let m = v.as_object_mut().expect("an edge");
        m.shift_remove("ctx");
        m.shift_remove("candidates");
        for site in m
            .get_mut("sites")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            let site = site.as_object_mut().expect("a call site");
            site.shift_remove("col");
            site.shift_remove("loopDepth");
        }
        v
    }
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
