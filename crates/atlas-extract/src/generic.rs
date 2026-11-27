//! Which implementations a trait call in generic code can reach (BUILD-GUIDE 2.1).
//!
//! rust-analyzer resolves a trait method call to the implementation when it knows the receiver's
//! type. What stays a call to the trait method is a call on a type parameter (`T::m(x)`,
//! `x.m()` with `x: &T`) or on a trait object. Extraction then makes a `dyn` edge to every
//! implementation. Here the type parameters are followed to the types the code instantiates them
//! with:
//!
//! - a function's (and its `impl` block's) type parameters get their types at the function's call
//!   sites: the receiver's type against the `self` parameter, each argument's type against its
//!   parameter, `f::<A>(..)`. Types of receivers and arguments come from what rust-analyzer writes
//!   for locals, parameters and fields (`d: &mut T`, `tasks: IdData<Task>`), from `&x`, struct
//!   literals, `as` and functions with a written return type
//! - a trait call whose receiver's type is a type parameter (or a type with one inside) reaches the
//!   implementations whose self type (`impl … for Arc<T>`) matches one of the parameter's types,
//!   and binds that implementation's own parameters in turn (forwarding implementations)
//! - the types of a parameter are the union over all its call sites, to a fixed point
//!
//! Anything this cannot tell keeps every implementation, as before: a receiver whose type is not
//! known (a method call's result, a macro), a trait object, a function used as a value or called
//! inside a macro, a function nothing in the index calls (public API), methods of an
//! implementation of a trait from outside the workspace (std and libraries call them), more than
//! [`SET_MAX`] types. So this only removes edges, never adds them.
use crate::Ctx;
use crate::index::{Kind, LocalKind, Pos, Range};
use crate::symbol::{Desc, Symbol};
use crate::syntax::{Call, Shape, TyRaw};
use std::collections::{BTreeSet, HashMap, HashSet};

type Pid = u32;

/// A type with type parameters resolved. `Top` is a type this cannot tell.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum Ty {
    Top,
    Param(Pid),
    Ref(Box<Ty>),
    /// a path type by its last segment: `coordinator::WithOutput<T>` → `WithOutput`, [T]
    Named(String, Vec<Ty>),
    Tuple(Vec<Ty>),
    Slice(Box<Ty>),
    Dyn,
    /// a type known but not followed (function pointers, `!`)
    Opaque,
}

/// Most types kept for one parameter; more is `Top`.
const SET_MAX: usize = 24;
/// Deepest type kept; deeper is `Top`.
const DEPTH_MAX: usize = 6;

impl Ty {
    fn params(&self, out: &mut Vec<Pid>) {
        match self {
            Ty::Param(p) => {
                if !out.contains(p) {
                    out.push(*p);
                }
            }
            Ty::Ref(t) | Ty::Slice(t) => t.params(out),
            Ty::Named(_, a) | Ty::Tuple(a) => a.iter().for_each(|t| t.params(out)),
            Ty::Top | Ty::Dyn | Ty::Opaque => {}
        }
    }

    fn has_params(&self) -> bool {
        let mut v = Vec::new();
        self.params(&mut v);
        !v.is_empty()
    }

    fn subst(&self, s: &dyn Fn(Pid) -> Ty) -> Ty {
        match self {
            Ty::Param(p) => s(*p),
            Ty::Ref(t) => Ty::Ref(Box::new(t.subst(s))),
            Ty::Slice(t) => Ty::Slice(Box::new(t.subst(s))),
            Ty::Named(n, a) => Ty::Named(n.clone(), a.iter().map(|t| t.subst(s)).collect()),
            Ty::Tuple(a) => Ty::Tuple(a.iter().map(|t| t.subst(s)).collect()),
            t => t.clone(),
        }
    }

    /// Every parameter replaced by `Top`.
    fn tops(&self) -> Ty {
        self.subst(&|_| Ty::Top)
    }

    fn depth(&self) -> usize {
        1 + match self {
            Ty::Ref(t) | Ty::Slice(t) => t.depth(),
            Ty::Named(_, a) | Ty::Tuple(a) => a.iter().map(Ty::depth).max().unwrap_or(0),
            _ => 0,
        }
    }

    fn strip_refs(&self) -> &Ty {
        match self {
            Ty::Ref(t) => t.strip_refs(),
            t => t,
        }
    }

    /// One step of auto-deref: a reference's target, a `Box`, `Arc` or `Rc`'s content.
    fn peel(&self) -> Option<&Ty> {
        match self {
            Ty::Ref(t) => Some(t),
            Ty::Named(n, a) if matches!(n.as_str(), "Box" | "Arc" | "Rc") => a.first(),
            _ => None,
        }
    }
}

