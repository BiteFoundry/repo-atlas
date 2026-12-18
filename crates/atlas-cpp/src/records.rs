use crate::parse::Scope;
use crate::placement::Placed;
use crate::{BuildReport, Merged, extract_meta, parse, tests_api};
use atlas_model::schema::{Edge, Function, Hub, RefIndex, RefSymbol, RefUse};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

const HUB_MIN: u64 = 5;
const HUB_SHARE: f64 = 0.02;
/// The fewest plain callers that make a function a hub: the top [`HUB_SHARE`] of the called
/// functions, at least [`HUB_MIN`].
pub(super) fn hub_threshold(call_sites: &[u64]) -> u64 {
    let mut called: Vec<u64> = call_sites.iter().copied().filter(|&n| n > 0).collect();
    called.sort_unstable_by(|a, b| b.cmp(a));
    let top_n = (((called.len() as f64) * HUB_SHARE) as usize).max(1);
    called
        .get(top_n - 1)
        .or(called.last())
        .copied()
        .unwrap_or(0)
        .max(HUB_MIN)
}

/// The functions' names: `Class::method` or `function`; a name several functions show gets, as
/// far as each step tells them apart, its namespaces and its parameter types, and then its
/// target or its file.
pub(super) fn display_names(p: &Placed) -> Vec<String> {
    let merged = p.merged;
    let short = |m: &Merged| {
        let mut parts: Vec<&str> = m.def.scope[m.def.namespaces.min(m.def.scope.len())..]
            .iter()
            .map(String::as_str)
            .collect();
        parts.push(&m.def.name);
        parts.join("::")
    };
    let mut names: Vec<String> = merged.iter().map(short).collect();
    type Step<'a> = &'a dyn Fn(usize, &str) -> String;
    let steps: [Step; 2] = [
        &|i, _| {
            let d = &merged[i].def;
            let mut parts = d.scope.clone();
            parts.push(d.name.clone());
            parts.join("::")
        },
        &|i, n| format!("{n}{}", merged[i].def.params),
    ];
    for step in steps {
        let mut groups: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, n) in names.iter().enumerate() {
            groups.entry(n.clone()).or_default().push(i);
        }
        for list in groups.into_values().filter(|l| l.len() > 1) {
            let next: Vec<String> = list.iter().map(|&i| step(i, &names[i])).collect();
            if next.iter().any(|n| n != &next[0]) {
                for (&i, n) in list.iter().zip(next) {
                    names[i] = n;
                }
            }
        }
    }
    // still the same: the target when each is in another, else the file
    let mut groups: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, n) in names.iter().enumerate() {
        groups.entry(n.clone()).or_default().push(i);
    }
    for list in groups.into_values().filter(|l| l.len() > 1) {
        let mut t: Vec<usize> = list.iter().map(|&i| p.target_of[i]).collect();
        t.sort_unstable();
        t.dedup();
        let by_target = t.len() == list.len();
        for &i in &list {
            let tail = if by_target {
                p.targets.list[p.target_of[i]].name.as_str()
            } else {
                merged[i].def.file.as_str()
            };
            names[i] = format!("{} ({tail})", names[i]);
        }
    }
    names
}

pub(super) struct RecordInput<'a> {
    pub scope: &'a Scope,
    pub names: &'a [String],
    pub call_sites: &'a [u64],
    pub recovered: &'a HashSet<(&'a str, u32)>,
    pub unresolved_indirect: &'a HashMap<usize, u32>,
    pub unreached: &'a [crate::direct::Unreached],
    pub unit_bad: &'a [bool],
    pub c2: &'a tests_api::Found,
}

/// A graph function's `(unindexedCalls, externalCalls)`: what its production units show, less
/// the places the compiled IR resolved.
fn outside_calls(
    m: &Merged,
    unreached: &crate::direct::Unreached,
    test: &[bool],
    recovered: &HashSet<(&str, u32)>,
) -> (u32, u32) {
    let file = m.def.file.as_str();
    let unindexed = (unreached.unindexed.iter())
        .filter(|(at, _)| !recovered.contains(&(file, at.line)))
        .count();
    let external: BTreeSet<parse::At> = (m.external_at.iter())
        .filter(|(_, seen)| seen.any(&m.units, |u| !test[u]))
        .map(|(&at, _)| at)
        .chain(unreached.external.iter().copied())
        .collect();
    (unindexed as u32, external.len() as u32)
}

