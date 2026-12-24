use crate::gather::stream::{
    CallRef, DefRef, ImplicitDtorRef, Stored, TemplateBindingRef, make_new,
};
use crate::gather::{Gather, Kept, Witnesses, add_group, has_group, hash_of, or_bits, witness};
use crate::parse;
use crate::parse::{At, Call, Def, ImplicitDtor, TemplateBinding};
use atlas_model::fx::FxHashMap;
use serde::{Deserialize, Serialize};

/// The units of a function that showed one of its places: all of its units, or those whose bits
/// (by unit index) are set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

/// The places of a function's calls outside, sorted, each once, with the units that show it. A list,
/// as most functions have few: a map's smallest node has room for eleven.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct OutsideAt(Vec<(At, SeenUnits)>);

impl OutsideAt {
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&At, &SeenUnits)> {
        self.0.iter().map(|(at, seen)| (at, seen))
    }

    pub(crate) fn values(&self) -> impl Iterator<Item = &SeenUnits> {
        self.iter().map(|(_, seen)| seen)
    }

    pub(crate) fn get(&self, at: &At) -> Option<&SeenUnits> {
        let k = self.0.binary_search_by_key(at, |x| x.0).ok()?;
        Some(&self.0[k].1)
    }

    /// Takes `more`, the places units after these show, sorted, each once: each place here is `met`
    /// with what `more` has of it, if anything, and one not here comes as `new` makes it.
    fn merge<T>(
        &mut self,
        more: impl IntoIterator<Item = (At, T)>,
        met: impl Fn(&mut SeenUnits, Option<T>),
        new: impl Fn(T) -> SeenUnits,
    ) {
        let mut more = more.into_iter().peekable();
        let mut fresh = Vec::new();
        for (at, seen) in &mut self.0 {
            while let Some((before, x)) = more.next_if(|x| x.0 < *at) {
                fresh.push((before, new(x)));
            }
            met(seen, more.next_if(|x| x.0 == *at).map(|x| x.1));
        }
        fresh.extend(more.map(|(at, x)| (at, new(x))));
        if !fresh.is_empty() {
            self.0.reserve_exact(fresh.len());
            self.0.append(&mut fresh);
            // two sorted runs, which a stable sort merges
            self.0.sort_by_key(|x| x.0);
        }
    }
}

/// Distinct `sem_hash` values: the first, and the others, which few functions have (P0-4).
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct SemHashes {
    first: Option<String>,
    // every function has two of these: a pointer where a list takes three words
    #[allow(clippy::box_collection)]
    more: Option<Box<Vec<String>>>,
}

/// In sorted order: which unit came first does not show.
impl std::fmt::Debug for SemHashes {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        self.sorted().fmt(f)
    }
}

impl SemHashes {
    fn iter(&self) -> impl Iterator<Item = &String> {
        self.first.iter().chain(self.more.iter().flat_map(|m| &**m))
    }

    fn has(&self, h: &str) -> bool {
        self.iter().any(|x| x == h)
    }

    fn add(&mut self, h: String) {
        if self.first.is_none() {
            self.first = Some(h);
        } else if !self.has(&h) {
            self.more.get_or_insert_default().push(h);
        }
    }

    /// Takes the values of `o`, those of units after these.
    fn add_all(&mut self, o: Self) {
        for h in (o.first.into_iter()).chain(o.more.into_iter().flat_map(|m| *m)) {
            self.add(h);
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.first.is_none()
    }

    /// The sole hash when exactly one distinct hash was seen, without allocating.
    pub(crate) fn single(&self) -> Option<&str> {
        self.first.as_deref().filter(|_| self.more.is_none())
    }

    /// The values in sorted order.
    pub(crate) fn sorted(&self) -> Vec<&str> {
        let mut v: Vec<&str> = self.iter().map(String::as_str).collect();
        v.sort_unstable();
        v
    }
}

/// Sparse per-function documentation and symbol metadata, boxed on [`MergedDef`] because most
/// functions leave most of these empty.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DefMeta {
    pub comment: Option<String>,
    pub qualifiers: Vec<String>,
    pub access: Option<String>,
    pub decl_site: Option<(String, u32, u32)>,
    pub override_refs: Vec<(String, String)>,
}

impl DefMeta {
    fn is_empty(&self) -> bool {
        self.comment.is_none()
            && self.qualifiers.is_empty()
            && self.access.is_none()
            && self.decl_site.is_none()
            && self.override_refs.is_empty()
    }
}

/// The fields of [`Def`] kept after a function's calls, destructors, template bindings,
/// references, overrides, external call places and semantic hash have moved onto [`Merged`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct MergedDef {
    pub usr: String,
    pub kind: parse::FnKind,
    pub template: bool,
    pub scope: Vec<String>,
    pub namespaces: usize,
    pub name: String,
    pub params: String,
    pub file: String,
    pub start: At,
    pub end: At,
    pub body_line: Option<u32>,
    pub internal: bool,
    pub dead_dtors: Vec<String>,
    pub unresolved_at: Vec<At>,
    pub cond_at: Vec<(At, Vec<String>)>,
    pub sem_lines: Option<u32>,
    pub meta: Option<Box<DefMeta>>,
}