/// Binds the parameters of `p` so that it is `a`; false when the two cannot be the same type.
/// `Top` in `a` matches anything and binds the parameters under it to `Top`.
fn unify(p: &Ty, a: &Ty, out: &mut Vec<(Pid, Ty)>) -> bool {
    match (p, a) {
        (Ty::Param(x), a) => {
            out.push((*x, a.clone()));
            true
        }
        (p, Ty::Top) => {
            let mut v = Vec::new();
            p.params(&mut v);
            out.extend(v.into_iter().map(|x| (x, Ty::Top)));
            true
        }
        (Ty::Top | Ty::Dyn | Ty::Opaque, _) => true,
        (Ty::Ref(p), Ty::Ref(a)) | (Ty::Slice(p), Ty::Slice(a)) => unify(p, a, out),
        (Ty::Named(n, ps), Ty::Named(m, as_)) if n == m => {
            for (i, p) in ps.iter().enumerate() {
                // `Foo` written without its arguments, or fewer than the pattern has
                let a = as_.get(i).unwrap_or(&Ty::Top);
                if !unify(p, a, out) {
                    return false;
                }
            }
            true
        }
        (Ty::Tuple(ps), Ty::Tuple(as_)) if ps.len() == as_.len() => {
            ps.iter().zip(as_).all(|(p, a)| unify(p, a, out))
        }
        _ => false,
    }
}

fn matches(p: &Ty, a: &Ty) -> bool {
    unify(p, a, &mut Vec::new())
}

#[derive(Debug, Clone, PartialEq)]
enum Val {
    Top,
    Set(BTreeSet<Ty>),
}

/// A trait method call to narrow: the implementations the trait and method name give.
pub(crate) struct DynSite {
    pub doc: usize,
    pub at: Pos,
    /// the trait's name and symbol (`… reporter/Reporter#`)
    pub trait_: String,
    pub trait_sym: String,
    pub impls: Vec<usize>,
}

struct FnInfo {
    /// the `impl` block's self type
    self_ty: Option<Ty>,
    /// (where the name is written, type, is `self`)
    inputs: Vec<(Option<Pos>, Ty, bool)>,
    output: Option<Ty>,
    /// the function's own type parameters in order (for `f::<A>`)
    own: Vec<Pid>,
    /// every type parameter the function's code can name
    ctx: Vec<Pid>,
    /// in an `impl` of a trait from outside the workspace: called from code the index does not have
    foreign_trait: bool,
}

/// An argument (or receiver) at a call site against the callee's parameter.
struct Contrib {
    f: usize,
    g: Option<usize>,
    pat: Ty,
    act: Ty,
    recv: bool,
}

/// A trait call as seen before the fixed point.
struct DynPre {
    g: Option<usize>,
    /// the receiver's type, or the type the call names (`T::m`, `<X as Tr>::m`) when `exact`
    self_ty: Ty,
    exact: bool,
    args: Vec<Ty>,
}

/// An item with type parameters: its range and its parameters by name.
type Owner = (Range, Vec<(String, Pid)>);

enum Sel {
    All,
    Some(Vec<(usize, Ty)>),
}

struct An<'c, 'a> {
    ctx: &'c Ctx<'a>,
    members: &'c HashSet<&'c str>,
    pids: HashMap<(usize, Pos), Pid>,
    /// per document: items with type parameters, sorted by start
    owners: Vec<Vec<Owner>>,
    /// per document: local symbol → where it is defined
    local_defs: Vec<HashMap<&'a str, Pos>>,
    /// symbol → where it is defined
    def_loc: HashMap<&'a str, (usize, Pos)>,
    fns: Vec<Option<FnInfo>>,
    /// trait symbol → self types of its implementations; by name for an `impl` whose trait the
    /// index does not name
    trait_pats: HashMap<String, Vec<Ty>>,
    trait_pats_unnamed: HashMap<String, Vec<Ty>>,
    inst: HashMap<(usize, Pid), Val>,
    /// after the first fixed point: a parameter with no types yet counts as `Top`
    empty_is_top: bool,
}

impl<'c, 'a> An<'c, 'a> {
    fn pid(&mut self, doc: usize, at: Pos) -> Pid {
        let n = self.pids.len() as Pid;
        *self.pids.entry((doc, at)).or_insert(n)
    }

    /// Owners whose item holds `at`, innermost first.
    fn owners_at(&self, doc: usize, at: Pos) -> impl Iterator<Item = &(Range, Vec<(String, Pid)>)> {
        let v = &self.owners[doc];
        let n = v.partition_point(|(r, _)| r.start <= at);
        v[..n].iter().rev().filter(move |(r, _)| r.contains(at))
    }

    fn lookup(&self, doc: usize, at: Pos, name: &str) -> Option<Pid> {
        self.owners_at(doc, at)
            .find_map(|(_, ps)| ps.iter().find(|(n, _)| n == name).map(|(_, p)| *p))
    }

