use crate::gather::{Gather, add_group, has_group, witness};
use crate::parse;
use crate::parse::{At, Call, Def, ImplicitDtor, TemplateBinding};
use std::collections::{BTreeMap, BTreeSet};

/// The units of a function that showed one of its places: all of its units, or those whose bits
/// (by unit index) are set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SeenUnits {
    All,
    Subset(Vec<u64>),
}

impl SeenUnits {
    /// Whether one of `units` (the function's) that showed the place passes `f`.
    pub(crate) fn any(&self, units: &[usize], f: impl Fn(usize) -> bool) -> bool {
        match self {
            Self::All => units.iter().any(|&u| f(u)),
            Self::Subset(bits) => units.iter().any(|&u| has_group(bits, u) && f(u)),
        }
    }
}

/// Distinct `sem_hash` values: the first, and the others in order (P0-4). One a later unit shows
/// again is not copied.
#[derive(Debug, Default)]
pub(crate) struct SemHashes {
    first: Option<String>,
    more: BTreeSet<String>,
}

impl SemHashes {
    fn add(&mut self, h: &str) {
        match &self.first {
            None => self.first = Some(h.to_owned()),
            Some(f) if f == h => {}
            Some(_) => {
                if !self.more.contains(h) {
                    self.more.insert(h.to_owned());
                }
            }
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.first.is_none()
    }

    /// The values in sorted order.
    pub(crate) fn sorted(&self) -> Vec<&str> {
        let mut v: Vec<&str> = (self.first.iter().chain(&self.more))
            .map(String::as_str)
            .collect();
        v.sort_unstable();
        v
    }
}

/// A function merged from the translation units that define it.
pub(super) struct Merged {
    pub(super) def: Def,
    /// units (by index) that define it, in order
    pub(super) units: Vec<usize>,
    /// (call, unit index) in the order first seen
    pub(super) calls: Vec<(Call, usize)>,
    /// (implicit destructor, unit index) in the order first seen
    pub(super) implicit_dtors: Vec<(ImplicitDtor, usize)>,
    /// (specialized template receiver binding, unit index) in the order first seen
    pub(super) template_bindings: Vec<(TemplateBinding, usize)>,
    /// Merged non-call references `(global_sym_idx, line, OR'd access mask)`, sorted by
    /// (symbol, line), each once (P0-4).
    pub(super) refs: Vec<(u32, u32, u8)>,
    /// Distinct `sem_hash` values observed in clean TUs (P0-4).
    pub(super) clean_sem_hashes: SemHashes,
    /// Distinct `sem_hash` values observed across all TUs (fallback when all defining TUs failed).
    pub(super) all_sem_hashes: SemHashes,
    /// place of each call to a function outside → the units that show it
    pub(super) external_at: BTreeMap<At, SeenUnits>,
    /// one of `units` parsed clean
    pub(super) has_clean: bool,
}

impl Gather {
    /// Merges a definition of unit `ui`. 17-2: it is moved here, not copied, and one seen
    /// again is dropped with its unit's copy.
    pub(super) fn merge(&mut self, ui: usize, tu_file: &str, mut d: Def) {
        self.add_bases(ui, &d.usr, &d.overrides);
        let variant =
            (d.file == tu_file && self.multi_variant_files.contains(&d.file)).then_some(ui);
        let found = self.by_key.get(d.usr.as_str()).and_then(|l| {
            l.iter()
                .find(|(f, line, v, _)| *f == d.file && *line == d.start.line && *v == variant)
                .map(|x| x.3)
        });
        let Some(i) = found else {
            self.insert_definition(d, ui, variant);
            return;
        };
        // a function one unit defines needs no lookup of its facts by place
        if self.merged[i].units.len() == 1 {
            self.index_kept(i);
        }
        self.merge_calls(i, ui, std::mem::take(&mut d.calls));
        self.merge_dtors(i, ui, std::mem::take(&mut d.implicit_dtors));
        self.merge_bindings(i, ui, std::mem::take(&mut d.template_bindings));
        self.merged[i].merge_metadata(d, ui, &self.unit_bad);
    }

