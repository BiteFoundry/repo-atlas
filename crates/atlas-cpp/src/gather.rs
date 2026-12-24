use crate::cache::GatheredTu;
use crate::indirect::{Flow, Val};
use crate::member_ptr::Fact;
use crate::merge::{Firsts, extend_unique};
use crate::parse::{Def, Sites, Tu};
use crate::report::{CoverageScope, Diagnostics, ERRORS_KEPT};
use crate::shard_gather::ShardGatherDisk;
use crate::tcl_bridge::RawWrapper;
use crate::tests_api::Decl;
use crate::{BuildReport, Merged, parse};
use anyhow::Context;
use atlas_model::fx::{FxHashMap, FxIndexMap};
use std::collections::HashSet;
use std::time::{Duration, Instant};

pub(crate) mod stream;

/// The unit's failure and error lines in the report's counts.
pub(super) fn count_failures(report: &mut BuildReport, tu: &Tu) {
    count_failures_fields(
        report,
        &tu.file,
        tu.failed.as_deref(),
        tu.error_count,
        &tu.errors,
        &tu.error_categories,
    );
}

/// [`count_failures`] of a unit's fields, for a caller that holds them without the unit.
pub(super) fn count_failures_fields(
    report: &mut BuildReport,
    file: &str,
    failed: Option<&str>,
    error_count: usize,
    errors: &[String],
    error_categories: &parse::ErrorCategories,
) {
    if let Some(f) = failed {
        report.failed_units.push(format!("{file}: {f}"));
    }
    if error_count > 0 {
        report.units_with_errors += 1;
        for e in errors {
            if report.errors.len() < ERRORS_KEPT {
                report.errors.push(format!("{file}: {e}"));
            }
        }
    }
    report.error_categories.add(error_categories);
}

/// The units' results as they come, one at a time in the units' order (17-12): what the report
/// counts of each, its definitions merged into the functions so far, and the rest of the result,
/// kept for the steps that read every unit's facts (tests, CLI, HTTP, indirect edges). The units
/// are not all held whole at once: a header function read by hundreds of units is kept once as
/// soon as each unit comes, and the copies are let go with their unit.
#[derive(Default)]
pub(super) struct Gather {
    coverage: Option<CoverageScope>,
    /// `--diagnostics-out`: what the units so far have in it
    pub(super) diagnostics: Option<Diagnostics>,
    /// the failed units and the error lines of the report
    pub(super) report: BuildReport,
    /// the call sites' counts (their places are in `unresolved_at`)
    pub(super) sites: Sites,
    /// the unresolved calls' places, each once, in the order first seen (C3-3), and how many
    /// unresolved calls each stands for across the units
    pub(super) unresolved_at: FxIndexMap<String, usize>,
    /// definitions merged by (USR, file, line): one function seen by several units is one, and
    /// two programs' functions of the same name (each `main`) stay two
    pub(super) merged: Vec<Merged>,
    /// hash of a USR → the functions of it, or of another of that hash: (primary-file variant unit,
    /// merged index)
    pub(super) by_key: ByKey,
    /// merged index → how its calls, implicit destructors and template bindings are looked up
    /// (`merge_facts`)
    pub(super) fact_flags: Vec<u8>,
    /// C3-3: (merged index, position) → the kept calls there (indices into its `calls`), of a
    /// function with many out of order that a second unit defines. A header function read by
    /// hundreds of units brings its calls from each; looking them up in the kept list was quadratic
    /// in a large C++ repository
    pub(super) kept_calls: Kept,
    /// the same of the implicit destructors (indices into `implicit_dtors`)
    pub(super) kept_dtors: Kept,
    /// the same of the template bindings (indices into `template_bindings`)
    pub(super) kept_bindings: Kept,
    /// virtual method → the methods it overrides directly, and the groups of the units that declare
    /// or define it
    bases: FxHashMap<String, (Vec<String>, Vec<u64>)>,
    /// each unit's result without its definitions, virtual methods, error lines, unresolved
    /// places and what only parsing and the cache read, and without the facts that repeat
    /// earlier ones (`Gather::add`)
    pub(super) tus: Vec<Tu>,
    /// unit → whether parsing failed, emitted error diagnostics, or missed an `#include` (A6)
    pub(super) unit_bad: Vec<bool>,
    /// unit → owning targets
    pub(super) unit_owners: Vec<Vec<usize>>,
    /// unit → group: the units the same targets compile, all tests or all not (C-1)
    pub(super) groups: Vec<usize>,
    /// source files compiled as multiple distinct units: primary-file definitions stay per-unit
    pub(super) multi_variant_files: HashSet<String>,
    /// (merged index, list, place) → the groups of the units that showed a kept call (0),
    /// implicit destructor (1) or template binding (2), once one of another group than the
    /// first showed it: a test unit may come first (`production_first`)
    pub(super) witnesses: Witnesses,
    /// the facts kept so far that `Gather::add` drops repeats of
    seen_word_calls: Seen,
    seen_call_facts: Seen,
    seen_classes: Seen,
    seen_regs: Seen,
    seen_macro_vars: Seen,
    seen_signals: Seen,
    seen_assigns: Seen,
    seen_wrappers: Seen,
    seen_wrapper_calls: Seen,
    seen_decls: Seen,
    seen_flows: Seen,
    seen_poly_flows: Seen,
    /// what the units so far say of each virtual method
    seen_methods: SeenEntries,
    /// what the units so far say of each caller's bindings (`poly.bindings`)
    seen_bindings: SeenEntries,
    /// what the units so far say of the classes each function makes (`poly.makers`)
    seen_makers: SeenEntries,
    /// what the units so far say of each class: what it holds, its bases, the virtual ones, and
    /// the template it specializes
    seen_contains: SeenEntries,
    seen_bases: SeenEntries,
    seen_virtual_bases: SeenEntries,
    seen_specs: SeenEntries,
    /// the units whose repeats of a kept fact were dropped, for [`give_back`]
    shown: Shown,
    /// the definitions merged into one kept before, to be freed
    pub(super) drops: Drops,
    /// Deduplicated global repository non-call symbol table across all gathered TUs (C1).
    pub(super) ref_symbols: Vec<parse::RawRefSymbol>,
    /// hash of a `symbol` (Clang USR or `macro:<file>:<line>:<name>`) -> indices into `ref_symbols`.
    ref_sym_by_key: FxHashMap<u64, OneOrMany<u32>>,
    /// merged index → its [`Firsts`], where it has any: what its `decl_site` and `access` need
    /// besides their values for runs of units to merge (M3-D)
    pub(super) firsts: FxHashMap<u32, Firsts>,
    /// the CMake File API gives the targets ([`Gather::with_file_api`])
    file_api: bool,
    /// the first unit's index: the units from there on are gathered here ([`Gather::starting_at`])
    first: usize,
}

/// What `assemble` reads of [`Gather`] ([`Gather::into_parts`]); the fields mean the same.
pub(super) struct Gathered {
    pub(super) report: BuildReport,
    pub(super) sites: Sites,
    pub(super) unresolved_at: FxIndexMap<String, usize>,
    pub(super) merged: Vec<Merged>,
    pub(super) bases: FxHashMap<String, Vec<String>>,
    pub(super) tus: Vec<Tu>,
    pub(super) unit_bad: Vec<bool>,
    pub(super) unit_owners: Vec<Vec<usize>>,
    pub(super) groups: Vec<usize>,
    pub(super) witnesses: Witnesses,
    pub(super) base_groups: FxHashMap<String, Vec<u64>>,
    pub(super) ref_symbols: Vec<parse::RawRefSymbol>,
}

/// [`Gather::by_key`]
type ByKey = FxHashMap<u64, OneOrMany<(Option<u32>, u32)>>;

/// (merged index, position) → the kept facts there, indices into the function's list of them.
pub(super) type Kept = FxHashMap<(u32, parse::At), OneOrMany<u32>>;

/// Facts kept from the units so far, by (group, hash): (unit, place in its kept list).
type Seen = FxHashMap<(Option<usize>, u64), OneOrMany<(usize, usize)>>;

/// Entries of a map by function or class (`poly.methods`, `poly.bindings`, `poly.contains`) kept
/// from the units so far, by the hash of its USR.
type SeenEntries = FxHashMap<u64, SeenEntry>;

/// An entry of such a map. The methods' readers take the last unit's value: only while every unit
/// gave the same one is a repeat dropped.
#[derive(Default)]
struct SeenEntry {
    /// (group, the unit of it that keeps the entry)
    kept: OneOrMany<(Option<usize>, usize)>,
    mixed: bool,
}

impl SeenEntry {
    /// The unit that keeps the entry unit `ui` of `group` shows: an earlier one of the group whose
    /// entry `stands` for it, while each unit's was the `same`, or `ui` itself.
    fn keeper(
        &mut self,
        (ui, group): (usize, Option<usize>),
        same: impl FnOnce(usize) -> bool,
        stands: impl Fn(usize) -> bool,
    ) -> usize {
        if !self.mixed
            && let Some(&(_, u)) = self.kept.first()
        {
            // another function of the same hash is not found there, and counts as mixed
            self.mixed = !same(u);
        }
        if self.mixed {
            return ui;
        }
        let first = (self.kept.iter())
            .find(|k| k.0 == group && stands(k.1))
            .map(|k| k.1);
        first.unwrap_or_else(|| {
            self.kept.push((group, ui));
            ui
        })
    }
}

/// (list, unit, place in its kept list; a map entry's is its USR's hash) → the units (bits) whose
/// repeats of the fact there were dropped.
pub(super) type Shown = FxHashMap<(u8, usize, u64), Vec<u64>>;

/// The lists in [`Shown`]'s keys.
const DECLS: u8 = 0;
const FLOWS: u8 = 1;
const METHODS: u8 = 2;
const POLY_FLOWS: u8 = 3;
const BINDINGS: u8 = 4;
const CONTAINS: u8 = 5;
const BASES: u8 = 6;
const VIRTUAL_BASES: u8 = 7;
const SPECS: u8 = 8;
const MAKERS: u8 = 9;

/// Notes in `shown` that unit `ui`'s fact at `from` is the one kept at `to` (unit, place): itself,
/// or one it repeats. `before` is the `shown` of the run of units `ui` was gathered in.
fn note_shown(
    (shown, before): (&mut Shown, &mut Shown),
    list: u8,
    (ui, from): (usize, u64),
    to: (usize, u64),
) {
    let bits = if before.is_empty() {
        None
    } else {
        before.remove(&(list, ui, from))
    };
    if to.0 == ui && bits.is_none() {
        return;
    }
    let all = shown.entry((list, to.0, to.1)).or_default();
    if let Some(bits) = bits {
        or_bits(all, &bits);
    }
    if to.0 != ui {
        add_group(all, ui);
    }
}

/// The values under one key, mostly one: that one is held without a list.
#[derive(Debug)]
pub(super) enum OneOrMany<T> {
    One(T),
    Many(Vec<T>),
}

impl<T> Default for OneOrMany<T> {
    fn default() -> Self {
        Self::Many(Vec::new())
    }
}

impl<T> OneOrMany<T> {
    pub(super) fn push(&mut self, x: T) {
        *self = match std::mem::take(self) {
            Self::Many(v) if v.is_empty() => Self::One(x),
            Self::One(first) => Self::Many(vec![first, x]),
            Self::Many(mut v) => {
                v.push(x);
                Self::Many(v)
            }
        };
    }
}

impl<T> std::ops::Deref for OneOrMany<T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        match self {
            Self::One(x) => std::slice::from_ref(x),
            Self::Many(v) => v,
        }
    }
}

#[allow(dead_code, clippy::large_enum_variant)]
enum DropItem {
    Def(Def),
    Merged(Merged),
}

/// Definitions merged into one kept before, freed on another thread so that the units' merge
/// does not wait on it: a batch at a time, at most one waiting, so what waits stays small.
#[derive(Default)]
pub(super) struct Drops {
    batch: Vec<DropItem>,
    freeing: Option<Freeing>,
}

/// The thread that frees the batches it is sent, and the emptied lists it gives back.
struct Freeing {
    to: std::sync::mpsc::SyncSender<Vec<DropItem>>,
    emptied: std::sync::mpsc::Receiver<Vec<DropItem>>,
    thread: std::thread::JoinHandle<()>,
}

impl Drops {
    const BATCH: usize = 256;

    pub(super) fn push(&mut self, d: Def) {
        self.push_item(DropItem::Def(d));
    }

    pub(super) fn push_merged(&mut self, m: Merged) {
        self.push_item(DropItem::Merged(m));
    }

    fn push_item(&mut self, item: DropItem) {
        self.batch.push(item);
        if self.batch.len() >= Self::BATCH {
            let freeing = self.freeing.get_or_insert_with(|| {
                let (to, from) = std::sync::mpsc::sync_channel::<Vec<DropItem>>(1);
                let (back, emptied) = std::sync::mpsc::channel();
                let thread = std::thread::spawn(move || {
                    for mut batch in from {
                        batch.clear();
                        let _ = back.send(batch);
                    }
                });
                Freeing {
                    to,
                    emptied,
                    thread,
                }
            });
            // a list emptied before takes the next batch: a few go round
            let next =
                (freeing.emptied.try_recv()).unwrap_or_else(|_| Vec::with_capacity(Self::BATCH));
            // a thread gone frees the batch here
            let _ = freeing.to.send(std::mem::replace(&mut self.batch, next));
        }
    }

