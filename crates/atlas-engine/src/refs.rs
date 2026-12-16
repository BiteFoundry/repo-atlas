//! Non-call repository symbol reference query engine & reverse index (C1).
//! Implemented in Wave 3A Track 3A-2.

use crate::View;
use atlas_model::schema::{Atlas, REF_MAY_WRITE, REF_READ, REF_WRITE, RefKind, RefSymbol};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RefAccessFilter {
    #[default]
    All,
    Read,
    Write,
    #[serde(rename = "may_write")]
    MayWrite,
}

impl RefAccessFilter {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "all" => Some(Self::All),
            "read" => Some(Self::Read),
            "write" => Some(Self::Write),
            "may_write" => Some(Self::MayWrite),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Read => "read",
            Self::Write => "write",
            Self::MayWrite => "may_write",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RefsOptions {
    pub kind: Option<RefKind>,
    pub access: RefAccessFilter,
    /// keeps the functions in files under this path, counts included
    pub file_prefix: Option<String>,
}

/// `total` counts the rows returned (after the access filter). `reads`, `writes` and
/// `may_writes` count the functions of the snapshot (under `file_prefix`) that read, write or
/// pass the symbol's address to a non-const pointer or reference, whatever the access filter, so
/// a filtered answer still says how many there are of each.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RefCounts {
    pub total: usize,
    pub reads: usize,
    pub writes: usize,
    pub may_writes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RefCallerRow {
    pub id: String,
    pub name: String,
    pub file: String,
    pub line: u32,
    #[serde(rename = "crate")]
    pub krate: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub access: Vec<&'static str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sites: Vec<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RefsResult {
    pub has_refs: bool,
    pub found: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<RefSymbol>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ambiguous: Vec<RefSymbol>,
    pub counts: RefCounts,
    pub rows: Vec<RefCallerRow>,
}

/// Precomputed reverse lookup index from `Atlas::refs` symbol index to referencing functions.
/// Cached once per loaded MCP epoch in `Session::refs_index: OnceCell<RefsIndex>`.
#[derive(Debug, Clone, Default)]
pub struct RefsIndex {
    /// Parallel to `Atlas::refs.symbols`: `(fn_id, access_mask, lines)` sorted by `fn_id`.
    pub by_sym: Vec<Vec<(String, u8, Vec<u32>)>>,
    /// Exact symbol key (`RefSymbol::symbol`) -> index into `symbols`.
    pub by_symbol: HashMap<String, usize>,
    /// Exact display name (`RefSymbol::name`) -> indices into `symbols`.
    pub by_name: HashMap<String, Vec<usize>>,
    /// Bare tail after last `::` -> indices into `symbols`.
    pub by_tail: HashMap<String, Vec<usize>>,
}

/// Builds a reverse reference index for `atlas.refs`.
/// Implemented in Wave 3A Track 3A-2.
pub fn build_refs_index(atlas: &Atlas) -> RefsIndex {
    let Some(refs) = &atlas.refs else {
        return RefsIndex::default();
    };
    let mut index = RefsIndex {
        by_sym: vec![Vec::new(); refs.symbols.len()],
        ..RefsIndex::default()
    };
    for (i, s) in refs.symbols.iter().enumerate() {
        index.by_symbol.entry(s.symbol.clone()).or_insert(i);
        index.by_name.entry(s.name.clone()).or_default().push(i);
        let tail = s.name.rsplit("::").next().unwrap_or(&s.name);
        index.by_tail.entry(tail.to_string()).or_default().push(i);
    }
    for (id, uses) in &refs.by_fn {
        for u in uses {
            if let Some(list) = index.by_sym.get_mut(u.sym as usize) {
                list.push((id.clone(), u.access, u.lines.clone()));
            }
        }
    }
    index
}

/// Queries functions referencing `target` (symbol USR/key, qualified name, or unique bare name).
/// Implemented in Wave 3A Track 3A-2.
pub fn refs(
    atlas: &Atlas,
    view: &View<'_>,
    index: &RefsIndex,
    target: &str,
    opts: &RefsOptions,
) -> RefsResult {
    let Some(all) = &atlas.refs else {
        return RefsResult::default();
    };
    let mut out = RefsResult {
        has_refs: true,
        ..RefsResult::default()
    };
    // the symbol key, else the qualified name, else the bare name: the first that names any
    let of_kind = |list: &[usize]| -> Vec<usize> {
        let fits = |i: &usize| {
            (all.symbols.get(*i)).is_some_and(|s| opts.kind.is_none_or(|k| s.kind == k))
        };
        list.iter().copied().filter(fits).collect()
    };
    let named = |m: &HashMap<String, Vec<usize>>| of_kind(m.get(target).map_or(&[], Vec::as_slice));
    let mut found = of_kind(
        index
            .by_symbol
            .get(target)
            .map_or(&[], std::slice::from_ref),
    );
    if found.is_empty() {
        found = named(&index.by_name);
    }
    if found.is_empty() {
        found = named(&index.by_tail);
    }
    found.sort_unstable();
    found.dedup();
    let &[sym] = found.as_slice() else {
        out.ambiguous = found.iter().map(|&i| all.symbols[i].clone()).collect();
        return out;
    };
    for (id, mask, lines) in index.by_sym.get(sym).into_iter().flatten() {
        let Some(f) = view.snapshot.functions.get(id.as_str()) else {
            continue;
        };
        if (opts.file_prefix.as_deref()).is_some_and(|p| !f.file.starts_with(p)) {
            continue;
        }
        let (read, write, may_write) = (
            mask & REF_READ != 0,
            mask & REF_WRITE != 0,
            mask & REF_MAY_WRITE != 0,
        );
        out.counts.reads += usize::from(read);
        out.counts.writes += usize::from(write);
        out.counts.may_writes += usize::from(may_write);
        let wanted = match opts.access {
            RefAccessFilter::All => true,
            RefAccessFilter::Read => read,
            RefAccessFilter::Write => write,
            RefAccessFilter::MayWrite => may_write,
        };
        if wanted {
            let access = [(read, "read"), (write, "write"), (may_write, "may_write")];
            out.rows.push(RefCallerRow {
                id: f.id.clone(),
                name: f.name.clone(),
                file: f.file.clone(),
                line: f.line,
                krate: f.krate.clone(),
                access: access.iter().filter(|a| a.0).map(|a| a.1).collect(),
                sites: lines.clone(),
            });
        }
    }
    out.rows
        .sort_by(|a, b| (&a.file, a.line, &a.id).cmp(&(&b.file, b.line, &b.id)));
    out.counts.total = out.rows.len();
    out.found = true;
    out.target = Some(all.symbols[sym].clone());
    out
}