    /// The first definition's facts of function `i` by place, once a second one comes.
    fn index_kept(&mut self, i: usize) {
        let m = &self.merged[i];
        for (k, (c, _)) in m.calls.iter().enumerate() {
            self.kept_calls.entry((i, c.at)).or_default().push(k);
        }
        for (k, (dtor, _)) in m.implicit_dtors.iter().enumerate() {
            self.kept_dtors.entry((i, dtor.at)).or_default().push(k);
        }
        for (k, (tb, _)) in m.template_bindings.iter().enumerate() {
            self.kept_bindings.entry((i, tb.at)).or_default().push(k);
        }
    }

    fn merge_calls(&mut self, i: usize, ui: usize, calls: Vec<Call>) {
        let m = &mut self.merged[i];
        let (w, groups) = (&mut self.witnesses, &self.groups);
        for c in calls {
            let kept = self.kept_calls.entry((i, c.at)).or_default();
            match kept.iter().find(|&&k| {
                let prev = &m.calls[k].0;
                prev.usr == c.usr
                    && prev.dynamic == c.dynamic
                    && prev.inferred == c.inferred
                    && prev.recv_slot == c.recv_slot
                    && prev.pending == c.pending
                    && prev.external == c.external
            }) {
                Some(&k) => {
                    parse::intersect_guards(&mut m.calls[k].0.cond, &c.cond);
                    witness(w, groups, (i, 0, k), m.calls[k].1, ui);
                }
                None => {
                    kept.push(m.calls.len());
                    m.calls.push((c, ui));
                }
            }
        }
    }

    fn merge_dtors(&mut self, i: usize, ui: usize, implicit_dtors: Vec<ImplicitDtor>) {
        let m = &mut self.merged[i];
        let (w, groups) = (&mut self.witnesses, &self.groups);
        for dtor in implicit_dtors {
            let kept = self.kept_dtors.entry((i, dtor.at)).or_default();
            match kept.iter().find(|&&k| {
                let prev = &m.implicit_dtors[k].0;
                prev.usr == dtor.usr
                    && prev.base_cleanup == dtor.base_cleanup
                    && prev.dynamic == dtor.dynamic
                    && prev.recv_slot == dtor.recv_slot
            }) {
                Some(&k) => witness(w, groups, (i, 1, k), m.implicit_dtors[k].1, ui),
                None => {
                    kept.push(m.implicit_dtors.len());
                    m.implicit_dtors.push((dtor, ui));
                }
            }
        }
    }

    fn merge_bindings(&mut self, i: usize, ui: usize, template_bindings: Vec<TemplateBinding>) {
        let m = &mut self.merged[i];
        let (w, groups) = (&mut self.witnesses, &self.groups);
        for tb in template_bindings {
            let kept = self.kept_bindings.entry((i, tb.at)).or_default();
            match kept.iter().find(|&&k| {
                let prev = &m.template_bindings[k].0;
                prev.callee_usr == tb.callee_usr
                    && prev.binding_key == tb.binding_key
                    && prev.targets == tb.targets
                    && prev.steps == tb.steps
            }) {
                Some(&k) => witness(w, groups, (i, 2, k), m.template_bindings[k].1, ui),
                None => {
                    kept.push(m.template_bindings.len());
                    m.template_bindings.push((tb, ui));
                }
            }
        }
    }

