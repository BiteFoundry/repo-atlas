//! A stored result read straight into the gather of its unit's run ([`Gather::add_raw`]). Most of
//! what a unit shows is its headers', which an earlier unit showed too: a value is read with its
//! strings borrowed from the result's string table ([`Stored`]), and copied only when it is kept.
use super::*;
use crate::cache::RawTu;
use crate::cli::FnRef;
use crate::indirect::CallFact;
use crate::parse::{
    At, Call, FnKind, ImplicitDtor, RawRefSymbol, RawRefUse, Receiver, TemplateBinding,
    TemplateStep, TemplateTarget, Virtual,
};
use crate::poly::{Method, Origin};
use crate::sorted_vec::SortedVec;
use crate::tests_api::Class;
use crate::tpl_inst::PendingConstraint;
use crate::worker::{Fields, split_table};
use atlas_model::schema::RefKind;
use serde::Deserialize;
use std::path::PathBuf;

/// A value of a stored result, and what it is read as: the same fields, its strings borrowed. Both
/// hash alike where both do, so that parsed and stored units find each other's facts.
pub(crate) trait Stored: Sized {
    type Ref<'t>: Deserialize<'t>;
    fn same_as(&self, r: &Self::Ref<'_>) -> bool;
    fn make(r: Self::Ref<'_>) -> Self;
}

impl Stored for String {
    type Ref<'t> = &'t str;

    fn same_as(&self, r: &&str) -> bool {
        self == r
    }

    fn make(r: &str) -> Self {
        r.into()
    }
}

/// Values with no string in them, or too few in a build to matter.
macro_rules! stored_as_is {
    ($($t:ty),* $(,)?) => {$(
        impl Stored for $t {
            type Ref<'t> = $t;

            fn same_as(&self, r: &$t) -> bool {
                self == r
            }

            fn make(r: $t) -> Self {
                r
            }
        }
    )*};
}

stored_as_is!(
    bool,
    u32,
    usize,
    At,
    FnKind,
    PendingConstraint,
    RawRefUse,
    RefKind
);

impl<T: Stored> Stored for Option<T> {
    type Ref<'t> = Option<T::Ref<'t>>;

    fn same_as(&self, r: &Self::Ref<'_>) -> bool {
        match (self, r) {
            (Some(a), Some(b)) => a.same_as(b),
            (None, None) => true,
            _ => false,
        }
    }

    fn make(r: Self::Ref<'_>) -> Self {
        r.map(T::make)
    }
}

impl<T: Stored> Stored for Box<T> {
    type Ref<'t> = T::Ref<'t>;

    fn same_as(&self, r: &Self::Ref<'_>) -> bool {
        T::same_as(self, r)
    }

    fn make(r: Self::Ref<'_>) -> Self {
        Self::new(T::make(r))
    }
}

impl<T: Stored> Stored for Vec<T> {
    type Ref<'t> = Vec<T::Ref<'t>>;

    fn same_as(&self, r: &Self::Ref<'_>) -> bool {
        self.len() == r.len() && self.iter().zip(r).all(|(a, b)| a.same_as(b))
    }

    fn make(r: Self::Ref<'_>) -> Self {
        // not collected: that would keep the borrowed values' larger allocation
        let mut all = Self::with_capacity(r.len());
        all.extend(r.into_iter().map(T::make));
        all
    }
}

impl Stored for SortedVec<String> {
    type Ref<'t> = Vec<&'t str>;

    fn same_as(&self, r: &Vec<&str>) -> bool {
        self.iter().eq(r)
    }

    fn make(r: Vec<&str>) -> Self {
        r.into_iter().map(String::from).collect()
    }
}

impl<A: Stored, B: Stored> Stored for (A, B) {
    type Ref<'t> = (A::Ref<'t>, B::Ref<'t>);

    fn same_as(&self, r: &Self::Ref<'_>) -> bool {
        self.0.same_as(&r.0) && self.1.same_as(&r.1)
    }

    fn make(r: Self::Ref<'_>) -> Self {
        (A::make(r.0), B::make(r.1))
    }
}

impl<A: Stored, B: Stored, C: Stored> Stored for (A, B, C) {
    type Ref<'t> = (A::Ref<'t>, B::Ref<'t>, C::Ref<'t>);

    fn same_as(&self, r: &Self::Ref<'_>) -> bool {
        self.0.same_as(&r.0) && self.1.same_as(&r.1) && self.2.same_as(&r.2)
    }

    fn make(r: Self::Ref<'_>) -> Self {
        (A::make(r.0), B::make(r.1), C::make(r.2))
    }
}

/// [`Stored`] of a struct, given its fields in their order.
macro_rules! stored {
    ($($(#[$m:meta])* $t:ident as $r:ident { $($f:ident: $ft:ty),* $(,)? })*) => {$(
        $(#[$m])*
        #[derive(Deserialize)]
        #[serde(bound(deserialize = "'de: 't"))]
        pub(crate) struct $r<'t> {
            $(pub(crate) $f: <$ft as Stored>::Ref<'t>,)*
        }

        impl Stored for $t {
            type Ref<'t> = $r<'t>;

            fn same_as(&self, r: &$r) -> bool {
                $(self.$f.same_as(&r.$f))&&*
            }

            fn make(r: $r) -> Self {
                Self { $($f: Stored::make(r.$f),)* }
            }
        }
    )*};
}

stored! {
    Def as DefRef {
        usr: String,
        kind: FnKind,
        template: bool,
        scope: Vec<String>,
        namespaces: usize,
        name: String,
        params: String,
        file: String,
        start: At,
        end: At,
        body_line: Option<u32>,
        internal: bool,
        comment: Option<String>,
        overrides: Vec<String>,
        calls: Vec<Call>,
        implicit_dtors: Vec<ImplicitDtor>,
        dead_dtors: Vec<String>,
        template_bindings: Vec<TemplateBinding>,
        qualifiers: Vec<String>,
        access: Option<String>,
        decl_site: Option<(String, u32, u32)>,
        override_refs: Vec<(String, String)>,
        unresolved_at: Vec<At>,
        external_at: Vec<At>,
        cond_at: Vec<(At, Vec<String>)>,
        refs: Vec<RawRefUse>,
        sem_hash: Option<String>,
        sem_lines: Option<u32>,
    }
    Call as CallRef {
        usr: String,
        dynamic: bool,
        inferred: bool,
        at: At,
        recv_slot: Option<Box<Receiver>>,
        pending: Vec<PendingConstraint>,
        macro_name: Option<String>,
        loop_depth: u32,
        cond: Vec<String>,
        external: bool,
        generated: bool,
    }
    Receiver as ReceiverRef { origin: Origin, recv_class: Option<String> }
    ImplicitDtor as ImplicitDtorRef {
        base_cleanup: bool,
        dynamic: bool,
        recv_slot: Option<Box<Receiver>>,
        usr: String,
        at: At,
    }
    TemplateBinding as TemplateBindingRef {
        callee_usr: String,
        binding_key: String,
        targets: Vec<TemplateTarget>,
        steps: Vec<TemplateStep>,
        at: At,
    }
    TemplateTarget as TemplateTargetRef { usr: String, dynamic: bool }
    TemplateStep as TemplateStepRef {
        from_usr: String,
        from_key: String,
        to_usr: String,
        to_key: String,
        targets: Vec<TemplateTarget>,
    }
    Virtual as VirtualRef { usr: String, overrides: Vec<String> }
    RawRefSymbol as RefSymbolRef {
        symbol: String,
        name: String,
        kind: RefKind,
        file: String,
        line: u32,
        sig: String,
    }
    Class as ClassRef {
        usr: String,
        file: String,
        line: u32,
        exported: bool,
        bases: Vec<String>,
        public: Vec<(String, u32)>,
    }
    Decl as DeclRef { usr: String, file: String, line: u32, c: bool, vis: Option<String> }
    Flow as FlowRef {
        local: bool,
        field_default: bool,
        to: String,
        from: Vec<Val>,
        table: Option<String>,
        virt: Option<(String, usize)>,
    }
    #[derive(PartialEq, Hash)]
    FnRef as FnRefRef { usr: String, file: String, line: u32 }
    CallFact as CallFactRef {
        owner: u32,
        usr: String,
        dynamic: bool,
        fwd: bool,
        actuals: Vec<(usize, Option<String>, Vec<Val>)>,
        in_lambda: bool,
        obj: Option<String>,
        obj_t: Option<String>,
    }
    Method as MethodRef { class: String, pure: bool }
}

/// [`Val`] as a stored result is read ([`Stored`]): the same variants, so that it hashes alike.
#[derive(Hash, Deserialize)]
#[serde(bound(deserialize = "'de: 't"))]
pub(crate) enum ValRef<'t> {
    Fn {
        usr: &'t str,
        def: Option<(&'t str, u32)>,
        dynamic: bool,
    },
    Slot(&'t str),
    Member {
        object: &'t str,
        field: &'t str,
    },
    Ret {
        usr: &'t str,
        dynamic: bool,
    },
    Null,
    Leaf,
}

impl Stored for Val {
    type Ref<'t> = ValRef<'t>;

    fn same_as(&self, r: &ValRef) -> bool {
        use ValRef as R;
        match (self, r) {
            (
                Self::Fn { usr, def, dynamic },
                R::Fn {
                    usr: u,
                    def: at,
                    dynamic: d,
                },
            ) => usr == u && dynamic == d && def.same_as(at),
            (Self::Slot(a), R::Slot(b)) => a == b,
            (
                Self::Member { object, field },
                R::Member {
                    object: o,
                    field: f,
                },
            ) => object == o && field == f,
            (Self::Ret { usr, dynamic }, R::Ret { usr: u, dynamic: d }) => usr == u && dynamic == d,
            (Self::Null, R::Null) | (Self::Leaf, R::Leaf) => true,
            _ => false,
        }
    }

    fn make(r: ValRef) -> Self {
        match r {
            ValRef::Fn { usr, def, dynamic } => Self::Fn {
                usr: usr.into(),
                def: Stored::make(def),
                dynamic,
            },
            ValRef::Slot(s) => Self::Slot(s.into()),
            ValRef::Member { object, field } => Self::Member {
                object: object.into(),
                field: field.into(),
            },
            ValRef::Ret { usr, dynamic } => Self::Ret {
                usr: usr.into(),
                dynamic,
            },
            ValRef::Null => Self::Null,
            ValRef::Leaf => Self::Leaf,
        }
    }
}

/// Those of `shown` that `kept` lacks.
pub(crate) fn make_new<T: Stored>(kept: &[T], shown: Vec<T::Ref<'_>>) -> Vec<T> {
    (shown.into_iter())
        .filter(|s| !kept.iter().any(|k| k.same_as(s)))
        .map(T::make)
        .collect()
}

/// The unit whose facts are read, and the units gathered before it, from `first` on.
#[derive(Clone, Copy)]
struct Past<'a> {
    tus: &'a [Tu],
    first: usize,
    ui: usize,
}

/// [`keep_new_at`] of a list as it is read; `of` gives an earlier unit's kept list.
fn read_new<'t, 'a, T: Stored + 'a>(
    r: &mut Fields<'t>,
    past: Past<'a>,
    of: impl Fn(&'a Tu) -> &'a [T],
    seen: &mut Seen,
    mut key: impl FnMut(&T::Ref<'t>) -> Option<(Option<usize>, u64)>,
    same: impl Fn(usize, &T, &T::Ref<'t>) -> bool,
    mut placed: impl FnMut(&T::Ref<'t>, (usize, usize)),
) -> postcard::Result<Vec<T>> {
    let Past { tus, first, ui } = past;
    let mut list: Vec<T> = Vec::new();
    for _ in 0..r.read::<usize>()? {
        let x: T::Ref<'t> = r.read()?;
        if let Some(key) = key(&x) {
            let places = seen.entry(key).or_default();
            let found = places.iter().find(|&&(u, p)| {
                let one = if u == ui {
                    &list[p]
                } else {
                    &of(&tus[u - first])[p]
                };
                same(u, one, &x)
            });
            if let Some(&at) = found {
                placed(&x, at);
                continue;
            }
            places.push((ui, list.len()));
        }
        placed(&x, (ui, list.len()));
        list.push(T::make(x));
    }
    list.shrink_to_fit();
    Ok(list)
}

/// [`drop_entry_repeats`] of a map as it is read, noted in `shown` as its `list`.
fn read_entries<'t, 'a, V: Stored + 'a>(
    r: &mut Fields<'t>,
    (past, group): (Past<'a>, Option<usize>),
    of: impl Fn(&'a Tu) -> &'a FxHashMap<String, V>,
    seen: &mut SeenEntries,
    stands: impl Fn(&str, usize) -> bool,
    (mut shown, list): (Option<&mut Shown>, u8),
) -> postcard::Result<FxHashMap<String, V>> {
    let Past { tus, first, ui } = past;
    let mut map = FxHashMap::default();
    for _ in 0..r.read::<usize>()? {
        let usr: &str = r.read()?;
        let v: V::Ref<'t> = r.read()?;
        let hash = hash_of(&usr);
        let same = |u: usize| {
            let kept = tus.get(u - first).and_then(|t| of(t).get(usr));
            kept.is_some_and(|k| k.same_as(&v))
        };
        let keeper = (seen.entry(hash).or_default()).keeper((ui, group), same, |u| stands(usr, u));
        if keeper == ui {
            map.insert(usr.into(), V::make(v));
        } else if let Some(shown) = &mut shown {
            note_repeat(shown, list, ui, (keeper, hash));
        }
    }
    map.shrink_to_fit();
    Ok(map)
}

/// [`note_shown`] of a unit that comes itself, not with a run it was gathered in.
fn note_repeat(shown: &mut Shown, list: u8, ui: usize, to: (usize, u64)) {
    if to.0 != ui {
        add_group(shown.entry((list, to.0, to.1)).or_default(), ui);
    }
}

impl Gather {
    /// [`Self::add`] of a stored result: what it gives is the same. The fields are read in the
    /// order the result has them, so what `add` takes in another order waits for the rest. After
    /// an error, part of the unit is gathered.
    pub(super) fn add_raw(&mut self, raw: RawTu) -> postcard::Result<()> {
        let (table, body) = split_table(&raw.bytes, raw.places.as_deref())?;
        let r = &mut Fields::new(body, &table);
        let ui = self.first + self.tus.len();
        self.unit_bad.push(raw.bad);
        let file: String = r.read()?;
        let failed = r.read()?;
        let error_count = r.read()?;
        let errors = r.read()?;
        let diagnostics = r.read()?;
        let refs = self.read_defs(r, ui, &file)?;
        // a struct's fields are evaluated as they are written here: in the order of `Tu`
        let mut tu = Tu {
            file,
            failed,
            error_count,
            errors,
            diagnostics,
            defs: Vec::new(),
            virtuals: Vec::new(),
            sites: r.read()?,
            c: r.read()?,
            ir: r.read()?,
            ir_error: r.read()?,
            http: r.read()?,
            cli: r.read()?,
            tcl: r.read()?,
            py: r.read()?,
            tests_api: self.read_tests(r, ui)?,
            indirect: self.read_indirect(r, ui)?,
            member_ptr: r.read()?,
            poly: self.read_poly(r, ui)?,
            tpl_inst: r.read()?,
            // stored apart from it (`RawTu::includes`)
            includes: r.read::<Vec<PathBuf>>()?,
            missing_include: r.read()?,
            vendored: r.read()?,
            ir_skipped: r.read()?,
            error_categories: r.read()?,
            ref_symbols: self.read_ref_symbols(r, refs)?,
            refs_op_unknown: r.read()?,
        };
        if let Some(scope) = &self.coverage {
            self.report.unit_coverage.push(crate::UnitCoverage::new(
                scope,
                &tu.file,
                &raw.includes,
                tu.failed.is_some(),
                raw.bad,
            ));
        }
        self.count(&mut tu);
        self.report.refs_op_unknown += tu.refs_op_unknown;
        tu.includes = Vec::new();
        tu.vendored = Vec::new();
        self.drop_command_repeats(ui, &mut tu);
        self.drop_test_repeats(ui, &mut tu);
        self.tus.push(tu);
        Ok(())
    }

    /// Merges the definitions and takes the bases of the virtual methods after them; gives the
    /// definitions' references, whose symbols come last, by function.
    fn read_defs<'t>(
        &mut self,
        r: &mut Fields<'t>,
        ui: usize,
        file: &str,
    ) -> postcard::Result<Vec<(usize, Vec<RawRefUse>)>> {
        let (mut refs, mut bases) = (Vec::new(), Vec::new());
        for _ in 0..r.read::<usize>()? {
            let mut d: DefRef<'t> = r.read()?;
            if !d.overrides.is_empty() {
                bases.push((d.usr, std::mem::take(&mut d.overrides)));
            }
            let uses = std::mem::take(&mut d.refs);
            let i = self.merge_raw(ui, file, d);
            if !uses.is_empty() {
                refs.push((i, uses));
            }
        }
        for _ in 0..r.read::<usize>()? {
            let v: VirtualRef = r.read()?;
            self.add_bases(ui, v.usr, &v.overrides);
        }
        for (usr, overrides) in bases {
            self.add_bases(ui, usr, &overrides);
        }
        Ok(refs)
    }

    /// Interns the unit's symbols and merges `refs`, the references to them; the list left in its
    /// result is empty.
    fn read_ref_symbols(
        &mut self,
        r: &mut Fields,
        refs: Vec<(usize, Vec<RawRefUse>)>,
    ) -> postcard::Result<Vec<RawRefSymbol>> {
        let mut remap = Vec::new();
        for _ in 0..r.read::<usize>()? {
            let s: RefSymbolRef = r.read()?;
            let at = (s.file, s.line);
            remap.push(self.intern_ref_symbol(s.symbol, s.name, s.kind, at, s.sig));
        }
        for (i, uses) in refs {
            self.merged[i].merge_ref_list(uses.iter().map(|u| {
                let sym = remap.get(u.sym as usize).copied().unwrap_or(u.sym);
                (sym, u.line, u.access)
            }));
        }
        Ok(Vec::new())
    }

    /// The test framework's facts; those `drop_test_repeats` drops are left to it.
    fn read_tests(
        &mut self,
        r: &mut Fields,
        ui: usize,
    ) -> postcard::Result<crate::tests_api::Facts> {
        let past = Past {
            tus: &self.tus,
            first: self.first,
            ui,
        };
        let (group, note, shown) = (
            self.groups.get(ui).copied(),
            !self.file_api,
            &mut self.shown,
        );
        Ok(crate::tests_api::Facts {
            regs: r.read()?,
            macro_vars: r.read()?,
            classes: read_new::<Class>(
                r,
                past,
                |t| &t.tests_api.classes,
                &mut self.seen_classes,
                |c| Some((None, hash_of(&(&c.usr, c.line, c.exported, &c.public)))),
                |_, a, b| a.same_as(b),
                |_, _| {},
            )?,
            decls: read_new::<Decl>(
                r,
                past,
                |t| &t.tests_api.decls,
                &mut self.seen_decls,
                |d| {
                    let hash = hash_of(&(&d.usr, &d.file, d.line, d.c, &d.vis));
                    Some((group.filter(|_| exported(d.vis)), hash))
                },
                |_, a, b| a.same_as(b),
                |d, (u, p)| {
                    if note && exported(d.vis) {
                        note_repeat(shown, DECLS, ui, (u, p as u64));
                    }
                },
            )?,
            signals: r.read()?,
            assigns: r.read()?,
        })
    }

    /// The facts of the indirect edges, as `drop_flow_repeats` and `drop_call_fact_repeats` keep
    /// them.
    fn read_indirect(
        &mut self,
        r: &mut Fields,
        ui: usize,
    ) -> postcard::Result<crate::indirect::Facts> {
        let (tus, first) = (&self.tus, self.first);
        let past = Past { tus, first, ui };
        let (group, note, shown) = (
            self.groups.get(ui).copied(),
            !self.file_api,
            &mut self.shown,
        );
        let mut after_field = false;
        let mut f = crate::indirect::Facts {
            flows: read_new::<Flow>(
                r,
                past,
                |t| &t.indirect.flows,
                &mut self.seen_flows,
                |f| {
                    let field = f.to.contains('|');
                    let own = std::mem::replace(&mut after_field, field) || field || f.local;
                    let own = own || f.from.iter().any(|v| matches!(v, ValRef::Fn { .. }));
                    (!own).then(|| (group, hash_of(&(&f.to, &f.from, &f.table, &f.virt))))
                },
                |_, a, b| a.same_as(b),
                |f, (u, p)| {
                    if note || f.to.starts_with("v:") {
                        note_repeat(shown, FLOWS, ui, (u, p as u64));
                    }
                },
            )?,
            constructors: r.read()?,
            launchers: r.read()?,
            open_functions: r.read()?,
            record_writes: r.read()?,
            stores: r.read()?,
            table_defs: r.read()?,
            ..Default::default()
        };
        let mut owners: Vec<FnRefRef> = r.read()?;
        f.sites = r.read()?;
        f.calls = read_new::<CallFact>(
            r,
            past,
            |t| &t.indirect.calls,
            &mut self.seen_call_facts,
            |c| {
                let owner = &owners[c.owner as usize];
                let hash = hash_of(&(owner, &c.usr, c.dynamic, c.fwd, &c.obj, &c.obj_t));
                Some((group, hash))
            },
            |u, a, b| {
                let owner = &owners[b.owner as usize];
                let same_owner = if u == ui {
                    owners[a.owner as usize] == *owner
                } else {
                    tus[u - first].indirect.owner(a.owner).same_as(owner)
                };
                // the owner's index is its unit's own
                same_owner
                    && a.usr == b.usr
                    && a.dynamic == b.dynamic
                    && a.fwd == b.fwd
                    && a.actuals.same_as(&b.actuals)
                    && a.in_lambda == b.in_lambda
                    && a.obj.same_as(&b.obj)
                    && a.obj_t.same_as(&b.obj_t)
            },
            |_, _| {},
        )?;
        f.queues = r.read()?;
        f.timers = r.read()?;
        f.outside = r.read()?;
        let ids = (f.calls.iter_mut().map(|c| &mut c.owner))
            .chain(f.sites.iter_mut().map(|s| &mut s.owner))
            .collect();
        drop_unused_owners(&mut owners, ids);
        f.owners = Stored::make(owners);
        Ok(f)
    }

    /// What receivers are resolved by, as `drop_method_repeats`, `drop_class_repeats` and
    /// `drop_receiver_repeats` keep it. The unit's definitions are merged by now.
    fn read_poly(&mut self, r: &mut Fields, ui: usize) -> postcard::Result<crate::poly::Facts> {
        let past = Past {
            tus: &self.tus,
            first: self.first,
            ui,
        };
        let group = self.groups.get(ui).copied();
        let mut shown = (!self.file_api).then_some(&mut self.shown);
        let (merged, by_key) = (&self.merged, &self.by_key);
        let same_definitions = |usr: &str, u| same_definitions(merged, by_key, usr, u, ui);
        let at = (past, group);
        Ok(crate::poly::Facts {
            flows: read_new(
                r,
                past,
                |t| &t.poly.flows,
                &mut self.seen_poly_flows,
                |f| Some((group, hash_of(f))),
                |_, a, b| a.same_as(b),
                |_, (u, p)| {
                    if let Some(shown) = &mut shown {
                        note_repeat(shown, POLY_FLOWS, ui, (u, p as u64));
                    }
                },
            )?,
            makers: read_entries(
                r,
                at,
                |t| &t.poly.makers,
                &mut self.seen_makers,
                // what a namespace's initializers make is the unit's own
                |usr, u| !usr.is_empty() && same_definitions(usr, u),
                (shown.as_deref_mut(), MAKERS),
            )?,
            init_calls: r.read()?,
            contains: read_entries(
                r,
                at,
                |t| &t.poly.contains,
                &mut self.seen_contains,
                |_, _| true,
                (shown.as_deref_mut(), CONTAINS),
            )?,
            bindings: read_entries(
                r,
                at,
                |t| &t.poly.bindings,
                &mut self.seen_bindings,
                same_definitions,
                (shown.as_deref_mut(), BINDINGS),
            )?,
            bases: read_entries(
                r,
                at,
                |t| &t.poly.bases,
                &mut self.seen_bases,
                |_, _| true,
                (shown.as_deref_mut(), BASES),
            )?,
            virtual_bases: read_entries(
                r,
                at,
                |t| &t.poly.virtual_bases,
                &mut self.seen_virtual_bases,
                |_, _| true,
                (shown.as_deref_mut(), VIRTUAL_BASES),
            )?,
            specs: read_entries(
                r,
                at,
                |t| &t.poly.specs,
                &mut self.seen_specs,
                |_, _| true,
                (shown.as_deref_mut(), SPECS),
            )?,
            static_locals: r.read()?,
            methods: read_entries(
                r,
                at,
                |t| &t.poly.methods,
                &mut self.seen_methods,
                |_, _| true,
                (shown, METHODS),
            )?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserializer;
    use serde::de::{DeserializeOwned, Error, Visitor, value};

    /// Takes the names of the fields or the variants a type asks for, and gives it nothing.
    struct Names<'n>(&'n mut Vec<&'static str>);

    impl<'de> Deserializer<'de> for Names<'_> {
        type Error = value::Error;

        fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, value::Error> {
            Err(value::Error::custom("no names"))
        }

        fn deserialize_struct<V: Visitor<'de>>(
            self,
            _: &'static str,
            fields: &'static [&'static str],
            visitor: V,
        ) -> Result<V::Value, value::Error> {
            self.0.extend(fields);
            self.deserialize_any(visitor)
        }

        fn deserialize_enum<V: Visitor<'de>>(
            self,
            _: &'static str,
            variants: &'static [&'static str],
            visitor: V,
        ) -> Result<V::Value, value::Error> {
            self.0.extend(variants);
            self.deserialize_any(visitor)
        }

        serde::forward_to_deserialize_any! {
            bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf
            option unit unit_struct newtype_struct seq tuple tuple_struct map identifier
            ignored_any
        }
    }

    fn names<T: Deserialize<'static>>() -> Vec<&'static str> {
        let mut names = Vec::new();
        assert!(T::deserialize(Names(&mut names)).is_err());
        assert!(!names.is_empty());
        names
    }

    fn same_names<T: Stored + DeserializeOwned>() {
        assert_eq!(names::<T::Ref<'static>>(), names::<T>());
    }

    /// A result has no names, only values in the order of the fields: what is read must follow it.
    #[test]
    fn stored_values_are_read_in_the_order_of_their_fields() {
        same_names::<Def>();
        same_names::<Call>();
        same_names::<ImplicitDtor>();
        same_names::<TemplateBinding>();
        same_names::<TemplateTarget>();
        same_names::<TemplateStep>();
        same_names::<Virtual>();
        same_names::<RawRefSymbol>();
        same_names::<Class>();
        same_names::<Decl>();
        same_names::<Flow>();
        same_names::<FnRef>();
        same_names::<CallFact>();
        same_names::<Method>();
        same_names::<Val>();
        same_names::<Origin>();
        same_names::<crate::poly::Slot>();
        // `origin` is renamed
        assert_eq!(names::<Receiver>(), ["recv_slot", "recv_class"]);
        assert_eq!(names::<ReceiverRef>(), ["origin", "recv_class"]);
        #[rustfmt::skip]
        assert_eq!(names::<Tu>(), [
            "file", "failed", "error_count", "errors", "diagnostics", "defs", "virtuals", "sites",
            "c", "ir", "ir_error", "http", "cli", "tcl", "py", "tests_api", "indirect", "member_ptr", "poly",
            "tpl_inst", "includes", "missing_include", "vendored", "ir_skipped",
            "error_categories", "ref_symbols", "refs_op_unknown",
        ]);
        assert_eq!(
            names::<crate::tests_api::Facts>(),
            [
                "regs",
                "macro_vars",
                "classes",
                "decls",
                "signals",
                "assigns"
            ]
        );
        #[rustfmt::skip]
        assert_eq!(names::<crate::indirect::Facts>(), [
            "flows", "constructors", "launchers", "open_functions", "record_writes", "stores",
            "table_defs", "owners", "sites", "calls", "queues", "timers", "outside",
        ]);
        #[rustfmt::skip]
        assert_eq!(names::<crate::poly::Facts>(), [
            "flows", "makers", "init_calls", "contains", "bindings", "bases", "virtual_bases",
            "specs", "static_locals", "methods",
        ]);
    }
}