impl MergedDef {
    pub(crate) fn comment(&self) -> Option<&str> {
        self.meta.as_deref().and_then(|m| m.comment.as_deref())
    }

    #[cfg(test)]
    pub(crate) fn decl_site(&self) -> Option<&(String, u32, u32)> {
        self.meta.as_deref().and_then(|m| m.decl_site.as_ref())
    }

    #[cfg(test)]
    pub(crate) fn access(&self) -> Option<&str> {
        self.meta.as_deref().and_then(|m| m.access.as_deref())
    }

    fn meta_mut(&mut self) -> &mut DefMeta {
        self.meta.get_or_insert_with(Box::default)
    }

    fn prune_empty_meta(&mut self) {
        if self.meta.as_deref().is_some_and(DefMeta::is_empty) {
            self.meta = None;
        }
    }
}

impl From<Def> for MergedDef {
    fn from(d: Def) -> Self {
        let meta = DefMeta {
            comment: d.comment,
            qualifiers: d.qualifiers,
            access: d.access,
            decl_site: d.decl_site,
            override_refs: d.override_refs,
        };
        Self {
            usr: d.usr,
            kind: d.kind,
            template: d.template,
            scope: d.scope,
            namespaces: d.namespaces,
            name: d.name,
            params: d.params,
            file: d.file,
            start: d.start,
            end: d.end,
            body_line: d.body_line,
            internal: d.internal,
            dead_dtors: d.dead_dtors,
            unresolved_at: d.unresolved_at,
            cond_at: d.cond_at,
            sem_lines: d.sem_lines,
            meta: (!meta.is_empty()).then(|| Box::new(meta)),
        }
    }
}

/// A function merged from the translation units that define it.
#[derive(Serialize, Deserialize)]
pub(super) struct Merged {
    pub(super) def: MergedDef,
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
    /// Distinct `sem_hash` values of the others, while no clean TU gave one (fallback when all
    /// defining TUs failed).
    pub(super) all_sem_hashes: SemHashes,
    /// place of each call to a function outside → the units that show it
    pub(super) external_at: OutsideAt,
    /// one of `units` parsed clean
    pub(super) has_clean: bool,
}

impl Gather {
    /// Merges a definition of unit `ui`. 17-2: it is moved here, not copied, and one seen
    /// again is dropped with its unit's copy.
    pub(super) fn merge(&mut self, ui: usize, tu_file: &str, mut d: Def) {
        self.add_bases(ui, &d.usr, &d.overrides);
        let variant = self.variant(&d.file, tu_file, ui);
        let Some(i) = self.find(&d.usr, &d.file, d.start.line, variant) else {
            self.insert_definition(d, ui, variant);
            return;
        };
        self.merge_facts(i, d.calls.iter_mut().map(|x| (x, ui)), |_, _| {});
        self.merge_facts(i, d.implicit_dtors.iter_mut().map(|x| (x, ui)), |_, _| {});
        let bindings = d.template_bindings.iter_mut();
        self.merge_facts(i, bindings.map(|x| (x, ui)), |_, _| {});
        let mut firsts = self.firsts.remove(&(i as u32)).unwrap_or_default();
        self.merged[i].merge_metadata(&mut firsts, &mut d, ui, &self.unit_bad);
        self.keep_firsts(i, firsts);
        // what is left of it, and the facts it repeats
        self.drops.push(d);
    }

    /// [`Self::merge`] of a definition as a stored result is read, but for its bases and its
    /// references, which the caller takes: only what the function lacks is copied. Gives the
    /// function's index.
    pub(super) fn merge_raw(&mut self, ui: usize, tu_file: &str, mut d: DefRef) -> usize {
        let variant = self.variant(d.file, tu_file, ui);
        let Some(i) = self.find(d.usr, d.file, d.start.line, variant) else {
            self.insert_definition(Def::make(d), ui, variant);
            return self.merged.len() - 1;
        };
        let calls = std::mem::take(&mut d.calls).into_iter();
        self.merge_facts(i, calls.map(|x| (x, ui)), |_, _| {});
        let dtors = std::mem::take(&mut d.implicit_dtors).into_iter();
        self.merge_facts(i, dtors.map(|x| (x, ui)), |_, _| {});
        let bindings = std::mem::take(&mut d.template_bindings).into_iter();
        self.merge_facts(i, bindings.map(|x| (x, ui)), |_, _| {});
        let mut firsts = self.firsts.remove(&(i as u32)).unwrap_or_default();
        let mut news = self.merged[i].news(&firsts, d, !self.unit_bad[ui]);
        self.merged[i].merge_metadata(&mut firsts, &mut news, ui, &self.unit_bad);
        self.keep_firsts(i, firsts);
        i
    }

