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
use crate::index::{Kind, LocalKind, Pos, Range};
use crate::symbol::{Desc, Symbol};
use crate::syntax::{BindPat, BindProjection, Call, FieldWrite, Shape, TyRaw, TypeItemKind};
use crate::{Ctx, SiteInputs, site_cfg_context};
use std::collections::{BTreeSet, HashMap, HashSet};

mod bindings;
mod dyn_flow;
mod instances;
mod methods;
mod resolve;
mod select;
mod shape;
mod sites;
mod solver;
mod types;

use types::{DEPTH_MAX, SET_MAX, ShapeType, Val, matches, receiver_output, unify, unify_argument};
pub(crate) use types::{ParamSlot, Pid, Ty};

type Site = (usize, Pos);

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum DynSlot<'a> {
    Field(&'a str),
    InstField(Site, &'a str),
    VariantField(&'a str, usize),
    ClosureParam(usize, Pos, usize),
    Return(usize),
    Input(usize, usize),
}

type DynFlow<'s, 'a> = (DynSlot<'a>, usize, usize, Pos, &'s Shape);
type LocalOrigin<'s> = (&'s Shape, Vec<BindProjection>);
type LiteralWrite<'s, 'a> = (&'a str, Pos, &'s Shape);
type LocatedWrite<'s, 'a> = (usize, usize, &'a str, &'s FieldWrite);

#[derive(Default)]
struct Instances<'a> {
    literals: HashSet<Site>,
    constructors: HashMap<usize, Site>,
    getters: HashMap<usize, Vec<&'a str>>,
    holder_fields: HashSet<&'a str>,
    tracked_dyn: HashSet<&'a str>,
    reassigned: HashSet<&'a str>,
    sites: HashMap<DynSlot<'a>, Val<Site>>,
    dyn_fields: HashMap<(Site, &'a str), Val>,
}

fn core_variant(sym: &str, suffix: &str) -> bool {
    sym.starts_with("rust-analyzer cargo core ") && sym.ends_with(suffix)
}

fn site_union<I: IntoIterator, T: Ord>(
    inputs: I,
    values: impl Fn(I::Item) -> Option<BTreeSet<T>>,
) -> Option<BTreeSet<T>> {
    let mut out = BTreeSet::new();
    for input in inputs {
        out.extend(values(input)?);
        if out.len() > SET_MAX {
            return None;
        }
    }
    Some(out)
}

/// A trait method call to narrow: the implementations the trait and method name give.
#[derive(Clone)]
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
    /// per document: local symbol → initializer expression shapes (for locals holding `dyn Trait`)
    local_inits: Vec<HashMap<&'a str, Vec<LocalOrigin<'c>>>>,
    /// symbol → where it is defined
    def_loc: HashMap<&'a str, (usize, Pos)>,
    fns: Vec<Option<FnInfo>>,
    /// trait symbol → self types of its implementations; by name for an `impl` whose trait the
    /// index does not name
    trait_pats: HashMap<String, Vec<Ty>>,
    trait_pats_unnamed: HashMap<String, Vec<Ty>>,
    inst: HashMap<(usize, Pid), Val>,
    /// Concrete types observed for struct fields whose declared type contains `dyn Trait`.
    field_dyn: HashMap<&'a str, Val>,
    instances: Instances<'a>,
    variant_dyn: HashMap<(&'a str, usize), Val>,
    closure_param_dyn: HashMap<(usize, Pos, usize), Val>,
    closure_params: HashMap<(usize, Pos), (Pos, usize)>,
    dyn_return_sites: HashMap<(usize, Pos), (DynSite, Ty)>,
    return_dyn: HashMap<usize, Val>,
    param_dyn: HashMap<(usize, usize), Val>,
    /// after the first fixed point: a parameter with no types yet counts as `Top`
    empty_is_top: bool,
}

/// Solved type analysis state, reused by context specialization (`context.rs`) to evaluate
/// concrete `dyn Trait` and generic receiver types per call context.
pub(crate) struct Solver<'c, 'a> {
    an: An<'c, 'a>,
    converged: bool,
}
