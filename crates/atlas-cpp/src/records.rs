use crate::merge::SeenUnits;
use crate::parse::Scope;
use crate::placement::{Placed, path_name, rename, repeated};
use crate::{BuildReport, Merged, extract_meta, parse, tests_api};
use atlas_model::fx::FxHashMap;
use atlas_model::hash::body_hash;
use atlas_model::schema::{Edge, Function, FunctionMetrics, Hub, RefIndex, RefSymbol, RefUse};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Mutex;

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
        let classes = &m.def.scope[m.def.namespaces.min(m.def.scope.len())..];
        path_name(classes.iter().chain([&m.def.name]).map(String::as_str))
    };
    let mut names: Vec<String> = merged.iter().map(short).collect();
    type Step<'a> = &'a dyn Fn(usize, &str) -> String;
    let steps: [Step; 2] = [
        &|i, _| {
            let d = &merged[i].def;
            path_name(d.scope.iter().chain([&d.name]).map(String::as_str))
        },
        &|i, n| format!("{n}{}", merged[i].def.params),
    ];
    for step in steps {
        let mut renamed = Vec::new();
        for list in repeated(&names) {
            let next: Vec<String> = list.iter().map(|&i| step(i, &names[i])).collect();
            if next.iter().any(|n| n != &next[0]) {
                renamed.extend(list.into_iter().zip(next));
            }
        }
        rename(&mut names, renamed);
    }
    // still the same: the target when each is in another, else the file
    let mut renamed = Vec::new();
    for list in repeated(&names) {
        let mut t: Vec<usize> = list.iter().map(|&i| p.target_of[i]).collect();
        t.sort_unstable();
        t.dedup();
        let by_target = t.len() == list.len();
        for i in list {
            let tail = if by_target {
                p.targets.list[p.target_of[i]].name.as_str()
            } else {
                merged[i].def.file.as_str()
            };
            renamed.push((i, format!("{} ({tail})", names[i])));
        }
    }
    rename(&mut names, renamed);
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
    let shown = |seen: &SeenUnits| seen.any(&m.units, |u| !test[u]);
    let external = m.external_at.values().filter(|seen| shown(seen)).count();
    // the virtual calls' places not counted yet
    let dynamic = (unreached.external.iter())
        .filter(|at| !m.external_at.get(at).is_some_and(shown))
        .count();
    (unindexed as u32, (external + dynamic) as u32)
}

/// What a graph function's record says of its code.
pub(super) struct CodeFacts {
    hash: String,
    /// what stands in for the code when it is left out: its declaration and metrics
    stored: Option<(String, FunctionMetrics)>,
}

/// Each graph function's [`CodeFacts`]. With `no_code` its code is dropped as soon as they are
/// taken, and `codes` keeps the [`outline`]s, nothing for the functions outside the graph.
pub(super) fn code_facts(
    codes: &mut Vec<String>,
    merged: &[Merged],
    names: &[String],
    c2: &tests_api::Found,
    no_code: bool,
) -> Vec<Option<CodeFacts>> {
    if !no_code {
        let hash = |i: usize| CodeFacts {
            hash: body_hash(&codes[i]),
            stored: None,
        };
        return atlas_common::par::map(
            codes.len(),
            |i| codes[i].len(),
            |i| c2.graph(i).then(|| hash(i)),
        );
    }
    let sizes: Vec<usize> = codes.iter().map(String::len).collect();
    let bodies: Vec<Mutex<String>> = codes.drain(..).map(Mutex::new).collect();
    let taken = atlas_common::par::map(
        bodies.len(),
        |i| sizes[i],
        |i| {
            let code = std::mem::take(&mut *bodies[i].lock().unwrap_or_else(|e| e.into_inner()));
            if !c2.graph(i) {
                return (String::new(), None);
            }
            let (hash, outline) = (body_hash(&code), outline(&code));
            let stored = Some(stored_facts(&merged[i].def.file, &names[i], code));
            (outline, Some(CodeFacts { hash, stored }))
        },
    );
    let (outlines, facts) = taken.into_iter().unzip();
    *codes = outlines;
    facts
}

/// All the IR's debug lines are matched by (`DebugIndex::new_cpp`): the text before the body's
/// `{` and the number of lines.
fn outline(code: &str) -> String {
    let Some((head, body)) = code.split_once('{') else {
        return code.into();
    };
    let lines = body.matches('\n').count();
    let mut out = String::with_capacity(head.len() + lines + 2);
    out.push_str(head);
    out.push('{');
    out.extend(std::iter::repeat_n('\n', lines));
    out.push('}');
    out
}

