use crate::context::Lists;
use crate::merge::SeenUnits;
use crate::parse::Scope;
use crate::placement::{Placed, Source, path_name, rename, repeated};
use crate::{BuildReport, Merged, cut_lines, extract_meta, parse, tests_api};
use atlas_model::fx::FxHashMap;
use atlas_model::hash::body_hash;
use atlas_model::schema::{Edge, Function, FunctionMetrics, Hub, RefIndex, RefSymbol, RefUse};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};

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

/// Each graph function's code and [`CodeFacts`], nothing for the functions outside the graph. With
/// `no_code` a body goes as soon as its facts are taken, and its [`outline`] stands for it.
pub(super) fn cut_code(
    sources: Vec<Source>,
    merged: &[Merged],
    names: &[String],
    c2: &tests_api::Found,
    no_code: bool,
    _need_outline: bool,
) -> (Vec<String>, Vec<Option<CodeFacts>>) {
    // each file split into lines once, for all of its functions (17-2)
    let lines: Vec<Vec<&str>> = atlas_common::par::map(
        sources.len(),
        |s| sources[s].text.len(),
        |s| {
            let Source { text, functions } = &sources[s];
            if functions.clone().any(|i| c2.graph(i)) {
                text.lines().collect()
            } else {
                Vec::new()
            }
        },
    );
    let mut file_of = vec![0; merged.len()];
    for (s, source) in sources.iter().enumerate() {
        file_of[source.functions.clone()].fill(s);
    }
    let cut = |i: usize| {
        if !c2.graph(i) {
            return (String::new(), None);
        }
        let d = &merged[i].def;
        let code = cut_lines(&lines[file_of[i]], d.start, d.end)
            .expect("`order_functions` keeps what can be cut");
        let hash = body_hash(&code);
        if !no_code {
            return (code, Some(CodeFacts { hash, stored: None }));
        }
        let outline = outline(&code);
        let stored = Some(stored_facts(&d.file, &names[i], code));
        (outline, Some(CodeFacts { hash, stored }))
    };
    let length = |i: usize| {
        let d = &merged[i].def;
        d.end.line.saturating_sub(d.start.line) as usize
    };
    atlas_common::par::map(merged.len(), length, cut)
        .into_iter()
        .unzip()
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
            .comment()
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
    String::from_utf8(out.to_vec()).expect("hex digits")
}

