//! S1: the facts of a project PCH's declarations, read once per process from the PCH alone (its
//! bundle), and the units on that PCH visited without them.
//!
//! A bundle is the [`Tu`] of an empty unit on the PCH, with every file the PCH declares in. A
//! unit's root visit leaves out what the PCH declares in those files ([`FileClass::SkipPch`]),
//! and the namespaces it keeps there are dropped before the walk; the walk then sees the PCH's
//! classes whole. The unit's facts come after the bundle's ([`synthesize`]), in the order one
//! walk of both makes them: the PCH's declarations come first in a unit. A unit whose own
//! declarations change what the bundle's walk saw (a polymorphic class the PCH declares and the
//! unit defines, a library marker it defines, the base arguments of a template the PCH declares, a
//! PCH file it includes again unguarded) is tainted: it is walked again from the start, whole.
//! A virtual function the PCH defaults is defined by the units that use it, and their walk
//! has no declaration of it: the bundle's is left out of theirs.
use crate::parse::{Scope, Tu};
use atlas_clang_ext::FileClass;
use clang::{Entity, EntityKind};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};

/// Whether units parse beside their PCH's bundle, unless [`forced`].
const ON: bool = false;

#[cfg(test)]
thread_local! {
    /// The units on this thread walked again whole beside a bundle.
    pub(crate) static WALKED_AGAIN: Cell<u32> = const { Cell::new(0) };
}

/// What [`forced`] says: 0 nothing, 1 off, 2 on.
static FORCED: AtomicU8 = AtomicU8::new(0);

/// Whether the units parsed now use bundles.
pub(crate) fn enabled() -> bool {
    match FORCED.load(Ordering::Relaxed) {
        0 => ON,
        f => f == 2,
    }
}

/// `f` with bundles on or off for the units it parses.
pub(crate) fn forced<T>(on: bool, f: impl FnOnce() -> T) -> T {
    let before = FORCED.swap(1 + u8::from(on), Ordering::Relaxed);
    let out = f();
    FORCED.store(before, Ordering::Relaxed);
    out
}

/// Whether a unit on `pch` parses beside its bundle: a PCH whose declarations the unit's root
/// visit reads, with a repository file among them.
pub(crate) fn fits(pch: &crate::pch::Pch) -> bool {
    enabled() && !pch.external_only && pch.loaded_pp_mode != atlas_clang_ext::LoadedPpMode::SkipAll
}

/// A template parameter as a bundle keeps it: its template's USR, the number of templates
/// around that one, and its position among the template's parameters.
pub(crate) type BaseKey = (String, u32, u32);

/// A function the PCH defaults: its USR, and where it is declared (the file as libclang names
/// it, line, column).
type Defaulted = (String, PathBuf, u32, u32);

/// The name of the empty main file a bundle is read with.
const MAIN: &str = "atlas-pch-bundle";

/// What one PCH's declarations give.
pub(crate) struct PchBundle {
    pub(crate) facts: Tu,
    /// a standard algorithm runs a lambda or functor the PCH declares
    pub(crate) callback: bool,
    /// every file the PCH declares in, normalized
    pub(crate) files: HashSet<PathBuf>,
    /// the template parameters the PCH's base classes bind to their arguments
    bound: HashSet<BaseKey>,
    /// the template parameters whose base arguments the PCH's functions look up
    looked_up: HashSet<BaseKey>,
    /// the virtual functions the PCH defaults and does not define
    defaulted: Vec<Defaulted>,
    /// `facts`' families merged by [`after`], as values
    values: [Value; 8],
}

/// The bundles a process read, by the PCH's path: none for a PCH that does not parse alone.
pub(crate) type Memo = RefCell<HashMap<PathBuf, Option<std::rc::Rc<PchBundle>>>>;

impl PchBundle {
    pub(crate) fn new(facts: Tu, callback: bool, files: HashSet<PathBuf>, w: Walk) -> Self {
        let f = &facts;
        let values = [
            json(&f.sites),
            json(&f.http),
            json(&f.tcl),
            json(&f.py),
            json(&f.tests_api),
            json(&f.indirect),
            json(&f.poly),
            json(&f.tpl_inst),
        ];
        Self {
            callback,
            files,
            bound: w.bound.into_inner(),
            looked_up: w.looked_up.into_inner(),
            defaulted: w.defaulted.into_inner(),
            values,
            facts,
        }
    }

    /// Whether `e` is written in a file the PCH declares in.
    pub(crate) fn holds(&self, e: &Entity, scope: &Scope) -> bool {
        file_of(e).is_some_and(|f| self.files.contains(&scope.normalize(&f)))
    }