/// The graph functions' records, with their code moved in; summaries, templates, hubs and files
/// counted in the report.
pub(super) fn function_records(
    p: &Placed,
    codes: Vec<String>,
    input: RecordInput,
    report: &mut BuildReport,
) -> Vec<Function> {
    let RecordInput {
        scope,
        names,
        call_sites,
        recovered,
        unresolved_indirect,
        unreached,
        unit_bad,
        c2,
    } = input;
    let mut functions = Vec::with_capacity(p.merged.len());
    let mut files = HashSet::new();
    let graph: Vec<bool> = (0..codes.len()).map(|i| c2.graph(i)).collect();
    let hashes = atlas_common::par::map(
        codes.len(),
        |i| codes[i].len(),
        |i| graph[i].then(|| atlas_model::hash::body_hash(&codes[i])),
    );
    for (i, ((m, code), hash)) in p.merged.iter().zip(codes).zip(hashes).enumerate() {
        let Some(hash) = hash else {
            continue;
        };
        let d = &m.def;
        files.insert(d.file.as_str());
        let comment = d
            .comment
            .as_deref()
            .and_then(|c| extract_meta::clean_summary(c, scope.summary_labels.as_deref()));
        let summary = comment
            .as_deref()
            .and_then(atlas_common::source::first_sentence);
        let doc = comment
            .as_deref()
            .and_then(atlas_common::source::first_paragraph);
        report.summary_missing += usize::from(summary.is_none());
        report.template_functions += usize::from(d.template);
        let hub = (call_sites[i] >= report.hub_threshold).then_some(Hub {
            callers: call_sites[i],
        });
        if hub.is_some() {
            report.hubs.push(p.ids[i].clone());
        }
        let mut uniq_unres: Vec<parse::At> = d.unresolved_at.clone();
        uniq_unres.sort_unstable();
        uniq_unres.dedup();
        let unresolved_calls = uniq_unres
            .into_iter()
            .filter(|at| !recovered.contains(&(d.file.as_str(), at.line)))
            .count() as u32;
        let indirect_calls = unresolved_indirect.get(&i).copied().unwrap_or(0);
        let (unindexed_calls, external_calls) =
            outside_calls(m, &unreached[i], c2.test_units(), recovered);
        let end_line = (d.end.line >= d.start.line).then_some(d.end.line);
        let meta = extract_meta::meta_of(d);
        let partial = (!m.units.is_empty() && m.units.iter().all(|&u| unit_bad[u])).then_some(true);
        functions.push(Function {
            id: p.ids[i].clone(),
            symbol: Some(d.usr.clone()),
            krate: p.targets.list[p.target_of[i]].name.clone(),
            name: names[i].clone(),
            file: d.file.clone(),
            line: d.start.line,
            summary,
            keywords: None,
            doc,
            hash,
            code,
            hub,
            note: None,
            lib_trait: None,
            end_line,
            unresolved_calls: Some(unresolved_calls),
            indirect_calls: Some(indirect_calls),
            unindexed_calls: Some(unindexed_calls),
            external_calls: Some(external_calls),
            meta,
            partial,
            sem_hash: None,
            sem_lines: d.sem_lines,
            dep_hash: None,
            signature: None,
            metrics: None,
        });
    }
    report.files = files.len();
    functions
}

/// 16 hex digits of the SHA-256 of `lines` joined by newlines.
pub(super) fn hex16<'s>(lines: impl IntoIterator<Item = &'s str>) -> String {
    use sha2::{Digest, Sha256};
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut h = Sha256::new();
    for (k, line) in lines.into_iter().enumerate() {
        if k > 0 {
            h.update(b"\n");
        }
        h.update(line.as_bytes());
    }
    let mut out = [0u8; 16];
    for (k, b) in h.finalize()[..8].iter().enumerate() {
        out[2 * k] = HEX[usize::from(b >> 4)];
        out[2 * k + 1] = HEX[usize::from(b & 15)];
    }
    out.iter().map(|&c| char::from(c)).collect()
}