    fn insert_definition(&mut self, mut d: Def, ui: usize, variant: Option<usize>) -> usize {
        let calls = std::mem::take(&mut d.calls);
        let implicit_dtors = std::mem::take(&mut d.implicit_dtors);
        let template_bindings = std::mem::take(&mut d.template_bindings);
        let refs = std::mem::take(&mut d.refs);
        let sem_hash = d.sem_hash.take();
        let external_at = std::mem::take(&mut d.external_at);
        let has_clean = !self.unit_bad[ui];
        let i = self.merged.len();
        self.by_key.entry(d.usr.clone()).or_default().push((
            d.file.clone(),
            d.start.line,
            variant,
            i,
        ));
        let mut m = Merged {
            def: d,
            units: vec![ui],
            calls: calls.into_iter().map(|c| (c, ui)).collect(),
            implicit_dtors: implicit_dtors.into_iter().map(|c| (c, ui)).collect(),
            template_bindings: template_bindings.into_iter().map(|c| (c, ui)).collect(),
            refs: Vec::new(),
            clean_sem_hashes: SemHashes::default(),
            all_sem_hashes: SemHashes::default(),
            external_at: (external_at.into_iter())
                .map(|at| (at, SeenUnits::All))
                .collect(),
            has_clean,
        };
        m.merge_refs(refs, sem_hash, has_clean);
        self.merged.push(m);
        i
    }
}

fn extend_unique<T: PartialEq>(existing: &mut Vec<T>, incoming: Vec<T>) {
    for item in incoming {
        if !existing.contains(&item) {
            existing.push(item);
        }
    }
}

/// The units' bits.
fn bits_of(units: &[usize]) -> Vec<u64> {
    let mut bits = Vec::new();
    for &u in units {
        add_group(&mut bits, u);
    }
    bits
}

impl Merged {
    fn merge_metadata(&mut self, d: Def, ui: usize, unit_bad: &[bool]) {
        let incoming_clean = !unit_bad[ui];
        self.merge_external(&d.external_at, ui);
        self.units.push(ui);
        let refs = d.refs;
        let sem_hash = d.sem_hash;
        let mut decl_site = d.decl_site;
        let mut access = d.access;
        if incoming_clean && !self.has_clean {
            // Prefer clean TU definition metadata over an earlier error TU's partial def,
            // while still keeping the union of calls, dtors, bindings, and qualifiers.
            self.def.kind = d.kind;
            self.def.template = d.template;
            self.def.scope = d.scope;
            self.def.namespaces = d.namespaces;
            self.def.name = d.name;
            self.def.params = d.params;
            self.def.start = d.start;
            self.def.end = d.end;
            self.def.body_line = d.body_line;
            self.def.internal = d.internal;
            self.def.comment = d.comment;
            if let Some(ds) = decl_site.take() {
                self.def.decl_site = Some(ds);
            }
            if let Some(acc) = access.take() {
                self.def.access = Some(acc);
            }
        }
        self.has_clean |= incoming_clean;
        extend_unique(&mut self.def.dead_dtors, d.dead_dtors);
        if self.def.decl_site.is_none() && decl_site.is_some() {
            self.def.decl_site = decl_site;
        }
        if self.def.access.is_none() && access.is_some() {
            self.def.access = access;
        }
        extend_unique(&mut self.def.qualifiers, d.qualifiers);
        extend_unique(&mut self.def.override_refs, d.override_refs);
        extend_unique(&mut self.def.unresolved_at, d.unresolved_at);
        if !d.cond_at.is_empty() {
            // both are sorted by place: the stable sort merges the two runs, and an unguarded
            // place (`[]`) clears the guards the other shows
            self.def.cond_at.extend(d.cond_at);
            self.def.cond_at = parse::settle_guards(std::mem::take(&mut self.def.cond_at));
        }
        self.merge_refs(refs, sem_hash, incoming_clean);
        self.def.sem_lines = self.def.sem_lines.max(d.sem_lines);
    }

    /// Unit `ui`'s places of calls outside, `incoming` (sorted, each once), before `ui` joins
    /// `units`: a place every unit so far showed and `ui` does not is no longer all of them.
    fn merge_external(&mut self, incoming: &[At], ui: usize) {
        let mut k = 0;
        for (at, seen) in self.external_at.iter_mut() {
            while incoming.get(k).is_some_and(|x| x < at) {
                k += 1;
            }
            if *seen == SeenUnits::All && incoming.get(k) != Some(at) {
                *seen = SeenUnits::Subset(bits_of(&self.units));
            }
        }
        for &at in incoming {
            let seen = (self.external_at.entry(at)).or_insert(SeenUnits::Subset(Vec::new()));
            if let SeenUnits::Subset(bits) = seen {
                add_group(bits, ui);
            }
        }
    }

    fn merge_refs(
        &mut self,
        refs: Vec<parse::RawRefUse>,
        sem_hash: Option<String>,
        incoming_clean: bool,
    ) {
        if !refs.is_empty() {
            // a stable sort finds the kept list's run already in order
            (self.refs).extend(refs.into_iter().map(|r| (r.sym, r.line, r.access)));
            self.refs.sort_by_key(|&(sym, line, _)| (sym, line));
            self.refs
                .dedup_by(|(sym, line, access), (k_sym, k_line, k_access)| {
                    let same = (*sym, *line) == (*k_sym, *k_line);
                    if same {
                        *k_access |= *access;
                    }
                    same
                });
        }
        if let Some(h) = sem_hash {
            if incoming_clean {
                self.clean_sem_hashes.add(&h);
            }
            self.all_sem_hashes.add(&h);
        }
    }
}