    /// The defaulted virtual functions of the PCH that unit `tu` defines: none when one of
    /// them is not found there.
    pub(crate) fn defined_in(&self, tu: &clang::TranslationUnit) -> Option<HashSet<String>> {
        let mut defined = HashSet::new();
        for (usr, path, line, column) in &self.defaulted {
            let e = tu
                .get_file(path)?
                .get_location(*line, *column)
                .get_entity()?;
            if e.get_usr()?.0 != *usr {
                return None;
            }
            if e.is_definition() {
                defined.insert(usr.clone());
            }
        }
        Some(defined)
    }
}

/// A walk's part in S1: reading a bundle (`bundle` none), or a unit's walk beside one.
#[derive(Default)]
pub(crate) struct Walk<'b> {
    pub(crate) bundle: Option<&'b PchBundle>,
    bound: RefCell<HashSet<BaseKey>>,
    looked_up: RefCell<HashSet<BaseKey>>,
    defaulted: RefCell<Vec<Defaulted>>,
    tainted: Cell<bool>,
}

impl<'b> Walk<'b> {
    pub(crate) fn beside(bundle: &'b PchBundle) -> Self {
        Self {
            bundle: Some(bundle),
            ..Self::default()
        }
    }

    pub(crate) fn taint(&self) {
        self.tainted.set(true);
    }

    pub(crate) fn tainted(&self) -> bool {
        self.tainted.get()
    }

    /// A class the unit defines that the PCH declares: the bundle's walk saw it incomplete, and
    /// a class with a base or a virtual method is a polymorphic one to a walk (poly).
    pub(crate) fn defined(&self, e: Entity, scope: &Scope) {
        if let Some(b) = self.bundle
            && matches!(
                e.get_kind(),
                EntityKind::ClassDecl
                    | EntityKind::StructDecl
                    | EntityKind::ClassTemplate
                    | EntityKind::ClassTemplatePartialSpecialization
            )
            && e.is_definition()
            && b.holds(&e.get_canonical_entity(), scope)
            && e.get_children().iter().any(dynamic)
        {
            self.taint();
        }
    }

    /// The walk binds template parameter `p` to a base class's argument: beside a bundle whose
    /// functions look its arguments up, they would have found more.
    pub(crate) fn bound(&self, p: Entity) {
        self.note(p, |b| &b.looked_up, &self.bound);
    }

    /// A function looks up the base arguments of `p`: beside a bundle that binds it, it would
    /// have found more.
    pub(crate) fn looked_up(&self, p: Entity) {
        self.note(p, |b| &b.bound, &self.looked_up);
    }

    /// A virtual function `e` the PCH defaults and does not define, read into a bundle.
    pub(crate) fn defaulted(&self, e: Entity) {
        if self.bundle.is_none()
            && let Some(usr) = e.get_usr()
            && let Some(at) = e.get_location().map(|l| l.get_file_location())
            && let Some(file) = at.file
        {
            let row = (usr.0, file.get_path(), at.line, at.column);
            self.defaulted.borrow_mut().push(row);
        }
    }

    fn note(
        &self,
        p: Entity,
        theirs: impl Fn(&PchBundle) -> &HashSet<BaseKey>,
        ours: &RefCell<HashSet<BaseKey>>,
    ) {
        let key = base_key(p);
        match (self.bundle, key) {
            (Some(b), Some(key)) if !theirs(b).contains(&key) => {}
            (Some(_), _) => self.taint(),
            (None, Some(key)) => {
                ours.borrow_mut().insert(key);
            }
            (None, None) => {}
        }
    }
}

/// A base, a virtual method or a method that overrides: what makes a class polymorphic.
fn dynamic(c: &Entity) -> bool {
    c.get_kind() == EntityKind::BaseSpecifier
        || c.is_virtual_method()
        || (c.get_children().iter()).any(|a| {
            matches!(
                a.get_kind(),
                EntityKind::OverrideAttr | EntityKind::FinalAttr
            )
        })
}

/// The PCH a unit's arguments include.
pub(crate) fn pch_of(args: &[String]) -> Option<PathBuf> {
    let at = args.iter().rposition(|a| a == "-include-pch")?;
    args.get(at + 1).map(PathBuf::from)
}

/// The empty main file beside `file` a bundle is read with, and the unit's arguments without
/// the headers it includes before its text: only the PCH's declarations are read.
pub(crate) fn empty_unit(file: &Path, args: &[String]) -> (PathBuf, Vec<String>) {
    let ext = file.extension().and_then(|e| e.to_str()).unwrap_or("cc");
    let mut kept = Vec::with_capacity(args.len());
    let mut skip = false;
    for a in args {
        if std::mem::take(&mut skip) {
            continue;
        }
        let forced = ["-include", "-imacros", "--include"]
            .iter()
            .find(|f| a.starts_with(**f) && !a.starts_with("-include-pch"));
        match forced {
            Some(f) => skip = a.len() == f.len(),
            None => kept.push(a.clone()),
        }
    }
    (file.with_file_name(format!("{MAIN}.{ext}")), kept)
}