/// A function's `semHash` (C5): the one its clean units agree on (else all its units), or a hash
/// of the distinct ones in sorted order, so the units' arrival order does not show.
pub(super) fn sem_hash_of(m: &Merged) -> Option<String> {
    let chosen = if m.clean_sem_hashes.is_empty() {
        &m.all_sem_hashes
    } else {
        &m.clean_sem_hashes
    };
    match chosen.sorted().as_slice() {
        [] => None,
        [one] => Some(one.to_string()),
        many => Some(hex16(many.iter().copied())),
    }
}

/// `Atlas.refs` (C1): the symbols the graph functions refer to, sorted by (kind, symbol, file,
/// line, name), and each function's uses of them by symbol.
pub(super) fn ref_index(
    merged: &[Merged],
    ids: &[String],
    graph: &dyn Fn(usize) -> bool,
    syms: &[parse::RawRefSymbol],
) -> Option<RefIndex> {
    let kept = || merged.iter().enumerate().filter(|(i, _)| graph(*i));
    let used: BTreeSet<u32> = kept()
        .flat_map(|(_, m)| m.refs.iter().map(|r| r.0))
        .filter(|&s| (s as usize) < syms.len())
        .collect();
    let mut used: Vec<u32> = used.into_iter().collect();
    used.sort_by_key(|&s| {
        let r = &syms[s as usize];
        (r.kind.as_str(), &r.symbol, &r.file, r.line, &r.name)
    });
    let mut new_of = vec![None; syms.len()];
    for (n, &s) in used.iter().enumerate() {
        new_of[s as usize] = Some(n as u32);
    }
    let mut by_fn = BTreeMap::new();
    for (i, m) in kept() {
        // `m.refs` is in (symbol, line) order: each symbol's lines come sorted and once
        let mut uses: BTreeMap<u32, RefUse> = BTreeMap::new();
        for &(s, line, access) in &m.refs {
            let Some(sym) = new_of.get(s as usize).copied().flatten() else {
                continue;
            };
            let u = uses.entry(sym).or_insert(RefUse {
                sym,
                access: 0,
                lines: Vec::new(),
            });
            u.access |= access;
            u.lines.push(line);
        }
        if !uses.is_empty() {
            by_fn.insert(ids[i].clone(), uses.into_values().collect());
        }
    }
    let symbols = (used.iter().map(|&s| &syms[s as usize]))
        .map(|r| RefSymbol {
            symbol: r.symbol.clone(),
            name: r.name.clone(),
            kind: r.kind,
            file: r.file.clone(),
            line: r.line,
        })
        .collect();
    (!by_fn.is_empty()).then_some(RefIndex { symbols, by_fn })
}

/// Each graph function's `depHash` (C5): its outgoing edges as (kind, callee USR, name,
/// parameters) and the non-call symbols it refers to as (kind, symbol, signature), both sorted and
/// once. None for a function not in the graph (`graph`).
pub(super) fn dep_hashes(
    merged: &[Merged],
    ids: &[String],
    edges: &[Edge],
    syms: &[parse::RawRefSymbol],
    graph: &[bool],
) -> Vec<Option<String>> {
    let by_id: HashMap<&str, usize> = (ids.iter().enumerate())
        .map(|(i, id)| (id.as_str(), i))
        .collect();
    let mut out_edges: Vec<Vec<&Edge>> = vec![Vec::new(); merged.len()];
    for e in edges {
        if let Some(&from) = by_id.get(e.from.as_str()) {
            out_edges[from].push(e);
        }
    }
    let callee = |e: &Edge| {
        let kind = e.kind.as_str();
        match by_id.get(e.to.as_str()) {
            Some(&to) => {
                let d = &merged[to].def;
                format!("{kind}\t{}\t{}\t{}", d.usr, d.name, d.params)
            }
            None => format!("{kind}\t{}", e.to),
        }
    };
    let hash = |i: usize| {
        let callees: BTreeSet<String> = out_edges[i].iter().map(|e| callee(e)).collect();
        let refs: BTreeSet<String> = (merged[i].refs.iter())
            .filter_map(|r| syms.get(r.0 as usize))
            .map(|r| format!("{}\t{}\t{}", r.kind.as_str(), r.symbol, r.sig))
            .collect();
        let lines = callees.iter().map(String::as_str).chain(["--refs"]);
        hex16(lines.chain(refs.iter().map(String::as_str)))
    };
    atlas_common::par::map(
        merged.len(),
        |i| out_edges[i].len() + merged[i].refs.len(),
        |i| graph[i].then(|| hash(i)),
    )
}