    /// `ui` when `file`, where one of its definitions is, is its own and has several variants.
    pub(super) fn variant(&self, file: &str, tu_file: &str, ui: usize) -> Option<usize> {
        let variants = &self.multi_variant_files;
        (!variants.is_empty() && file == tu_file && variants.contains(file)).then_some(ui)
    }

    /// The index of function `(usr, file, line)`, with `variant` the unit of its primary-file variant.
    pub(super) fn find(
        &self,
        usr: &str,
        file: &str,
        line: u32,
        variant: Option<usize>,
    ) -> Option<usize> {
        let variant = variant.map(|u| u as u32);
        (self.by_key.get(&hash_of(&usr))?.iter())
            .filter(|(v, _)| *v == variant)
            .map(|&(_, i)| i as usize)
            .find(|&i| {
                let d = &self.merged[i].def;
                d.start.line == line && d.usr == usr && d.file == file
            })
    }

    fn keep_firsts(&mut self, i: usize, f: Firsts) {
        if !f.is_empty() {
            self.firsts.insert(i as u32, f);
        }
    }

    /// Takes the functions the units after these merged (`Gather::merge_from`), in their order:
    /// each with the unit of its primary-file variant and its index here if it is merged already
    /// ([`Self::find`]: one run holds no function twice); `firsts` and `witnesses` are theirs, and
    /// `syms` their reference symbols' indices here.
    pub(super) fn merge_definitions(
        &mut self,
        defs: impl Iterator<Item = (Merged, (Option<usize>, Option<usize>))>,
        mut firsts: FxHashMap<u32, Firsts>,
        witnesses: Witnesses,
        syms: &[u32],
    ) {
        let mut witnesses: Vec<_> = witnesses.into_iter().collect();
        witnesses.sort_unstable_by_key(|w| w.0);
        let mut witnesses = witnesses.into_iter().peekable();
        for (r_i, (mut m, (variant, at))) in defs.enumerate() {
            for r in &mut m.refs {
                if let Some(&s) = syms.get(r.0 as usize) {
                    r.0 = s;
                }
            }
            m.settle_refs();
            let f = firsts.remove(&(r_i as u32)).unwrap_or_default();
            let seen = std::iter::from_fn(|| witnesses.next_if(|w| w.0.0 == r_i))
                .map(|((_, list, k), bits)| (list, k, bits));
            if let Some(i) = at {
                let seen = seen.collect();
                self.merge_run(i, m, f, seen);
                continue;
            }
            let i = self.merged.len();
            self.witnesses
                .extend(seen.map(|(list, k, bits)| ((i, list, k), bits)));
            self.push_merged(m, variant);
            self.keep_firsts(i, f);
        }
    }

    /// Takes `r`, function `i` as the units after these merged it, with its [`Firsts`] and the
    /// witnesses of its facts (`Gather::merge_definitions`).
    fn merge_run(&mut self, i: usize, mut r: Merged, f: Firsts, seen: Vec<Witness>) {
        let wanted = !seen.is_empty();
        let at = [
            self.place_run(i, &mut r.calls, wanted),
            self.place_run(i, &mut r.implicit_dtors, wanted),
            self.place_run(i, &mut r.template_bindings, wanted),
        ];
        // the groups of the units that showed one: these and those after
        for (list, k, bits) in seen {
            let (k, first) = at[usize::from(list)][k];
            let all = self.witnesses.entry((i, list, k)).or_default();
            or_bits(all, &bits);
            add_group(all, self.groups[first]);
        }
        let mut firsts = self.firsts.remove(&(i as u32)).unwrap_or_default();
        self.merged[i].merge_run(&mut firsts, &mut r, f);
        self.keep_firsts(i, firsts);
        self.drops.push_merged(r);
    }

    /// Merges `facts` into function `i`'s, each with the unit that showed it first: one the same
    /// as one kept at its place is a repeat, and its unit witnesses the kept one (the first of
    /// several). A new one is taken, an empty one left for it. `placed` takes each one's place and
    /// the unit that showed the one there first.
    fn merge_facts<T: Fact, N: Incoming<T>>(
        &mut self,
        i: usize,
        facts: impl Iterator<Item = (N, usize)>,
        mut placed: impl FnMut(usize, usize),
    ) {
        /// a list this short is looked through
        const SHORT: usize = 8;
        let indexed = INDEXED << T::LIST;
        let (list, flags, places, w, groups) = T::parts(self, i);
        // where the next one is when the units show the same
        let mut next = 0;
        for (x, ui) in facts {
            let at = x.at();
            let place = |k: usize| list[k].0.at();
            let same = |&k: &usize| x.same(&list[k].0);
            let found = if *flags & IN_ORDER << T::LIST != 0 {
                let here = next < list.len() && place(next) == at;
                let first = if here && (next == 0 || place(next - 1) < at) {
                    next
                } else {
                    list.partition_point(|f| f.0.at() < at)
                };
                (first..list.len())
                    .take_while(|&k| place(k) == at)
                    .find(same)
            } else if list.len() <= SHORT {
                (0..list.len()).filter(|&k| place(k) == at).find(same)
            } else {
                if *flags & indexed == 0 {
                    *flags |= indexed;
                    for (k, (f, _)) in list.iter().enumerate() {
                        let kept = places.entry((i as u32, f.at())).or_default();
                        kept.push(k as u32);
                    }
                }
                let kept = places.get(&(i as u32, at));
                kept.and_then(|l| l.iter().map(|&k| k as usize).find(same))
            };
            let k = found.unwrap_or(list.len());
            if found.is_some() {
                x.meet(&mut list[k].0);
                witness(w, groups, (i, T::LIST, k), list[k].1, ui);
            } else {
                if *flags & indexed != 0 {
                    let kept = places.entry((i as u32, at)).or_default();
                    kept.push(k as u32);
                }
                if list.last().is_some_and(|f| f.0.at() > at) {
                    *flags &= !(IN_ORDER << T::LIST);
                }
                list.push((x.keep(), ui));
            }
            placed(k, list[k].1);
            next = k + 1;
        }
    }