/// How the root visit of a walk takes file `p`: a unit's walk beside a bundle leaves out what
/// the PCH declares in the bundle's files.
pub(crate) fn classify(walk: Option<&Walk>, p: &Path, scope: &Scope) -> FileClass {
    if walk
        .and_then(|w| w.bundle)
        .is_some_and(|b| b.files.contains(&scope.normalize(p)))
    {
        return FileClass::SkipPch;
    }
    if scope.relative(p).is_some() {
        FileClass::Repo
    } else {
        FileClass::Outside
    }
}

/// The files the PCH declares in: what a visit asks about, every declaration of the PCH left
/// out, the namespaces it keeps entered. None without the decl filter (ABI v3).
pub(crate) fn census(
    ext: &atlas_clang_ext::AtlasClangExt,
    root: Entity,
    scope: &Scope,
) -> Option<HashSet<PathBuf>> {
    let files = RefCell::new(HashSet::new());
    let filter = atlas_clang_ext::DeclFilter {
        loaded_pp_mode: atlas_clang_ext::LoadedPpMode::SkipAll,
        skip_non_ancestor_sys_ns: true,
        skip_pch_files: true,
        pinned_namespaces: crate::vendored::marker_namespaces(),
        ..Default::default()
    };
    let classify = |p: &Path| {
        if p.file_stem().and_then(|s| s.to_str()) != Some(MAIN) {
            files.borrow_mut().insert(scope.normalize(p));
        }
        FileClass::SkipPch
    };
    ext.with_decl_filter(&filter, classify, || {
        root.visit_children(|e, _| {
            if open(e.get_kind()) {
                clang::EntityVisitResult::Recurse
            } else {
                clang::EntityVisitResult::Continue
            }
        })
    })?;
    Some(files.into_inner())
}

/// A namespace, linkage specification or unexposed declaration: what the root visit keeps
/// in a PCH's file that a repository file is included from.
pub(crate) fn open(k: EntityKind) -> bool {
    matches!(
        k,
        EntityKind::Namespace | EntityKind::LinkageSpec | EntityKind::UnexposedDecl
    )
}

/// A unit's root children beside `b` before its walk: the PCH's namespaces the root visit
/// kept are dropped. Tainted when the unit has other libraries than the bundle's, or when it
/// includes a file of the PCH again that has no include guard and that the walk enters.
pub(crate) fn before_walk<'tu>(
    b: &PchBundle,
    w: &Walk,
    (tu, scope): (&clang::TranslationUnit<'tu>, &Scope),
    vendored: &[String],
    directives: &HashMap<PathBuf, Vec<Option<PathBuf>>>,
    decls: &mut Vec<Entity<'tu>>,
) {
    let held = |p: &Path| b.files.contains(&scope.normalize(p));
    // the walk enters a repository file's namespaces, and those of a file outside the system
    // headers; it visits a repository file's macro expansions
    let entered = |f: &clang::source::File| {
        scope.relative(&f.get_path()).is_some() || !f.get_location(1, 1).is_in_system_header()
    };
    let again = (directives.iter())
        .filter(|(source, _)| !held(source))
        .flat_map(|(_, targets)| targets.iter().flatten())
        .filter(|t| held(t))
        .any(|t| {
            tu.get_file(t)
                .is_none_or(|f| !f.is_include_guarded() && entered(&f))
        });
    if again || vendored != b.facts.vendored {
        w.taint();
    }
    decls.retain(|d| !(open(d.get_kind()) && b.holds(d, scope)));
}

fn file_of(e: &Entity) -> Option<PathBuf> {
    let file = e.get_location()?.get_expansion_location().file?;
    Some(file.get_path())
}

/// The key of template parameter `p`: none when its template has no USR.
fn base_key(p: Entity) -> Option<BaseKey> {
    let template = p.get_semantic_parent()?;
    let usr = template.get_usr()?.0;
    let index = template
        .get_children()
        .into_iter()
        .filter(|c| {
            matches!(
                c.get_kind(),
                EntityKind::TemplateTypeParameter
                    | EntityKind::NonTypeTemplateParameter
                    | EntityKind::TemplateTemplateParameter
            )
        })
        .position(|c| c == p)?;
    let mut depth = 0;
    let mut up = template.get_semantic_parent();
    while let Some(e) = up.filter(|e| e.get_kind() != EntityKind::TranslationUnit) {
        if matches!(
            e.get_kind(),
            EntityKind::ClassTemplate
                | EntityKind::ClassTemplatePartialSpecialization
                | EntityKind::FunctionTemplate
        ) {
            depth += 1;
        }
        up = e.get_semantic_parent();
    }
    Some((usr, depth, u32::try_from(index).ok()?))
}