    /// Frees the rest and waits until all is freed.
    fn finish(mut self) {
        self.batch = Vec::new();
        if let Some(Freeing { to, thread, .. }) = self.freeing.take() {
            drop(to);
            thread
                .join()
                .unwrap_or_else(|e| std::panic::resume_unwind(e));
        }
    }
}

pub(super) type Witnesses = atlas_model::fx::FxHashMap<(usize, u8, usize), Vec<u64>>;

/// Group `g` in bit set `bits`.
pub(crate) fn add_group(bits: &mut Vec<u64>, g: usize) {
    if bits.len() <= g / 64 {
        bits.resize(g / 64 + 1, 0);
    }
    bits[g / 64] |= 1 << (g % 64);
}

pub(crate) fn has_group(bits: &[u64], g: usize) -> bool {
    bits.get(g / 64).is_some_and(|w| w >> (g % 64) & 1 == 1)
}

/// The members of bit set `bits`, in order.
pub(super) fn members(bits: &[u64]) -> impl Iterator<Item = usize> {
    bits.iter().enumerate().flat_map(|(w, &word)| {
        std::iter::successors(Some(word), |b| (*b != 0).then(|| b & (b - 1)))
            .take_while(|&b| b != 0)
            .map(move |b| w * 64 + b.trailing_zeros() as usize)
    })
}

/// The groups of bit set `more` in bit set `bits`.
pub(crate) fn or_bits(bits: &mut Vec<u64>, more: &[u64]) {
    if bits.len() < more.len() {
        bits.resize(more.len(), 0);
    }
    for (w, m) in bits.iter_mut().zip(more) {
        *w |= m;
    }
}

/// Unit `ui` showed again the fact at `key`, which unit `first` showed first.
pub(super) fn witness(
    w: &mut Witnesses,
    groups: &[usize],
    key: (usize, u8, usize),
    first: usize,
    ui: usize,
) {
    if groups[first] != groups[ui] {
        let bits = w.entry(key).or_default();
        add_group(bits, groups[first]);
        add_group(bits, groups[ui]);
    }
}

/// A hash of `x` that finds the facts it may equal (the same in every run).
pub(super) fn hash_of(x: &impl std::hash::Hash) -> u64 {
    use std::hash::Hasher;
    let mut h = atlas_model::fx::FxHasher::default();
    x.hash(&mut h);
    h.finish()
}

/// `list`, unit `ui`'s facts, without those equal to one kept before (from an earlier unit, or
/// earlier in `list`) in the same `group`; `kept` gives an earlier unit's kept list. The hash
/// only finds the candidates: a fact is dropped only when it is equal to one.
fn keep_new<'a, T: PartialEq + 'a>(
    list: Vec<T>,
    ui: usize,
    group: Option<usize>,
    seen: &mut Seen,
    hash: impl Fn(&T) -> u64,
    kept: impl Fn(usize) -> &'a [T],
) -> Vec<T> {
    keep_new_by(list, (ui, group), seen, hash, |_, a, b| a == b, kept)
}

/// [`keep_new`] with `same` for equality: it is given the kept fact's unit, that fact and the new.
fn keep_new_by<'a, T: 'a>(
    list: Vec<T>,
    (ui, group): (usize, Option<usize>),
    seen: &mut Seen,
    hash: impl Fn(&T) -> u64,
    same: impl Fn(usize, &T, &T) -> bool,
    kept: impl Fn(usize) -> &'a [T],
) -> Vec<T> {
    let key = |x: &T| Some((group, hash(x)));
    keep_new_at(list, ui, seen, key, same, kept, |_, _, _| {})
}

/// [`keep_new_by`] where `key` gives each fact, in order, its group and hash, or none to keep it
/// whatever came before; `placed` takes each fact, its place in `list`, and the (unit, place) of the
/// kept one it is.
fn keep_new_at<'a, T: 'a>(
    mut list: Vec<T>,
    ui: usize,
    seen: &mut Seen,
    mut key: impl FnMut(&T) -> Option<(Option<usize>, u64)>,
    same: impl Fn(usize, &T, &T) -> bool,
    kept: impl Fn(usize) -> &'a [T],
    mut placed: impl FnMut(&T, usize, (usize, usize)),
) -> Vec<T> {
    // the first `n` are the kept ones: most lists are mostly repeats, and need no second list
    let mut n = 0;
    for k in 0..list.len() {
        let x = &list[k];
        if let Some(key) = key(x) {
            let places = seen.entry(key).or_default();
            let first = places.iter().find(|&&(u, p)| {
                let one = if u == ui { &list[p] } else { &kept(u)[p] };
                same(u, one, x)
            });
            if let Some(&at) = first {
                placed(x, k, at);
                continue;
            }
            places.push((ui, n));
        }
        placed(x, k, (ui, n));
        list.swap(n, k);
        n += 1;
    }
    list.truncate(n);
    list.shrink_to_fit();
    list
}

/// Drops the entries of `map`, unit `ui`'s, that repeat the one an earlier unit of the same `group`
/// keeps ([`SeenEntry`]) and that `stands` for it; `kept` gives an earlier unit's map.
fn drop_entry_repeats<'a, V: PartialEq + 'a>(
    map: &mut FxHashMap<String, V>,
    (ui, group): (usize, Option<usize>),
    seen: &mut SeenEntries,
    stands: impl Fn(&str, usize) -> bool,
    kept: impl Fn(usize) -> Option<&'a FxHashMap<String, V>>,
    mut placed: impl FnMut(u64, usize),
) {
    map.retain(|usr, v| {
        let hash = hash_of(usr);
        let same = |u: usize| kept(u).and_then(|m| m.get(usr)) == Some(&*v);
        let keeper = (seen.entry(hash).or_default()).keeper((ui, group), same, |u| stands(usr, u));
        placed(hash, keeper);
        keeper == ui
    });
    map.shrink_to_fit();
}

/// Drops the `owners` none of `ids`, all the indices into them, names (the owners of dropped
/// repeats), and renumbers `ids`.
fn drop_unused_owners<T>(owners: &mut Vec<T>, ids: Vec<&mut u32>) {
    if ids.is_empty() {
        *owners = Vec::new();
        return;
    }
    let mut to = vec![None; owners.len()];
    for id in &ids {
        to[**id as usize] = Some(0);
    }
    let mut n = 0;
    let mut slots = to.iter_mut();
    owners.retain(|_| {
        let slot = slots.next().and_then(Option::as_mut);
        slot.map(|s| (*s, n) = (n, n + 1)).is_some()
    });
    owners.shrink_to_fit();
    for id in ids {
        *id = to[*id as usize].expect("a used owner");
    }
}

/// Whether a declaration of visibility `vis` counts for the units that show it (`indirect`'s
/// bindings), not only once for them all.
fn exported(vis: Option<&str>) -> bool {
    matches!(vis, Some("default" | "dllexport"))
}

/// Whether units `u` and `ui`, the last one merged, define function `usr` in the same places, or
/// neither does.
fn same_definitions(merged: &[Merged], by_key: &ByKey, usr: &str, u: usize, ui: usize) -> bool {
    let same_hash = by_key.get(&hash_of(&usr));
    (same_hash.iter().flat_map(|l| l.iter()))
        .map(|&(_, i)| &merged[i as usize])
        .filter(|m| m.def.usr == usr)
        .all(|m| {
            // in order: the unit that comes now is the last one or none
            let defines = |u: usize| match m.units.last() {
                Some(&last) if last <= u => last == u,
                _ => m.units.binary_search(&u).is_ok(),
            };
            defines(u) == defines(ui)
        })
}

/// The units that may turn out to be tests though others of their group are not: without the CMake
/// File API, `tests_api` takes the units that define a test's body as tests. A body is a
/// `TestBody`, or a function a registration or a macro's variable names.
fn may_be_tests(merged: &[Merged], tus: &[Tu]) -> Vec<bool> {
    let named: HashSet<&str> = (tus.iter().map(|t| &t.tests_api))
        .flat_map(|f| {
            let regs = f.regs.iter().flat_map(|r| &r.refs);
            regs.chain(f.macro_vars.iter().flat_map(|v| &v.refs))
        })
        .map(String::as_str)
        .collect();
    let mut tests = vec![false; tus.len()];
    for m in merged {
        if m.def.name == "TestBody" || named.contains(m.def.usr.as_str()) {
            m.units.iter().for_each(|&u| tests[u] = true);
        }
    }
    tests
}

/// Gives a fact kept only in a unit that may be a test back to the units it was dropped from: to
/// the first that is surely none, else to each. Production's steps skip the test units, and would
/// miss what production units show too. A flow into a field that holds a member pointer of a row
/// goes back to each unit: `member_ptr` reads it by the rows a unit's tests or production give.
/// The steps that read these lists do not depend on the place in the list. With the File API
/// (`file_api`) a unit is a test by its targets, as the others of its group are: only those flows
/// go back.
fn give_back(shown: &Shown, file_api: bool, merged: &[Merged], tus: &mut [Tu]) {
    if shown.is_empty() {
        return;
    }
    let tests = if file_api {
        vec![false; tus.len()]
    } else {
        may_be_tests(merged, tus)
    };
    let rows: HashSet<String> = (tus.iter().flat_map(|t| &t.member_ptr))
        .filter_map(|f| match f {
            Fact::Row { handlers, .. } => Some(handlers),
            Fact::Dispatch { .. } => None,
        })
        .flatten()
        .map(|(field, ..)| format!("v:{field}"))
        .collect();
    let takers = |list: u8, u: usize, place: u64, each: bool| -> Vec<usize> {
        let Some(bits) = shown.get(&(list, u, place)).filter(|_| each || tests[u]) else {
            return Vec::new();
        };
        match members(bits).find(|&x| !each && !tests[x]) {
            Some(x) => vec![x],
            None => members(bits).collect(),
        }
    };
    for u in (0..tus.len()).filter(|&u| tests[u] || !rows.is_empty()) {
        let (mut decls, mut flows, mut poly_flows) = (Vec::new(), Vec::new(), Vec::new());
        for (f, k) in tus[u].indirect.flows.iter().zip(0..) {
            let to = takers(FLOWS, u, k, rows.contains(&f.to)).into_iter();
            flows.extend(to.map(|x| (x, f.clone())));
        }
        if tests[u] {
            for (d, k) in tus[u].tests_api.decls.iter().zip(0..) {
                let to = takers(DECLS, u, k, false).into_iter();
                decls.extend(to.map(|x| (x, d.clone())));
            }
            for (f, k) in tus[u].poly.flows.iter().zip(0..) {
                let to = takers(POLY_FLOWS, u, k, false).into_iter();
                poly_flows.extend(to.map(|x| (x, f.clone())));
            }
        }
        for (x, d) in decls {
            tus[x].tests_api.decls.push(d);
        }
        for (x, f) in flows {
            tus[x].indirect.flows.push(f);
        }
        for (x, f) in poly_flows {
            tus[x].poly.flows.push(f);
        }
        if tests[u] {
            give_back_entries(tus, (METHODS, u), &takers, |t| &mut t.poly.methods);
            give_back_entries(tus, (BINDINGS, u), &takers, |t| &mut t.poly.bindings);
            give_back_entries(tus, (MAKERS, u), &takers, |t| &mut t.poly.makers);
            give_back_entries(tus, (CONTAINS, u), &takers, |t| &mut t.poly.contains);
            give_back_entries(tus, (BASES, u), &takers, |t| t.poly.classes_mut().0);
            give_back_entries(tus, (VIRTUAL_BASES, u), &takers, |t| t.poly.classes_mut().1);
            give_back_entries(tus, (SPECS, u), &takers, |t| t.poly.classes_mut().2);
        }
    }
}

/// [`give_back`] of the entries of unit `u`'s map `of`, whose list in [`Shown`] is `list`.
fn give_back_entries<V: Clone>(
    tus: &mut [Tu],
    (list, u): (u8, usize),
    takers: &impl Fn(u8, usize, u64, bool) -> Vec<usize>,
    of: impl Fn(&mut Tu) -> &mut FxHashMap<String, V>,
) {
    let mut given = Vec::new();
    for (usr, v) in of(&mut tus[u]).iter() {
        let to = takers(list, u, hash_of(usr), false).into_iter();
        given.extend(to.map(|x| (x, usr.clone(), v.clone())));
    }
    for (x, usr, v) in given {
        of(&mut tus[x]).insert(usr, v);
    }
}

/// The call sites' counts of `s` added to `sites`.
fn add_sites(sites: &mut Sites, s: &Sites) {
    sites.total += s.total;
    sites.repo += s.repo;
    sites.external += s.external;
    sites.indirect += s.indirect;
    sites.dependent += s.dependent;
    sites.unresolved += s.unresolved;
    sites.copies += s.copies;
    sites.conversions += s.conversions;
    sites.type_param += s.type_param;
}

/// What `Gather` counts in the report of `r`, units after those of `report`, added to `report`:
/// the error lines the first [`ERRORS_KEPT`] of them all.
fn merge_report(report: &mut BuildReport, r: BuildReport) {
    report.unit_coverage.extend(r.unit_coverage);
    report.failed_units.extend(r.failed_units);
    report.units_with_errors += r.units_with_errors;
    let room = ERRORS_KEPT.saturating_sub(report.errors.len());
    report.errors.extend(r.errors.into_iter().take(room));
    report.error_categories.add(&r.error_categories);
    report.refs_op_unknown += r.refs_op_unknown;
}

