use crate::parse::{Sites, Tu};
use crate::report::ERRORS_KEPT;
use crate::{BuildReport, Merged, parse};
use indexmap::IndexMap;
use std::collections::{HashMap, HashSet};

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
    /// the failed units and the error lines of the report
    pub(super) report: BuildReport,
    /// the call sites' counts (their places are in `unresolved_at`)
    pub(super) sites: Sites,
    /// the unresolved calls' places, each once, in the order first seen (C3-3), and how many
    /// unresolved calls each stands for across the units
    pub(super) unresolved_at: IndexMap<String, usize>,
    /// definitions merged by (USR, file, line): one function seen by several units is one, and
    /// two programs' functions of the same name (each `main`) stay two
    pub(super) merged: Vec<Merged>,
    /// USR → (file, start line, primary-file variant unit, merged index)
    pub(super) by_key: atlas_model::fx::FxHashMap<String, Vec<DefEntry>>,
    /// C3-3: (merged index, position) → the kept calls there (indices into its `calls`), from a
    /// function's second definition on. A header function read by hundreds of units brings its
    /// calls from each; looking them up in the kept list was quadratic in a large C++ repository
    pub(super) kept_calls: atlas_model::fx::FxHashMap<(usize, parse::At), Vec<usize>>,
    /// (merged index, position) → kept implicit destructors there (indices into `implicit_dtors`)
    pub(super) kept_dtors: atlas_model::fx::FxHashMap<(usize, parse::At), Vec<usize>>,
    /// (merged index, position) → kept template bindings there (indices into `template_bindings`)
    pub(super) kept_bindings: atlas_model::fx::FxHashMap<(usize, parse::At), Vec<usize>>,
    /// virtual method → the methods it overrides directly
    pub(super) bases: HashMap<String, Vec<String>>,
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
    /// virtual method → the groups of the units that declare or define it
    pub(super) base_groups: HashMap<String, Vec<u64>>,
    /// the facts kept so far that `Gather::add` drops repeats of
    seen_word_calls: Seen,
    seen_call_facts: Seen,
    seen_classes: Seen,
    /// Deduplicated global repository non-call symbol table across all gathered TUs (C1).
    pub(super) ref_symbols: Vec<parse::RawRefSymbol>,
    /// `symbol` (Clang USR or `macro:<file>:<line>:<name>`) -> index into `ref_symbols`.
    ref_sym_by_key: atlas_model::fx::FxHashMap<String, u32>,
}

/// What `assemble` reads of [`Gather`] ([`Gather::into_parts`]); the fields mean the same.
pub(super) struct Gathered {
    pub(super) report: BuildReport,
    pub(super) sites: Sites,
    pub(super) unresolved_at: IndexMap<String, usize>,
    pub(super) merged: Vec<Merged>,
    pub(super) bases: HashMap<String, Vec<String>>,
    pub(super) tus: Vec<Tu>,
    pub(super) unit_bad: Vec<bool>,
    pub(super) unit_owners: Vec<Vec<usize>>,
    pub(super) groups: Vec<usize>,
    pub(super) witnesses: Witnesses,
    pub(super) base_groups: HashMap<String, Vec<u64>>,
    pub(super) ref_symbols: Vec<parse::RawRefSymbol>,
}

/// (file, start line, primary-file variant unit, merged index).
type DefEntry = (String, u32, Option<usize>, usize);

/// Facts kept from the units so far, by (group, hash): (unit, place in its kept list).
type Seen = atlas_model::fx::FxHashMap<(Option<usize>, u64), Vec<(usize, usize)>>;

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
fn hash_of(x: &impl std::hash::Hash) -> u64 {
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
    let mut out: Vec<T> = Vec::new();
    for x in list {
        let places = seen.entry((group, hash(&x))).or_default();
        let repeat = places.iter().any(|&(u, p)| {
            if u == ui {
                out[p] == x
            } else {
                kept(u)[p] == x
            }
        });
        if !repeat {
            places.push((ui, out.len()));
            out.push(x);
        }
    }
    out.shrink_to_fit();
    out
}

/// Adds `overrides` to the methods `usr` overrides directly, each once.
fn add_bases(bases: &mut HashMap<String, Vec<String>>, usr: &str, overrides: &[String]) {
    if overrides.is_empty() {
        return;
    }
    let add = |e: &mut Vec<String>| {
        for b in overrides {
            if !e.contains(b) {
                e.push(b.clone());
            }
        }
    };
    match bases.get_mut(usr) {
        Some(e) => add(e),
        None => {
            let mut e = Vec::new();
            add(&mut e);
            bases.insert(usr.to_string(), e);
        }
    }
}

