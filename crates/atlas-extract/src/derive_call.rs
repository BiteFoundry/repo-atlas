//! Calls from `#[derive(...)]`-generated standard trait impls to manual workspace field impls (D6).
//!
//! When a graph function calls a derived `Default::default`, `Clone::clone`, `Ord::cmp` or
//! `Hash::hash` on a workspace type, SCIP has no definition for the macro-generated impl, so the
//! call ends in `callSites.noDefinitionDerived`. Here we inspect the derived type's fields using
//! `syn` and SCIP type symbols:
//!
//! - concrete workspace field types with a manual impl of the same std trait get an inferred `call`
//!   edge (`via: "derive(Trait) Outer"`), and concrete nested derived workspace types are expanded
//!   recursively with a cycle guard
//! - primitive and purely external field types (whose generic arguments, if any, are also purely
//!   external or primitive) cannot call workspace std-trait impls by Rust's orphan rules and count
//!   as explained with no workspace edge
//! - standard library wrappers verified by SCIP type identity (`core`/`alloc`/`std`, never
//!   shadowed workspace types) follow exact per-`(wrapper, trait)` propagation semantics:
//!   delegating pairs (`Option<T>::clone`, `Box<T>::default`, `Vec<T>::clone`, …) recurse into
//!   inner type arguments, while guaranteed non-delegating pairs (`Option<T>::default`,
//!   `Vec<T>::default`, `Arc<T>::clone`, `Rc<T>::clone`, …) resolve with no edge
//! - generic type parameters, custom/unknown wrappers containing workspace types, type aliases,
//!   unions, non-modeled derive traits (`PartialEq`, `Debug`, …) and missing field impls are never
//!   guessed: they stay unresolved and record why
use crate::index::{Kind, Pos};
use crate::symbol::{Desc, Symbol};
use crate::syntax::{TyRaw, TypeItemKind};
use crate::{
    Ctx, Def, EdgeKind, Role, Site, TypeKey, desc_prefix_key, is_derived_std_call, shared_dirs,
    trait_name,
};
use indexmap::IndexMap;
use serde::Serialize;
use std::collections::{HashMap, HashSet};

/// Resolution outcome of `callSites.noDefinitionDerived` calls in graph functions (D6).
/// `resolved + partial + unresolved == total == callSites.noDefinitionDerived`.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DerivedCalls {
    /// total derived calls analyzed (matches `callSites.noDefinitionDerived`)
    pub total: usize,
    /// calls whose fields were all explained (manual impls linked and/or primitive/external/unit)
    pub resolved: usize,
    /// calls that linked at least one manual field impl, while another field stayed unresolved
    pub partial: usize,
    /// calls that could not link any manual field impl and stayed unresolved
    pub unresolved: usize,
    /// derived calls (resolved or partial) that linked at least one manual field impl
    pub linked: usize,
    /// unresolved/partial call sites grouped by reason, most first
    #[serde(skip_serializing_if = "IndexMap::is_empty")]
    pub unresolved_reasons: IndexMap<String, usize>,
    /// unresolved/partial call sites: `file:line name (reason)`
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unresolved_sites: Vec<String>,
}

struct TypeDefInfo<'a> {
    symbol: &'a str,
    doc: usize,
    name: String,
    key: TypeKey,
    item_idx: Option<usize>,
}

#[derive(Debug, Clone)]
struct Resolution {
    /// `(target_def_idx, via_label)`
    targets: Vec<(usize, String)>,
    /// distinct unresolved reason codes in stable order
    reasons: Vec<&'static str>,
}