    fn resolve(
        &self,
        t: &TyRaw,
        doc: usize,
        at: Pos,
        self_ty: Option<&Ty>,
        anon: &HashMap<Pos, Pid>,
        depth: usize,
    ) -> Ty {
        if depth > DEPTH_MAX {
            return Ty::Top;
        }
        let r = |t: &TyRaw| self.resolve(t, doc, at, self_ty, anon, depth + 1);
        match t {
            TyRaw::Path {
                first,
                name,
                segs,
                args,
                qself,
                ..
            } => {
                if *qself {
                    return Ty::Top;
                }
                if *segs == 1 && args.is_empty() {
                    if name == "Self" {
                        return self_ty.cloned().unwrap_or(Ty::Top);
                    }
                    if let Some(p) = self.lookup(doc, at, name) {
                        return Ty::Param(p);
                    }
                }
                // `T::Output`, `Self::Item`: a projection this does not follow
                if *segs > 1 && (first == "Self" || self.lookup(doc, at, first).is_some()) {
                    return Ty::Top;
                }
                Ty::Named(name.clone(), args.iter().map(r).collect())
            }
            TyRaw::Ref(t) => Ty::Ref(Box::new(r(t))),
            TyRaw::Slice(t) => Ty::Slice(Box::new(r(t))),
            TyRaw::Tuple(v) => Ty::Tuple(v.iter().map(r).collect()),
            TyRaw::Dyn => Ty::Dyn,
            TyRaw::Impl(p) => anon.get(p).map_or(Ty::Top, |&x| Ty::Param(x)),
            TyRaw::Other => Ty::Opaque,
        }
    }

    fn fn_info(&mut self, i: usize) -> Option<FnInfo> {
        let ctx = self.ctx;
        let d = &ctx.defs[i];
        let (doc, at) = (d.doc, d.at);
        let syn = ctx.syntax[doc].as_ref()?;
        let sig = syn.fn_sigs.iter().find(|s| s.at == at)?.clone();
        let imp = syn
            .impls
            .iter()
            .filter(|im| im.range.contains(at))
            .max_by_key(|im| im.range.start)
            .cloned();
        let none = HashMap::new();
        let self_ty = imp
            .as_ref()
            .map(|im| self.resolve(&im.self_ty, doc, at, None, &none, 0));
        let mut anon = HashMap::new();
        fn impls_in(t: &TyRaw, out: &mut Vec<Pos>) {
            match t {
                TyRaw::Impl(p) => out.push(*p),
                TyRaw::Path { args, .. } | TyRaw::Tuple(args) => {
                    args.iter().for_each(|a| impls_in(a, out))
                }
                TyRaw::Ref(t) | TyRaw::Slice(t) => impls_in(t, out),
                TyRaw::Dyn | TyRaw::Other => {}
            }
        }
        let mut at_impl = Vec::new();
        for inp in &sig.inputs {
            impls_in(&inp.ty, &mut at_impl);
        }
        for p in at_impl {
            let x = self.pid(doc, p);
            anon.insert(p, x);
        }
        let inputs = sig
            .inputs
            .iter()
            .map(|inp| {
                (
                    inp.at,
                    self.resolve(&inp.ty, doc, at, self_ty.as_ref(), &anon, 0),
                    inp.is_self,
                )
            })
            .collect();
        let output = sig
            .output
            .as_ref()
            .map(|o| self.resolve(o, doc, at, self_ty.as_ref(), &anon, 0));
        let own = sig
            .generics
            .iter()
            .filter_map(|(_, p)| self.pids.get(&(doc, *p)).copied())
            .collect();
        let mut scope: Vec<Pid> = self
            .owners_at(doc, at)
            .flat_map(|(_, ps)| ps.iter().map(|(_, p)| *p))
            .collect();
        scope.extend(anon.values().copied());
        scope.sort_unstable();
        scope.dedup();
        let foreign_trait =
            imp.as_ref()
                .and_then(|im| im.trait_.as_ref())
                .is_some_and(|(_, tp)| {
                    !ctx.symbol_at(doc, *tp)
                        .and_then(Symbol::parse)
                        .is_some_and(|s| self.members.contains(s.package.as_str()))
                });
        Some(FnInfo {
            self_ty,
            inputs,
            output,
            own,
            ctx: scope,
            foreign_trait,
        })
    }