/// `Function.signature` and `Function.metrics` of a function whose code is left out, as the
/// `--no-code` of the other languages takes them (`strip_code` in atlas-cli).
fn stored_facts(file: &str, name: &str, code: String) -> (String, FunctionMetrics) {
    let head = if file.ends_with(".py") || !code.contains('{') {
        code.lines().next().unwrap_or_default()
    } else {
        &code
    };
    let signature = atlas_engine::extract_signature(head);
    // the metrics read a record's name and code only
    let m = atlas_engine::StaticMetrics::of(&Function {
        id: String::new(),
        symbol: None,
        krate: String::new(),
        name: name.into(),
        file: String::new(),
        line: 1,
        summary: None,
        keywords: None,
        doc: None,
        code,
        hash: String::new(),
        hub: None,
        note: None,
        lib_trait: None,
        end_line: None,
        unresolved_calls: None,
        indirect_calls: None,
        unindexed_calls: None,
        external_calls: None,
        meta: None,
        partial: None,
        sem_hash: None,
        sem_lines: None,
        dep_hash: None,
        signature: None,
        metrics: None,
    });
    let metrics = FunctionMetrics {
        cyclomatic: m.cyclomatic,
        max_nesting: m.max_nesting,
        params: m.params,
        loop_depth: (m.loop_depth > 0).then_some(m.loop_depth),
    };
    (signature, metrics)
}

/// The graph functions' records, with their code moved in (left out when its facts hold what is
/// stored for it); summaries, templates, hubs and files counted in the report.
pub(super) fn function_records(
    p: &Placed,
    (codes, facts): (Vec<String>, Vec<Option<CodeFacts>>),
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
    let mut functions = Vec::with_capacity(facts.iter().flatten().count());
    let mut files = HashSet::new();
    for (i, ((m, code), facts)) in p.merged.iter().zip(codes).zip(facts).enumerate() {
        let Some(CodeFacts { hash, stored }) = facts else {
            continue;
        };
        let code = if stored.is_some() {
            String::new()
        } else {
            code
        };
        let (signature, metrics) = stored.unzip();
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
            signature,
            metrics,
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
    let mut is_used = vec![false; syms.len()];
    for r in kept().flat_map(|(_, m)| &m.refs) {
        if let Some(u) = is_used.get_mut(r.0 as usize) {
            *u = true;
        }
    }
    let mut used: Vec<u32> = (0..)
        .zip(is_used)
        .filter_map(|(s, u)| u.then_some(s))
        .collect();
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
        let mut uses: Vec<RefUse> = (m.refs.chunk_by(|a, b| a.0 == b.0))
            .filter_map(|run| {
                Some(RefUse {
                    sym: new_of.get(run[0].0 as usize).copied().flatten()?,
                    access: run.iter().fold(0, |access, r| access | r.2),
                    lines: run.iter().map(|r| r.1).collect(),
                })
            })
            .collect();
        if !uses.is_empty() {
            uses.sort_unstable_by_key(|u| u.sym);
            uses.shrink_to_fit();
            by_fn.insert(ids[i].clone(), uses);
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
    let by_id: FxHashMap<&str, usize> = (ids.iter().enumerate())
        .map(|(i, id)| (id.as_str(), i))
        .collect();
    let mut out_edges: Vec<Vec<&Edge>> = vec![Vec::new(); merged.len()];
    for e in edges {
        if let Some(&from) = by_id.get(e.from.as_str()) {
            out_edges[from].push(e);
        }
    }
    let hash = |i: usize| {
        // the lines one after another in one buffer, and where each is
        let mut text = String::new();
        let mut lines: Vec<(usize, usize)> = Vec::with_capacity(out_edges[i].len());
        let mut add = |parts: &[&str]| {
            let start = text.len();
            for (k, part) in parts.iter().enumerate() {
                if k > 0 {
                    text.push('\t');
                }
                text.push_str(part);
            }
            lines.push((start, text.len()));
        };
        for e in &out_edges[i] {
            let kind = e.kind.as_str();
            match by_id.get(e.to.as_str()) {
                Some(&to) => {
                    let d = &merged[to].def;
                    add(&[kind, &d.usr, &d.name, &d.params]);
                }
                None => add(&[kind, &e.to]),
            }
        }
        // a symbol's uses are next to each other in `refs`: one line for them
        for uses in merged[i].refs.chunk_by(|a, b| a.0 == b.0) {
            if let Some(r) = syms.get(uses[0].0 as usize) {
                add(&[r.kind.as_str(), &r.symbol, &r.sig]);
            }
        }
        let sorted = |lines: &[(usize, usize)]| {
            let mut v: Vec<&str> = lines.iter().map(|&(a, b)| &text[a..b]).collect();
            v.sort_unstable();
            v.dedup();
            v
        };
        let (callees, refs) = lines.split_at(out_edges[i].len());
        hex16((sorted(callees).into_iter().chain(["--refs"])).chain(sorted(refs)))
    };
    atlas_common::par::map(
        merged.len(),
        |i| out_edges[i].len() + merged[i].refs.len(),
        |i| graph[i].then(|| hash(i)),
    )
}

#[cfg(test)]
mod tests {
    use super::outline;

    #[test]
    fn outline_keeps_what_the_ir_matching_reads() {
        for code in [
            "int f();",
            "int f() { return 1; }",
            "int\nf(int a)\n{\n  if (a) {\n  }\n  return a;\n}",
            "int f() {\r\n  g();\r\n}",
            "F(a,\n  b)",
        ] {
            let kept = outline(code);
            assert_eq!(kept.lines().count(), code.lines().count(), "{code}");
            assert_eq!(
                kept.split_once('{').map(|s| s.0),
                code.split_once('{').map(|s| s.0)
            );
        }
        assert_eq!(outline("int f() { return 1; }"), "int f() {}");
    }
}