fn supported_pair(tr: &str, method: &str) -> Option<(&'static str, &'static str)> {
    match (tr, method) {
        ("Default", "default") => Some(("Default", "default")),
        ("Clone", "clone") => Some(("Clone", "clone")),
        ("Ord", "cmp") => Some(("Ord", "cmp")),
        ("Hash", "hash") => Some(("Hash", "hash")),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StdWrapper {
    Option,
    Box,
    Vec,
    VecDeque,
    LinkedList,
    BTreeSet,
    BTreeMap,
    BinaryHeap,
    HashMap,
    HashSet,
    Arc,
    Rc,
    Result,
    PhantomData,
    RefCell,
    Cell,
    Transparent,
    Lock,
    Range,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WrapperRule {
    /// Standard wrapper delegates `tr` to the listed type-argument indexes.
    Propagate(&'static [usize]),
    /// Standard wrapper's `tr` impl never invokes the inner type's `tr` impl.
    NoOp,
    /// Unmodeled or non-standard wrapper (including workspace types shadowing std names).
    Unknown,
}

/// Identifies a standard-library wrapper strictly by SCIP package (`core`/`alloc`/`std`, never a
/// workspace member) and canonical module/type descriptors.
fn classify_std_wrapper(raw: &str, members: &HashSet<&str>) -> Option<StdWrapper> {
    let parsed = Symbol::parse(raw)?;
    let pkg = parsed.package.as_str();
    if members.contains(pkg) || !matches!(pkg, "core" | "alloc" | "std") {
        return None;
    }
    let (Desc::Type(ty), prefix) = parsed.descriptors.split_last()? else {
        return None;
    };
    let namespaces: Vec<&str> = prefix
        .iter()
        .filter_map(|d| match d {
            Desc::Namespace(ns) => Some(ns.as_str()),
            _ => None,
        })
        .collect();
    let last_ns = namespaces.last().copied().unwrap_or("");
    let has_ns = |name: &str| namespaces.contains(&name);

    match (ty.as_str(), last_ns) {
        ("Option", "option") => Some(StdWrapper::Option),
        ("Box", "boxed") => Some(StdWrapper::Box),
        ("Vec", "vec") => Some(StdWrapper::Vec),
        ("VecDeque", "vec_deque") => Some(StdWrapper::VecDeque),
        ("LinkedList", "linked_list") => Some(StdWrapper::LinkedList),
        ("BTreeSet", "set" | "btree_set") if has_ns("collections") || has_ns("btree") => {
            Some(StdWrapper::BTreeSet)
        }
        ("BTreeMap", "map" | "btree_map") if has_ns("collections") || has_ns("btree") => {
            Some(StdWrapper::BTreeMap)
        }
        ("BinaryHeap", "binary_heap") => Some(StdWrapper::BinaryHeap),
        ("HashMap", "map" | "hash_map") if has_ns("collections") || has_ns("hash") => {
            Some(StdWrapper::HashMap)
        }
        ("HashSet", "set" | "hash_set") if has_ns("collections") || has_ns("hash") => {
            Some(StdWrapper::HashSet)
        }
        ("Arc", "sync") => Some(StdWrapper::Arc),
        ("Rc", "rc") => Some(StdWrapper::Rc),
        ("Result", "result") => Some(StdWrapper::Result),
        ("PhantomData", "marker") => Some(StdWrapper::PhantomData),
        ("RefCell", "cell") => Some(StdWrapper::RefCell),
        ("Cell", "cell") => Some(StdWrapper::Cell),
        ("Wrapping" | "Saturating", "num")
        | ("Reverse", "cmp")
        | ("ManuallyDrop", "mem" | "manually_drop") => Some(StdWrapper::Transparent),
        ("Mutex", "mutex" | "sync") | ("RwLock", "rwlock" | "sync") if has_ns("sync") => {
            Some(StdWrapper::Lock)
        }
        ("Range" | "RangeInclusive" | "RangeFrom" | "RangeTo" | "RangeToInclusive", "range") => {
            Some(StdWrapper::Range)
        }
        _ => None,
    }
}

/// Number of value arguments serde visits (excluding allocators and hashers).
pub(crate) fn serde_wrapper_arity(raw: &str, members: &HashSet<&str>) -> Option<usize> {
    use StdWrapper::*;
    match classify_std_wrapper(raw, members)? {
        Result | BTreeMap | HashMap => Some(2),
        Option | Box | Vec | VecDeque | LinkedList | BTreeSet | BinaryHeap | HashSet | Arc | Rc
        | RefCell | Cell | Lock | Range => Some(1),
        PhantomData | Transparent => None,
    }
}

fn std_wrapper_rule(wrapper: StdWrapper, tr: &str) -> (WrapperRule, usize) {
    // Returns `(rule, expected_value_arg_count)`. Any extra type arguments (such as custom
    // allocator `A` or hasher `S`) must be purely external for the rule to apply.
    match (wrapper, tr) {
        (StdWrapper::Option, "Default") => (WrapperRule::NoOp, 1),
        (StdWrapper::Option, "Clone" | "Ord" | "Hash") => (WrapperRule::Propagate(&[0]), 1),
        (StdWrapper::Box, "Default" | "Clone" | "Ord" | "Hash") => {
            (WrapperRule::Propagate(&[0]), 1)
        }
        (
            StdWrapper::Vec | StdWrapper::VecDeque | StdWrapper::LinkedList | StdWrapper::BTreeSet,
            "Default",
        ) => (WrapperRule::NoOp, 1),
        (
            StdWrapper::Vec | StdWrapper::VecDeque | StdWrapper::LinkedList | StdWrapper::BTreeSet,
            "Clone" | "Ord" | "Hash",
        ) => (WrapperRule::Propagate(&[0]), 1),
        (StdWrapper::BinaryHeap, "Default") => (WrapperRule::NoOp, 1),
        (StdWrapper::BinaryHeap, "Clone") => (WrapperRule::Propagate(&[0]), 1),
        (StdWrapper::BTreeMap, "Default") => (WrapperRule::NoOp, 2),
        (StdWrapper::BTreeMap, "Clone" | "Ord" | "Hash") => (WrapperRule::Propagate(&[0, 1]), 2),
        (StdWrapper::HashMap, "Default") => (WrapperRule::NoOp, 2),
        (StdWrapper::HashMap, "Clone") => (WrapperRule::Propagate(&[0, 1]), 2),
        (StdWrapper::HashSet, "Default") => (WrapperRule::NoOp, 1),
        (StdWrapper::HashSet, "Clone") => (WrapperRule::Propagate(&[0]), 1),
        (StdWrapper::Arc | StdWrapper::Rc, "Clone") => (WrapperRule::NoOp, 1),
        (StdWrapper::Arc | StdWrapper::Rc, "Default" | "Ord" | "Hash") => {
            (WrapperRule::Propagate(&[0]), 1)
        }
        (StdWrapper::Result, "Clone" | "Ord" | "Hash") => (WrapperRule::Propagate(&[0, 1]), 2),
        (StdWrapper::PhantomData, "Default" | "Clone" | "Ord" | "Hash") => (WrapperRule::NoOp, 1),
        (StdWrapper::RefCell, "Default" | "Clone" | "Ord") => (WrapperRule::Propagate(&[0]), 1),
        (StdWrapper::Cell, "Default") => (WrapperRule::Propagate(&[0]), 1),
        (StdWrapper::Cell, "Clone") => (WrapperRule::NoOp, 1),
        (StdWrapper::Transparent, "Default" | "Clone" | "Ord" | "Hash") => {
            (WrapperRule::Propagate(&[0]), 1)
        }
        (StdWrapper::Lock, "Default") => (WrapperRule::Propagate(&[0]), 1),
        (StdWrapper::Range, "Clone" | "Hash") => (WrapperRule::Propagate(&[0]), 1),
        _ => (WrapperRule::Unknown, 0),
    }
}

fn is_primitive(name: &str) -> bool {
    matches!(
        name,
        "bool"
            | "char"
            | "str"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "f32"
            | "f64"
    )
}

fn contains_type_param(ty: &TyRaw, type_params: &[String]) -> bool {
    if type_params.is_empty() {
        return false;
    }
    match ty {
        TyRaw::Path {
            first, args, qself, ..
        } => {
            if !qself && type_params.iter().any(|p| p == first) {
                return true;
            }
            args.iter().any(|a| contains_type_param(a, type_params))
        }
        TyRaw::Ref(inner) | TyRaw::Slice(inner) | TyRaw::Array(inner, _) => {
            contains_type_param(inner, type_params)
        }
        TyRaw::Tuple(elems) => elems.iter().any(|e| contains_type_param(e, type_params)),
        TyRaw::Dyn(_) | TyRaw::Impl(_) | TyRaw::Other => false,
    }
}

fn push_reason(reasons: &mut Vec<&'static str>, reason: &'static str) {
    if !reasons.contains(&reason) {
        reasons.push(reason);
    }
}

/// Parses a derived std-trait call symbol into `(TypeKey, trait_name, method_name)`.
fn parse_derived_call(
    raw: &str,
    derived_types: &HashMap<TypeKey, HashSet<String>>,
) -> Option<(TypeKey, String, String)> {
    if !is_derived_std_call(raw, derived_types) {
        return None;
    }
    let sym = Symbol::parse(raw)?;
    let impl_pos = sym
        .descriptors
        .iter()
        .position(|d| *d == Desc::Type("impl".into()))?;
    let (ty, Some(tr)) = sym.impl_of()? else {
        return None;
    };
    let method = sym.method()?.to_string();
    let tr_name = trait_name(tr).to_string();
    let ty_short = crate::symbol::short_type(ty);
    let ty_name = ty_short.rsplit("::").next().unwrap_or(ty_short).to_string();
    let prefix = desc_prefix_key(&sym.descriptors[..impl_pos]);
    let key = (sym.package, prefix, ty_name);
    Some((key, tr_name, method))
}

pub(crate) struct Resolver<'a> {
    ctx: &'a Ctx<'a>,
    members: &'a HashSet<&'a str>,
    derived_types: &'a HashMap<TypeKey, HashSet<String>>,
    type_defs: Vec<TypeDefInfo<'a>>,
    by_type_symbol: HashMap<&'a str, Vec<usize>>,
    by_type_key: HashMap<TypeKey, Vec<usize>>,
    /// `(self_type_scip_symbol, trait_name, method_name) -> graph manual impl def indexes`
    manual_impls: HashMap<(&'a str, &'static str, &'static str), Vec<usize>>,
    cache: HashMap<(usize, &'static str, &'static str), Resolution>,
}

impl<'a> Resolver<'a> {
    pub(crate) fn new(
        ctx: &'a Ctx<'a>,
        defs: &'a [Def],
        members: &'a HashSet<&'a str>,
        skip_doc: &[bool],
        derived_types: &'a HashMap<TypeKey, HashSet<String>>,
    ) -> Self {
        let mut type_defs: Vec<TypeDefInfo<'a>> = Vec::new();
        let mut by_type_symbol: HashMap<&'a str, Vec<usize>> = HashMap::new();
        let mut by_type_key: HashMap<TypeKey, Vec<usize>> = HashMap::new();

        for (di, d) in ctx.ix.documents.iter().enumerate() {
            if skip_doc[di] {
                continue;
            }
            let syn = ctx.syntax[di].as_ref();
            for def in &d.defs {
                if ctx.ix.kind(&def.symbol) != Kind::Type {
                    continue;
                }
                let Some(sym) = Symbol::parse(&def.symbol) else {
                    continue;
                };
                if !members.contains(sym.package.as_str()) {
                    continue;
                }
                let Some((Desc::Type(ty_name), prefix)) = sym.descriptors.split_last() else {
                    continue;
                };
                let key = (
                    sym.package.clone(),
                    desc_prefix_key(prefix),
                    ty_name.clone(),
                );
                let item_idx = syn.and_then(|s| s.type_items.iter().position(|t| t.at == def.at));
                let idx = type_defs.len();
                type_defs.push(TypeDefInfo {
                    symbol: &def.symbol,
                    doc: di,
                    name: ty_name.clone(),
                    key: key.clone(),
                    item_idx,
                });
                by_type_symbol.entry(&*def.symbol).or_default().push(idx);
                by_type_key.entry(key).or_default().push(idx);
            }
        }

        // Index manual `impl Default/Clone/Ord/Hash for ConcreteWorkspaceType` methods in the graph.
        let mut manual_impls: HashMap<(&'a str, &'static str, &'static str), Vec<usize>> =
            HashMap::new();
        for (i, d) in defs.iter().enumerate() {
            if d.role != Role::Graph {
                continue;
            }
            let (Some((ty_written, Some(tr_written))), Some(method)) =
                (d.sym.impl_of(), d.sym.method())
            else {
                continue;
            };
            let Some((tr_static, method_static)) = supported_pair(trait_name(tr_written), method)
            else {
                continue;
            };
            let im = ctx.syntax[d.doc].as_ref().and_then(|s| {
                s.impls
                    .iter()
                    .filter(|im| im.range.contains(d.at))
                    .max_by_key(|im| im.range.start)
            });
            // If the impl block explicitly resolves its trait to a workspace trait, skip it.
            if let Some(im) = im
                && let Some((_, tr_at)) = &im.trait_
                && let Some(tr_sym) = ctx.symbol_at(d.doc, *tr_at)
                && Symbol::parse(tr_sym).is_some_and(|s| members.contains(s.package.as_str()))
            {
                continue;
            }
            let self_sym: Option<&'a str> = match im.map(|im| &im.self_ty) {
                Some(TyRaw::Path {
                    at,
                    args,
                    qself: false,
                    ..
                }) if args.is_empty() => ctx.symbol_at(d.doc, *at).or_else(|| {
                    Self::fallback_impl_type_symbol(d, ty_written, &by_type_key, &type_defs)
                }),
                Some(_) => None,
                None => Self::fallback_impl_type_symbol(d, ty_written, &by_type_key, &type_defs),
            };
            if let Some(self_sym) = self_sym
                && Symbol::parse(self_sym).is_some_and(|s| members.contains(s.package.as_str()))
            {
                let list = manual_impls
                    .entry((self_sym, tr_static, method_static))
                    .or_default();
                if !list.contains(&i) {
                    list.push(i);
                }
            }
        }

        Self {
            ctx,
            members,
            derived_types,
            type_defs,
            by_type_symbol,
            by_type_key,
            manual_impls,
            cache: HashMap::new(),
        }
    }

    fn fallback_impl_type_symbol(
        d: &Def,
        ty_written: &str,
        by_type_key: &HashMap<TypeKey, Vec<usize>>,
        type_defs: &[TypeDefInfo<'a>],
    ) -> Option<&'a str> {
        let impl_pos = d
            .sym
            .descriptors
            .iter()
            .position(|x| *x == Desc::Type("impl".into()))?;
        let ty_short = crate::symbol::short_type(ty_written);
        let ty_name = ty_short.rsplit("::").next().unwrap_or(ty_short);
        let key = (
            d.sym.package.clone(),
            desc_prefix_key(&d.sym.descriptors[..impl_pos]),
            ty_name.to_string(),
        );
        let cands = by_type_key.get(&key)?;
        (cands.len() == 1).then(|| type_defs[cands[0]].symbol)
    }

    fn pick_type_def(&self, cands: &[usize], doc: usize) -> Option<usize> {
        if cands.len() == 1 {
            return Some(cands[0]);
        }
        let here = &self.ctx.ix.documents[doc].path;
        let here_target = self.ctx.target_of_doc(doc);
        cands.iter().copied().max_by_key(|&i| {
            let t = &self.type_defs[i];
            (
                t.doc == doc,
                here_target.is_some() && self.ctx.target_of_doc(t.doc) == here_target,
                shared_dirs(&self.ctx.ix.documents[t.doc].path, here),
                std::cmp::Reverse(i),
            )
        })
    }

    /// Whether `ty` provably names only primitives and external types (with purely external type
    /// arguments), so std-trait impls on `ty` cannot call workspace functions by orphan rules.
    fn is_purely_external(&self, doc: usize, ty: &TyRaw, type_params: &[String]) -> bool {
        match ty {
            TyRaw::Path {
                first,
                name,
                segs,
                args,
                at,
                qself,
            } => {
                if *qself
                    || type_params.iter().any(|p| p == first)
                    || (*segs >= 2 && first == "Self")
                    || name == "Self"
                {
                    return false;
                }
                if args.is_empty() && *segs == 1 && is_primitive(name) {
                    return true;
                }
                let Some(sym) = self.ctx.symbol_at(doc, *at) else {
                    return false;
                };
                let Some(parsed) = Symbol::parse(sym) else {
                    return false;
                };
                if self.members.contains(parsed.package.as_str()) {
                    return false;
                }
                args.iter()
                    .all(|a| self.is_purely_external(doc, a, type_params))
            }
            TyRaw::Ref(inner) | TyRaw::Slice(inner) | TyRaw::Array(inner, _) => {
                self.is_purely_external(doc, inner, type_params)
            }
            TyRaw::Tuple(elems) => elems
                .iter()
                .all(|e| self.is_purely_external(doc, e, type_params)),
            TyRaw::Dyn(_) | TyRaw::Impl(_) | TyRaw::Other => false,
        }
    }

    fn resolve_call(&mut self, raw: &str, call_doc: usize) -> Option<Resolution> {
        let (key, tr_name, method_name) = parse_derived_call(raw, self.derived_types)?;
        let Some((tr_static, method_static)) = supported_pair(&tr_name, &method_name) else {
            return Some(Resolution {
                targets: Vec::new(),
                reasons: vec!["unsupported_trait"],
            });
        };
        let Some(cands) = self.by_type_key.get(&key) else {
            return Some(Resolution {
                targets: Vec::new(),
                reasons: vec!["unsupported_item"],
            });
        };
        let Some(td_idx) = self.pick_type_def(cands, call_doc) else {
            return Some(Resolution {
                targets: Vec::new(),
                reasons: vec!["unsupported_item"],
            });
        };
        if let Some(cached) = self.cache.get(&(td_idx, tr_static, method_static)) {
            return Some(cached.clone());
        }
        let mut targets: Vec<(usize, String)> = Vec::new();
        let mut reasons: Vec<&'static str> = Vec::new();
        let mut visited: HashSet<&'a str> = HashSet::from([self.type_defs[td_idx].symbol]);
        let mut chain: Vec<String> = vec![self.type_defs[td_idx].name.clone()];
        self.resolve_type(
            td_idx,
            tr_static,
            method_static,
            &mut chain,
            &mut visited,
            &mut targets,
            &mut reasons,
        );
        let res = Resolution { targets, reasons };
        self.cache
            .insert((td_idx, tr_static, method_static), res.clone());
        Some(res)
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_type(
        &self,
        td_idx: usize,
        tr: &'static str,
        method: &'static str,
        chain: &mut Vec<String>,
        visited: &mut HashSet<&'a str>,
        targets: &mut Vec<(usize, String)>,
        reasons: &mut Vec<&'static str>,
    ) {
        let td = &self.type_defs[td_idx];
        let Some(item_idx) = td.item_idx else {
            push_reason(reasons, "unsupported_item");
            return;
        };
        let Some(ti) = self.ctx.syntax[td.doc]
            .as_ref()
            .and_then(|s| s.type_items.get(item_idx))
        else {
            push_reason(reasons, "unsupported_item");
            return;
        };
        match ti.kind {
            TypeItemKind::Struct => {
                for field_ty in &ti.fields {
                    self.resolve_field(
                        td.doc,
                        field_ty,
                        &ti.type_params,
                        tr,
                        method,
                        chain,
                        visited,
                        targets,
                        reasons,
                    );
                }
            }
            TypeItemKind::Enum => {
                if tr == "Default" {
                    if !ti.default_unit_variant {
                        push_reason(reasons, "unsupported_item");
                    }
                } else {
                    for field_ty in &ti.fields {
                        self.resolve_field(
                            td.doc,
                            field_ty,
                            &ti.type_params,
                            tr,
                            method,
                            chain,
                            visited,
                            targets,
                            reasons,
                        );
                    }
                }
            }
            TypeItemKind::Union | TypeItemKind::Alias => {
                push_reason(reasons, "unsupported_item");
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_field(
        &self,
        type_doc: usize,
        ty: &TyRaw,
        type_params: &[String],
        tr: &'static str,
        method: &'static str,
        chain: &mut Vec<String>,
        visited: &mut HashSet<&'a str>,
        targets: &mut Vec<(usize, String)>,
        reasons: &mut Vec<&'static str>,
    ) {
        if contains_type_param(ty, type_params) {
            push_reason(reasons, "generic_field");
            return;
        }
        match ty {
            TyRaw::Tuple(elems) => {
                for e in elems {
                    self.resolve_field(
                        type_doc,
                        e,
                        type_params,
                        tr,
                        method,
                        chain,
                        visited,
                        targets,
                        reasons,
                    );
                }
            }
            TyRaw::Path {
                first,
                name,
                segs,
                args,
                at,
                qself,
            } => {
                if *qself || (*segs >= 2 && first == "Self") || name == "Self" {
                    push_reason(reasons, "unknown_field_type");
                    return;
                }
                if !args.is_empty() {
                    if self.is_purely_external(type_doc, ty, type_params) {
                        return;
                    }
                    if let Some(sym) = self.ctx.symbol_at(type_doc, *at)
                        && let Some(wrapper) = classify_std_wrapper(sym, self.members)
                    {
                        let (rule, value_arity) = std_wrapper_rule(wrapper, tr);
                        let extra_args_external = args
                            .get(value_arity..)
                            .unwrap_or(&[])
                            .iter()
                            .all(|a| self.is_purely_external(type_doc, a, type_params));
                        if args.len() >= value_arity && extra_args_external {
                            match rule {
                                WrapperRule::NoOp => return,
                                WrapperRule::Propagate(indices) => {
                                    for &idx in indices {
                                        if let Some(arg) = args.get(idx) {
                                            self.resolve_field(
                                                type_doc,
                                                arg,
                                                type_params,
                                                tr,
                                                method,
                                                chain,
                                                visited,
                                                targets,
                                                reasons,
                                            );
                                        }
                                    }
                                    return;
                                }
                                WrapperRule::Unknown => {}
                            }
                        }
                    }
                    push_reason(reasons, "wrapper_type");
                    return;
                }
                if *segs == 1 && is_primitive(name) {
                    return;
                }
                let Some(field_sym) = self.ctx.symbol_at(type_doc, *at) else {
                    push_reason(reasons, "unknown_field_type");
                    return;
                };
                let Some(parsed) = Symbol::parse(field_sym) else {
                    push_reason(reasons, "unknown_field_type");
                    return;
                };
                if !self.members.contains(parsed.package.as_str()) {
                    // External concrete type with no type arguments: cannot call a workspace impl.
                    return;
                }
                let field_td = self
                    .by_type_symbol
                    .get(field_sym)
                    .and_then(|c| self.pick_type_def(c, type_doc));
                if let Some(ftd_idx) = field_td {
                    let ftd = &self.type_defs[ftd_idx];
                    let is_alias = ftd
                        .item_idx
                        .and_then(|idx| self.ctx.syntax[ftd.doc].as_ref()?.type_items.get(idx))
                        .is_some_and(|ti| ti.kind == TypeItemKind::Alias);
                    if is_alias {
                        push_reason(reasons, "type_alias_field");
                        return;
                    }
                }
                if let Some(list) = self.manual_impls.get(&(field_sym, tr, method)) {
                    let via = format!("derive({tr}) {}", chain.join(" → "));
                    for &to in list {
                        if !targets.iter().any(|(t, _)| *t == to) {
                            targets.push((to, via.clone()));
                        }
                    }
                    return;
                }
                if let Some(ftd_idx) = field_td {
                    let ftd = &self.type_defs[ftd_idx];
                    if self
                        .derived_types
                        .get(&ftd.key)
                        .is_some_and(|traits| traits.contains(tr))
                    {
                        if !visited.insert(ftd.symbol) {
                            push_reason(reasons, "recursive_derive");
                            return;
                        }
                        chain.push(ftd.name.clone());
                        self.resolve_type(ftd_idx, tr, method, chain, visited, targets, reasons);
                        chain.pop();
                        visited.remove(ftd.symbol);
                        return;
                    }
                }
                push_reason(reasons, "missing_field_impl");
            }
            TyRaw::Ref(inner) => {
                if self.is_purely_external(type_doc, ty, type_params) {
                    return;
                }
                match tr {
                    // `impl<T: ?Sized> Clone for &T` copies the reference without calling `T::clone`.
                    "Clone" => {}
                    "Ord" | "Hash" => {
                        self.resolve_field(
                            type_doc,
                            inner,
                            type_params,
                            tr,
                            method,
                            chain,
                            visited,
                            targets,
                            reasons,
                        );
                    }
                    _ => push_reason(reasons, "wrapper_type"),
                }
            }
            TyRaw::Slice(_) | TyRaw::Array(_, _) => {
                if !self.is_purely_external(type_doc, ty, type_params) {
                    push_reason(reasons, "wrapper_type");
                }
            }
            TyRaw::Dyn(_) | TyRaw::Impl(_) | TyRaw::Other => {
                push_reason(reasons, "unknown_field_type");
            }
        }
    }

    /// Records the resolution classification for one `callSites.noDefinitionDerived` call site.
    pub(crate) fn record_call(
        &mut self,
        raw: &str,
        doc: usize,
        path: &str,
        line: u32,
        call_name: &str,
        report: &mut DerivedCalls,
    ) {
        let Some(res) = self.resolve_call(raw, doc) else {
            return;
        };
        report.total += 1;
        let has_targets = !res.targets.is_empty();
        if has_targets {
            report.linked += 1;
        }
        if res.reasons.is_empty() {
            report.resolved += 1;
        } else {
            if has_targets {
                report.partial += 1;
            } else {
                report.unresolved += 1;
            }
            for &reason in &res.reasons {
                *report
                    .unresolved_reasons
                    .entry(reason.to_string())
                    .or_default() += 1;
            }
            let joined = res.reasons.join(", ");
            report
                .unresolved_sites
                .push(format!("{path}:{line} {call_name} ({joined})"));
        }
    }

    /// Sorts `unresolved_reasons` by count descending, then reason name ascending.
    pub(crate) fn finish_report(report: &mut DerivedCalls) {
        report
            .unresolved_reasons
            .sort_by(|ka, va, kb, vb| vb.cmp(va).then_with(|| ka.cmp(kb)));
    }

    /// Emits inferred `call` sites from callers of derived standard-trait methods to resolved
    /// manual workspace field implementations.
    pub(crate) fn edges(
        &mut self,
        defs: &[Def],
        skip_doc: &[bool],
        skip: &HashSet<(usize, Pos)>,
    ) -> Vec<(usize, Site)> {
        if self.manual_impls.is_empty() {
            return Vec::new();
        }
        let defined: HashSet<&str> = self
            .ctx
            .ix
            .documents
            .iter()
            .flat_map(|d| d.defs.iter().map(|x| &*x.symbol))
            .collect();
        let linkable = self.ctx.ws.linkable();
        let mut out = Vec::new();

        for (di, d) in self.ctx.ix.documents.iter().enumerate() {
            if skip_doc[di] {
                continue;
            }
            for r in &d.refs {
                if !r.symbol.ends_with(").")
                    || defined.contains(&*r.symbol)
                    || skip.contains(&(di, r.at))
                {
                    continue;
                }
                let Some(from) = self.ctx.enclosing(di, r.at) else {
                    continue;
                };
                if self.ctx.in_local_const_init(di, r.at, from) {
                    continue;
                }
                let Some(res) = self.resolve_call(&r.symbol, di) else {
                    continue;
                };
                if res.targets.is_empty() {
                    continue;
                }
                let cond = self.ctx.cond_at(di, r.at, from);
                for (to, via) in res.targets {
                    let together = linkable.as_ref().is_none_or(|l| {
                        l.get(defs[from].sym.package.as_str())
                            .is_some_and(|s| s.contains(defs[to].sym.package.as_str()))
                    });
                    if to != from && together {
                        out.push((
                            from,
                            Site {
                                to,
                                kind: EdgeKind::Call,
                                cond: cond.clone(),
                                via: Some(via),
                                inferred: true,
                            },
                        ));
                    }
                }
            }
        }
        out
    }
}
