use super::*;

pub(crate) type Pid = u32;

/// A function parameter slot that can carry a concrete receiver type across a call context:
/// either a generic type parameter (`T` / `impl Trait`) or a positional parameter whose type
/// contains a trait object (`&dyn Trait`, `Arc<dyn Trait>`, `Box<dyn Trait>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum ParamSlot {
    TypeParam(Pid),
    /// Index into `FnInfo::inputs` (including `self` at 0 if present).
    DynParam(usize),
}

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

pub(super) enum ShapeType {
    Symbolic(Ty),
    Concrete(BTreeSet<Ty>),
}

impl ShapeType {
    pub(super) fn project(self, f: impl Fn(Ty) -> Option<Ty>) -> Option<Self> {
        match self {
            Self::Symbolic(t) => f(t).map(Self::Symbolic),
            Self::Concrete(ts) => ts
                .into_iter()
                .map(f)
                .collect::<Option<_>>()
                .map(Self::Concrete),
        }
    }

    pub(super) fn map(self, f: impl Fn(Ty) -> Ty) -> Self {
        match self {
            Self::Symbolic(t) => Self::Symbolic(f(t)),
            Self::Concrete(ts) => Self::Concrete(ts.into_iter().map(f).collect()),
        }
    }

    pub(super) fn symbolic(self) -> Ty {
        match self {
            Self::Symbolic(t) => t,
            Self::Concrete(_) => unreachable!("evaluated without bindings"),
        }
    }
}

pub(super) fn receiver_output(ty: Ty, method: &str) -> Option<Ty> {
    let mut ty = ty.strip_refs();
    if !matches!(method, "unwrap" | "expect") {
        while let Some(next) = ty.peel() {
            ty = next.strip_refs();
        }
    }
    let Ty::Named(name, args) = ty else {
        return None;
    };
    let first = args.first()?;
    Some(match (method, name.as_str()) {
        ("unwrap" | "expect", "Result" | "Option") => first.clone(),
        ("borrow" | "borrow_mut", "RefCell") => Ty::Ref(Box::new(first.clone())),
        ("lock" | "read" | "write" | "try_lock" | "try_read" | "try_write", "Mutex" | "RwLock") => {
            Ty::Named("Result".to_string(), vec![first.clone()])
        }
        _ => return None,
    })
}

/// Most types kept for one parameter; more is `Top`.
pub(super) const SET_MAX: usize = 24;
/// Deepest type kept; deeper is `Top`.
pub(super) const DEPTH_MAX: usize = 6;

impl Ty {
    pub(super) fn holder_name(&self) -> Option<&str> {
        match self {
            Ty::Ref(inner) => inner.holder_name(),
            Ty::Named(name, args)
                if matches!(name.as_str(), "Arc" | "Box" | "Rc" | "Option" | "Result") =>
            {
                args.first()?.holder_name()
            }
            Ty::Named(name, _) => Some(name),
            _ => None,
        }
    }

    pub(super) fn params(&self, out: &mut Vec<Pid>) {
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

    pub(super) fn has_params(&self) -> bool {
        let mut v = Vec::new();
        self.params(&mut v);
        !v.is_empty()
    }

    pub(super) fn subst(&self, s: &dyn Fn(Pid) -> Ty) -> Ty {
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
    pub(super) fn tops(&self) -> Ty {
        self.subst(&|_| Ty::Top)
    }

    pub(super) fn depth(&self) -> usize {
        1 + match self {
            Ty::Ref(t) | Ty::Slice(t) => t.depth(),
            Ty::Named(_, a) | Ty::Tuple(a) => a.iter().map(Ty::depth).max().unwrap_or(0),
            _ => 0,
        }
    }

    pub(crate) fn strip_refs(&self) -> &Ty {
        match self {
            Ty::Ref(t) => t.strip_refs(),
            t => t,
        }
    }

    pub(super) fn contains_dyn(&self) -> bool {
        match self {
            Ty::Dyn => true,
            Ty::Ref(t) | Ty::Slice(t) => t.contains_dyn(),
            Ty::Named(_, a) | Ty::Tuple(a) => a.iter().any(Ty::contains_dyn),
            Ty::Top | Ty::Param(_) | Ty::Opaque => false,
        }
    }

    /// One step of auto-deref: a reference's target, a `Box`, `Arc`, `Rc`, or lock guard's content.
    pub(crate) fn peel(&self) -> Option<&Ty> {
        match self {
            Ty::Ref(t) => Some(t),
            Ty::Named(n, a)
                if matches!(
                    n.as_str(),
                    "Box" | "Arc" | "Rc" | "MutexGuard" | "RwLockReadGuard" | "RwLockWriteGuard"
                ) =>
            {
                a.first()
            }
            _ => None,
        }
    }

    /// Unwraps `Ref`, `Box`, `Arc`, `Rc`, `Option`, `Mutex`, `RwLock`, `MutexGuard`,
    /// `RwLockReadGuard`, `RwLockWriteGuard`, `Pin` once for `.as_ref()`/`.as_mut()`/`.deref()`.
    pub(super) fn peel_smart(&self) -> Option<&Ty> {
        match self {
            Ty::Ref(t) => Some(t),
            Ty::Named(n, a)
                if matches!(
                    n.as_str(),
                    "Box"
                        | "Arc"
                        | "Rc"
                        | "Option"
                        | "Mutex"
                        | "RwLock"
                        | "MutexGuard"
                        | "RwLockReadGuard"
                        | "RwLockWriteGuard"
                        | "Pin"
                ) =>
            {
                a.first()
            }
            _ => None,
        }
    }
}

/// Binds the parameters of `p` so that it is `a`; false when the two cannot be the same type.
/// `Top` in `a` matches anything and binds the parameters under it to `Top`.
pub(super) fn unify(p: &Ty, a: &Ty, out: &mut Vec<(Pid, Ty)>) -> bool {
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

pub(super) fn matches(p: &Ty, a: &Ty) -> bool {
    unify(p, a, &mut Vec::new())
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Val<T = Ty> {
    Top,
    Set(BTreeSet<T>),
}

impl<T: Ord> Val<T> {
    pub(super) fn join(
        &mut self,
        values: Option<BTreeSet<T>>,
        invalid: impl Fn(&T) -> bool,
    ) -> bool {
        let Self::Set(current) = self else {
            return false;
        };
        let Some(values) = values else {
            *self = Self::Top;
            return true;
        };
        let len = current.len();
        current.extend(values);
        if current.len() > SET_MAX || current.iter().any(invalid) {
            *self = Self::Top;
            return true;
        }
        current.len() != len
    }
}

pub(super) fn unify_argument(pat: &Ty, a: &Ty, recv: bool) -> Option<Vec<(Pid, Ty)>> {
    let mut eqs = Vec::new();
    if !recv {
        return unify(pat, a, &mut eqs).then_some(eqs);
    }
    let pat = pat.strip_refs();
    let mut actual = a.strip_refs();
    loop {
        eqs.clear();
        if unify(pat, actual, &mut eqs) {
            return Some(eqs);
        }
        actual = actual.peel()?.strip_refs();
    }
}