/// The unit's facts `tu` after the bundle's: one unit's facts, as one walk of both makes them.
/// The bundle's declarations of the functions the unit `defined` are left out.
pub(crate) fn synthesize(b: &PchBundle, mut tu: Tu, defined: &HashSet<String>) -> Tu {
    let f = &b.facts;
    let mut symbols = f.ref_symbols.clone();
    let mut at: HashMap<String, u32> = (symbols.iter().enumerate())
        .map(|(i, s)| (s.symbol.clone(), i as u32))
        .collect();
    let remap: Vec<u32> = std::mem::take(&mut tu.ref_symbols)
        .into_iter()
        .map(|s| {
            *at.entry(s.symbol.clone()).or_insert_with(|| {
                symbols.push(s);
                (symbols.len() - 1) as u32
            })
        })
        .collect();
    // a function's references are in the order of the unit's symbols (refs.rs)
    for refs in tu.defs.iter_mut().map(|d| &mut d.refs) {
        refs.iter_mut().for_each(|r| r.sym = remap[r.sym as usize]);
        refs.sort_by_key(|r| (r.sym, r.line));
    }
    tu.ref_symbols = symbols;
    tu.defs = [f.defs.clone(), std::mem::take(&mut tu.defs)].concat();
    let declared = f.virtuals.iter().filter(|v| !defined.contains(&v.usr));
    tu.virtuals = declared
        .cloned()
        .chain(std::mem::take(&mut tu.virtuals))
        .collect();
    tu.member_ptr = [f.member_ptr.clone(), std::mem::take(&mut tu.member_ptr)].concat();
    let mut cli = f.cli.clone();
    cli.append(std::mem::take(&mut tu.cli));
    tu.cli = cli;
    let owners = f.indirect.owners.len() as u32;
    tu.indirect.sites.iter_mut().for_each(|s| s.owner += owners);
    tu.indirect.calls.iter_mut().for_each(|c| c.owner += owners);
    let v = &b.values;
    tu.sites = after(v[0].clone(), std::mem::take(&mut tu.sites));
    tu.http = after(v[1].clone(), std::mem::take(&mut tu.http));
    tu.tcl = after(v[2].clone(), std::mem::take(&mut tu.tcl));
    tu.py = after(v[3].clone(), std::mem::take(&mut tu.py));
    tu.tests_api = after(v[4].clone(), std::mem::take(&mut tu.tests_api));
    tu.indirect = after(v[5].clone(), std::mem::take(&mut tu.indirect));
    let mut poly = v[6].clone();
    if let Some(flows) = poly["flows"].as_array_mut() {
        // a declaration's entry flows: `[{"Param": [usr, i]}, "OpenEntry"]` (poly::Facts)
        let opened = |f: &Value| {
            f[1] == "OpenEntry"
                && f[0]["Param"][0]
                    .as_str()
                    .is_some_and(|u| defined.contains(u))
        };
        flows.retain(|f| !opened(f));
    }
    tu.poly = after(poly, std::mem::take(&mut tu.poly));
    tu.tpl_inst = after(v[7].clone(), std::mem::take(&mut tu.tpl_inst));
    tu.refs_op_unknown += f.refs_op_unknown;
    tu
}

fn json<T: Serialize>(x: &T) -> Value {
    serde_json::to_value(x).expect("facts are JSON")
}

/// `own` after the facts `base` of the same type: lists one after the other (a set's values
/// once), maps by key, counts added. The families with fields private to their modules are
/// merged through their serialized form.
fn after<T: Serialize + DeserializeOwned>(mut all: Value, own: T) -> T {
    join(&mut all, json(&own), 0);
    serde_json::from_value(all).expect("facts are JSON")
}

/// `own` into `base` at `depth`: 0 the facts, 1 their fields, below that a map's values,
/// where an equal value is the same fact.
fn join(base: &mut Value, own: Value, depth: u8) {
    match (base, own) {
        (Value::Array(a), Value::Array(b)) => a.extend(b),
        (Value::Number(a), Value::Number(b)) if depth == 1 => {
            *a = (a.as_u64().unwrap_or(0) + b.as_u64().unwrap_or(0)).into();
        }
        (Value::Object(a), Value::Object(b)) => {
            for (k, v) in b {
                match a.get_mut(&k) {
                    None => {
                        a.insert(k, v);
                    }
                    Some(old) if depth == 0 || *old != v => {
                        join(old, v, depth.saturating_add(1));
                    }
                    Some(_) => {}
                }
            }
        }
        (base, own) => *base = own,
    }
}