/// The units' results gathered as `parse` hands each to the function it is given, in the units'
/// order, on this thread; with the time that took.
pub(super) fn one_run<T>(
    mut g: Gather,
    parse: impl FnOnce(&mut dyn FnMut(usize, GatheredTu)) -> anyhow::Result<T>,
) -> anyhow::Result<(Gather, T, Duration)> {
    let mut took = Duration::ZERO;
    let mut fed = Ok(());
    let ran = parse(&mut |_, tu| {
        let t = Instant::now();
        if fed.is_ok() {
            fed = g.take(tu);
        }
        took += t.elapsed();
    })?;
    fed?;
    Ok((g, ran, took))
}

/// [`one_run`] of `n` units in `k` runs of consecutive units (M3-D): each run is gathered on a
/// thread of its own as its units come, at most one waiting, while the next ones are parsed, and
/// the runs are merged in order when `parse` ends ([`merge_runs`]); `new` makes a run's gather.
/// The time is what the gathering took after `parse` ended.
pub(super) fn in_runs<T>(
    k: usize,
    n: usize,
    new: impl Fn() -> Gather,
    parse: impl FnOnce(&mut dyn FnMut(usize, GatheredTu)) -> anyhow::Result<T>,
) -> anyhow::Result<(Gather, T, Duration)> {
    let size = n.div_ceil(k);
    std::thread::scope(|s| {
        let (mut runs, threads): (Vec<Option<_>>, Vec<_>) = (0..k)
            .map(|r| {
                let (to, from) = std::sync::mpsc::sync_channel::<GatheredTu>(1);
                let mut g = new().starting_at(r * size);
                let thread = s.spawn(move || {
                    from.into_iter().try_for_each(|tu| g.take(tu))?;
                    std::mem::take(&mut g.drops).finish();
                    if r % 2 == 1 {
                        g.release_temp();
                    }
                    anyhow::Ok(g)
                });
                (Some(to), thread)
            })
            .collect();
        // a run's thread takes its units until its sender goes, at its last unit or at the end;
        // one that failed or panicked is joined below
        let ran = parse(&mut |i, tu| {
            let r = i / size;
            if let Some(to) = &runs[r] {
                let _ = to.send(tu);
            }
            if i + 1 == ((r + 1) * size).min(n) {
                runs[r] = None;
            }
        })?;
        drop(runs);
        let t = Instant::now();
        let gathered = (threads.into_iter())
            .map(|h| h.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
            .collect::<anyhow::Result<Vec<Gather>>>()?;
        Ok((merge_runs(gathered), ran, t.elapsed()))
    })
}

/// The runs of units `runs`, in their order, as one: each two neighbours are merged at once with the
/// others, until one is left. Every second one, which the one before it takes, has let go of what
/// only its units' coming used ([`Gather::release_temp`]).
fn merge_runs(mut runs: Vec<Gather>) -> Gather {
    let merge = |(at, mut g): (usize, Gather), next: Option<Gather>| {
        if let Some(next) = next {
            g.merge_from(next);
        }
        if at % 2 == 1 {
            g.release_temp();
        }
        g
    };
    while runs.len() > 1 {
        let mut left = runs.into_iter();
        let pairs = std::iter::from_fn(|| Some((left.next()?, left.next())));
        let mut pairs = pairs.enumerate().map(|(at, (g, next))| ((at, g), next));
        runs = std::thread::scope(|s| {
            let first = pairs.next();
            let others: Vec<_> = pairs
                .map(|(g, next)| s.spawn(move || merge(g, next)))
                .collect();
            let others = (others.into_iter())
                .map(|h| h.join().unwrap_or_else(|e| std::panic::resume_unwind(e)));
            let first = first.map(|(g, next)| merge(g, next));
            first.into_iter().chain(others).collect()
        });
    }
    runs.pop().expect("at least one run")
}

impl Gather {
    pub(super) fn with_coverage(mut self, scope: Option<CoverageScope>) -> Self {
        self.coverage = scope;
        self
    }

    pub(super) fn with_diagnostics(mut self, out: Option<Diagnostics>) -> Self {
        self.diagnostics = out;
        self
    }

    /// `yes`: the CMake File API gives the targets, so that the units of a group are all tests or all
    /// not, whatever they define (`tests_api::roles`).
    pub(super) fn with_file_api(mut self, yes: bool) -> Self {
        self.file_api = yes;
        self
    }

    /// Gathers the units whose owners are `unit_owners` and groups are `groups`.
    pub(super) fn new(
        unit_owners: Vec<Vec<usize>>,
        groups: Vec<usize>,
        multi_variant_files: HashSet<String>,
    ) -> Self {
        Self {
            unit_owners,
            groups,
            multi_variant_files,
            ..Self::default()
        }
    }

    /// Gathers the units from `first` on, to be merged after those before ([`Self::merge_from`]).
    pub(super) fn starting_at(mut self, first: usize) -> Self {
        self.first = first;
        self.unit_bad = vec![false; first];
        self
    }

    /// Takes `r`, the gather of the units right after these (M3-D): the result is what these
    /// would be had `r`'s units come here one at a time.
    pub(super) fn merge_from(&mut self, r: Gather) {
        let Gather {
            report,
            sites,
            unresolved_at,
            merged,
            bases,
            tus,
            unit_bad,
            witnesses,
            drops,
            ref_symbols,
            firsts,
            first,
            mut shown,
            diagnostics,
            ..
        } = r;
        drops.finish();
        merge_report(&mut self.report, report);
        if let (Some(out), Some(next)) = (&mut self.diagnostics, diagnostics) {
            out.append(next);
        }
        add_sites(&mut self.sites, &sites);
        for (at, n) in unresolved_at {
            *self.unresolved_at.entry(at).or_default() += n;
        }
        for (usr, (overrides, groups)) in bases {
            let (all, all_groups) = self.bases.entry(usr).or_default();
            extend_unique(all, overrides);
            or_bits(all_groups, &groups);
        }
        let syms = self.intern_ref_symbols(ref_symbols);
        // a definition's key has the unit of its primary-file variant (`Gather::merge`)
        let places: Vec<(Option<usize>, Option<usize>)> = (merged.iter())
            .map(|m| {
                let u = m.units[0];
                let variant = self.variant(&m.def.file, &tus[u - first].file, u);
                (
                    variant,
                    self.find(&m.def.usr, &m.def.file, m.def.start.line, variant),
                )
            })
            .collect();
        self.reserve_merged(places.iter().filter(|(_, at)| at.is_none()).count());
        let merged = merged.into_iter().zip(places);
        self.merge_definitions(merged, firsts, witnesses, &syms);
        self.unit_bad.extend_from_slice(&unit_bad[first..]);
        for mut tu in tus {
            let ui = self.first + self.tus.len();
            self.drop_repeats(ui, &mut tu, &mut shown);
            self.tus.push(tu);
        }
        // freed before the next run is taken
        std::mem::take(&mut self.drops).finish();
    }

    /// Lets go of the lookups only the units' coming used, which [`Self::merge_from`] does not
    /// read of a run it takes.
    fn release_temp(&mut self) {
        self.by_key = Default::default();
        self.fact_flags = Default::default();
        self.kept_calls = Default::default();
        self.kept_dtors = Default::default();
        self.kept_bindings = Default::default();
        self.ref_sym_by_key = Default::default();
        self.unit_owners = Default::default();
        self.groups = Default::default();
        self.multi_variant_files = Default::default();
        self.seen_word_calls = Default::default();
        self.seen_call_facts = Default::default();
        self.seen_classes = Default::default();
        self.seen_regs = Default::default();
        self.seen_macro_vars = Default::default();
        self.seen_signals = Default::default();
        self.seen_assigns = Default::default();
        self.seen_wrappers = Default::default();
        self.seen_wrapper_calls = Default::default();
        self.seen_decls = Default::default();
        self.seen_flows = Default::default();
        self.seen_poly_flows = Default::default();
        self.seen_methods = Default::default();
        self.seen_bindings = Default::default();
        self.seen_makers = Default::default();
        self.seen_contains = Default::default();
        self.seen_bases = Default::default();
        self.seen_virtual_bases = Default::default();
        self.seen_specs = Default::default();
    }

    /// What [`Self::merge_from`] reads of this run, for a shard's file.
    pub(super) fn into_disk(mut self) -> ShardGatherDisk {
        std::mem::take(&mut self.drops).finish();
        self.release_temp();
        ShardGatherDisk {
            report: self.report.into(),
            sites: self.sites,
            unresolved_at: self.unresolved_at.into_iter().collect(),
            merged: self.merged,
            bases: self.bases,
            tus: self.tus,
            unit_bad_slice: self.unit_bad.split_off(self.first),
            witnesses: self.witnesses,
            shown: self.shown,
            ref_symbols: self.ref_symbols,
            firsts: self.firsts,
            diagnostics_lines: self.diagnostics.map_or_else(Vec::new, |d| d.lines),
        }
    }

    /// The run [`Self::into_disk`] wrote, of the units from `first` on, for [`Self::merge_from`].
    pub(super) fn from_disk(d: ShardGatherDisk, first: usize) -> Self {
        let mut unit_bad = vec![false; first];
        unit_bad.extend(d.unit_bad_slice);
        Self {
            report: d.report.into(),
            sites: d.sites,
            unresolved_at: d.unresolved_at.into_iter().collect(),
            merged: d.merged,
            bases: d.bases,
            tus: d.tus,
            unit_bad,
            witnesses: d.witnesses,
            shown: d.shown,
            ref_symbols: d.ref_symbols,
            firsts: d.firsts,
            diagnostics: Some(Diagnostics::from_bytes(d.diagnostics_lines)),
            first,
            ..Self::default()
        }
    }

    /// The parts `assemble` reads; the lookups only the units' coming used are let go here.
    pub(super) fn into_parts(self) -> Gathered {
        let Self {
            report,
            sites,
            unresolved_at,
            mut merged,
            bases,
            mut tus,
            unit_bad,
            unit_owners,
            groups,
            witnesses,
            ref_symbols,
            drops,
            firsts,
            shown,
            file_api,
            ..
        } = self;
        drops.finish();
        for (i, f) in firsts {
            f.settle(&mut merged[i as usize].def);
        }
        merged.shrink_to_fit();
        give_back(&shown, file_api, &merged, &mut tus);
        let (bases, base_groups) = (bases.into_iter())
            .map(|(usr, (overrides, groups))| ((usr.clone(), overrides), (usr, groups)))
            .unzip();
        Gathered {
            report,
            sites,
            unresolved_at,
            merged,
            bases,
            tus,
            unit_bad,
            unit_owners,
            groups,
            witnesses,
            base_groups,
            ref_symbols,
        }
    }

    /// Adds what unit `ui` says method `usr` overrides directly.
    pub(super) fn add_bases(&mut self, ui: usize, usr: &str, overrides: &[impl AsRef<str>]) {
        if overrides.is_empty() {
            return;
        }
        let (all, groups) = match self.bases.get_mut(usr) {
            Some(entry) => entry,
            None => self.bases.entry(usr.into()).or_default(),
        };
        for b in overrides.iter().map(AsRef::as_ref) {
            if !all.iter().any(|x| x == b) {
                all.push(b.into());
            }
        }
        add_group(groups, self.groups[ui]);
    }

    fn intern_ref_symbols(&mut self, syms: Vec<parse::RawRefSymbol>) -> Vec<u32> {
        (syms.into_iter())
            .map(|s| self.intern_ref_symbol(s.symbol, s.name, s.kind, (s.file, s.line), s.sig))
            .collect()
    }

    /// The index in `ref_symbols` of a symbol a unit shows, whose strings are copied, where they
    /// are not owned, only to be kept.
    fn intern_ref_symbol<S: AsRef<str> + Into<String>>(
        &mut self,
        symbol: S,
        name: S,
        kind: atlas_model::schema::RefKind,
        (file, line): (S, u32),
        sig: S,
    ) -> u32 {
        // SHA-256("") truncated to 16 hex: empty field list on a forward-declared record.
        const EMPTY_RECORD_SIG: &str = "{e3b0c44298fc1c14}";
        let key = hash_of(&symbol.as_ref());
        let same = self.ref_sym_by_key.entry(key).or_default();
        let existing = (same.iter().copied())
            .find(|&ix| self.ref_symbols[ix as usize].symbol == symbol.as_ref());
        let Some(existing) = existing else {
            let ix = self.ref_symbols.len() as u32;
            same.push(ix);
            self.ref_symbols.push(parse::RawRefSymbol {
                symbol: symbol.into(),
                name: name.into(),
                kind,
                file: file.into(),
                line,
                sig: sig.into(),
            });
            return ix;
        };
        let cur = &mut self.ref_symbols[existing as usize];
        // Pick canonical location deterministically across TU arrival orders.
        if (file.as_ref(), line) < (cur.file.as_str(), cur.line) {
            cur.file = file.into();
            cur.line = line;
        }
        // Prefer a full definition signature over an empty/forward-decl one; break ties
        // by lexicographic order so depHash is independent of TU arrival order.
        let rank = |sig: &str| -> u8 {
            if sig.is_empty() {
                2
            } else if sig.ends_with(EMPTY_RECORD_SIG) {
                1
            } else {
                0
            }
        };
        if (rank(sig.as_ref()), sig.as_ref()) < (rank(&cur.sig), cur.sig.as_str()) {
            cur.sig = sig.into();
        }
        existing
    }

    /// Takes the next unit's result, parsed now or stored.
    pub(super) fn take(&mut self, tu: GatheredTu) -> anyhow::Result<()> {
        match tu {
            GatheredTu::Tu(tu) => self.add(*tu),
            GatheredTu::Raw(raw) => {
                let ui = self.first + self.tus.len();
                self.add_raw(raw).with_context(|| {
                    format!("번역 단위 {ui}의 캐시 결과가 깨짐: 캐시를 지우고 다시 실행할 것")
                })?;
            }
        }
        Ok(())
    }

    /// Takes the next unit's result.
    pub(super) fn add(&mut self, mut tu: Tu) {
        let ui = self.first + self.tus.len();
        let bad = tu.failed.is_some() || tu.error_count > 0 || tu.missing_include;
        if let Some(scope) = &self.coverage {
            self.report.unit_coverage.push(crate::UnitCoverage::new(
                scope,
                &tu.file,
                &tu.includes,
                tu.failed.is_some(),
                bad,
            ));
        }
        self.unit_bad.push(bad);
        self.count(&mut tu);
        self.report.refs_op_unknown += tu.refs_op_unknown;
        for v in std::mem::take(&mut tu.virtuals) {
            self.add_bases(ui, &v.usr, &v.overrides);
        }
        let ref_remap = self.intern_ref_symbols(std::mem::take(&mut tu.ref_symbols));
        let defs = std::mem::take(&mut tu.defs);
        for mut d in defs {
            if !ref_remap.is_empty() {
                for r in &mut d.refs {
                    if let Some(&global) = ref_remap.get(r.sym as usize) {
                        r.sym = global;
                    }
                }
            }
            self.merge(ui, &tu.file, d);
        }
        tu.includes = Vec::new();
        tu.vendored = Vec::new();
        self.drop_repeats(ui, &mut tu, &mut Shown::default());
        self.tus.push(tu);
    }

    /// Drops the facts of `tu` that repeat one kept from an earlier unit, where the step that
    /// reads them uses only the first of equal ones (17-12): a header's facts come again from
    /// every unit that includes it, and were most of what the units' results kept.
    /// - CLI calls: `cli::commands` takes a call once per (function, callee, argument, word,
    ///   branch)
    /// - call facts of the indirect edges: `indirect`'s channels take a fact once per unit
    ///   target, so only one from a unit of the same group (the targets compiling it) is dropped
    /// - classes: `tests_api::Found::new` adds a class's public members to the first of its USR;
    ///   an equal one adds none
    /// - registrations, macro variables and signal calls and assignments: `tests_api` keeps the
    ///   first one at each place
    /// - Tcl wrappers: `wrapper_signatures` reads them as a set; wrapper calls give the commands of
    ///   their unit's target, sorted and each once, so only one from a unit of the same group
    /// - declarations, value flows, virtual methods, classes' contents and bases, and receivers'
    ///   flows: see the functions that drop them
    ///
    /// The owners only dropped calls named go with them. `before` is the `shown` of the run of
    /// units `tu` was gathered in, if it was in one.
    fn drop_repeats(&mut self, ui: usize, tu: &mut Tu, before: &mut Shown) {
        self.drop_command_repeats(ui, tu);
        self.drop_call_fact_repeats(ui, tu);
        self.drop_test_repeats(ui, tu);
        let (tus, first) = (&self.tus, self.first);
        tu.tests_api.classes = keep_new(
            std::mem::take(&mut tu.tests_api.classes),
            ui,
            None,
            &mut self.seen_classes,
            |c| hash_of(&(&c.usr, c.line, c.exported, &c.public)),
            |u| &tus[u - first].tests_api.classes,
        );
        self.drop_decl_repeats(ui, tu, before);
        self.drop_flow_repeats(ui, tu, before);
        self.drop_method_repeats(ui, tu, before);
        self.drop_class_repeats(ui, tu, before);
        self.drop_receiver_repeats(ui, tu, before);
    }

    /// [`Self::drop_repeats`] of the CLI calls and the Tcl wrappers and their calls.
    fn drop_command_repeats(&mut self, ui: usize, tu: &mut Tu) {
        let (tus, first) = (&self.tus, self.first);
        let target = self.groups.get(ui).copied();
        let cli_owners = &tu.cli.owners;
        tu.cli.calls = keep_new_by(
            std::mem::take(&mut tu.cli.calls),
            (ui, target),
            &mut self.seen_word_calls,
            |c| {
                hash_of(&(
                    &cli_owners[c.func as usize],
                    &c.callee,
                    c.arg,
                    &c.word,
                    c.branch,
                ))
            },
            |u, a, b| {
                let ao = if u == ui {
                    &cli_owners[a.func as usize]
                } else {
                    tus[u - first].cli.owner(a.func)
                };
                ao == &cli_owners[b.func as usize] && a.same_fields(b)
            },
            |u| &tus[u - first].cli.calls,
        );
        let ids = tu.cli.calls.iter_mut().map(|c| &mut c.func).collect();
        drop_unused_owners(&mut tu.cli.owners, ids);
        tu.tcl.wrappers = keep_new(
            std::mem::take(&mut tu.tcl.wrappers),
            ui,
            None,
            &mut self.seen_wrappers,
            |w| match w {
                RawWrapper::Direct { usr, .. } | RawWrapper::Forward { usr, .. } => hash_of(usr),
            },
            |u| &tus[u - first].tcl.wrappers,
        );
        tu.tcl.wrapper_calls = keep_new(
            std::mem::take(&mut tu.tcl.wrapper_calls),
            ui,
            target,
            &mut self.seen_wrapper_calls,
            |c| hash_of(&(&c.callee_usr, &c.registrar_usr, &c.file, c.line)),
            |u| &tus[u - first].tcl.wrapper_calls,
        );
    }

    /// [`Self::drop_repeats`] of the call facts of the indirect edges.
    fn drop_call_fact_repeats(&mut self, ui: usize, tu: &mut Tu) {
        let (tus, first) = (&self.tus, self.first);
        let target = self.groups.get(ui).copied();
        // a unit of the same group: a test unit's fact does not stand for a production one
        let ind_owners = &tu.indirect.owners;
        tu.indirect.calls = keep_new_by(
            std::mem::take(&mut tu.indirect.calls),
            (ui, target),
            &mut self.seen_call_facts,
            |c| {
                hash_of(&(
                    &ind_owners[c.owner as usize],
                    &c.usr,
                    c.dynamic,
                    c.fwd,
                    &c.obj,
                    &c.obj_t,
                ))
            },
            |u, a, b| {
                let ao = if u == ui {
                    &ind_owners[a.owner as usize]
                } else {
                    tus[u - first].indirect.owner(a.owner)
                };
                ao == &ind_owners[b.owner as usize] && a.same_fields(b)
            },
            |u| &tus[u - first].indirect.calls,
        );
        let f = &mut tu.indirect;
        let ids = (f.calls.iter_mut().map(|c| &mut c.owner))
            .chain(f.sites.iter_mut().map(|s| &mut s.owner))
            .collect();
        drop_unused_owners(&mut f.owners, ids);
    }

    /// [`Self::drop_repeats`] of the declarations: `tests_api` takes each once, the first. An
    /// [`exported`] one also opens its function in the passes that read its unit, so only one
    /// from a unit of the same group is dropped.
    fn drop_decl_repeats(&mut self, ui: usize, tu: &mut Tu, before: &mut Shown) {
        let (tus, first) = (&self.tus, self.first);
        let (group, shown) = (self.groups.get(ui).copied(), &mut self.shown);
        let note = !self.file_api;
        tu.tests_api.decls = keep_new_at(
            std::mem::take(&mut tu.tests_api.decls),
            ui,
            &mut self.seen_decls,
            |d| {
                let hash = hash_of(&(&d.usr, &d.file, d.line, d.c, &d.vis));
                Some((group.filter(|_| exported(d.vis.as_deref())), hash))
            },
            |_, a, b| a == b,
            |u| &tus[u - first].tests_api.decls,
            |d, k, (u, p)| {
                if note && exported(d.vis.as_deref()) {
                    note_shown((shown, before), DECLS, (ui, k as u64), (u, p as u64));
                }
            },
        );
    }

    /// [`Self::drop_repeats`] of the flows of values into slots, which `indirect` joins over the
    /// units it reads. Kept from every unit are:
    /// - a function's, which each unit resolves to its own definition
    /// - a local's and an object's field's (`object|field`): what a field's flow says depends on
    ///   the locals' flows before it
    /// - one right after an object's field's: `member_ptr` reads the two together
    fn drop_flow_repeats(&mut self, ui: usize, tu: &mut Tu, before: &mut Shown) {
        let (tus, first) = (&self.tus, self.first);
        let (group, shown) = (self.groups.get(ui).copied(), &mut self.shown);
        let note = !self.file_api;
        let mut after_field = false;
        tu.indirect.flows = keep_new_at(
            std::mem::take(&mut tu.indirect.flows),
            ui,
            &mut self.seen_flows,
            |f: &Flow| {
                let field = f.to.contains('|');
                let own = std::mem::replace(&mut after_field, field) || field || f.local;
                let own = own || f.from.iter().any(|v| matches!(v, Val::Fn { .. }));
                (!own).then(|| (group, hash_of(&(&f.to, &f.from, &f.table, &f.virt))))
            },
            |_, a, b| a == b,
            |u| &tus[u - first].indirect.flows,
            |f, k, (u, p)| {
                // one into a field may go back whatever the unit is (`give_back`)
                if note || f.to.starts_with("v:") {
                    note_shown((shown, before), FLOWS, (ui, k as u64), (u, p as u64));
                }
            },
        );
    }

    /// [`Self::drop_repeats`] of the virtual methods, which the receivers' and the programs' steps
    /// join over the production units, the last unit's value for each ([`SeenEntry`]).
    fn drop_method_repeats(&mut self, ui: usize, tu: &mut Tu, before: &mut Shown) {
        let (tus, first) = (&self.tus, self.first);
        let (group, shown) = (self.groups.get(ui).copied(), &mut self.shown);
        let note = !self.file_api;
        drop_entry_repeats(
            &mut tu.poly.methods,
            (ui, group),
            &mut self.seen_methods,
            |_, _| true,
            |u| tus.get(u - first).map(|t| &t.poly.methods),
            |hash, u| {
                if note {
                    note_shown((shown, before), METHODS, (ui, hash), (u, hash));
                }
            },
        );
    }

    /// [`Self::drop_repeats`] of what `poly` says of each class, read as the methods are: what it
    /// holds joined over the production units, the rest the last such unit's value.
    fn drop_class_repeats(&mut self, ui: usize, tu: &mut Tu, before: &mut Shown) {
        let (tus, first) = (&self.tus, self.first);
        let (group, shown) = (self.groups.get(ui).copied(), &mut self.shown);
        let note = !self.file_api;
        let at = (ui, group);
        let kept = |u: usize| tus.get(u - first).map(|t| &t.poly);
        let mut placed = |list: u8, hash: u64, u: usize| {
            if note {
                note_shown((&mut *shown, &mut *before), list, (ui, hash), (u, hash));
            }
        };
        drop_entry_repeats(
            &mut tu.poly.contains,
            at,
            &mut self.seen_contains,
            |_, _| true,
            |u| kept(u).map(|p| &p.contains),
            |hash, u| placed(CONTAINS, hash, u),
        );
        let (bases, virtual_bases, specs) = tu.poly.classes_mut();
        drop_entry_repeats(
            bases,
            at,
            &mut self.seen_bases,
            |_, _| true,
            |u| kept(u).map(|p| p.classes().0),
            |hash, u| placed(BASES, hash, u),
        );
        drop_entry_repeats(
            virtual_bases,
            at,
            &mut self.seen_virtual_bases,
            |_, _| true,
            |u| kept(u).map(|p| p.classes().1),
            |hash, u| placed(VIRTUAL_BASES, hash, u),
        );
        drop_entry_repeats(
            specs,
            at,
            &mut self.seen_specs,
            |_, _| true,
            |u| kept(u).map(|p| p.classes().2),
            |hash, u| placed(SPECS, hash, u),
        );
    }

    /// [`Self::drop_repeats`] of the flows of receivers' classes, which the receivers' steps join
    /// over the production units as a set. A caller's bindings, and the classes it makes, also count
    /// for its definitions in the units that show them, so only ones from a unit of the same
    /// definitions are dropped.
    fn drop_receiver_repeats(&mut self, ui: usize, tu: &mut Tu, before: &mut Shown) {
        let (tus, first) = (&self.tus, self.first);
        let (group, shown) = (self.groups.get(ui).copied(), &mut self.shown);
        let note = !self.file_api;
        tu.poly.flows = keep_new_at(
            std::mem::take(&mut tu.poly.flows),
            ui,
            &mut self.seen_poly_flows,
            |f| Some((group, hash_of(f))),
            |_, a, b| a == b,
            |u| &tus[u - first].poly.flows,
            |_, k, (u, p)| {
                if note {
                    note_shown((shown, before), POLY_FLOWS, (ui, k as u64), (u, p as u64));
                }
            },
        );
        let (merged, by_key) = (&self.merged, &self.by_key);
        let same_definitions = |usr: &str, u| same_definitions(merged, by_key, usr, u, ui);
        let mut placed = |list: u8, hash: u64, u: usize| {
            if note {
                note_shown((&mut *shown, &mut *before), list, (ui, hash), (u, hash));
            }
        };
        drop_entry_repeats(
            &mut tu.poly.bindings,
            (ui, group),
            &mut self.seen_bindings,
            same_definitions,
            |u| tus.get(u - first).map(|t| &t.poly.bindings),
            |hash, u| placed(BINDINGS, hash, u),
        );
        drop_entry_repeats(
            &mut tu.poly.makers,
            (ui, group),
            &mut self.seen_makers,
            // what a namespace's initializers make is the unit's own
            |usr, u| !usr.is_empty() && same_definitions(usr, u),
            |u| tus.get(u - first).map(|t| &t.poly.makers),
            |hash, u| placed(MAKERS, hash, u),
        );
    }

    /// [`Self::drop_repeats`] of the test framework's facts, which `tests_api` reads of every
    /// unit together.
    fn drop_test_repeats(&mut self, ui: usize, tu: &mut Tu) {
        let (tus, first, f) = (&self.tus, self.first, &mut tu.tests_api);
        f.regs = keep_new(
            std::mem::take(&mut f.regs),
            ui,
            None,
            &mut self.seen_regs,
            |r| hash_of(&(&r.file, r.line, &r.name)),
            |u| &tus[u - first].tests_api.regs,
        );
        f.macro_vars = keep_new(
            std::mem::take(&mut f.macro_vars),
            ui,
            None,
            &mut self.seen_macro_vars,
            |v| hash_of(&(&v.file, v.line, &v.macro_name)),
            |u| &tus[u - first].tests_api.macro_vars,
        );
        f.signals = keep_new(
            std::mem::take(&mut f.signals),
            ui,
            None,
            &mut self.seen_signals,
            |s| hash_of(&(&s.file, s.line, &s.func, &s.caller)),
            |u| &tus[u - first].tests_api.signals,
        );
        f.assigns = keep_new(
            std::mem::take(&mut f.assigns),
            ui,
            None,
            &mut self.seen_assigns,
            |a| hash_of(&(&a.file, a.line, &a.var, &a.caller)),
            |u| &tus[u - first].tests_api.assigns,
        );
    }

    /// The unit's failure, error lines and call sites in the report's counts, its diagnostics in
    /// `--diagnostics-out`; its error lines, diagnostics and unresolved places are taken.
    fn count(&mut self, tu: &mut Tu) {
        count_failures(&mut self.report, tu);
        tu.errors = Vec::new();
        let found = std::mem::take(&mut tu.diagnostics);
        if let Some(out) = &mut self.diagnostics {
            out.unit(&tu.file, tu.failed.as_deref(), &found);
        }
        add_sites(&mut self.sites, &tu.sites);
        // C3-3: a set that keeps the order, so that a large repository's tens of thousands of
        // unresolved calls are not compared with each other
        for u in std::mem::take(&mut tu.sites.unresolved_at) {
            *self.unresolved_at.entry(u).or_default() += 1;
        }
    }
}

/// C-1: what production units show, once the tests are known. A call, implicit destructor or
/// template binding a test unit showed first goes to the first production unit that showed it too;
/// the bases returned are the methods production units declare or define. `kept`: each merged
/// function's index when the witnesses were taken (`cut_code`).
pub(super) fn production_first(
    merged: &mut [Merged],
    (witnesses, kept): (Witnesses, &[usize]),
    groups: &[usize],
    test: &[bool],
    bases: &FxHashMap<String, Vec<String>>,
    base_groups: &FxHashMap<String, Vec<u64>>,
) -> FxHashMap<String, Vec<String>> {
    let mut now = vec![None; kept.iter().max().map_or(0, |&k| k + 1)];
    for (i, &k) in kept.iter().enumerate() {
        now[k] = Some(i);
    }
    for ((before, list, k), bits) in witnesses {
        let Some(&Some(i)) = now.get(before) else {
            continue;
        };
        let Merged {
            units,
            calls,
            implicit_dtors,
            template_bindings,
            ..
        } = &mut merged[i];
        let unit = match list {
            0 => &mut calls[k].1,
            1 => &mut implicit_dtors[k].1,
            _ => &mut template_bindings[k].1,
        };
        if test[*unit]
            && let Some(&u) = (units.iter()).find(|&&u| !test[u] && has_group(&bits, groups[u]))
        {
            *unit = u;
        }
    }
    let mut product = Vec::new();
    for (u, &g) in groups.iter().enumerate() {
        if !test[u] {
            add_group(&mut product, g);
        }
    }
    (bases.iter())
        .filter(|(usr, _)| {
            let bits = &base_groups[usr.as_str()];
            bits.iter().zip(&product).any(|(a, b)| a & b != 0)
        })
        .map(|(usr, b)| (usr.clone(), b.clone()))
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    //! M3-D: runs of units gathered apart and merged in order give what one run gives.
    use super::*;
    use crate::cache::{Placeholders, RawTu};
    use crate::cli::{FnRef, WordCall};
    use crate::parse::{At, Call, FnKind, ImplicitDtor, RawRefSymbol, RawRefUse, TemplateBinding};
    use crate::parse::{ErrorCategories, Virtual};
    use atlas_model::schema::RefKind;
    use std::sync::Arc;

    fn at(line: u32) -> At {
        At { line, col: 1 }
    }

    fn def(usr: &str, file: &str) -> Def {
        Def {
            usr: usr.into(),
            kind: FnKind::Function,
            template: false,
            scope: Vec::new(),
            namespaces: 0,
            name: usr.into(),
            params: "()".into(),
            file: file.into(),
            start: at(1),
            end: at(20),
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
    }

    fn call(usr: &str, line: u32, cond: &[&str]) -> Call {
        Call {
            usr: usr.into(),
            dynamic: false,
            inferred: false,
            at: at(line),
            recv_slot: None,
            pending: Vec::new(),
            macro_name: None,
            loop_depth: 0,
            cond: cond.iter().map(|c| c.to_string()).collect(),
            external: false,
            generated: false,
        }
    }

    /// A unit of `file` defining `defs`; `bad`: with errors.
    fn unit(file: &str, bad: bool, defs: Vec<Def>) -> Tu {
        let errors: Vec<String> = (0..if bad { 15 } else { 0 })
            .map(|e| format!("e{e}"))
            .collect();
        Tu {
            file: file.into(),
            error_count: errors.len(),
            errors,
            defs,
            ..Tu::default()
        }
    }

    /// A unit's definition of `f` with its declaration at line `decl` and access `a<decl>`.
    fn declared(i: usize, bad: bool, decl: Option<u32>) -> Tu {
        let mut d = def("c:@F@f#", "h.h");
        d.decl_site = decl.map(|l| ("h.h".to_string(), l, 1));
        d.access = decl.map(|l| format!("a{l}"));
        unit(&format!("u{i}.cc"), bad, vec![d])
    }

    pub(crate) fn new(n: usize, groups: &[usize], variants: &[&str]) -> Gather {
        let variants = variants.iter().map(|f| f.to_string()).collect();
        Gather::new(vec![vec![0]; n], groups.to_vec(), variants)
            .with_diagnostics(Some(Diagnostics::default()))
    }

    /// All of a gather, maps sorted; the units' facts apart, as their maps have no order.
    pub(crate) fn dump(mut g: Gather) -> (String, Vec<Tu>) {
        let diagnostics = g.diagnostics.take().expect("asked for").lines;
        let p = g.into_parts();
        let mut out = String::from_utf8(diagnostics).expect("JSON");
        out += &format!("{:?}\n{:?}\n{:?}\n", p.report, p.sites, p.unresolved_at);
        for m in &p.merged {
            out += &format!(
                "{:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?} {}\n",
                m.def,
                m.units,
                m.calls,
                m.implicit_dtors,
                m.template_bindings,
                m.refs,
                m.clean_sem_hashes,
                m.all_sem_hashes,
                m.external_at,
                m.has_clean
            );
        }
        let sorted = |mut v: Vec<String>| {
            v.sort();
            v
        };
        let bases = sorted(p.bases.iter().map(|b| format!("{b:?}")).collect());
        let witnesses = sorted(p.witnesses.iter().map(|w| format!("{w:?}")).collect());
        let base_groups = sorted(p.base_groups.iter().map(|b| format!("{b:?}")).collect());
        out += &format!("{bases:?}\n{witnesses:?}\n{base_groups:?}\n");
        out += &format!("{:?}\n{:?}\n", p.unit_bad, p.ref_symbols);
        (out, p.tus)
    }

    /// The units gathered in runs that start at `cuts`, merged as [`in_runs`] does.
    fn gathered(
        tus: &[Tu],
        groups: &[usize],
        variants: &[&str],
        file_api: bool,
        cuts: &[usize],
    ) -> (String, Vec<Tu>) {
        let bounds: Vec<usize> = (std::iter::once(0).chain(cuts.iter().copied()))
            .chain([tus.len()])
            .collect();
        let runs = bounds.windows(2).enumerate().map(|(r, w)| {
            let g = new(tus.len(), groups, variants).with_file_api(file_api);
            let mut g = g.starting_at(w[0]);
            tus[w[0]..w[1]].iter().for_each(|tu| g.add(tu.clone()));
            if r % 2 == 1 {
                g.release_temp();
            }
            g
        });
        dump(merge_runs(runs.collect()))
    }

    /// Asserts that each cut of the units into 2, 3 and 4 runs (some empty) gives what one run
    /// gives, with the File API and without.
    fn same_in_runs(tus: &[Tu], groups: &[usize], variants: &[&str]) {
        let n = tus.len();
        let mut cuts: Vec<Vec<usize>> = (0..=n).map(|c| vec![c]).collect();
        for a in 0..=n {
            for b in a..=n {
                cuts.push(vec![a, b]);
                cuts.extend((b..=n).map(|c| vec![a, b, c]));
            }
        }
        for file_api in [false, true] {
            let one = gathered(tus, groups, variants, file_api, &[]);
            for cut in &cuts {
                assert_eq!(
                    gathered(tus, groups, variants, file_api, cut),
                    one,
                    "runs cut at {cut:?}, File API {file_api}"
                );
            }
        }
    }

    #[test]
    fn decl_site_and_access_are_the_first_clean_units_else_the_first_given() {
        type Units<'a> = &'a [(bool, Option<u32>)];
        let cases: [(Units, Option<u32>); 6] = [
            (&[(true, Some(1)), (true, Some(2)), (false, None)], Some(1)),
            (
                &[
                    (true, None),
                    (true, Some(1)),
                    (true, Some(2)),
                    (false, None),
                ],
                Some(1),
            ),
            (&[(false, None), (true, Some(1)), (false, Some(2))], Some(1)),
            (
                &[(true, Some(1)), (false, Some(2)), (true, Some(3))],
                Some(2),
            ),
            (&[(true, None), (true, Some(2))], Some(2)),
            (&[(false, None), (false, None), (true, Some(3))], Some(3)),
        ];
        for (units, want) in cases {
            let tus: Vec<Tu> = (units.iter().enumerate())
                .map(|(i, &(bad, decl))| declared(i, bad, decl))
                .collect();
            let groups = vec![0; tus.len()];
            same_in_runs(&tus, &groups, &[]);
            let mut g = new(tus.len(), &groups, &[]);
            tus.into_iter().for_each(|tu| g.add(tu));
            let d = &g.into_parts().merged[0].def;
            assert_eq!(
                d.decl_site().cloned(),
                want.map(|l| ("h.h".to_string(), l, 1))
            );
            assert_eq!(d.access().map(str::to_owned), want.map(|l| format!("a{l}")));
        }
    }

    fn decl(usr: &str, vis: Option<&str>) -> Decl {
        Decl {
            usr: usr.into(),
            file: "inc/h.h".into(),
            line: 3,
            c: true,
            vis: vis.map(Into::into),
        }
    }

    fn flow(to: &str, from: Val) -> Flow {
        Flow {
            local: false,
            field_default: false,
            to: to.into(),
            from: vec![from],
            table: None,
            virt: None,
        }
    }

    fn slot(s: &str) -> Val {
        Val::Slot(s.into())
    }

    fn method(tu: &mut Tu, usr: &str, class: &str) {
        let m = serde_json::json!({ "class": class, "pure": false });
        let m = serde_json::from_value(m).expect("a method");
        tu.poly.methods.insert(usr.into(), m);
    }

    /// Shows in `tu` class `usr`: what it holds, its base, a virtual one, and its template.
    fn class(tu: &mut Tu, usr: &str, base: &str) {
        (tu.poly.contains).insert(usr.into(), [base.to_string()].into());
        let (bases, virtual_bases, specs) = tu.poly.classes_mut();
        bases.insert(usr.into(), vec![base.into()]);
        virtual_bases.insert(usr.into(), vec![base.into()]);
        specs.insert(usr.into(), base.into());
    }

    /// How many classes `tu` keeps in each map of them.
    fn classes(tu: &Tu) -> [usize; 4] {
        let (bases, virtual_bases, specs) = tu.poly.classes();
        let contains = tu.poly.contains.len();
        [contains, bases.len(), virtual_bases.len(), specs.len()]
    }

    /// Shows in `tu` a flow of receivers' classes, twice, and one bound by a call in `caller`.
    fn receivers(tu: &mut Tu, caller: &str) {
        let flow = |m: &str| serde_json::json!([{ "Param": [m, 0] }, { "Concrete": "c:@S@V" }]);
        let flows = serde_json::json!([flow("c:@F@p#"), flow("c:@F@p#")]);
        tu.poly.flows = serde_json::from_value(flows).expect("flows");
        let bound = serde_json::from_value(serde_json::json!([flow("c:@F@r#")]));
        (tu.poly.bindings).insert(caller.into(), bound.expect("bindings"));
        (tu.poly.makers).insert(caller.into(), ["c:@S@V".to_string()].into());
    }

    /// What a header shows in each unit: declarations, a flow of slots, a virtual method, a class
    /// and the receivers' flows.
    fn show_header(tu: &mut Tu) {
        tu.tests_api.decls = vec![decl("c:@F@in", None), decl("c:@F@out", Some("default"))];
        tu.indirect.flows = vec![flow("p:c:@F@q#0", slot("v:c:@g"))];
        method(tu, "c:@S@V@F@m#", "c:@S@V");
        class(tu, "c:@S@V", "c:@S@B");
        receivers(tu, "c:@F@q#");
    }

    /// Six units of four groups: a header function each defines with calls, guards, places
    /// outside, references and hashes; a two-variant file's function; owners interned in other
    /// orders; more error lines than are kept.
    pub(crate) fn units() -> Vec<Tu> {
        let sym = |s: &str, line| RawRefSymbol {
            symbol: format!("c:@{s}"),
            name: s.into(),
            kind: RefKind::Global,
            file: "h.h".into(),
            line,
            sig: String::new(),
        };
        let fn_ref = |usr: &str| FnRef {
            usr: usr.into(),
            file: "inc/h.h".into(),
            line: 1,
        };
        let word_call = |func, callee: &str| WordCall {
            func,
            callee: callee.into(),
            arg: 0,
            word: crate::cli::Word::Argv,
            branch: None,
        };
        let header = |calls: Vec<Call>, external: &[u32], refs: &[(u32, u32, u8)], hash: &str| {
            let mut d = def("c:@F@h#", "inc/h.h");
            d.calls = calls;
            d.external_at = external.iter().map(|&l| at(l)).collect();
            d.cond_at = vec![(at(5), vec![hash.to_string()]), (at(6), Vec::new())];
            d.refs = (refs.iter())
                .map(|&(sym, line, access)| RawRefUse { sym, access, line })
                .collect();
            d.sem_hash = Some(hash.into());
            d.unresolved_at = vec![at(9), at(u32::from(hash.len() as u8))];
            d.qualifiers = vec![hash.into()];
            d
        };
        let dtor = |line| ImplicitDtor {
            base_cleanup: false,
            dynamic: false,
            recv_slot: None,
            usr: "c:@S@D@F@~D#".into(),
            at: at(line),
        };
        let binding = |key: &str| TemplateBinding {
            callee_usr: "c:@FT@t".into(),
            binding_key: key.into(),
            targets: Vec::new(),
            steps: Vec::new(),
            at: at(8),
        };
        let mut u0 = header(
            vec![
                call("g", 5, &["A", "B"]),
                call("k", 6, &[]),
                call("g", 5, &["B"]),
            ],
            &[5, 6],
            &[(0, 3, 1), (1, 4, 2)],
            "h1",
        );
        u0.implicit_dtors = vec![dtor(7)];
        u0.template_bindings = vec![binding("x")];
        u0.overrides = vec!["c:@base".into()];
        let mut u1 = header(
            vec![call("g", 5, &["B", "C"]), call("n", 10, &[])],
            &[5],
            &[(0, 4, 1)],
            "h2",
        );
        u1.implicit_dtors = vec![dtor(7), dtor(11)];
        let mut u2 = header(
            vec![call("g", 5, &[]), call("n", 10, &["D"])],
            &[5, 7],
            &[],
            "h1",
        );
        u2.template_bindings = vec![binding("y"), binding("x")];
        let u3 = header(vec![call("k", 6, &["E"])], &[5], &[(0, 4, 4)], "h3");
        let mut tus = vec![
            unit("src/a.cc", false, vec![u0, def("c:@F@a#", "src/a.cc")]),
            unit("src/m.cc", true, vec![def("c:@F@m#", "src/m.cc"), u1]),
            unit("src/b.cc", false, vec![u2]),
            unit("test/t.cc", false, vec![u3, def("c:@F@t#", "test/t.cc")]),
            unit("src/m.cc", false, vec![def("c:@F@m#", "src/m.cc")]),
            unit("src/c.cc", true, vec![def("c:@F@a#", "src/a.cc")]),
        ];
        tus[0].ref_symbols = vec![sym("s1", 4), sym("s2", 2)];
        tus[1].ref_symbols = vec![sym("s2", 1)];
        tus[3].ref_symbols = vec![sym("s3", 1)];
        tus[2].virtuals = vec![Virtual {
            usr: "c:@v".into(),
            overrides: vec!["c:@base".into(), "c:@other".into()],
        }];
        tus[5].failed = Some("boom".into());
        tus[5].missing_include = true;
        let owners = [
            vec![fn_ref("c:@F@h#"), fn_ref("c:@F@a#")],
            vec![fn_ref("c:@F@a#")],
            vec![fn_ref("c:@F@a#"), fn_ref("c:@F@h#")],
            vec![fn_ref("c:@F@h#")],
            vec![fn_ref("c:@F@h#"), fn_ref("c:@F@a#")],
            vec![fn_ref("c:@F@a#"), fn_ref("c:@F@h#")],
        ];
        // the same calls by owner in each unit, whatever its owner's index there
        for (i, (tu, owners)) in tus.iter_mut().zip(owners).enumerate() {
            let callee = |o: &FnRef| {
                if o.usr == "c:@F@h#" {
                    "strcmp"
                } else {
                    "strncmp"
                }
            };
            tu.cli.calls = (0..)
                .zip(&owners)
                .map(|(k, o)| word_call(k, callee(o)))
                .collect();
            tu.cli.owners = owners.clone();
            tu.indirect.calls = (0..owners.len())
                .map(|owner| {
                    serde_json::from_value(serde_json::json!({
                        "owner": owner, "usr": "c:@F@q#", "dynamic": false, "fwd": false,
                        "obj": null, "obj_t": null,
                    }))
                    .expect("a call fact")
                })
                .collect();
            tu.indirect.owners = owners;
            tu.sites.total = i + 1;
            tu.sites.unresolved_at = vec![format!("u{}", i % 3), "u".into()];
            tu.refs_op_unknown = i;
            tu.error_categories = ErrorCategories::default();
            show_header(tu);
        }
        tus
    }

    #[test]
    fn runs_merge_to_what_one_run_gives() {
        let groups = [0, 1, 0, 2, 3, 0];
        let tus = units();
        same_in_runs(&tus, &groups, &["src/m.cc"]);
        // what the merge is checked on: a test unit's group witnesses, a guard cleared, two
        // variants of one file, interned owners dropped as repeats, the error lines cut
        let mut g = new(tus.len(), &groups, &["src/m.cc"]);
        tus.into_iter().for_each(|tu| g.add(tu));
        let p = g.into_parts();
        let h = (p.merged.iter())
            .find(|m| m.def.usr == "c:@F@h#")
            .expect("h");
        assert!(h.calls[0].0.cond.is_empty(), "{:?}", h.calls);
        // a clean unit's hashes leave no other unit's
        assert_eq!(h.clean_sem_hashes.sorted(), ["h1", "h3"]);
        assert!(h.all_sem_hashes.is_empty());
        assert!(p.witnesses.keys().any(|&(_, list, _)| list == 0));
        assert_eq!(
            p.merged.iter().filter(|m| m.def.usr == "c:@F@m#").count(),
            2
        );
        assert_eq!(
            (p.tus[2].cli.calls.len(), p.tus[2].indirect.calls.len()),
            (0, 0)
        );
        assert_eq!(p.tus[4].cli.calls.len(), 2);
        // the owners of dropped calls go with them
        let owners = |u: usize| (p.tus[u].cli.owners.len(), p.tus[u].indirect.owners.len());
        assert_eq!((owners(0), owners(2), owners(4)), ((2, 2), (0, 0), (2, 2)));
        // one of a header's facts for each group; an unexported declaration once for all
        let shown = |u: usize| {
            let t = &p.tus[u];
            let (decls, flows) = (t.tests_api.decls.len(), t.indirect.flows.len());
            let (methods, bindings) = (t.poly.methods.len(), t.poly.bindings.len());
            [decls, flows, methods, t.poly.flows.len(), bindings]
        };
        assert_eq!([0, 1, 2].map(shown), [[2, 1, 1, 1, 1], [1; 5], [0; 5]]);
        assert_eq!([3, 4, 5].map(shown), [[1; 5], [1; 5], [0; 5]]);
        let kept = [1, 1, 0, 1, 1, 0].map(|n| [n; 4]);
        assert_eq!(p.tus.iter().map(classes).collect::<Vec<_>>(), kept);
        assert_eq!(p.report.errors.len(), ERRORS_KEPT);
    }

    #[test]
    fn owners_are_renumbered_without_the_unused() {
        let owner = |usr: &str| FnRef {
            usr: usr.into(),
            file: "h.h".into(),
            line: 1,
        };
        let mut owners = ["a", "b", "c", "d"].map(owner).to_vec();
        let mut ids = [3, 1, 3];
        drop_unused_owners(&mut owners, ids.iter_mut().collect());
        assert_eq!((owners, ids), (vec![owner("b"), owner("d")], [1, 0, 1]));
    }

    /// Without the CMake File API one group has test and production units: a fact the test unit
    /// showed first stays in the first production unit that shows it.
    #[test]
    fn a_fact_kept_in_a_test_unit_is_given_back_to_production() {
        let facts = |g: Gather| {
            let tus = g.into_parts().tus;
            let of = |t: &Tu| {
                let exported = (t.tests_api.decls.iter())
                    .filter(|d| exported(d.vis.as_deref()))
                    .count();
                let (methods, bindings) = (t.poly.methods.len(), t.poly.bindings.len());
                let flows = [t.indirect.flows.len(), t.poly.flows.len()];
                [exported, methods, bindings, flows[0], flows[1]]
            };
            tus.iter().map(of).collect::<Vec<_>>()
        };
        let mut body = def("c:@S@T@F@TestBody#", "t.cc");
        body.name = "TestBody".into();
        let registered = def("c:@F@case#", "t.cc");
        for (test, by_macro) in [(body, false), (registered, true)] {
            let mut tus = vec![
                unit("t.cc", false, vec![test]),
                unit("a.cc", false, Vec::new()),
                unit("b.cc", false, Vec::new()),
            ];
            tus.iter_mut().for_each(show_header);
            if by_macro {
                tus[2].tests_api.macro_vars = vec![crate::tests_api::MacroVar {
                    macro_name: "CASE".into(),
                    refs: vec!["c:@F@case#".into()],
                    strings: Vec::new(),
                    file: "b.cc".into(),
                    line: 1,
                }];
            }
            same_in_runs(&tus, &[0; 3], &[]);
            let mut g = new(3, &[0; 3], &[]);
            tus.iter().for_each(|tu| g.add(tu.clone()));
            assert_eq!(facts(g), [[1; 5], [1; 5], [0; 5]]);
            let mut g = new(3, &[0; 3], &[]);
            tus.into_iter().for_each(|tu| g.add(tu));
            let kept: Vec<_> = g.into_parts().tus.iter().map(classes).collect();
            assert_eq!(kept, [[1; 4], [1; 4], [0; 4]]);
        }
        // with it, a unit's group says whether it is a test: nothing goes back
        let mut g = new(3, &[0; 3], &[]).with_file_api(true);
        for file in ["t.cc", "a.cc", "b.cc"] {
            let mut tu = unit(file, false, vec![def("c:@F@TestBody#", file)]);
            tu.defs[0].name = "TestBody".into();
            show_header(&mut tu);
            g.add(tu);
        }
        assert_eq!(facts(g), [[1; 5], [0; 5], [0; 5]]);
    }

    /// A caller's bindings and the classes it makes count for its definitions in the units that show them: a repeat is
    /// dropped only where one of the same definitions stays.
    #[test]
    fn bindings_are_kept_for_each_definition_of_their_caller() {
        let in_header = || vec![def("c:@F@f#", "h.h")];
        let mut tus = vec![
            unit("a.cc", false, vec![def("c:@F@f#", "a.cc")]),
            unit("b.cc", false, in_header()),
            unit("c.cc", false, in_header()),
            unit("d.cc", false, vec![def("c:@F@f#", "d.cc")]),
            unit("e.cc", false, Vec::new()),
        ];
        tus.iter_mut().for_each(|tu| receivers(tu, "c:@F@f#"));
        same_in_runs(&tus, &[0; 5], &[]);
        // a namespace's initializers are each unit's own
        for tu in &mut tus {
            (tu.poly.makers).insert(String::new(), ["c:@S@V".to_string()].into());
        }
        let mut g = new(5, &[0; 5], &[]);
        tus.into_iter().for_each(|tu| g.add(tu));
        let kept = g.into_parts().tus.into_iter();
        let kept = kept.map(|t| t.poly);
        let kept = kept.map(|p| [p.flows.len(), p.bindings.len(), p.makers.len()]);
        let want = [[1, 1, 2], [0, 1, 2], [0, 0, 1], [0, 1, 2], [0, 1, 2]];
        assert_eq!(kept.collect::<Vec<_>>(), want);
    }

    #[test]
    fn a_flow_into_a_rows_field_is_given_back_to_each_unit() {
        let mut tus: Vec<Tu> = (0..3)
            .map(|u| unit(&format!("u{u}.cc"), false, Vec::new()))
            .collect();
        for tu in &mut tus {
            tu.indirect.flows = vec![flow("v:c:@f", slot("v:y")), flow("v:z", slot("v:y"))];
        }
        tus[2].member_ptr = vec![Fact::Row {
            handlers: vec![("c:@f".into(), "c:@m".into(), false)],
            flags: Vec::new(),
        }];
        same_in_runs(&tus, &[0; 3], &[]);
        for file_api in [false, true] {
            let mut g = new(3, &[0; 3], &[]).with_file_api(file_api);
            tus.iter().for_each(|tu| g.add(tu.clone()));
            let flows = g.into_parts().tus.into_iter().map(|t| t.indirect.flows);
            assert_eq!(flows.map(|f| f.len()).collect::<Vec<_>>(), [2, 1, 1]);
        }
    }

    /// Whatever the order of a function's calls, however many and however many at one place, a
    /// unit's is merged with the first kept one there that is the same.
    #[test]
    fn a_call_is_merged_with_the_first_same_one_at_its_place() {
        let in_order: Vec<u32> = (0..24).map(|k| k / 4).collect();
        let mixed = (0..24).map(|k| k * 7 % 24 / 4).collect();
        for lines in [in_order, mixed, vec![2, 0, 1, 0, 2]] {
            let tus: Vec<Tu> = (0..5)
                .map(|u| {
                    let mut d = def("c:@F@f#", "h.h");
                    d.calls = (lines.iter().enumerate())
                        .filter(|(k, _)| (k + u) % 5 != 0)
                        .map(|(k, &line)| call(["f", "g", "h"][(k + u / 3) % 3], line + 1, &[]))
                        .collect();
                    d.calls.rotate_left(u / 2);
                    unit(&format!("u{u}.cc"), false, vec![d])
                })
                .collect();
            let mut want: Vec<(String, At, usize)> = Vec::new();
            for (u, tu) in tus.iter().enumerate() {
                for c in &tu.defs[0].calls {
                    // the first unit's are all kept
                    if u == 0 || !want.iter().any(|w| (&w.0, w.1) == (&c.usr, c.at)) {
                        want.push((c.usr.clone(), c.at, u));
                    }
                }
            }
            same_in_runs(&tus, &[0, 1, 0, 2, 1], &[]);
            let mut g = new(5, &[0, 1, 0, 2, 1], &[]);
            tus.into_iter().for_each(|tu| g.add(tu));
            let got = g.merged[0].calls.iter();
            let got: Vec<_> = got.map(|(c, u)| (c.usr.clone(), c.at, *u)).collect();
            assert_eq!(got, want);
        }
    }

    #[test]
    fn members_are_the_set_bits() {
        let mut bits = Vec::new();
        for g in [0, 63, 64, 130] {
            add_group(&mut bits, g);
        }
        assert_eq!(members(&bits).collect::<Vec<_>>(), [0, 63, 64, 130]);
        assert_eq!(members(&[]).count(), 0);
    }

    #[test]
    fn facts_whose_unit_or_order_counts_are_kept_from_each() {
        let function = Val::Fn {
            usr: "c:@F@f#".into(),
            def: None,
            dynamic: false,
        };
        let mut local = flow("v:x", slot("v:y"));
        local.local = true;
        let kept = vec![
            flow("v:s", function),
            local,
            flow("v:o|v:f", slot("v:y")),
            flow("v:f", slot("v:y")),
        ];
        let mut tus: Vec<Tu> = (0..4)
            .map(|u| unit(&format!("u{u}.cc"), false, Vec::new()))
            .collect();
        for (tu, class) in tus.iter_mut().zip(["A", "A", "B", "A"]) {
            tu.indirect.flows = kept.clone();
            tu.indirect.flows.push(flow("v:z", slot("v:y")));
            method(tu, "c:@m", class);
            self::class(tu, "c:@S@C", class);
        }
        let mut g = new(4, &[0; 4], &[]);
        tus.into_iter().for_each(|tu| g.add(tu));
        let tus = g.into_parts().tus;
        assert_eq!(tus[0].indirect.flows.len(), 5);
        assert!(tus[1..].iter().all(|t| t.indirect.flows == kept));
        // the last unit's value of a method counts: no repeat is dropped once two differ
        let methods: Vec<usize> = tus.iter().map(|t| t.poly.methods.len()).collect();
        assert_eq!(methods, [1, 0, 1, 1]);
        let kept: Vec<_> = tus.iter().map(classes).collect();
        assert_eq!(kept, [[1; 4], [0; 4], [1; 4], [1; 4]]);
    }

    #[test]
    fn units_gathered_in_runs_on_threads_merge_to_one_run() {
        let groups = [0, 1, 0, 2, 3, 0];
        let tus = units();
        let one = gathered(&tus, &groups, &["src/m.cc"], false, &[]);
        for k in 2..=6 {
            let (g, (), _) = in_runs(
                k,
                tus.len(),
                || new(tus.len(), &groups, &["src/m.cc"]),
                |take| {
                    tus.iter()
                        .cloned()
                        .enumerate()
                        .for_each(|(i, tu)| take(i, GatheredTu::Tu(Box::new(tu))));
                    Ok(())
                },
            )
            .expect("gathered");
            assert_eq!(dump(g), one, "{k} runs");
        }
    }

    /// Picks from small pools, so that units show the same facts, others at the same place, and
    /// facts of their own.
    struct Picks(u64);

    impl Picks {
        fn below(&mut self, n: usize) -> usize {
            self.0 = (self.0)
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) as usize % n
        }

        fn one(&mut self, pool: &[&str]) -> String {
            pool[self.below(pool.len())].into()
        }

        fn maybe<T>(&mut self, make: impl FnOnce(&mut Self) -> T) -> Option<T> {
            (self.below(2) == 0).then(|| make(self))
        }

        fn some<T>(&mut self, most: usize, make: impl Fn(&mut Self) -> T) -> Vec<T> {
            (0..self.below(most + 1)).map(|_| make(self)).collect()
        }

        fn usr(&mut self) -> String {
            self.one(&["c:@F@f0#", "c:@F@f1#", "c:@F@f2#", "c:@F@own#"])
        }

        fn class(&mut self) -> String {
            self.one(&["c:@S@A", "c:@S@B", "c:@S@C"])
        }

        fn at(&mut self) -> At {
            At {
                line: self.below(4) as u32,
                col: self.below(2) as u32,
            }
        }

        /// The places and guards of a list sorted by place, each once.
        fn places(&mut self) -> Vec<At> {
            let mut all = self.some(5, Self::at);
            all.sort();
            all.dedup();
            all
        }

        fn origin(&mut self) -> serde_json::Value {
            use serde_json::json;
            let (usr, class) = (self.usr(), self.class());
            match self.below(15) {
                0 => json!({ "Slot": { "Local": usr } }),
                1 => json!({ "Slot": { "Field": usr } }),
                2 => json!({ "Slot": { "Param": [usr, 1] } }),
                3 => json!({ "Slot": { "Return": usr } }),
                4 => json!({ "Slot": { "Written": [usr, 1] } }),
                5 => json!({ "Ret": { "usr": usr, "dynamic": true, "class": class } }),
                6 => json!({ "Ret": { "usr": usr, "dynamic": true, "class": null } }),
                7 => json!({ "Out": { "usr": usr, "index": 1, "dynamic": false } }),
                8 => json!({ "Written": { "usr": usr, "index": 1, "dynamic": false } }),
                9 => json!({ "Any": [{ "Concrete": class }, self.origin()] }),
                10 => json!({ "Cast": [self.origin(), class] }),
                11 => json!("Empty"),
                12 => json!("OpenEntry"),
                13 => json!("Top"),
                _ => json!({ "Concrete": class }),
            }
        }

        fn poly_flow(&mut self) -> serde_json::Value {
            serde_json::json!([{ "Param": [self.usr(), 0] }, self.origin()])
        }

        fn receiver(&mut self) -> Option<Box<crate::parse::Receiver>> {
            self.maybe(|p| {
                let class = p.maybe(Self::class);
                let r = serde_json::json!({ "recv_slot": p.origin(), "recv_class": class });
                serde_json::from_value(r).expect("a receiver")
            })
        }

        fn val(&mut self) -> Val {
            let usr = self.usr();
            match self.below(8) {
                0 => Val::Fn {
                    usr,
                    def: self.maybe(|p| ("h.h".into(), p.below(2) as u32)),
                    dynamic: false,
                },
                1 => Val::Member {
                    object: usr,
                    field: self.class(),
                },
                2 => Val::Ret { usr, dynamic: true },
                3 => Val::Null,
                4 => Val::Leaf,
                _ => Val::Slot(usr),
            }
        }

        fn call(&mut self) -> Call {
            let pending = serde_json::json!({
                "class_usr": self.class(), "param_index": 0, "pred": { "Same": "int" },
            });
            let pending: Vec<_> = (self.below(6) == 0)
                .then(|| serde_json::from_value(pending).expect("a constraint"))
                .into_iter()
                .collect();
            Call {
                at: self.at(),
                dynamic: self.below(4) == 0,
                inferred: self.below(6) == 0,
                recv_slot: self.receiver(),
                pending,
                macro_name: self.maybe(|_| "M".into()),
                loop_depth: self.below(2) as u32,
                external: self.below(6) == 0,
                generated: self.below(2) == 0,
                ..call(&self.usr(), 0, &["A", "B"][..self.below(3)])
            }
        }

        fn target(&mut self) -> crate::parse::TemplateTarget {
            crate::parse::TemplateTarget {
                usr: self.usr(),
                dynamic: self.below(2) == 0,
            }
        }

        fn binding(&mut self) -> TemplateBinding {
            TemplateBinding {
                callee_usr: self.usr(),
                binding_key: self.class(),
                targets: self.some(1, Self::target),
                steps: self.some(1, |p| crate::parse::TemplateStep {
                    from_usr: p.usr(),
                    from_key: "k".into(),
                    to_usr: p.usr(),
                    to_key: "l".into(),
                    targets: p.some(1, Self::target),
                }),
                at: self.at(),
            }
        }

        fn def(&mut self, usr: &str, file: &str, symbols: usize) -> Def {
            let word = |p: &mut Self| p.one(&["a", "b", "c"]);
            Def {
                kind: [FnKind::Function, FnKind::Method][self.below(2)],
                template: self.below(2) == 0,
                scope: self.some(2, word),
                namespaces: self.below(2),
                params: word(self),
                end: at(20 + self.below(2) as u32),
                body_line: self.maybe(|p| p.below(3) as u32),
                internal: self.below(2) == 0,
                comment: self.maybe(|p| format!("/// /co/a/{}", word(p))),
                overrides: self.some(2, Self::usr),
                calls: self.some(14, Self::call),
                implicit_dtors: self.some(10, |p| ImplicitDtor {
                    base_cleanup: p.below(4) == 0,
                    dynamic: p.below(4) == 0,
                    recv_slot: p.receiver(),
                    usr: p.class(),
                    at: p.at(),
                }),
                dead_dtors: self.some(2, word),
                template_bindings: self.some(4, Self::binding),
                qualifiers: self.some(2, word),
                access: self.maybe(word),
                decl_site: self.maybe(|p| ("/co/a/h.h".into(), p.below(3) as u32, 1)),
                override_refs: self.some(2, |p| (p.usr(), word(p))),
                unresolved_at: self.some(3, Self::at),
                external_at: self.places(),
                cond_at: (self.places().into_iter())
                    .map(|at| (at, self.some(2, word)))
                    .collect(),
                refs: self.some(6 * symbols.min(1), |p| RawRefUse {
                    sym: p.below(symbols) as u32,
                    access: 1 << p.below(3),
                    line: p.below(4) as u32,
                }),
                sem_hash: self.maybe(word),
                sem_lines: self.maybe(|p| p.below(9) as u32),
                ..def(usr, file)
            }
        }

        fn entries(
            &mut self,
            key: impl Fn(&mut Self) -> String,
            value: impl Fn(&mut Self) -> serde_json::Value,
        ) -> serde_json::Value {
            let all = self.some(4, |p| (key(p), value(p)));
            all.into_iter().collect::<serde_json::Map<_, _>>().into()
        }

        /// A unit of `file` that shows some of everything a result has.
        fn unit(&mut self, i: usize, file: &str) -> Tu {
            use serde_json::json;
            let syms = self.below(4);
            let mut defs = vec![def("c:@F@own#", file)];
            for k in 0..4 {
                if self.below(4) > 0 {
                    let usr = format!("c:@F@f{}#", k % 3);
                    defs.push(self.def(&usr, "h.h", syms));
                }
            }
            let bad = self.below(3) == 0;
            let mut tu = unit(file, bad, defs);
            if bad {
                tu.errors.insert(0, "/co/a/out/gen.h:1: error".into());
                tu.diagnostics = vec![parse::DiagRecord {
                    file: "/co/a/out/gen.h".into(),
                    line: 1,
                    message: format!("in /co/a, unit {i}"),
                    ..Default::default()
                }];
                tu.error_count += 1;
                tu.missing_include = self.below(2) == 0;
                tu.failed = self.maybe(|_| "/co/a: no".into());
                tu.error_categories.undeclared = 1;
            }
            tu.c = self.below(2) == 0;
            tu.virtuals = self.some(3, |p| Virtual {
                usr: p.usr(),
                overrides: p.some(2, Self::usr),
            });
            tu.sites.total = i;
            tu.sites.unresolved_at = self.some(2, Self::usr);
            tu.ir = self.maybe(|_| crate::parse::StoredIr::live(Default::default()));
            tu.compress_ir();
            tu.ir_error = self.maybe(|_| "no driver".into());
            tu.ir_skipped = self.below(2) == 0;
            tu.vendored = vec!["fmt".into()];
            tu.refs_op_unknown = i;
            tu.includes = vec!["/co/a/h.h".into(), file.into()];
            tu.ref_symbols = (0..syms)
                .map(|_| RawRefSymbol {
                    symbol: self.usr(),
                    name: "s".into(),
                    kind: RefKind::Global,
                    file: self.one(&["a.h", "/co/a/b.h"]),
                    line: self.below(3) as u32,
                    sig: self.one(&["", "r{e3b0c44298fc1c14}", "r{1}", "r{0}"]),
                })
                .collect();
            let owner = |p: &mut Self| FnRef {
                usr: p.usr(),
                file: "h.h".into(),
                line: p.below(2) as u32,
            };
            tu.cli.owners = vec![owner(self), owner(self)];
            tu.cli.calls = self.some(3, |p| WordCall {
                func: p.below(2) as u32,
                callee: p.usr(),
                arg: 0,
                word: crate::cli::Word::Argv,
                branch: None,
            });
            let made = |v| serde_json::to_string(&v).expect("json");
            let loc = json!({ "file": "h.h", "line": 1 });
            let from = json!({ "usr": self.usr(), "file": null });
            let request = json!({ "from": from, "verb": "GET", "target": "/", "at": loc });
            tu.http = serde_json::from_str(&made(json!({ "requests": [request] }))).expect("http");
            let wrapped = |p: &mut Self| {
                let direct =
                    json!({ "usr": p.usr(), "name_param": p.below(2), "handler_param": 2 });
                json!({ "Direct": direct })
            };
            let wrapper_call = |p: &mut Self| {
                json!({
                    "callee_usr": p.usr(), "registrar_usr": "r", "literals": [[0, "x"]],
                    "handlers": [], "file": "h.h", "line": p.below(2),
                })
            };
            let tcl = json!({
                "registrations": [], "subcommands": [], "swig_targets": [], "evals": [],
                "wrappers": self.some(3, wrapped), "wrapper_calls": self.some(3, wrapper_call),
                "non_literal_registrations": 3,
            });
            tu.tcl = serde_json::from_str(&made(tcl)).expect("tcl");
            let embed = json!({
                "caller_usr": self.usr(), "module": "m", "attr": "a", "file": "h.h", "line": 1,
            });
            let py = json!({
                "cpython_methods": [], "pybind_defs": [], "c_exports": [], "embeds": [embed],
            });
            tu.py = serde_json::from_str(&made(py)).expect("py");
            self.tests(&mut tu);
            self.indirect(&mut tu, owner);
            tu.member_ptr = self.some(1, |p| Fact::Row {
                handlers: vec![(p.usr(), "c:@m".into(), false)],
                flags: Vec::new(),
            });
            let class = |p: &mut Self| p.class();
            let list = |p: &mut Self| {
                let mut all = p.some(2, Self::class);
                all.sort();
                all.dedup();
                json!(all)
            };
            let poly = json!({
                "flows": self.some(6, Self::poly_flow),
                "makers": self.entries(|p| p.one(&["", "c:@F@f0#", "c:@F@own#"]), list),
                "init_calls": [self.usr()],
                "contains": self.entries(class, list),
                "bindings": self.entries(Self::usr, |p| json!(p.some(2, Self::poly_flow))),
                "bases": self.entries(class, list),
                "virtual_bases": self.entries(class, list),
                "specs": self.entries(class, |p| json!(p.class())),
                "static_locals": [self.usr()],
                "methods": self.entries(Self::usr, |p| {
                    json!({ "class": p.class(), "pure": p.below(4) == 0 })
                }),
            });
            tu.poly = serde_json::from_str(&made(poly)).expect("poly");
            let arg = json!([[self.usr(), 0, { "spelling": "int", "class": "Integral" }]]);
            tu.tpl_inst = serde_json::from_str(&made(arg)).expect("tpl_inst");
            tu
        }

        fn tests(&mut self, tu: &mut Tu) {
            use crate::tests_api::{Class, MacroVar, Reg, SigAssign, SigCall};
            let file = || "h.h".to_string();
            tu.tests_api.classes = self.some(3, |p| Class {
                usr: p.class(),
                file: file(),
                line: 1,
                exported: p.below(2) == 0,
                bases: p.some(1, Self::class),
                public: p.some(1, |p| (p.usr(), 2)),
            });
            tu.tests_api.decls = self.some(6, |p| {
                let vis = p.maybe(|p| p.one(&["default", "hidden"]));
                decl(&p.usr(), vis.as_deref())
            });
            tu.tests_api.regs = self.some(2, |p| Reg {
                name: p.class(),
                class: String::new(),
                targs: Vec::new(),
                args: Vec::new(),
                refs: vec![p.usr()],
                holder: None,
                file: file(),
                line: 1,
            });
            tu.tests_api.macro_vars = self.some(2, |p| MacroVar {
                macro_name: p.class(),
                refs: Vec::new(),
                strings: Vec::new(),
                file: file(),
                line: 1,
            });
            tu.tests_api.signals = self.some(2, |p| SigCall {
                func: "signal".into(),
                caller: p.usr(),
                file: file(),
                line: 1,
                signal: "SIGINT".into(),
                handler: None,
                act: None,
            });
            tu.tests_api.assigns = self.some(2, |p| SigAssign {
                caller: p.usr(),
                var: "v".into(),
                handler: "h".into(),
                file: file(),
                line: 1,
            });
        }

        fn indirect(&mut self, tu: &mut Tu, owner: impl Fn(&mut Self) -> FnRef) {
            use serde_json::json;
            let slots = ["v:c:@m", "v:x", "v:o|v:f", "p:c:@F@f0##0"];
            let owners = [owner(self), owner(self), owner(self)];
            let flow = |p: &mut Self| Flow {
                local: p.below(6) == 0,
                field_default: p.below(6) == 0,
                to: p.one(&slots),
                from: p.some(2, Self::val),
                table: p.maybe(Self::class),
                virt: p.maybe(|p| (p.usr(), 1)),
            };
            let call = |p: &mut Self| {
                json!({
                    "owner": p.below(3), "usr": p.usr(), "dynamic": p.below(4) == 0,
                    "fwd": p.below(4) == 0, "in_lambda": p.below(4) == 0,
                    "actuals": p.some(1, |p| json!([0, p.maybe(Self::class), [p.val()]])),
                    "obj": p.maybe(Self::class), "obj_t": p.maybe(Self::class),
                })
            };
            let site = |p: &mut Self| {
                json!({
                    "owner": p.below(3), "at": p.at(), "kind": "Dyn", "from": [p.val()],
                    "moved": [], "lambda": false, "constructor": null, "inline_timer": false,
                    "elem": null, "name": p.maybe(Self::class), "callback": false, "what": "w",
                })
            };
            let facts = json!({
                "flows": self.some(8, flow),
                "constructors": [[self.usr(), "r", ["m"]]],
                "launchers": [self.usr()], "open_functions": [self.usr()],
                "record_writes": [[owners[0], "w", null]],
                "stores": [[owners[1], "a", "b", [self.val()]]],
                "owners": owners, "sites": self.some(1, site), "calls": self.some(6, call),
                "queues": [], "timers": [[owners[2], 5]], "outside": [self.usr()],
            });
            tu.indirect = serde_json::from_value(facts).expect("indirect");
        }
    }

    /// `n` units that show some of everything a result has, two of them of one file.
    pub(crate) fn random_units(seed: u64, n: usize) -> Vec<Tu> {
        let mut picks = Picks(seed);
        (0..n)
            .map(|i| match i % 4 {
                1 => picks.unit(i, "m.cc"),
                _ => picks.unit(i, &format!("u{i}.cc")),
            })
            .collect()
    }

    /// `tu` as the cache gives it, stored in checkout `/co/a` and read in `/co/b`.
    fn stored(tu: &Tu) -> RawTu {
        let places =
            |root: &str| Placeholders::new(root.as_ref(), Some(format!("{root}/out").as_ref()));
        let mut tu = tu.clone();
        let includes = std::mem::take(&mut tu.includes);
        let bytes = crate::worker::encode(&tu, &places("/co/a"), Vec::new()).expect("encoded");
        RawTu {
            places: (bytes[0] != 0).then(|| Arc::new(places("/co/b"))),
            bytes: bytes[1..].to_vec(),
            bad: tu.failed.is_some() || tu.error_count > 0 || tu.missing_include,
            includes,
        }
    }

    /// A stored result read straight into a gather gives what adding it decoded gives, whether the
    /// units before and after it were parsed or stored, in one run or merged from several.
    #[test]
    fn a_stored_result_gathers_as_its_decoded_unit_does() {
        const UNITS: usize = 9;
        let groups = [0, 1, 0, 2, 0, 1, 0, 0, 2];
        let mut shown = serde_json::Map::new();
        let blank = serde_json::to_value(Tu::default()).expect("json");
        let mut merged_away = 0;
        for seed in 0..24 {
            let tus = random_units(seed, UNITS);
            for tu in &tus {
                let tu = serde_json::to_value(tu).expect("json");
                let fields = tu.as_object().expect("a struct").clone().into_iter();
                shown.extend(fields.filter(|(k, v)| *v != blank[k]));
            }
            let run = |cuts: &[usize], file_api, is_stored: fn(usize) -> bool| {
                let bounds: Vec<usize> = (std::iter::once(0).chain(cuts.iter().copied()))
                    .chain([UNITS])
                    .collect();
                let runs = bounds.windows(2).enumerate().map(|(r, w)| {
                    let mut g = new(UNITS, &groups, &["m.cc"])
                        .with_file_api(file_api)
                        .with_coverage(Some(CoverageScope::of(&parse::Scope {
                            root: "/co/b".into(),
                            ..Default::default()
                        })))
                        .starting_at(w[0]);
                    for (u, tu) in tus.iter().enumerate().take(w[1]).skip(w[0]) {
                        let raw = stored(tu);
                        let tu = match is_stored(u) {
                            true => GatheredTu::Raw(raw),
                            false => GatheredTu::Tu(Box::new(raw.decode().expect("decoded"))),
                        };
                        g.take(tu).expect("gathered");
                    }
                    if r % 2 == 1 {
                        g.release_temp();
                    }
                    g
                });
                dump(merge_runs(runs.collect()))
            };
            for file_api in [false, true] {
                for cuts in [&[][..], &[4], &[3, 6], &[2, 4, 7]] {
                    let decoded = run(cuts, file_api, |_| false);
                    let some: [fn(usize) -> bool; 3] = [|_| true, |u| u % 2 == 0, |u| u % 2 == 1];
                    for (which, is_stored) in some.into_iter().enumerate() {
                        let raw = run(cuts, file_api, is_stored);
                        let case = format!("seed {seed}, cuts {cuts:?}, {file_api}, {which}");
                        assert_eq!(raw.0, decoded.0, "{case}");
                        assert!(raw.1 == decoded.1, "{case}: the units' facts");
                    }
                }
            }
            let (_, kept) = run(&[], true, |_| true);
            let flows = |tus: &[Tu]| tus.iter().map(|t| t.poly.flows.len()).sum::<usize>();
            merged_away += flows(&tus) - flows(&kept);
        }
        assert!(merged_away > 0, "no repeat was dropped");
        // every field was set in some unit
        for field in blank.as_object().expect("a struct").keys() {
            assert!(shown.contains_key(field), "{field}");
        }
    }

    /// One that does not decode fails the build, on whichever thread it is gathered.
    #[test]
    fn a_damaged_stored_result_is_an_error() {
        let tus = units();
        let feed = |take: &mut dyn FnMut(usize, GatheredTu)| {
            for (i, tu) in tus.iter().enumerate() {
                let mut raw = stored(tu);
                if i == 1 {
                    raw.bytes.pop();
                }
                take(i, GatheredTu::Raw(raw));
            }
            Ok(())
        };
        let new = || new(tus.len(), &[0; 6], &[]);
        let failed = [
            one_run(new(), feed).err(),
            in_runs(2, tus.len(), new, feed).err(),
        ];
        for e in failed {
            let e = format!("{:#}", e.expect("an error"));
            assert!(e.contains("번역 단위 1의 캐시 결과가 깨짐"), "{e}");
        }
    }
}
