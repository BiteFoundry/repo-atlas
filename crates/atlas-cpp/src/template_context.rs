use crate::direct::Site;
use crate::parse::TemplateBinding;
use crate::placement::Placed;
use crate::{parse, tests_api};
use atlas_model::fx::{FxHashMap, FxHashSet};
use atlas_model::schema::{EdgeContext, EdgeKind};
use std::collections::{BTreeMap, BTreeSet};

/// A template and a binding's key, borrowed from the merged functions' facts.
type Key<'m> = (usize, &'m str);
type Labels<'m> = BTreeMap<Key<'m>, String>;
type Reachable<'m> = BTreeMap<Key<'m>, BTreeSet<usize>>;

#[derive(Default)]
struct Bindings<'m> {
    // (caller, callee_tpl) -> binding keys entered by concrete call sites
    caller_entries: BTreeMap<(usize, usize), BTreeSet<&'m str>>,
    // (tpl, binding_key) -> resolved direct method targets (target_idx, is_dyn)
    tpl_targets: BTreeMap<Key<'m>, BTreeSet<(usize, bool)>>,
    // (from_tpl, from_key) -> forwarded (to_tpl, to_key)
    tpl_forwards: BTreeMap<Key<'m>, BTreeSet<Key<'m>>>,
    tpl_keys: BTreeMap<usize, BTreeSet<&'m str>>,
}

/// Resolves specialized template receiver method edges and builds `EdgeContext` transition rules
/// whenever a template has multiple distinct caller-dependent target sets.
pub(super) fn resolve_template_contexts<'b>(
    p: &Placed,
    pick: &dyn Fn(&str, usize, usize) -> Option<usize>,
    all_overrides: &dyn Fn(&str) -> &'b [&'b str],
    c2: &tests_api::Found,
    out: &mut [Vec<Site>],
) -> FxHashMap<(usize, usize), Vec<EdgeContext>> {
    let merged = p.merged;
    let mut bindings = Bindings::default();
    let resolve_targets = |owner, unit, targets: &[parse::TemplateTarget]| {
        resolve_methods(owner, unit, targets, pick, all_overrides, c2)
    };
    for (caller, m) in merged.iter().enumerate() {
        if !c2.graph(caller) {
            continue;
        }
        for (tb, unit) in &m.template_bindings {
            // a binding only a test's instantiation shows is not production's (C-1)
            if c2.test_units()[*unit] {
                continue;
            }
            let Some(callee) = pick(&tb.callee_usr, caller, *unit) else {
                continue;
            };
            if callee == caller || !c2.graph(callee) {
                continue;
            }
            bindings.record(caller, callee, tb, *unit, &resolve_targets);
            bindings.forward(caller, tb, *unit, pick, c2, &resolve_targets);
        }
    }

    if bindings.tpl_keys.is_empty() {
        return FxHashMap::default();
    }
    // Track plain non-inferred direct edges already on each template so we never guard an
    // unconditional call with a receiver-specialization context: those of the functions rules
    // are made for (`tpl_targets`' are all in `tpl_keys`).
    let mut certain_edges: FxHashSet<(usize, usize)> = FxHashSet::default();
    for &from in bindings.tpl_keys.keys() {
        for s in &out[from] {
            if s.kind == EdgeKind::Call && !s.inferred {
                certain_edges.insert((from, s.to));
            }
        }
    }

    bindings.emit(out);
    let (labels, useful_tpls) = bindings.labels(&bindings.reachable());
    if useful_tpls.is_empty() {
        return FxHashMap::default();
    }

    bindings.rules(&labels, &useful_tpls, &certain_edges)
}

