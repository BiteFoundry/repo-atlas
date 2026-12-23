use crate::direct::Site;
use crate::parse::{FnKind, Tu, guards_at};
use crate::placement::Placed;
use crate::report::label_at;
use crate::{indirect, tests_api};
use atlas_model::fx::{FxHashMap, FxHashSet, FxIndexMap};
use atlas_model::schema::EdgeKind;
use std::collections::{BTreeSet, HashSet};
use std::sync::Mutex;

use atlas_common::mono_ir::{DebugIndex, Lang, Scan};

pub(super) struct IrInput<'a> {
    pub linked: &'a [BTreeSet<usize>],
    pub codes: &'a [String],
    pub names: &'a [String],
    pub c2: &'a tests_api::Found,
    pub indirect: &'a [indirect::Found],
    pub unresolved_at: &'a FxIndexMap<String, usize>,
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
    let places = unresolved_places(p, c2, unresolved_at);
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
    let scan = scan_units(tus, p, &input, out, &places);
    let dead_dtor = |scan: &atlas_common::mono_ir::Scan, from: usize, to: usize| {
        scan.dead_nrvo
            .get(&p.ids[from])
            .is_some_and(|targets| targets.contains(&p.ids[to]))
            && covered(from)
    };
    if let Some(scan) = &scan {
        prune_sites(p, out, scan, &covered, &dead_dtor);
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
    let Some(scan) = scan else {
        return HashSet::new();
    };
    let recovered = places
        .into_iter()
        .filter(|&(i, line)| {
            let lines = scan.call_sites.get(&p.ids[i]);
            lines
                .and_then(|l| l.get(&line))
                .is_some_and(|s| !s.targets.is_empty())
        })
        .map(|(i, line)| (p.merged[i].def.file.as_str(), line))
        .collect();
    fill_gaps(p, out, &scan, &dead_dtor);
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
    tus: &mut [Tu],
    p: &Placed,
    input: &IrInput,
    out: &[Vec<Site>],
    places: &[(usize, u32)],
) -> Option<Scan> {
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
    let multi_files: FxHashSet<String> = prod_file_counts
        .into_iter()
        .filter(|&(_, n)| n > 1)
        .map(|(f, _)| f.to_string())
        .collect();
    let unit_irs: Vec<(usize, String, atlas_common::mono_ir::UnitIr)> = tus
        .iter_mut()
        .enumerate()
        .filter_map(|(u, tu)| {
            let ir = tu.ir.take().filter(|_| !test[u])?;
            Some((u, tu.file.clone(), ir.into_ir()))
        })
        .collect();
    if unit_irs.is_empty() {
        None
    } else {
        let kept_fns: Vec<usize> = (0..p.merged.len()).filter(|&i| c2.graph(i)).collect();
        let mut index = DebugIndex::new_cpp(kept_fns.iter().map(|&i| {
            let m = &p.merged[i];
            (
                m.def.file.as_str(),
                m.def.start.line,
                p.ids[i].as_str(),
                names[i].as_str(),
                codes[i].as_str(),
            )
        }));
        index.register_cpp_body_lines(kept_fns.iter().enumerate().filter_map(|(id, &i)| {
            let m = &p.merged[i];
            let body = m.def.body_line?;
            Some((
                m.def.file.as_str(),
                m.def.start.line,
                body,
                names[i].as_str(),
                id,
            ))
        }));
        for (id, &i) in kept_fns.iter().enumerate() {
            index.track_trait_lines(
                out[i]
                    .iter()
                    .filter(|s| s.inferred && s.line != 0)
                    .map(|s| (id, s.line)),
            );
        }
        // a function's ordinal is its place in `kept_fns`, which is sorted
        index.track_trait_lines(
            places
                .iter()
                .filter_map(|&(i, line)| Some((kept_fns.binary_search(&i).ok()?, line))),
        );
        let (meta, irs): (Vec<_>, Vec<_>) = unit_irs
            .into_iter()
            .map(|(u, file, ir)| ((u, file), ir))
            .unzip();
        if multi_files.is_empty() {
            return Some(Scan::contract_units_owned(irs, &index, Lang::Cpp));
        }
        let allow = |idx: usize, fn_ord: usize| {
            let (u, ref tu_file) = meta[idx];
            let i = kept_fns[fn_ord];
            let m = &p.merged[i];
            if !multi_files.contains(m.def.file.as_str()) {
                return true;
            }
            if m.def.file == *tu_file {
                m.units.contains(&u)
            } else {
                p.unit_owners[u]
                    .iter()
                    .any(|&t| linked.get(t).is_some_and(|l| l.contains(&p.target_of[i])))
            }
        };
        // Only the pairs depend on the order of the units; the rest is folded as units finish.
        let merged = Mutex::new(Scan::default());
        let pairs =
            Scan::contract_units_filtered_owned(irs, &index, Lang::Cpp, allow, |mut part| {
                let mut pairs = std::mem::take(&mut part.pairs);
                for pair in &mut pairs {
                    pair.sample_ir_chain = Vec::new();
                }
                fold_scan(&mut merged.lock().unwrap(), part);
                pairs
            });
        let mut merged = merged.into_inner().unwrap();
        merged.pairs = pairs.into_iter().flatten().collect();
        Some(merged)
    }
}