/// A function's `semHash` (C5): the one its clean units agree on (else all its units), or a hash
/// of the distinct ones in sorted order, so the units' arrival order does not show.
pub(super) fn sem_hash_of(m: &Merged) -> Option<String> {
    let chosen = if m.clean_sem_hashes.is_empty() {
        &m.all_sem_hashes
    } else {
        &m.clean_sem_hashes
    };
    if let Some(one) = chosen.single() {
        return Some(one.to_owned());
    }
    match chosen.sorted().as_slice() {
        [] => None,
        [one] => Some((*one).to_string()),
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

/// Appends `parts`, separated by tabs, to `text`; returns where they are in it.
fn push_line(text: &mut String, parts: &[&str]) -> (usize, usize) {
    let start = text.len();
    for (k, part) in parts.iter().enumerate() {
        if k > 0 {
            text.push('\t');
        }
        text.push_str(part);
    }
    (start, text.len())
}

/// What a worker of [`dep_hashes`] fills again for each function.
struct DepBuffers {
    /// the callees' lines one after another
    text: String,
    /// where each is in `text`
    callees: Vec<(usize, usize)>,
    /// the symbols referred to
    refs: Vec<usize>,
}

thread_local! {
    static DEP_BUFFERS: RefCell<DepBuffers> = const {
        RefCell::new(DepBuffers {
            text: String::new(),
            callees: Vec::new(),
            refs: Vec::new(),
        })
    };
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
    let node = |id: &str| by_id.get(id).copied();
    let arcs: Vec<(usize, Option<usize>, &Edge)> = (edges.iter())
        .filter_map(|e| Some((node(&e.from)?, node(&e.to), e)))
        .collect();
    let out = Lists::new(
        merged.len(),
        arcs.iter().enumerate().map(|(k, arc)| (arc.0, k)),
    );
    // each symbol's line once, however many functions refer to it
    let mut sym_text = String::new();
    let sym_lines: Vec<(usize, usize)> = (syms.iter())
        .map(|r| push_line(&mut sym_text, &[r.kind.as_str(), &r.symbol, &r.sig]))
        .collect();
    let sym_line = |s: usize| &sym_text[sym_lines[s].0..sym_lines[s].1];
    let hash = |i: usize, buffers: &mut DepBuffers| {
        let DepBuffers {
            text,
            callees,
            refs,
        } = buffers;
        text.clear();
        callees.clear();
        refs.clear();
        for &k in &out[i] {
            let (_, to, e) = arcs[k];
            let kind = e.kind.as_str();
            callees.push(match to {
                Some(to) => {
                    let d = &merged[to].def;
                    push_line(text, &[kind, &d.usr, &d.name, &d.params])
                }
                None => push_line(text, &[kind, &e.to]),
            });
        }
        let callee = |&(a, b): &(usize, usize)| &text[a..b];
        callees.sort_unstable_by(|x, y| callee(x).cmp(callee(y)));
        callees.dedup_by(|x, y| callee(x) == callee(y));
        // a symbol's uses are next to each other in `refs`: one line for them
        let uses = merged[i].refs.chunk_by(|a, b| a.0 == b.0);
        refs.extend(uses.map(|u| u[0].0 as usize).filter(|&s| s < syms.len()));
        refs.sort_unstable_by(|&x, &y| sym_line(x).cmp(sym_line(y)));
        refs.dedup_by(|x, y| sym_line(*x) == sym_line(*y));
        let callees = callees.iter().map(callee);
        hex16((callees.chain(["--refs"])).chain(refs.iter().map(|&s| sym_line(s))))
    };
    atlas_common::par::map(
        merged.len(),
        |i| out[i].len() + merged[i].refs.len(),
        |i| graph[i].then(|| DEP_BUFFERS.with_borrow_mut(|b| hash(i, b))),
    )
}

#[cfg(test)]
mod tests {
    use super::{dep_hashes, hex16, outline};
    use crate::parse::{At, Def, FnKind, RawRefSymbol};
    use crate::{Merged, can_cut, cut_lines};
    use atlas_model::schema::{Edge, RefKind};

    /// `cut_lines` as it was with a list of the lines taken: what it gives must not change.
    fn cut_by_list(lines: &[&str], start: At, end: At) -> Option<String> {
        let first = start.line.checked_sub(1)? as usize;
        let last = end.line.checked_sub(1)? as usize;
        if first > last || last >= lines.len() {
            return None;
        }
        let mut taken: Vec<(usize, &str)> = Vec::new();
        for (i, &l) in lines[first..=last].iter().enumerate() {
            let mut l = l;
            if i == last - first {
                let e = (end.col.saturating_sub(1) as usize).min(l.len());
                l = l.get(..e).unwrap_or(l);
            }
            let s = (start.col.saturating_sub(1) as usize).min(l.len());
            match l.get(s..) {
                Some(rest) if i == 0 => taken.push((s, rest)),
                _ => taken.push((0, l)),
            }
        }
        let indent = (taken.iter())
            .filter(|(_, l)| !l.trim().is_empty())
            .map(|(pad, l)| pad + l.len() - l.trim_start().len())
            .min()
            .unwrap_or(0);
        let dedented: Vec<String> = (taken.iter())
            .map(|&(pad, l)| match indent.checked_sub(pad) {
                None | Some(0) => format!("{}{l}", " ".repeat(pad - indent)),
                Some(n) => l.get(n..).unwrap_or_else(|| l.trim_start()).to_string(),
            })
            .collect();
        let code = dedented.join("\n").trim_end().to_string();
        (!code.is_empty()).then_some(code)
    }

    #[test]
    fn cuts_are_those_of_the_list_of_lines() {
        let lines = [
            "",
            "  ",
            "\t",
            "x",
            "  int f() {",
            "\t\tg();",
            "    }",
            " é가 {",
            "\u{3000}\u{3000}h;",
            "      ",
            "} // é",
            "          deep",
        ];
        let mut cut = 0;
        for (first, last) in (0..=13).flat_map(|a| (0..=13).map(move |b| (a, b))) {
            for (from, to) in (0..14).flat_map(|a| (0..14).map(move |b| (a, b))) {
                let start = At {
                    line: first,
                    col: from,
                };
                let end = At {
                    line: last,
                    col: to,
                };
                let want = cut_by_list(&lines, start, end);
                assert_eq!(cut_lines(&lines, start, end), want, "{start:?} {end:?}");
                assert_eq!(
                    can_cut(&lines, start, end),
                    want.is_some(),
                    "{start:?} {end:?}"
                );
                cut += usize::from(want.is_some());
            }
        }
        assert!(cut > 1000, "{cut}");
    }

    fn function(name: &str, refs: Vec<(u32, u32, u8)>) -> Merged {
        let at = At { line: 1, col: 1 };
        Merged {
            def: Def {
                usr: format!("c:@F@{name}#"),
                kind: FnKind::Function,
                template: false,
                scope: Vec::new(),
                namespaces: 0,
                name: name.into(),
                params: "()".into(),
                file: "a.cc".into(),
                start: at,
                end: at,
                body_line: None,
                internal: false,
                comment: None,
                overrides: Vec::new(),
                calls: Vec::new(),
                implicit_dtors: Vec::new(),
                dead_dtors: Vec::new(),
                template_bindings: Vec::new(),
                qualifiers: Vec::new(),
                access: None,
                decl_site: None,
                override_refs: Vec::new(),
                unresolved_at: Vec::new(),
                external_at: Vec::new(),
                cond_at: Vec::new(),
                refs: Vec::new(),
                sem_hash: None,
                sem_lines: None,
            }
            .into(),
            units: vec![0],
            calls: Vec::new(),
            implicit_dtors: Vec::new(),
            template_bindings: Vec::new(),
            refs,
            clean_sem_hashes: Default::default(),
            all_sem_hashes: Default::default(),
            external_at: Default::default(),
            has_clean: true,
        }
    }

    #[test]
    fn dep_hash_is_of_the_sorted_distinct_lines() {
        let sym = |symbol: &str, file: &str| RawRefSymbol {
            symbol: symbol.into(),
            name: symbol.into(),
            kind: RefKind::Global,
            file: file.into(),
            line: 1,
            sig: "int".into(),
        };
        // the last two make one line; f names one symbol out of range
        let syms = [sym("z", "a.h"), sym("a", "a.h"), sym("a", "b.h")];
        let merged = [
            function(
                "f",
                vec![(0, 1, 1), (0, 2, 1), (1, 3, 1), (2, 3, 1), (9, 4, 1)],
            ),
            function("g", vec![]),
            function("test", vec![(0, 1, 1)]),
            function("h", vec![(1, 1, 1)]),
        ];
        let ids = ["f", "g", "test", "h"].map(String::from);
        let edges: Vec<Edge> = [
            ("f", "h"),
            ("f", "g"),
            ("f", "h"),
            ("f", "gone"),
            ("h", "g"),
            ("gone", "f"),
        ]
        .iter()
        .map(|(from, to)| {
            serde_json::from_value(serde_json::json!({"from": from, "to": to, "kind": "call"}))
                .expect("an edge")
        })
        .collect();
        let (g, h) = ("call\tc:@F@g#\tg\t()", "call\tc:@F@h#\th\t()");
        let (a, z) = ("global\ta\tint", "global\tz\tint");
        assert_eq!(
            dep_hashes(&merged, &ids, &edges, &syms, &[true, true, false, true]),
            [
                Some(hex16([g, h, "call\tgone", "--refs", a, z])),
                Some(hex16(["--refs"])),
                None,
                Some(hex16([g, "--refs", a])),
            ]
        );
    }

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
