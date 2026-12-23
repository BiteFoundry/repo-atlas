use crate::direct::Site;
use crate::parse::{FnKind, StoredIr, Tu, guards_at};
use crate::placement::Placed;
use crate::report::label_at;
use crate::{indirect, tests_api};
use atlas_model::fx::{FxHashMap, FxHashSet, FxIndexMap};
use atlas_model::schema::EdgeKind;
use std::collections::{BTreeSet, HashSet};

use atlas_common::mono_ir::{CppScan, DebugIndex, contract_units_cpp};

pub(super) struct IrInput<'a> {
    pub linked: &'a [BTreeSet<usize>],
    pub codes: &'a [String],
    pub names: &'a [String],
    pub c2: &'a tests_api::Found,
    pub indirect: &'a [indirect::Found],
    pub unresolved_at: &'a FxIndexMap<String, usize>,
}

/// The graph functions: a function's ordinal in the debug index is its place in `fns`.
struct Kept {
    fns: Vec<usize>,
    ordinal: Vec<Option<usize>>,
}

impl Kept {
    fn new(functions: usize, c2: &tests_api::Found) -> Self {
        let fns: Vec<usize> = (0..functions).filter(|&i| c2.graph(i)).collect();
        let mut ordinal = vec![None; functions];
        for (id, &i) in fns.iter().enumerate() {
            ordinal[i] = Some(id);
        }
        Self { fns, ordinal }
    }
}

/// Fills the edges from the compiled IR; returns the unresolved places (`file`, `line`) whose
/// line the IR resolved to a repository function.
pub(super) fn merge_mono_ir<'a>(
    tus: &mut [Tu],
    p: &Placed<'a>,
    out: &mut [Vec<Site>],
    input: IrInput,
) -> HashSet<(&'a str, u32)> {
    let IrInput {
        c2,
        indirect,
        unresolved_at,
        ..
    } = input;
    let debug: Vec<_> = tus
        .iter()
        .map(|tu| tu.ir.as_ref().is_some_and(|ir| ir.has_body_debug()))
        .collect();
    // production's IR only (C-1): a function is covered when production units define it, each
    // with its body's debug lines
    let test = c2.test_units();
    let covered = |from: usize| {
        let mut prod = p.merged[from]
            .units
            .iter()
            .filter(|&&u| !test[u])
            .peekable();
        prod.peek().is_some() && prod.all(|&u| debug[u])
    };
    let irs: Vec<(usize, StoredIr)> = (tus.iter_mut().enumerate())
        .filter_map(|(u, tu)| Some((u, tu.ir.take().filter(|_| !test[u])?)))
        .collect();
    let found = (!irs.is_empty()).then(|| {
        let places = unresolved_places(p, c2, unresolved_at);
        let kept = Kept::new(p.merged.len(), c2);
        let scan = scan_units(tus, irs, p, &input, out, (&kept, &places));
        (places, kept, scan)
    });
    let dead_dtor = |(kept, scan): (&Kept, &CppScan), from: usize, to: usize| {
        (kept.ordinal[from].zip(kept.ordinal[to])).is_some_and(|(f, t)| {
            let dead = scan.dead_nrvo.get(&f);
            dead.is_some_and(|targets| targets.contains(&t))
        }) && covered(from)
    };
    if let Some((_, kept, scan)) = &found {
        prune_sites(out, (kept, scan), &covered, &dead_dtor);
    }
    // Preserve existing AST and indirect call kinds before filling gaps from Mono-IR.
    for e in indirect {
        out[e.from].push(Site {
            line: e.at.map_or(0, |a| a.line),
            at: e.at,
            to: e.to,
            kind: e.kind,
            inferred: e.inferred,
            via: e.via.clone(),
            macro_name: None,
            loop_depth: 0,
            cond: (e.at)
                .map(|at| guards_at(&p.merged[e.from].def.cond_at, at))
                .unwrap_or_default(),
        });
    }
    let Some((places, kept, scan)) = found else {
        return HashSet::new();
    };
    let recovered = places
        .into_iter()
        .filter(|&(i, line)| {
            let lines = kept.ordinal[i].and_then(|id| scan.call_sites.get(&id));
            lines
                .and_then(|l| l.get(&line))
                .is_some_and(|s| !s.targets.is_empty())
        })
        .map(|(i, line)| (p.merged[i].def.file.as_str(), line))
        .collect();
    fill_gaps(p, out, (&kept, scan), &dead_dtor);
    recovered
}

fn unresolved_places(
    p: &Placed,
    c2: &tests_api::Found,
    unresolved_at: &FxIndexMap<String, usize>,
) -> Vec<(usize, u32)> {
    // each unresolved place in the graph functions around it: (function, line)
    let mut by_file = FxHashMap::<&str, Vec<usize>>::default();
    for i in (0..p.merged.len()).filter(|&i| c2.graph(i)) {
        by_file.entry(&p.merged[i].def.file).or_default().push(i);
    }
    unresolved_at
        .keys()
        .filter_map(|u| label_at(u))
        .flat_map(|(file, line)| {
            let around = by_file.get(file).map_or(&[][..], Vec::as_slice);
            around.iter().filter_map(move |&i| {
                let d = &p.merged[i].def;
                (d.start.line <= line && line <= d.end.line).then_some((i, line))
            })
        })
        .collect()
}