    /// Merges the facts of function `i` a run of units kept; returns each one's place and the unit
    /// that showed the one there first, when `wanted`.
    fn place_run<T: Fact>(
        &mut self,
        i: usize,
        facts: &mut [(T, usize)],
        wanted: bool,
    ) -> Vec<(usize, usize)> {
        let mut at = Vec::with_capacity(if wanted { facts.len() } else { 0 });
        self.merge_facts(i, facts.iter_mut().map(|(x, u)| (x, *u)), |k, first| {
            if wanted {
                at.push((k, first));
            }
        });
        at
    }

    fn insert_definition(&mut self, mut d: Def, ui: usize, variant: Option<usize>) {
        let calls = std::mem::take(&mut d.calls);
        let implicit_dtors = std::mem::take(&mut d.implicit_dtors);
        let template_bindings = std::mem::take(&mut d.template_bindings);
        let refs = std::mem::take(&mut d.refs);
        let sem_hash = d.sem_hash.take();
        let external_at = std::mem::take(&mut d.external_at);
        let has_clean = !self.unit_bad[ui];
        let mut m = Merged {
            def: MergedDef::from(d),
            units: vec![ui],
            calls: calls.into_iter().map(|c| (c, ui)).collect(),
            implicit_dtors: implicit_dtors.into_iter().map(|c| (c, ui)).collect(),
            template_bindings: template_bindings.into_iter().map(|c| (c, ui)).collect(),
            refs: Vec::new(),
            clean_sem_hashes: SemHashes::default(),
            all_sem_hashes: SemHashes::default(),
            external_at: OutsideAt(
                (external_at.into_iter())
                    .map(|at| (at, SeenUnits::All))
                    .collect(),
            ),
            has_clean,
        };
        m.merge_refs(refs, sem_hash, has_clean);
        self.push_merged(m, variant);
    }

    /// Makes room for `more` functions. The list is the longest one kept, of large values: a short
    /// one doubles, to be copied seldom, and a long one grows by half, to leave little unused.
    pub(super) fn reserve_merged(&mut self, more: usize) {
        const SHORT: usize = 8192;
        let n = self.merged.len();
        if self.merged.capacity() - n < more {
            let grown = if n < SHORT { n } else { n / 2 };
            self.merged.reserve_exact(more.max(grown).max(64));
        }
    }

    /// Adds a function; `variant` is the unit of its primary-file variant.
    fn push_merged(&mut self, m: Merged, variant: Option<usize>) {
        self.reserve_merged(1);
        let key = (variant.map(|u| u as u32), self.merged.len() as u32);
        (self.by_key.entry(hash_of(&m.def.usr)).or_default()).push(key);
        self.fact_flags.push(
            in_order(&m.calls) | in_order(&m.implicit_dtors) | in_order(&m.template_bindings),
        );
        self.merged.push(m);
    }
}

/// A witness of a run of units: list, place, and the groups that showed it.
type Witness = (u8, usize, Vec<u64>);

/// Function `i`'s list of [`Fact`]s, its flags, the places of the kept ones, the witnesses and the
/// groups.
type Parts<'a, T> = (
    &'a mut Vec<(T, usize)>,
    &'a mut u8,
    &'a mut Kept,
    &'a mut Witnesses,
    &'a [usize],
);

/// The bits of a function's flags (`Gather::fact_flags`), each shifted by the list's
/// [`Fact::LIST`]: the list is in the order of its places (those at one place in the order first
/// seen), which finds one without a map; its facts are in the map by place.
const IN_ORDER: u8 = 1;
const INDEXED: u8 = 1 << 3;

/// `list`'s [`IN_ORDER`] flag.
fn in_order<T: Fact>(list: &[(T, usize)]) -> u8 {
    u8::from(list.is_sorted_by_key(|f| f.0.at())) << T::LIST
}