    /// The type a symbol names as a value: a unit or tuple struct, an enum variant.
    fn named_of(&self, sym: &str) -> Ty {
        let Some(s) = Symbol::parse(sym) else {
            return Ty::Top;
        };
        let types: Vec<&str> = s
            .descriptors
            .iter()
            .filter_map(|d| match d {
                Desc::Type(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        let name = match self.ctx.ix.kind(sym) {
            Kind::Type => types.last(),
            Kind::Variant => types.len().checked_sub(2).and_then(|i| types.get(i)),
            _ => None,
        };
        name.map_or(Ty::Top, |n| Ty::Named((*n).to_string(), Vec::new()))
    }

    fn local_type(&self, doc: usize, g: Option<usize>, sym: &str) -> Ty {
        let Some(&def) = self.local_defs[doc].get(sym) else {
            return Ty::Top;
        };
        let gi = g.and_then(|g| self.fns[g].as_ref());
        if let Some(fi) = gi
            && let Some((_, t, _)) = fi.inputs.iter().find(|(p, _, _)| *p == Some(def))
        {
            return t.clone();
        }
        let info = self.ctx.ix.documents[doc].local_info.get(sym);
        let Some(sig) = info
            .filter(|i| i.kind != LocalKind::TypeParam)
            .and_then(|i| i.sig.as_deref())
        else {
            return Ty::Top;
        };
        let s = sig.strip_prefix("let ").unwrap_or(sig);
        let s = s.strip_prefix("mut ").unwrap_or(s);
        let Some((_, text)) = s.split_once(": ") else {
            return Ty::Top;
        };
        let Some(raw) = crate::syntax::parse_type(text) else {
            return Ty::Top;
        };
        let self_ty = gi.and_then(|f| f.self_ty.as_ref());
        self.resolve(&raw, doc, def, self_ty, &HashMap::new(), 0)
    }

    fn field_type(&self, doc: usize, g: Option<usize>, base: &Shape, at: Pos, site: Pos) -> Ty {
        let Some(sym) = self.ctx.symbol_at(doc, at) else {
            return Ty::Top;
        };
        let (Some(info), Some(&(fdoc, fpos))) =
            (self.ctx.ix.symbols.get(sym), self.def_loc.get(sym))
        else {
            return Ty::Top;
        };
        let Some(raw) = info
            .sig
            .as_deref()
            .and_then(|s| s.split_once(": "))
            .and_then(|(_, t)| crate::syntax::parse_type(t))
        else {
            return Ty::Top;
        };
        let fty = self.resolve(&raw, fdoc, fpos, None, &HashMap::new(), 0);
        if !fty.has_params() {
            return fty;
        }
        // the struct's own parameters take the receiver's type arguments
        let Some((_, params)) = self.owners_at(fdoc, fpos).next() else {
            return fty.tops();
        };
        let owner = Symbol::parse(sym).and_then(|s| {
            s.descriptors.iter().rev().find_map(|d| match d {
                Desc::Type(t) => Some(t.clone()),
                _ => None,
            })
        });
        let base_ty = self.type_of(doc, g, base, site);
        let mut b = base_ty.strip_refs();
        let args = loop {
            match b {
                Ty::Named(n, a) if Some(n) == owner.as_ref() => break Some(a.clone()),
                _ => match b.peel() {
                    Some(n) => b = n.strip_refs(),
                    None => break None,
                },
            }
        };
        let params: Vec<Pid> = params.iter().map(|(_, p)| *p).collect();
        fty.subst(&|p| match (&args, params.iter().position(|&q| q == p)) {
            (Some(a), Some(k)) => a.get(k).cloned().unwrap_or(Ty::Top),
            _ => Ty::Top,
        })
    }

    /// An expression's type in the code of `g`, with `g`'s type parameters in it.
    fn type_of(&self, doc: usize, g: Option<usize>, s: &Shape, site: Pos) -> Ty {
        let d = &self.ctx.ix.documents[doc];
        match s {
            Shape::Local(p) => {
                let i = d.local_occ.partition_point(|(q, _, _)| q < p);
                match d.local_occ.get(i).filter(|(q, _, _)| q == p) {
                    Some((_, sym, _)) => self.local_type(doc, g, sym),
                    None => self
                        .ctx
                        .symbol_at(doc, *p)
                        .map_or(Ty::Top, |x| self.named_of(x)),
                }
            }
            Shape::Field(base, p) => self.field_type(doc, g, base, *p, site),
            Shape::Ref(s) => Ty::Ref(Box::new(self.type_of(doc, g, s, site))),
            Shape::Named(p) => self
                .ctx
                .symbol_at(doc, *p)
                .map_or(Ty::Top, |x| self.named_of(x)),
            Shape::CallPath(p, arg) => {
                let Some(sym) = self.ctx.symbol_at(doc, *p) else {
                    return Ty::Top;
                };
                if sym.ends_with("]new().") {
                    for w in ["Box", "Arc", "Rc"] {
                        if sym.contains(&format!("impl#[`{w}<T")) {
                            let inner = arg
                                .as_ref()
                                .map_or(Ty::Top, |a| self.type_of(doc, g, a, site));
                            return Ty::Named(w.to_string(), vec![inner]);
                        }
                    }
                }
                if let Some(c) = self.ctx.by_symbol.get(sym).and_then(|v| v.first()) {
                    return match self.fns[*c].as_ref() {
                        Some(fi) => fi.output.as_ref().map_or(Ty::Tuple(Vec::new()), Ty::tops),
                        None => Ty::Top,
                    };
                }
                self.named_of(sym)
            }
            Shape::Cast(t) => {
                let self_ty = g
                    .and_then(|g| self.fns[g].as_ref())
                    .and_then(|f| f.self_ty.as_ref());
                self.resolve(t, doc, site, self_ty, &HashMap::new(), 0)
            }
            Shape::Other => Ty::Top,
        }
    }

    fn ctx_of(&self, g: Option<usize>) -> &[Pid] {
        g.and_then(|g| self.fns[g].as_ref())
            .map_or(&[], |f| f.ctx.as_slice())
    }

    /// The concrete types `t` (in the code of `g`) stands for with the types found so far.
    fn expand(&self, t: &Ty, g: Option<usize>) -> Vec<Ty> {
        let mut ps = Vec::new();
        t.params(&mut ps);
        if ps.is_empty() {
            return vec![t.clone()];
        }
        let ctx = self.ctx_of(g);
        let mut choices: Vec<(Pid, Vec<Ty>)> = Vec::new();
        let mut n = 1usize;
        for p in ps {
            let vals = match (g, ctx.contains(&p)) {
                (Some(g), true) => match self.inst.get(&(g, p)) {
                    Some(Val::Top) => vec![Ty::Top],
                    Some(Val::Set(s)) if !s.is_empty() => s.iter().cloned().collect(),
                    _ if self.empty_is_top => vec![Ty::Top],
                    _ => return Vec::new(),
                },
                _ => vec![Ty::Top],
            };
            n = n.saturating_mul(vals.len());
            choices.push((p, vals));
        }
        if n > SET_MAX {
            return vec![t.tops()];
        }
        let mut out = vec![HashMap::new()];
        for (p, vals) in &choices {
            let mut next = Vec::new();
            for m in &out {
                for v in vals {
                    let mut m: HashMap<Pid, Ty> = m.clone();
                    m.insert(*p, v.clone());
                    next.push(m);
                }
            }
            out = next;
        }
        out.iter()
            .map(|m| t.subst(&|p| m.get(&p).cloned().unwrap_or(Ty::Top)))
            .collect()
    }

    fn join(&mut self, f: usize, p: Pid, t: Ty) -> bool {
        if !self.fns[f].as_ref().is_some_and(|fi| fi.ctx.contains(&p)) {
            return false;
        }
        let t = if t.has_params() { t.tops() } else { t };
        let e = self
            .inst
            .entry((f, p))
            .or_insert_with(|| Val::Set(BTreeSet::new()));
        match e {
            Val::Top => false,
            Val::Set(s) => {
                if t == Ty::Top || t.depth() > DEPTH_MAX || (s.len() >= SET_MAX && !s.contains(&t))
                {
                    *e = Val::Top;
                    true
                } else {
                    s.insert(t)
                }
            }
        }
    }

    fn top_all(&mut self, f: usize) -> bool {
        let ctx = self.fns[f]
            .as_ref()
            .map(|fi| fi.ctx.clone())
            .unwrap_or_default();
        let mut changed = false;
        for p in ctx {
            changed |= self.join(f, p, Ty::Top);
        }
        changed
    }

    /// Unifies `pat` (callee's) with each type `act` (caller's) can be; a receiver may be
    /// auto-referenced and auto-dereferenced.
    fn bind(&mut self, f: usize, pat: &Ty, act: &Ty, g: Option<usize>, recv: bool) -> bool {
        let mut changed = false;
        for a in self.expand(act, g) {
            let mut out = Vec::new();
            let ok = if recv {
                let p0 = pat.strip_refs();
                let mut a0 = a.strip_refs();
                loop {
                    let mut o = Vec::new();
                    if unify(p0, a0, &mut o) {
                        out = o;
                        break true;
                    }
                    match a0.peel() {
                        Some(n) => a0 = n.strip_refs(),
                        None => break false,
                    }
                }
            } else {
                unify(pat, &a, &mut out)
            };
            if !ok {
                let mut v = Vec::new();
                pat.params(&mut v);
                out = v.into_iter().map(|p| (p, Ty::Top)).collect();
            }
            for (p, t) in out {
                changed |= self.join(f, p, t);
            }
        }
        changed
    }

    /// Whether the trait (several traits can share a name) has an implementation for `t`.
    fn trait_has_impl_for(&self, s: &DynSite, t: &Ty) -> bool {
        let any = |m: &HashMap<String, Vec<Ty>>, k: &str| {
            m.get(k).is_some_and(|v| v.iter().any(|p| matches(p, t)))
        };
        any(&self.trait_pats, &s.trait_sym) || any(&self.trait_pats_unnamed, &s.trait_)
    }

    fn select(&self, s: &DynSite, pre: &DynPre) -> Sel {
        let mut st = pre.self_ty.clone();
        if !pre.exact {
            // method call: `&self` methods take the receiver's referent, then auto-deref
            loop {
                let c = match &st {
                    Ty::Ref(t) => (**t).clone(),
                    t => t.clone(),
                };
                match &c {
                    Ty::Param(_) => {
                        st = c;
                        break;
                    }
                    Ty::Top | Ty::Dyn | Ty::Opaque => return Sel::All,
                    _ if self.trait_has_impl_for(s, &c.tops()) => {
                        st = c;
                        break;
                    }
                    _ => match c.peel() {
                        Some(n) => st = n.clone(),
                        None => return Sel::All,
                    },
                }
            }
        }
        let mut out = Vec::new();
        for x in self.expand(&st, pre.g) {
            if matches!(x, Ty::Top | Ty::Dyn | Ty::Opaque) || !self.trait_has_impl_for(s, &x) {
                return Sel::All;
            }
            for &f in &s.impls {
                let pat = self.fns[f].as_ref().and_then(|fi| fi.self_ty.as_ref());
                if pat.is_none_or(|p| matches(p, &x)) {
                    out.push((f, x.clone()));
                }
            }
        }
        Sel::Some(out)
    }
}

impl<'c, 'a> An<'c, 'a> {
    /// The state before any call is read: each document's type parameters and definitions, what
    /// every function takes, and the self types of each trait's implementations.
    fn new(ctx: &'c Ctx<'a>, members: &'c HashSet<&'c str>) -> Self {
        let ix = ctx.ix;
        let mut an = An {
            ctx,
            members,
            pids: HashMap::new(),
            owners: Vec::new(),
            local_defs: Vec::new(),
            def_loc: HashMap::new(),
            fns: Vec::new(),
            trait_pats: HashMap::new(),
            trait_pats_unnamed: HashMap::new(),
            inst: HashMap::new(),
            empty_is_top: false,
        };
        for (di, d) in ix.documents.iter().enumerate() {
            let mut v = Vec::new();
            if let Some(s) = ctx.syntax[di].as_ref() {
                for o in &s.generics {
                    let ps = o
                        .params
                        .iter()
                        .map(|(n, p)| (n.clone(), an.pid(di, *p)))
                        .collect();
                    v.push((o.range, ps));
                }
            }
            an.owners.push(v);
            an.local_defs.push(
                d.local_occ
                    .iter()
                    .filter(|(_, _, def)| *def)
                    .map(|(p, s, _)| (s.as_str(), *p))
                    .collect(),
            );
            for def in &d.defs {
                an.def_loc
                    .entry(def.symbol.as_str())
                    .or_insert((di, def.at));
            }
        }
        an.fns = (0..ctx.defs.len()).map(|i| an.fn_info(i)).collect();
        for (di, s) in ctx.syntax.iter().enumerate() {
            let Some(s) = s else { continue };
            for im in &s.impls {
                if let Some((name, at)) = &im.trait_ {
                    let t = an.resolve(&im.self_ty, di, im.range.start, None, &HashMap::new(), 0);
                    match ctx.symbol_at(di, *at) {
                        Some(sym) => an.trait_pats.entry(sym.to_string()).or_default().push(t),
                        None => an
                            .trait_pats_unnamed
                            .entry(name.clone())
                            .or_default()
                            .push(t),
                    }
                }
            }
        }
        an
    }

    /// One document's calls of functions with type parameters: what each argument binds, and
    /// the functions named where this cannot see the call (their parameters become `Top`).
    fn doc_contribs(&self, di: usize) -> (Vec<Contrib>, Vec<usize>) {
        let ctx = self.ctx;
        let d = &ctx.ix.documents[di];
        let mut contribs: Vec<Contrib> = Vec::new();
        let mut tops: Vec<usize> = Vec::new();
        let syn = ctx.syntax[di].as_ref();
        let lines: Vec<&str> = ctx.texts[di]
            .as_deref()
            .map(|t| t.lines().collect())
            .unwrap_or_default();
        for r in &d.refs {
            let Some(targets) = ctx.by_symbol.get(r.symbol.as_str()) else {
                continue;
            };
            let targets: Vec<usize> = targets
                .iter()
                .copied()
                .filter(|&f| self.fns[f].as_ref().is_some_and(|fi| !fi.ctx.is_empty()))
                .collect();
            if targets.is_empty() {
                continue;
            }
            // `use` items and doc comments name functions without calling them
            if syn.is_some_and(|s| s.use_ranges.iter().any(|u| u.contains(r.at)))
                || lines
                    .get(r.at.line as usize)
                    .is_some_and(|l| l.trim_start().starts_with("//"))
            {
                continue;
            }
            let call = syn.and_then(|s| {
                let i = s.calls.partition_point(|c| c.at < r.at);
                s.calls.get(i).filter(|c| c.at == r.at)
            });
            let Some(call) = call else {
                tops.extend(&targets);
                continue;
            };
            let g = ctx.enclosing(di, r.at);
            for f in targets {
                self.call_contribs(di, r.at, g, call, f, &mut contribs);
            }
        }
        (contribs, tops)
    }

    /// What one call of `f` (written at `at`, inside `g`) binds: the receiver and arguments
    /// against its parameters, `Q::<A>::f` and `f::<A>`, and `Top` for a parameter it does not show.
    fn call_contribs(
        &self,
        di: usize,
        at: Pos,
        g: Option<usize>,
        call: &Call,
        f: usize,
        contribs: &mut Vec<Contrib>,
    ) {
        let fi = self.fns[f].as_ref().expect("filtered");
        let mut eqs: Vec<(Ty, Ty, bool)> = Vec::new();
        let has_self = fi.inputs.first().is_some_and(|(_, _, s)| *s);
        let mut shapes: Vec<&Shape> = call.shapes.iter().collect();
        if call.method {
            if let (true, Some(recv)) = (has_self, &call.recv) {
                eqs.push((fi.inputs[0].1.clone(), self.type_of(di, g, recv, at), true));
            }
        } else if has_self && !shapes.is_empty() {
            let s0 = shapes.remove(0);
            eqs.push((fi.inputs[0].1.clone(), self.type_of(di, g, s0, at), true));
        }
        let rest = fi.inputs.iter().filter(|(_, _, s)| !*s);
        for ((_, pt, _), s) in rest.zip(shapes) {
            eqs.push((pt.clone(), self.type_of(di, g, s, at), false));
        }
        let self_ty = g
            .and_then(|g| self.fns[g].as_ref())
            .and_then(|x| x.self_ty.clone());
        let none = HashMap::new();
        if let (Some(q), Some(st)) = (&call.qual, &fi.self_ty)
            && !q.args.is_empty()
        {
            let args = q
                .args
                .iter()
                .map(|a| self.resolve(a, di, at, self_ty.as_ref(), &none, 0))
                .collect();
            eqs.push((st.clone(), Ty::Named(q.name.clone(), args), false));
        }
        for (k, t) in call.turbofish.iter().enumerate() {
            if let Some(&p) = fi.own.get(k) {
                let t = self.resolve(t, di, at, self_ty.as_ref(), &none, 0);
                eqs.push((Ty::Param(p), t, false));
            }
        }
        let mut bound = Vec::new();
        for (p, _, _) in &eqs {
            p.params(&mut bound);
        }
        if fi.ctx.iter().any(|p| !bound.contains(p)) {
            // a parameter this call does not show (only in the return type, say)
            for &p in &fi.ctx {
                if !bound.contains(&p) {
                    contribs.push(Contrib {
                        f,
                        g: None,
                        pat: Ty::Param(p),
                        act: Ty::Top,
                        recv: false,
                    });
                }
            }
        }
        for (pat, act, recv) in eqs {
            contribs.push(Contrib {
                f,
                g,
                pat,
                act,
                recv,
            });
        }
    }

    /// A trait call's receiver (or the type it names) and argument types, read once before the
    /// fixed point; `None` when the call cannot be read.
    fn dyn_pre(&self, s: &DynSite) -> Option<DynPre> {
        let ctx = self.ctx;
        let syn = ctx.syntax[s.doc].as_ref()?;
        let i = syn.calls.partition_point(|c| c.at < s.at);
        let call = syn.calls.get(i).filter(|c| c.at == s.at)?;
        let g = ctx.enclosing(s.doc, s.at);
        let ty = |sh: &Shape| self.type_of(s.doc, g, sh, s.at);
        let self_ty = g
            .and_then(|g| self.fns[g].as_ref())
            .and_then(|x| x.self_ty.clone());
        let (st, exact, args) = if call.method {
            (
                ty(call.recv.as_ref()?),
                false,
                call.shapes.iter().map(ty).collect(),
            )
        } else {
            let q = call.qual.as_ref()?;
            let rest: Vec<Ty> = call.shapes.iter().skip(1).map(ty).collect();
            if let Some(t) = &q.qself {
                (
                    self.resolve(t, s.doc, s.at, self_ty.as_ref(), &HashMap::new(), 0),
                    true,
                    rest,
                )
            } else if q.name == "Self" {
                (self_ty.clone().unwrap_or(Ty::Top), true, rest)
            } else if let Some(p) = self.lookup(s.doc, q.at, &q.name) {
                (Ty::Param(p), true, rest)
            } else if ctx
                .symbol_at(s.doc, q.at)
                .is_some_and(|x| ctx.ix.kind(x) == Kind::Trait)
            {
                (ty(call.shapes.first()?), false, rest)
            } else {
                return None;
            }
        };
        Some(DynPre {
            g,
            self_ty: st,
            exact,
            args,
        })
    }

    /// One round of a trait call: the implementations it can reach bind their parameters, or,
    /// when this cannot tell which, every implementation's parameters get `Top`.
    fn bind_site(&mut self, s: &DynSite, pre: Option<&DynPre>) -> bool {
        let mut changed = false;
        let sel = match pre {
            Some(pre) => self.select(s, pre),
            None => Sel::All,
        };
        match sel {
            Sel::All => {
                for &f in &s.impls {
                    changed |= self.top_all(f);
                }
            }
            Sel::Some(v) => {
                let pre = pre.expect("selected");
                for (f, x) in v {
                    changed |= self.bind_impl(f, x, pre);
                }
            }
        }
        changed
    }

    /// An implementation `f` a trait call reaches with self type `x`: its self type and
    /// parameters against the call's, `Top` for the parameters the call does not show.
    fn bind_impl(&mut self, f: usize, x: Ty, pre: &DynPre) -> bool {
        let Some(fi) = self.fns[f].as_ref() else {
            return false;
        };
        let mut eqs: Vec<(Ty, Ty, Option<usize>)> = Vec::new();
        if let Some(st) = &fi.self_ty {
            eqs.push((st.clone(), x, None));
        }
        // `args` leave out the receiver (the first argument of `T::m(x, …)`)
        let ins = fi.inputs.iter().filter(|(_, _, s)| !*s);
        for ((_, pt, _), at) in ins.zip(&pre.args) {
            eqs.push((pt.clone(), at.clone(), pre.g));
        }
        let mut bound = Vec::new();
        for (p, _, _) in &eqs {
            p.params(&mut bound);
        }
        let unbound: Vec<Pid> = fi
            .ctx
            .iter()
            .copied()
            .filter(|p| !bound.contains(p))
            .collect();
        let mut changed = false;
        for p in unbound {
            changed |= self.join(f, p, Ty::Top);
        }
        for (pat, act, g) in eqs {
            changed |= self.bind(f, &pat, &act, g, false);
        }
        changed
    }
}

/// For each site, the implementations it can reach (`None`: all of `impls`).
pub(crate) fn narrow(
    ctx: &Ctx,
    members: &HashSet<&str>,
    sites: &[DynSite],
) -> Vec<Option<HashSet<usize>>> {
    let ix = ctx.ix;
    let mut an = An::new(ctx, members);

    // call sites of functions with type parameters
    // each document's calls on their own, on several threads; put together in document order
    let per_doc = crate::par::map(
        ix.documents.len(),
        |di| ix.documents[di].refs.len(),
        |di| an.doc_contribs(di),
    );
    let mut contribs: Vec<Contrib> = Vec::new();
    let mut tops: Vec<usize> = Vec::new();
    for (c, t) in per_doc {
        contribs.extend(c);
        tops.extend(t);
    }
    for f in 0..ctx.defs.len() {
        if an.fns[f].as_ref().is_some_and(|fi| fi.foreign_trait) {
            tops.push(f);
        }
    }

    // trait calls
    let pres: Vec<Option<DynPre>> = sites.iter().map(|s| an.dyn_pre(s)).collect();

    // the fixed point: types only grow. What `tops` and an argument type without type parameters
    // bind is the same every round, so after the first round they change nothing.
    let fixed: Vec<bool> = contribs.iter().map(|c| !c.act.has_params()).collect();
    let mut converged = false;
    for round in 0..200 {
        let mut changed = false;
        if round == 0 {
            for &f in &tops {
                changed |= an.top_all(f);
            }
        }
        for (c, &fixed) in contribs.iter().zip(&fixed) {
            if round == 0 || !fixed {
                changed |= an.bind(c.f, &c.pat, &c.act, c.g, c.recv);
            }
        }
        for (s, pre) in sites.iter().zip(&pres) {
            changed |= an.bind_site(s, pre.as_ref());
        }
        if !changed {
            if an.empty_is_top {
                converged = true;
                break;
            }
            an.empty_is_top = true;
        }
    }
    if !converged {
        return vec![None; sites.len()];
    }
    sites
        .iter()
        .zip(&pres)
        .map(|(s, pre)| match pre.as_ref().map(|p| an.select(s, p)) {
            Some(Sel::Some(v)) => Some(v.into_iter().map(|(f, _)| f).collect()),
            _ => None,
        })
        .collect()
}