impl Gather {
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

    /// The parts `assemble` reads; the lookups only the units' coming used are let go here.
    pub(super) fn into_parts(self) -> Gathered {
        let Self {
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
            ..
        } = self;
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
    pub(super) fn add_bases(&mut self, ui: usize, usr: &str, overrides: &[String]) {
        if !overrides.is_empty() {
            add_bases(&mut self.bases, usr, overrides);
            add_group(
                self.base_groups.entry(usr.into()).or_default(),
                self.groups[ui],
            );
        }
    }

    fn intern_ref_symbols(&mut self, syms: Vec<parse::RawRefSymbol>) -> Vec<u32> {
        // SHA-256("") truncated to 16 hex: empty field list on a forward-declared record.
        const EMPTY_RECORD_SIG: &str = "{e3b0c44298fc1c14}";
        let mut remap = Vec::with_capacity(syms.len());
        for s in syms {
            let ix = match self.ref_sym_by_key.get(&s.symbol) {
                Some(&existing) => {
                    let cur = &mut self.ref_symbols[existing as usize];
                    // Pick canonical location deterministically across TU arrival orders.
                    if (&s.file, s.line) < (&cur.file, cur.line) {
                        cur.file = s.file;
                        cur.line = s.line;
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
                    if (rank(&s.sig), s.sig.as_str()) < (rank(&cur.sig), cur.sig.as_str()) {
                        cur.sig = s.sig;
                    }
                    existing
                }
                None => {
                    let ix = self.ref_symbols.len() as u32;
                    self.ref_sym_by_key.insert(s.symbol.clone(), ix);
                    self.ref_symbols.push(s);
                    ix
                }
            };
            remap.push(ix);
        }
        remap
    }

    /// Takes the next unit's result.
    pub(super) fn add(&mut self, mut tu: Tu) {
        let ui = self.tus.len();
        let bad = tu.failed.is_some() || tu.error_count > 0 || tu.missing_include;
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
        self.drop_repeats(ui, &mut tu);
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
    fn drop_repeats(&mut self, ui: usize, tu: &mut Tu) {
        let tus = &self.tus;
        let target = self.groups.get(ui).copied();
        tu.cli.calls = keep_new(
            std::mem::take(&mut tu.cli.calls),
            ui,
            target,
            &mut self.seen_word_calls,
            |c| hash_of(&(&c.func, &c.callee, c.arg, &c.word, c.branch)),
            |u| &tus[u].cli.calls,
        );
        // a unit of the same group: a test unit's fact does not stand for a production one
        tu.indirect.calls = keep_new(
            std::mem::take(&mut tu.indirect.calls),
            ui,
            target,
            &mut self.seen_call_facts,
            |c| hash_of(&(&c.owner, &c.usr, c.dynamic, c.fwd, &c.obj, &c.obj_t)),
            |u| &tus[u].indirect.calls,
        );
        tu.tests_api.classes = keep_new(
            std::mem::take(&mut tu.tests_api.classes),
            ui,
            None,
            &mut self.seen_classes,
            |c| hash_of(&(&c.usr, c.line, c.exported, &c.public)),
            |u| &tus[u].tests_api.classes,
        );
    }

    /// The unit's failure, error lines and call sites in the report's counts; its error lines
    /// and unresolved places are taken.
    fn count(&mut self, tu: &mut Tu) {
        count_failures(&mut self.report, tu);
        tu.errors = Vec::new();
        let (s, sites) = (&mut tu.sites, &mut self.sites);
        sites.total += s.total;
        sites.repo += s.repo;
        sites.external += s.external;
        sites.indirect += s.indirect;
        sites.dependent += s.dependent;
        sites.unresolved += s.unresolved;
        sites.copies += s.copies;
        sites.conversions += s.conversions;
        sites.type_param += s.type_param;
        // C3-3: a set that keeps the order, so that a large repository's tens of thousands of
        // unresolved calls are not compared with each other
        for u in std::mem::take(&mut s.unresolved_at) {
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
    bases: &HashMap<String, Vec<String>>,
    base_groups: &HashMap<String, Vec<u64>>,
) -> HashMap<String, Vec<String>> {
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