/// What a function's units show again and is kept once: calls, implicit destructors and template
/// bindings.
trait Fact: Default {
    /// its list in the witnesses' keys
    const LIST: u8;
    fn at(&self) -> At;
    fn same(&self, o: &Self) -> bool;
    /// takes what the kept one takes of `o`, the same shown again
    fn meet(&mut self, _o: &Self) {}
    fn parts(g: &mut Gather, i: usize) -> Parts<'_, Self>;
}

/// A fact on its way into a function's list: one held, left empty when it is taken, or one a stored
/// result shows, copied only then.
trait Incoming<T: Fact> {
    fn at(&self) -> At;
    fn same(&self, kept: &T) -> bool;
    /// [`Fact::meet`]
    fn meet(&self, _kept: &mut T) {}
    fn keep(self) -> T;
}

impl<T: Fact> Incoming<T> for &mut T {
    fn at(&self) -> At {
        T::at(self)
    }

    fn same(&self, kept: &T) -> bool {
        kept.same(self)
    }

    fn meet(&self, kept: &mut T) {
        kept.meet(self);
    }

    fn keep(self) -> T {
        std::mem::take(self)
    }
}

impl Incoming<Call> for CallRef<'_> {
    fn at(&self) -> At {
        self.at
    }

    fn same(&self, kept: &Call) -> bool {
        kept.usr == self.usr
            && kept.dynamic == self.dynamic
            && kept.inferred == self.inferred
            && kept.recv_slot.same_as(&self.recv_slot)
            && kept.pending == self.pending
            && kept.external == self.external
    }

    /// as [`parse::intersect_guards`]
    fn meet(&self, kept: &mut Call) {
        kept.cond.retain(|g| self.cond.contains(&g.as_str()));
    }

    fn keep(self) -> Call {
        Call::make(self)
    }
}

impl Incoming<ImplicitDtor> for ImplicitDtorRef<'_> {
    fn at(&self) -> At {
        self.at
    }

    fn same(&self, kept: &ImplicitDtor) -> bool {
        kept.same_as(self)
    }

    fn keep(self) -> ImplicitDtor {
        ImplicitDtor::make(self)
    }
}

impl Incoming<TemplateBinding> for TemplateBindingRef<'_> {
    fn at(&self) -> At {
        self.at
    }

    fn same(&self, kept: &TemplateBinding) -> bool {
        kept.same_as(self)
    }

    fn keep(self) -> TemplateBinding {
        TemplateBinding::make(self)
    }
}

impl Fact for Call {
    const LIST: u8 = 0;

    fn at(&self) -> At {
        self.at
    }

    fn same(&self, o: &Self) -> bool {
        self.usr == o.usr
            && self.dynamic == o.dynamic
            && self.inferred == o.inferred
            && self.recv_slot == o.recv_slot
            && self.pending == o.pending
            && self.external == o.external
    }

    fn meet(&mut self, o: &Self) {
        parse::intersect_guards(&mut self.cond, &o.cond);
    }

    fn parts(g: &mut Gather, i: usize) -> Parts<'_, Self> {
        (
            &mut g.merged[i].calls,
            &mut g.fact_flags[i],
            &mut g.kept_calls,
            &mut g.witnesses,
            &g.groups,
        )
    }
}

impl Fact for ImplicitDtor {
    const LIST: u8 = 1;

    fn at(&self) -> At {
        self.at
    }

    fn same(&self, o: &Self) -> bool {
        self.usr == o.usr
            && self.base_cleanup == o.base_cleanup
            && self.dynamic == o.dynamic
            && self.recv_slot == o.recv_slot
    }

    fn parts(g: &mut Gather, i: usize) -> Parts<'_, Self> {
        (
            &mut g.merged[i].implicit_dtors,
            &mut g.fact_flags[i],
            &mut g.kept_dtors,
            &mut g.witnesses,
            &g.groups,
        )
    }
}

impl Fact for TemplateBinding {
    const LIST: u8 = 2;

    fn at(&self) -> At {
        self.at
    }

    fn same(&self, o: &Self) -> bool {
        self.callee_usr == o.callee_usr
            && self.binding_key == o.binding_key
            && self.targets == o.targets
            && self.steps == o.steps
    }

    fn parts(g: &mut Gather, i: usize) -> Parts<'_, Self> {
        (
            &mut g.merged[i].template_bindings,
            &mut g.fact_flags[i],
            &mut g.kept_bindings,
            &mut g.witnesses,
            &g.groups,
        )
    }
}

/// A field of a function whose value is its first clean unit's, else the first one a unit gives
/// (`decl_site`, `access`; the clean unit's is in its definition): the first value of the units
/// before that one, and after, so that runs of units merge to what one run gives (M3-D).
#[derive(Debug, Default, Serialize, Deserialize)]
struct FirstOf<T> {
    before: Option<T>,
    after: Option<T>,
}