/// Folds the call sites and dead cleanups of one unit's scan into those of the others.
fn fold_scan(acc: &mut Scan, part: Scan) {
    for (id, lines) in part.call_sites {
        let dest = acc.call_sites.entry(id).or_default();
        for (line, site) in lines {
            let entry = dest.entry(line).or_default();
            entry.targets.extend(site.targets);
            entry.incomplete |= site.incomplete;
        }
    }
    for id in part.defined_ids {
        let part_dead = part.dead_nrvo.get(&id);
        if acc.defined_ids.insert(id.clone()) {
            if let Some(dead) = part_dead {
                acc.dead_nrvo.insert(id, dead.clone());
            }
        } else if let Some(existing) = acc.dead_nrvo.get_mut(&id) {
            match part_dead {
                Some(dead) => existing.retain(|t| dead.contains(t)),
                None => existing.clear(),
            }
        }
    }
}

fn prune_sites(
    p: &Placed,
    out: &mut [Vec<Site>],
    scan: &Scan,
    covered: &impl Fn(usize) -> bool,
    dead_dtor: &impl Fn(&Scan, usize, usize) -> bool,
) {
    for (from, sites) in out.iter_mut().enumerate() {
        if !covered(from) {
            continue;
        }
        let lines = scan.call_sites.get(&p.ids[from]);
        sites.retain(|site| {
            let to = &p.ids[site.to];
            // a virtual destructor dispatch is no call the IR shows
            if site.via.as_deref() == Some("implicit dtor") {
                return site.kind == EdgeKind::Dyn || !dead_dtor(scan, from, site.to);
            }
            !site.inferred
                || site.via.is_some()
                || !scan.defined_ids.contains(to)
                || lines
                    .and_then(|l| l.get(&site.line))
                    .is_none_or(|s| s.incomplete || s.targets.contains(to))
        });
    }
}

fn fill_gaps(
    p: &Placed,
    out: &mut [Vec<Site>],
    scan: &Scan,
    dead_dtor: &impl Fn(&Scan, usize, usize) -> bool,
) {
    let ids: FxHashMap<_, _> = p
        .ids
        .iter()
        .enumerate()
        .map(|(i, id)| (id.as_str(), i))
        .collect();
    let mut existing: FxHashSet<_> = out
        .iter()
        .enumerate()
        .flat_map(|(from, sites)| sites.iter().map(move |site| (from, site.to)))
        .collect();
    // The direct evidence wins for a missing pair reachable through both kinds of path.
    // Suppress `-O0` cleanup destructors for automatic locals whose constructor provably throws.
    for direct in [true, false] {
        for pair in scan.pairs.iter().filter(|pair| pair.direct == direct) {
            let (from, to) = (ids[pair.from.as_str()], ids[pair.to.as_str()]);
            if p.merged[to].def.kind == FnKind::Destructor
                && (p.merged[from]
                    .def
                    .dead_dtors
                    .contains(&p.merged[to].def.usr)
                    || dead_dtor(scan, from, to))
            {
                continue;
            }
            if existing.insert((from, to)) {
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