fn scan_units(
    tus: &[Tu],
    irs: Vec<(usize, StoredIr)>,
    p: &Placed,
    input: &IrInput,
    out: &[Vec<Site>],
    (kept, places): (&Kept, &[(usize, u32)]),
) -> CppScan {
    let IrInput {
        c2,
        codes,
        names,
        linked,
        ..
    } = *input;
    let test = c2.test_units();
    let mut prod_file_counts: FxHashMap<&str, usize> = FxHashMap::default();
    for (u, tu) in tus.iter().enumerate() {
        if !test[u] {
            *prod_file_counts.entry(tu.file.as_str()).or_default() += 1;
        }
    }
    let multi_files: FxHashSet<&str> = prod_file_counts
        .into_iter()
        .filter(|&(_, n)| n > 1)
        .map(|(f, _)| f)
        .collect();
    let mut index = DebugIndex::new_cpp_lines(kept.fns.iter().map(|&i| {
        let d = &p.merged[i].def;
        (
            d.file.as_str(),
            (d.start.line, d.end.line),
            p.ids[i].as_str(),
            names[i].as_str(),
            codes[i].as_str(),
        )
    }));
    index.register_cpp_body_lines(kept.fns.iter().enumerate().filter_map(|(id, &i)| {
        let d = &p.merged[i].def;
        let body = d.body_line?;
        Some((d.file.as_str(), d.start.line, body, names[i].as_str(), id))
    }));
    for (id, &i) in kept.fns.iter().enumerate() {
        index.track_trait_lines(
            out[i]
                .iter()
                .filter(|s| s.inferred && s.line != 0)
                .map(|s| (id, s.line)),
        );
    }
    let places = places.iter();
    index.track_trait_lines(places.filter_map(|&(i, line)| Some((kept.ordinal[i]?, line))));
    let units: Vec<usize> = irs.iter().map(|&(u, _)| u).collect();
    let allow = |idx: usize, id: usize| {
        let (u, i) = (units[idx], kept.fns[id]);
        let m = &p.merged[i];
        if !multi_files.contains(m.def.file.as_str()) {
            return true;
        }
        if m.def.file == tus[u].file {
            m.units.contains(&u)
        } else {
            p.unit_owners[u]
                .iter()
                .any(|&t| linked.get(t).is_some_and(|l| l.contains(&p.target_of[i])))
        }
    };
    let weight = |(_, ir): &(usize, StoredIr)| match ir {
        StoredIr::Live(ir) => ir.weight(),
        StoredIr::Compressed { bytes, .. } => bytes.len(),
    };
    contract_units_cpp(
        irs,
        weight,
        |(_, ir)| ir.into_ir(),
        &index,
        (!multi_files.is_empty()).then_some(&allow),
    )
}

fn prune_sites(
    out: &mut [Vec<Site>],
    (kept, scan): (&Kept, &CppScan),
    covered: &impl Fn(usize) -> bool,
    dead_dtor: &impl Fn((&Kept, &CppScan), usize, usize) -> bool,
) {
    for (from, sites) in out.iter_mut().enumerate() {
        if !covered(from) {
            continue;
        }
        let lines = kept.ordinal[from].and_then(|id| scan.call_sites.get(&id));
        sites.retain(|site| {
            // a virtual destructor dispatch is no call the IR shows
            if site.via.as_deref() == Some("implicit dtor") {
                return site.kind == EdgeKind::Dyn || !dead_dtor((kept, scan), from, site.to);
            }
            if !site.inferred || site.via.is_some() {
                return true;
            }
            let Some(to) = kept.ordinal[site.to].filter(|to| scan.defined.contains(to)) else {
                return true;
            };
            lines
                .and_then(|l| l.get(&site.line))
                .is_none_or(|s| s.incomplete || s.targets.contains(&to))
        });
    }
}

fn fill_gaps(
    p: &Placed,
    out: &mut [Vec<Site>],
    (kept, mut scan): (&Kept, CppScan),
    dead_dtor: &impl Fn((&Kept, &CppScan), usize, usize) -> bool,
) {
    let mut pairs = std::mem::take(&mut scan.pairs);
    // stable: a function's edges come in the order of its pairs
    pairs.sort_by_key(|pair| pair.0);
    // the last function (its ordinal + 1) with a site that reaches each function
    let mut reached = vec![0; p.merged.len()];
    for pairs in pairs.chunk_by(|a, b| a.0 == b.0) {
        let round = pairs[0].0 + 1;
        let from = kept.fns[pairs[0].0];
        for site in &out[from] {
            reached[site.to] = round;
        }
        // The direct evidence wins for a missing pair reachable through both kinds of path.
        // Suppress `-O0` cleanup destructors for automatic locals whose constructor provably throws.
        for direct in [true, false] {
            for pair in pairs.iter().filter(|pair| pair.2 == direct) {
                let to = kept.fns[pair.1];
                if p.merged[to].def.kind == FnKind::Destructor
                    && (p.merged[from]
                        .def
                        .dead_dtors
                        .contains(&p.merged[to].def.usr)
                        || dead_dtor((kept, &scan), from, to))
                {
                    continue;
                }
                if std::mem::replace(&mut reached[to], round) != round {
                    out[from].push(Site {
                        line: 0,
                        at: None,
                        to,
                        kind: EdgeKind::Call,
                        inferred: !direct,
                        via: (!direct).then(|| "mono".to_string()),
                        macro_name: None,
                        loop_depth: 0,
                        cond: Vec::new(),
                    });
                }
            }
        }
    }
}