impl<T> FirstOf<T> {
    /// Takes the units after these: `r` and `r_def` are theirs, `r_clean` whether one is clean;
    /// `def` is the value here, and `had_clean` whether one of these is clean.
    fn merge(
        &mut self,
        def: &mut Option<T>,
        had_clean: bool,
        r: Self,
        r_def: Option<T>,
        r_clean: bool,
    ) {
        if had_clean {
            // the first a unit gives counts only while none of these gave one
            if def.is_none() && self.before.is_none() && self.after.is_none() {
                self.after = if r_clean {
                    r.before.or(r_def).or(r.after)
                } else {
                    r_def
                };
            }
        } else if r_clean {
            self.before = def.take().or(r.before);
            *def = r_def;
            self.after = r.after;
        } else if def.is_none() {
            *def = r_def;
        }
    }

    fn is_empty(&self) -> bool {
        self.before.is_none() && self.after.is_none()
    }

    /// Whether [`Self::merge`] keeps a value the next unit gives, `clean` or not.
    fn wants(&self, def: Option<&T>, had_clean: bool, clean: bool) -> bool {
        match (had_clean, clean) {
            (true, _) => def.is_none() && self.is_empty(),
            (false, true) => true,
            (false, false) => def.is_none(),
        }
    }

    /// The first clean unit's value, else the first one a unit gives.
    fn value(self, def: Option<T>) -> Option<T> {
        def.or(self.before).or(self.after)
    }
}

/// The [`FirstOf`] a function's `decl_site` and `access`.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Firsts {
    decl_site: FirstOf<(String, u32, u32)>,
    access: FirstOf<String>,
}

impl Firsts {
    fn is_empty(&self) -> bool {
        self.decl_site.is_empty() && self.access.is_empty()
    }

    /// Gives definition `d` the values of the units it merges.
    pub(crate) fn settle(self, d: &mut MergedDef) {
        let cur_decl = d.meta.as_deref_mut().and_then(|m| m.decl_site.take());
        let cur_access = d.meta.as_deref_mut().and_then(|m| m.access.take());
        let decl = self.decl_site.value(cur_decl);
        let access = self.access.value(cur_access);
        if decl.is_some() || access.is_some() {
            let m = d.meta_mut();
            m.decl_site = decl;
            m.access = access;
        }
        d.prune_empty_meta();
    }
}