fn resolve_methods<'b>(
    owner: usize,
    unit: usize,
    targets: &[parse::TemplateTarget],
    pick: &dyn Fn(&str, usize, usize) -> Option<usize>,
    all_overrides: &dyn Fn(&str) -> &'b [&'b str],
    c2: &tests_api::Found,
) -> Vec<(usize, bool)> {
    let mut resolved = Vec::new();
    for t in targets {
        let overrides = if t.dynamic {
            all_overrides(&t.usr)
        } else {
            &[]
        };
        if let Some(to) = pick(&t.usr, owner, unit)
            && to != owner
            && c2.graph(to)
        {
            resolved.push((to, !overrides.is_empty()));
        }
        if t.dynamic {
            for &o in overrides {
                if let Some(to) = pick(o, owner, unit)
                    && to != owner
                    && c2.graph(to)
                {
                    resolved.push((to, true));
                }
            }
        }
    }
    resolved
}

type ResolveTargets<'a> = dyn Fn(usize, usize, &[parse::TemplateTarget]) -> Vec<(usize, bool)> + 'a;

impl<'m> Bindings<'m> {
    fn record(
        &mut self,
        caller: usize,
        callee: usize,
        tb: &'m TemplateBinding,
        unit: usize,
        resolve_targets: &ResolveTargets,
    ) {
        self.caller_entries
            .entry((caller, callee))
            .or_default()
            .insert(&tb.binding_key);
        self.tpl_keys
            .entry(callee)
            .or_default()
            .insert(&tb.binding_key);
        let entry = self
            .tpl_targets
            .entry((callee, &tb.binding_key))
            .or_default();
        for item in resolve_targets(callee, unit, &tb.targets) {
            entry.insert(item);
        }
    }