/// Adds to `existing` what it lacks of `incoming`, each once.
pub(super) fn extend_unique<T: PartialEq>(existing: &mut Vec<T>, incoming: Vec<T>) {
    if incoming == *existing {
        return;
    }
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
    /// What [`Self::merge_metadata`] takes of `d`, a definition of the next unit (`clean` or
    /// not): what this one has already is left out, so that no string of it is copied.
    fn news(&self, firsts: &Firsts, d: DefRef, clean: bool) -> Def {
        let (def, meta) = (&self.def, self.def.meta.as_deref());
        // the first clean unit's names replace those of the others
        let replaces = clean && !self.has_clean;
        let name = |s: &str| if replaces { s.into() } else { String::new() };
        let decl_site = (firsts.decl_site).wants(
            meta.and_then(|m| m.decl_site.as_ref()),
            self.has_clean,
            clean,
        );
        let access =
            (firsts.access).wants(meta.and_then(|m| m.access.as_ref()), self.has_clean, clean);
        let sem_hash = d.sem_hash.filter(|h| {
            if clean {
                !self.clean_sem_hashes.has(h)
            } else {
                self.clean_sem_hashes.is_empty() && !self.all_sem_hashes.has(h)
            }
        });
        Def {
            usr: String::new(),
            kind: d.kind,
            template: d.template,
            scope: Stored::make(if replaces { d.scope } else { Vec::new() }),
            namespaces: d.namespaces,
            name: name(d.name),
            params: name(d.params),
            file: String::new(),
            start: d.start,
            end: d.end,
            body_line: d.body_line,
            internal: d.internal,
            comment: Stored::make(d.comment.filter(|_| replaces)),
            overrides: Vec::new(),
            calls: Vec::new(),
            implicit_dtors: Vec::new(),
            dead_dtors: make_new(&def.dead_dtors, d.dead_dtors),
            template_bindings: Vec::new(),
            qualifiers: make_new(meta.map_or(&[], |m| &m.qualifiers), d.qualifiers),
            access: Stored::make(d.access.filter(|_| access)),
            decl_site: Stored::make(d.decl_site.filter(|_| decl_site)),
            override_refs: make_new(meta.map_or(&[], |m| &m.override_refs), d.override_refs),
            unresolved_at: d.unresolved_at,
            external_at: d.external_at,
            cond_at: match def.cond_at.same_as(&d.cond_at) {
                true => Vec::new(),
                false => Stored::make(d.cond_at),
            },
            refs: Vec::new(),
            sem_hash: Stored::make(sem_hash),
            sem_lines: d.sem_lines,
        }
    }

    /// Merges unit `ui`'s definition `d` of the function: what is taken of `d` is left empty,
    /// or holds the value it replaced.
    fn merge_metadata(&mut self, firsts: &mut Firsts, d: &mut Def, ui: usize, unit_bad: &[bool]) {
        let incoming_clean = !unit_bad[ui];
        self.merge_external(&d.external_at, ui);
        self.units.push(ui);
        let refs = std::mem::take(&mut d.refs);
        let sem_hash = d.sem_hash.take();
        let had_clean = self.has_clean;
        if incoming_clean && !had_clean {
            let def = &mut self.def;
            def.kind = d.kind;
            def.template = d.template;
            std::mem::swap(&mut def.scope, &mut d.scope);
            def.namespaces = d.namespaces;
            std::mem::swap(&mut def.name, &mut d.name);
            std::mem::swap(&mut def.params, &mut d.params);
            def.start = d.start;
            def.end = d.end;
            def.body_line = d.body_line;
            def.internal = d.internal;
            if d.comment.is_some() || def.meta.is_some() {
                std::mem::swap(&mut def.meta_mut().comment, &mut d.comment);
            }
        }
        self.merge_first_fields(
            firsts,
            had_clean,
            d.decl_site.take(),
            d.access.take(),
            Firsts::default(),
            incoming_clean,
        );
        self.has_clean |= incoming_clean;
        self.merge_lists_parts(
            std::mem::take(&mut d.dead_dtors),
            std::mem::take(&mut d.qualifiers),
            std::mem::take(&mut d.override_refs),
            std::mem::take(&mut d.unresolved_at),
            std::mem::take(&mut d.cond_at),
            d.sem_lines,
        );
        self.def.prune_empty_meta();
        self.merge_refs(refs, sem_hash, incoming_clean);
    }

    /// Takes `r`, this function as the units after these merged it (M3-D), as
    /// [`Self::merge_metadata`] takes their definitions one at a time; `firsts` and `r_firsts` are
    /// the two's [`Firsts`]. What is taken of `r` is left empty, or holds the value it replaced.
    fn merge_run(&mut self, firsts: &mut Firsts, r: &mut Merged, r_firsts: Firsts) {
        self.merge_external_run(std::mem::take(&mut r.external_at), &r.units);
        self.units.extend_from_slice(&r.units);
        let d = &mut r.def;
        let had_clean = self.has_clean;
        if r.has_clean && !had_clean {
            let def = &mut self.def;
            def.kind = d.kind;
            def.template = d.template;
            std::mem::swap(&mut def.scope, &mut d.scope);
            def.namespaces = d.namespaces;
            std::mem::swap(&mut def.name, &mut d.name);
            std::mem::swap(&mut def.params, &mut d.params);
            def.start = d.start;
            def.end = d.end;
            def.body_line = d.body_line;
            def.internal = d.internal;
            let r_comment = d.meta.as_deref_mut().and_then(|m| m.comment.take());
            if r_comment.is_some() || def.meta.is_some() {
                let prev = std::mem::replace(&mut def.meta_mut().comment, r_comment);
                if let Some(m) = d.meta.as_deref_mut() {
                    m.comment = prev;
                }
            }
        }
        let (decl_site, access, qualifiers, override_refs) = match d.meta.as_deref_mut() {
            Some(m) => (
                m.decl_site.take(),
                m.access.take(),
                std::mem::take(&mut m.qualifiers),
                std::mem::take(&mut m.override_refs),
            ),
            None => (None, None, Vec::new(), Vec::new()),
        };
        self.merge_first_fields(firsts, had_clean, decl_site, access, r_firsts, r.has_clean);
        self.has_clean |= r.has_clean;
        self.merge_lists_parts(
            std::mem::take(&mut d.dead_dtors),
            qualifiers,
            override_refs,
            std::mem::take(&mut d.unresolved_at),
            std::mem::take(&mut d.cond_at),
            d.sem_lines,
        );
        self.def.prune_empty_meta();
        if r.refs != self.refs {
            self.merge_ref_list(r.refs.iter().copied());
        }
        let clean = std::mem::take(&mut r.clean_sem_hashes);
        self.merge_sem_hashes(clean, std::mem::take(&mut r.all_sem_hashes));
    }

    /// Takes the hashes clean units after these gave, and those of the others: they count only
    /// while no clean one gave any.
    fn merge_sem_hashes(&mut self, clean: SemHashes, all: SemHashes) {
        self.clean_sem_hashes.add_all(clean);
        if self.clean_sem_hashes.is_empty() {
            self.all_sem_hashes.add_all(all);
        } else {
            self.all_sem_hashes = SemHashes::default();
        }
    }

    fn merge_first_fields(
        &mut self,
        firsts: &mut Firsts,
        had_clean: bool,
        decl_site: Option<(String, u32, u32)>,
        access: Option<String>,
        r: Firsts,
        r_clean: bool,
    ) {
        if decl_site.is_some()
            || r.decl_site.before.is_some()
            || r.decl_site.after.is_some()
            || self.def.meta.is_some()
        {
            (firsts.decl_site).merge(
                &mut self.def.meta_mut().decl_site,
                had_clean,
                r.decl_site,
                decl_site,
                r_clean,
            );
        }
        if access.is_some()
            || r.access.before.is_some()
            || r.access.after.is_some()
            || self.def.meta.is_some()
        {
            (firsts.access).merge(
                &mut self.def.meta_mut().access,
                had_clean,
                r.access,
                access,
                r_clean,
            );
        }
    }

    /// Takes the lists of a definition of the units after these, that keep each value once.
    fn merge_lists_parts(
        &mut self,
        dead_dtors: Vec<String>,
        qualifiers: Vec<String>,
        override_refs: Vec<(String, String)>,
        unresolved_at: Vec<At>,
        cond_at: Vec<(At, Vec<String>)>,
        sem_lines: Option<u32>,
    ) {
        extend_unique(&mut self.def.dead_dtors, dead_dtors);
        if !qualifiers.is_empty() {
            extend_unique(&mut self.def.meta_mut().qualifiers, qualifiers);
        }
        if !override_refs.is_empty() {
            extend_unique(&mut self.def.meta_mut().override_refs, override_refs);
        }
        extend_unique(&mut self.def.unresolved_at, unresolved_at);
        // the same places and guards again settle to themselves
        if !cond_at.is_empty() && cond_at != self.def.cond_at {
            // both are sorted by place: the stable sort merges the two runs, and an unguarded
            // place (`[]`) clears the guards the other shows
            self.def.cond_at.extend(cond_at);
            self.def.cond_at = parse::settle_guards(std::mem::take(&mut self.def.cond_at));
        }
        self.def.sem_lines = self.def.sem_lines.max(sem_lines);
    }

    /// Unit `ui`'s places of calls outside, `incoming` (sorted, each once), before `ui` joins
    /// `units`: a place every unit so far showed and `ui` does not is no longer all of them.
    fn merge_external(&mut self, incoming: &[At], ui: usize) {
        let units = &self.units;
        self.external_at.merge(
            incoming.iter().map(|&at| (at, ())),
            |here, shown| match (here, shown) {
                (SeenUnits::All, Some(())) | (SeenUnits::Subset(_), None) => {}
                (here @ SeenUnits::All, None) => *here = SeenUnits::Subset(bits_of(units)),
                (SeenUnits::Subset(bits), Some(())) => add_group(bits, ui),
            },
            |()| SeenUnits::Subset(bits_of(&[ui])),
        );
    }

    /// Takes `r`, the places of calls outside that the units after these show, `r_units`, before
    /// they join `units`: a place all of both show stays all of them.
    fn merge_external_run(&mut self, r: OutsideAt, r_units: &[usize]) {
        let bits = |seen: SeenUnits, units: &[usize]| match seen {
            SeenUnits::All => bits_of(units),
            SeenUnits::Subset(bits) => bits,
        };
        let units = &self.units;
        self.external_at.merge(
            r.0,
            |here, seen| {
                if *here == SeenUnits::All && seen == Some(SeenUnits::All) {
                    return;
                }
                let mut all = bits(std::mem::replace(here, SeenUnits::All), units);
                if let Some(seen) = seen {
                    or_bits(&mut all, &bits(seen, r_units));
                }
                *here = SeenUnits::Subset(all);
            },
            |seen| SeenUnits::Subset(bits(seen, r_units)),
        );
    }

    fn merge_refs(
        &mut self,
        refs: Vec<parse::RawRefUse>,
        sem_hash: Option<String>,
        incoming_clean: bool,
    ) {
        self.merge_ref_list(refs.into_iter().map(|r| (r.sym, r.line, r.access)));
        let hash = SemHashes {
            first: sem_hash,
            more: None,
        };
        if incoming_clean {
            self.merge_sem_hashes(hash, SemHashes::default());
        } else {
            self.merge_sem_hashes(SemHashes::default(), hash);
        }
    }

    /// Takes references `(symbol, line, access)`.
    pub(super) fn merge_ref_list(&mut self, refs: impl Iterator<Item = (u32, u32, u8)>) {
        // a reference kept before takes the access in place; only new ones are sorted in
        let kept = self.refs.len();
        if kept == 0 {
            self.refs.reserve_exact(refs.size_hint().0);
        }
        for (sym, line, access) in refs {
            match self.refs[..kept].binary_search_by_key(&(sym, line), |r| (r.0, r.1)) {
                Ok(k) => self.refs[k].2 |= access,
                Err(_) => self.refs.push((sym, line, access)),
            }
        }
        if self.refs.len() > kept {
            self.settle_refs();
        }
    }

    /// Sorts the references by (symbol, line), each once.
    fn settle_refs(&mut self) {
        self.refs.sort_unstable_by_key(|r| (r.0, r.1));
        self.refs.dedup_by(|r, kept| {
            let same = (r.0, r.1) == (kept.0, kept.1);
            if same {
                kept.2 |= r.2;
            }
            same
        });
    }
}