    fn forward(
        &mut self,
        caller: usize,
        tb: &'m TemplateBinding,
        unit: usize,
        pick: &dyn Fn(&str, usize, usize) -> Option<usize>,
        c2: &tests_api::Found,
        resolve_targets: &ResolveTargets,
    ) {
        for step in &tb.steps {
            let Some(sf) = pick(&step.from_usr, caller, unit) else {
                continue;
            };
            let Some(st) = pick(&step.to_usr, caller, unit) else {
                continue;
            };
            if sf == st || !c2.graph(sf) || !c2.graph(st) {
                continue;
            }
            self.tpl_keys.entry(sf).or_default().insert(&step.from_key);
            self.tpl_keys.entry(st).or_default().insert(&step.to_key);
            self.tpl_forwards
                .entry((sf, &step.from_key))
                .or_default()
                .insert((st, &step.to_key));
            let s_entry = self.tpl_targets.entry((st, &step.to_key)).or_default();
            for item in resolve_targets(st, unit, &step.targets) {
                s_entry.insert(item);
            }
        }
    }
    // Emit resolved receiver method sites (and any forwarded template call sites if absent).
    fn emit(&self, out: &mut [Vec<Site>]) {
        let mut emitted_targets: FxHashSet<(usize, usize)> = FxHashSet::default();
        for (&(tpl, _), targets) in &self.tpl_targets {
            for &(to, is_dyn) in targets {
                if emitted_targets.insert((tpl, to)) {
                    out[tpl].push(Site {
                        line: 0,
                        at: None,
                        to,
                        kind: if is_dyn {
                            EdgeKind::Dyn
                        } else {
                            EdgeKind::Call
                        },
                        inferred: true,
                        via: Some("template receiver".to_string()),
                        macro_name: None,
                        loop_depth: 0,
                        cond: Vec::new(),
                    });
                }
            }
        }
        for (&(sf, _), nexts) in &self.tpl_forwards {
            for &(st, _) in nexts {
                if !out[sf].iter().any(|s| s.to == st) {
                    out[sf].push(Site {
                        line: 0,
                        at: None,
                        to: st,
                        kind: EdgeKind::Call,
                        inferred: true,
                        via: Some("template receiver".to_string()),
                        macro_name: None,
                        loop_depth: 0,
                        cond: Vec::new(),
                    });
                }
            }
        }
    }
    // Compute transitive resolved target sets per `(tpl, key)` to decide which templates need
    // context differentiation.
    fn reachable(&self) -> Reachable<'m> {
        let mut reach_targets: Reachable = BTreeMap::new();
        for (&tpl, keys) in &self.tpl_keys {
            for &k in keys {
                let set: BTreeSet<usize> = self
                    .tpl_targets
                    .get(&(tpl, k))
                    .into_iter()
                    .flatten()
                    .map(|&(to, _)| to)
                    .collect();
                reach_targets.insert((tpl, k), set);
            }
        }
        loop {
            let mut changed = false;
            for (src, nexts) in &self.tpl_forwards {
                let mut add = Vec::new();
                for next in nexts {
                    if let Some(ns) = reach_targets.get(next) {
                        add.extend(ns.iter().copied());
                    }
                }
                let cur = reach_targets.entry(*src).or_default();
                for t in add {
                    if cur.insert(t) {
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }

        reach_targets
    }
    // Assign deterministic context labels (`c0`, `c1`, ...) to templates whose callers produce at
    // least two distinct resolved target sets.
    fn labels(&self, reach_targets: &Reachable) -> (Labels<'m>, FxHashSet<usize>) {
        let mut labels: Labels = BTreeMap::new();
        let mut useful_tpls: FxHashSet<usize> = FxHashSet::default();
        for (&tpl, keys) in &self.tpl_keys {
            let distinct: BTreeSet<&BTreeSet<usize>> = keys
                .iter()
                .filter_map(|&k| reach_targets.get(&(tpl, k)))
                .collect();
            if distinct.len() >= 2 {
                useful_tpls.insert(tpl);
                for (idx, &k) in keys.iter().enumerate() {
                    labels.insert((tpl, k), format!("c{idx}"));
                }
            }
        }
        (labels, useful_tpls)
    }

    fn rules(
        &self,
        labels: &Labels,
        useful_tpls: &FxHashSet<usize>,
        certain_edges: &FxHashSet<(usize, usize)>,
    ) -> FxHashMap<(usize, usize), Vec<EdgeContext>> {
        type CtxRule<'l> = (Option<&'l str>, Option<&'l str>);
        fn label<'l>(labels: &'l Labels, key: &Key<'l>) -> Option<&'l str> {
            labels.get(key).map(String::as_str)
        }
        let mut rule_sets: BTreeMap<(usize, usize), BTreeSet<CtxRule>> = BTreeMap::new();

        // 1. Concrete caller -> specialized template edges (`from: None, to: Some(lbl)`).
        for (&(caller, callee), keys) in &self.caller_entries {
            if !useful_tpls.contains(&callee) {
                continue;
            }
            let set = rule_sets.entry((caller, callee)).or_default();
            for &k in keys {
                if let Some(lbl) = label(labels, &(callee, k)) {
                    set.insert((None, Some(lbl)));
                }
            }
        }

        // 2. Template -> forwarded template edges (`from: Some(lbl1), to: Some(lbl2)`).
        for (from, nexts) in &self.tpl_forwards {
            let from_lbl = label(labels, from);
            for to in nexts {
                let to_lbl = label(labels, to);
                if from_lbl.is_some() || to_lbl.is_some() {
                    rule_sets
                        .entry((from.0, to.0))
                        .or_default()
                        .insert((from_lbl, to_lbl));
                }
            }
        }

        // 3. Specialized template -> resolved receiver method edges (`from: Some(lbl), to: None`).
        for (key, targets) in &self.tpl_targets {
            let Some(lbl) = label(labels, key) else {
                continue;
            };
            for &(to, _) in targets {
                if certain_edges.contains(&(key.0, to)) {
                    continue;
                }
                rule_sets
                    .entry((key.0, to))
                    .or_default()
                    .insert((Some(lbl), None));
            }
        }

        rule_sets
            .into_iter()
            .map(|(pair, set)| {
                let rules = set
                    .into_iter()
                    .map(|(from, to)| EdgeContext {
                        from: from.map(str::to_owned),
                        to: to.map(str::to_owned),
                    })
                    .collect();
                (pair, rules)
            })
            .collect()
    }
}
