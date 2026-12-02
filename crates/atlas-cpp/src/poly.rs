//! Flow-insensitive concrete receivers for ordinary C++ virtual calls.
use crate::indirect::{binop, call_parts, std_class, std_name, tokens};
use crate::parse::{Tu, origin};
use clang::{
    Accessibility, Entity, EntityKind as E, EntityVisitResult as Visit, Type, TypeKind as T,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

const SET_MAX: usize = 24;
const THIS: usize = usize::MAX;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Slot {
    Local(String),
    Field(String),
    Param(String, usize),
    Return(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Origin {
    Slot(Slot),
    Concrete(String),
    Ret { usr: String, dynamic: bool },
    Out { usr: String, index: usize },
    Empty,
    Top,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
struct Flow(Slot, Origin);

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Facts {
    flows: Vec<Flow>,
    bases: HashMap<String, Vec<String>>,
    methods: HashMap<String, Method>,
}

impl Facts {
    pub(crate) fn is_empty(&self) -> bool {
        self.flows.is_empty() && self.bases.is_empty() && self.methods.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Method {
    class: String,
    pure: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    Value,
    Handle,
    // For arrays, pointer ranges, and vectors the slot summarizes the elements.
    Elements,
    Vector,
}

#[derive(Default)]
pub(crate) struct Collect<'tu> {
    pub(crate) facts: Facts,
    classes: HashMap<Entity<'tu>, Option<String>>,
}

fn usr(e: Entity) -> Option<String> {
    e.get_usr().map(|u| u.0)
}

fn children(e: Entity) -> impl Iterator<Item = Entity> {
    e.get_children().into_iter().filter(|e| e.is_expression())
}

fn public_api(e: Entity) -> bool {
    let declaration = e.get_canonical_entity();
    declaration
        .get_location()
        .and_then(|l| l.get_file_location().file)
        .is_some_and(|f| {
            f.get_path()
                .components()
                .any(|p| p.as_os_str() == "include")
        })
        || declaration
            .get_children()
            .iter()
            .any(|a| a.get_kind() == E::DllExport)
}

fn indirect_type(t: Type) -> bool {
    matches!(
        t.get_kind(),
        T::Pointer | T::LValueReference | T::RValueReference
    )
}

impl<'tu> Collect<'tu> {
    fn class(&mut self, e: Entity<'tu>) -> Option<String> {
        let e = e.get_definition().unwrap_or(e);
        if let Some(class) = self.classes.get(&e) {
            return class.clone();
        }
        let key = usr(e)?;
        let children = e.get_children();
        let bases: Vec<_> = children
            .iter()
            .filter(|e| e.get_kind() == E::BaseSpecifier)
            .filter_map(|e| e.get_type()?.get_canonical_type().get_declaration())
            .filter_map(|base| self.class(base))
            .collect();
        let mut methods = children
            .into_iter()
            .filter(|e| e.is_virtual_method())
            .peekable();
        let class = (!bases.is_empty() || methods.peek().is_some()).then_some(key);
        self.classes.insert(e, class.clone());
        if let Some(key) = &class {
            self.facts.bases.insert(key.clone(), bases);
            for m in methods {
                if let Some(u) = usr(origin(m)) {
                    self.facts.methods.insert(
                        u,
                        Method {
                            class: key.clone(),
                            pure: m.is_pure_virtual_method(),
                        },
                    );
                }
            }
        }
        class
    }

    fn typed(&mut self, ty: Type<'tu>) -> Option<(Shape, String)> {
        let t = ty.get_canonical_type();
        if indirect_type(t) {
            let (shape, class) = self.typed(t.get_pointee_type()?)?;
            return match shape {
                Shape::Value => Some((Shape::Handle, class)),
                Shape::Handle if t.get_kind() == T::Pointer => Some((Shape::Elements, class)),
                _ => Some((shape, class)),
            };
        }
        if let Some(elem) = t.get_element_type() {
            let (Shape::Handle, class) = self.typed(elem)? else {
                return None;
            };
            return Some((Shape::Elements, class));
        }
        if t.get_kind() != T::Record {
            return None;
        }
        let decl = t.get_declaration()?;
        if let Some(class) = self.class(decl) {
            return Some((Shape::Value, class));
        }
        let shape = match std_class(t)?.as_str() {
            "unique_ptr" | "shared_ptr" => Shape::Handle,
            "vector" => Shape::Vector,
            _ => return None,
        };
        let elem = t.get_template_argument_types()?.into_iter().next()??;
        let (element, class) = self.typed(elem)?;
        matches!(
            (shape, element),
            (Shape::Handle, Shape::Value) | (Shape::Vector, Shape::Handle)
        )
        .then_some((shape, class))
    }

    fn slot(e: Entity) -> Option<Slot> {
        match e.get_kind() {
            E::ParmDecl => {
                let f = e.get_semantic_parent()?;
                let index = f.get_arguments()?.iter().position(|p| *p == e)?;
                Some(Slot::Param(usr(origin(f))?, index))
            }
            E::VarDecl => Some(Slot::Local(usr(e)?)),
            E::FieldDecl => Some(Slot::Field(usr(e)?)),
            _ => None,
        }
    }

    fn this(owner: Entity) -> Option<Slot> {
        Some(Slot::Param(usr(origin(owner))?, THIS))
    }

    pub(crate) fn variable(&mut self, var: Entity<'tu>, owner: Entity<'tu>) {
        if let Some((shape, _)) = var.get_type().and_then(|t| self.typed(t))
            && shape != Shape::Value
            && let Some(to) = Self::slot(var)
            && let Some(init) = children(var).last()
        {
            self.flow(to, init, owner);
        }
    }

    fn flow(&mut self, to: Slot, from: Entity<'tu>, owner: Entity<'tu>) {
        let from = self.expr(from, owner);
        self.facts.flows.push(Flow(to, from));
    }

    fn expr(&mut self, e: Entity<'tu>, owner: Entity<'tu>) -> Origin {
        let inner = |this: &mut Self| {
            children(e)
                .next()
                .map_or(Origin::Top, |c| this.expr(c, owner))
        };
        match e.get_kind() {
            E::UnexposedExpr | E::ParenExpr | E::StaticCastExpr | E::ConstCastExpr => inner(self),
            E::UnaryOperator if tokens(&e).first().is_some_and(|s| s == "&" || s == "*") => {
                inner(self)
            }
            E::ArraySubscriptExpr => inner(self),
            E::NullPtrLiteralExpr => Origin::Empty,
            E::ThisExpr => Self::this(owner).map_or(Origin::Top, Origin::Slot),
            E::DeclRefExpr | E::MemberRefExpr => {
                let Some(d) = e.get_reference() else {
                    return Origin::Top;
                };
                match d.get_type().and_then(|t| self.typed(t)) {
                    Some((Shape::Value, class)) => Origin::Concrete(class),
                    Some(_)
                        if d.get_kind() == E::FieldDecl
                            && public_api(d)
                            && d.get_accessibility() != Some(Accessibility::Private) =>
                    {
                        Origin::Top
                    }
                    Some(_) => Self::slot(d).map_or(Origin::Top, Origin::Slot),
                    None => Origin::Top,
                }
            }
            E::NewExpr => match e.get_type().and_then(|t| self.typed(t)) {
                Some((Shape::Handle, class)) => Origin::Concrete(class),
                Some((Shape::Elements, _)) => Origin::Empty,
                _ => Origin::Top,
            },
            // libclang exposes CXXConstructExpr (including direct initialization) as CallExpr.
            E::CallExpr => self.call_value(e, owner),
            _ => Origin::Top,
        }
    }

    fn call_value(&mut self, e: Entity<'tu>, owner: Entity<'tu>) -> Origin {
        let Some(r) = e.get_reference() else {
            return Origin::Top;
        };
        let Some(ty) = e.get_type() else {
            return Origin::Top;
        };
        if let Some(name) = std_name(&r) {
            let (obj, args) = call_parts(&e);
            return match name.as_str() {
                "make_unique" | "make_shared" => self
                    .typed(ty)
                    .map_or(Origin::Top, |(_, class)| Origin::Concrete(class)),
                "move" | "forward" => args
                    .first()
                    .map_or(Origin::Top, |&arg| self.expr(arg, owner)),
                "operator[]" | "operator*" | "operator->" | "get" | "data" => {
                    obj.map_or(Origin::Top, |obj| self.expr(obj, owner))
                }
                _ if r.get_kind() == E::Constructor && self.typed(ty).is_some() => {
                    match args.as_slice() {
                        [] => Origin::Empty,
                        [arg] => self.expr(*arg, owner),
                        _ => Origin::Top,
                    }
                }
                _ => Origin::Top,
            };
        }
        if let Some((Shape::Value, class)) = r.get_result_type().and_then(|t| self.typed(t)) {
            return Origin::Concrete(class);
        }
        let Some(usr) = usr(origin(r)) else {
            return Origin::Top;
        };
        Origin::Ret {
            usr,
            dynamic: e.is_dynamic_call() && r.is_virtual_method(),
        }
    }

    pub(crate) fn receiver(
        &mut self,
        c: Entity<'tu>,
        method: Entity<'tu>,
        owner: Entity<'tu>,
    ) -> Option<Origin> {
        self.class(method.get_semantic_parent()?)?;
        let recv = match call_parts(&c).0 {
            Some(obj) => self.expr(obj, owner),
            None if c
                .get_children()
                .first()
                .is_some_and(|e| e.get_kind() == E::MemberRefExpr) =>
            {
                Origin::Slot(Self::this(owner)?)
            }
            None => return None,
        };
        (recv != Origin::Top).then_some(recv)
    }

    pub(crate) fn function(&mut self, f: Entity<'tu>) {
        let Some(u) = usr(origin(f)) else { return };
        let api = (public_api(f) && f.get_accessibility() != Some(Accessibility::Private))
            || (f.get_kind() == E::FunctionDecl && f.get_mangled_name() == f.get_name())
            || f.is_virtual_method();
        if api {
            for (i, p) in f
                .get_arguments()
                .unwrap_or_default()
                .into_iter()
                .enumerate()
            {
                if p.get_type()
                    .and_then(|t| self.typed(t))
                    .is_some_and(|(s, _)| s != Shape::Value)
                {
                    self.facts
                        .flows
                        .push(Flow(Slot::Param(u.clone(), i), Origin::Top));
                }
            }
            self.facts
                .flows
                .push(Flow(Slot::Param(u.clone(), THIS), Origin::Top));
        }
        let ret = f
            .get_result_type()
            .and_then(|t| self.typed(t))
            .is_some_and(|(s, _)| s != Shape::Value);
        let kids = f.get_children();
        for pair in kids.windows(2) {
            if pair[0].get_kind() == E::MemberRef
                && let Some(field) = pair[0].get_reference()
                && let Some(to @ Slot::Field(_)) = Self::slot(field)
                && field
                    .get_type()
                    .and_then(|t| self.typed(t))
                    .is_some_and(|(s, _)| s != Shape::Value)
                && pair[1].is_expression()
            {
                self.flow(to, pair[1], f);
            }
        }
        self.body(f, f, ret.then_some(u.as_str()));
    }

    fn body(&mut self, root: Entity<'tu>, f: Entity<'tu>, return_usr: Option<&str>) {
        root.visit_children(|e, _| {
            match e.get_kind() {
                E::VarDecl => self.variable(e, f),
                E::ReturnStmt
                    if let Some(u) = return_usr
                        && let Some(value) = children(e).next() =>
                {
                    self.flow(Slot::Return(u.to_owned()), value, f);
                }
                E::LambdaExpr => {
                    self.body(e, f, None);
                    return Visit::Continue;
                }
                E::BinaryOperator if let [lhs, rhs] = e.get_children().as_slice() => {
                    if let Some(to) = self.writable(*lhs, f)
                        && binop(&e).as_deref() == Some("=")
                    {
                        self.flow(to, *rhs, f);
                    }
                }
                E::CallExpr => self.call(e, f),
                E::ClassDecl | E::StructDecl => return Visit::Continue,
                _ => {}
            }
            Visit::Recurse
        });
    }

    fn writable(&mut self, e: Entity<'tu>, owner: Entity<'tu>) -> Option<Slot> {
        match self.expr(e, owner) {
            Origin::Slot(to) => Some(to),
            _ => None,
        }
    }

    fn call(&mut self, c: Entity<'tu>, owner: Entity<'tu>) {
        let Some(r) = c.get_reference() else { return };
        let (obj, args) = call_parts(&c);
        if let Some(name) = std_name(&r) {
            if let Some(obj) = obj
                && let Some((shape, _)) = obj.get_type().and_then(|t| self.typed(t))
                && let Some(to) = self.writable(obj, owner)
            {
                match (shape, name.as_str()) {
                    (Shape::Vector, "push_back" | "emplace_back")
                    | (Shape::Handle, "operator=" | "reset")
                        if let [value] = args.as_slice() =>
                    {
                        self.flow(to, *value, owner);
                    }
                    (
                        Shape::Vector,
                        "operator[]" | "at" | "data" | "size" | "empty" | "reserve" | "clear",
                    )
                    | (Shape::Handle, "reset") => {}
                    _ if !r.is_const_method() => self.facts.flows.push(Flow(to, Origin::Top)),
                    _ => {}
                }
            }
            return;
        }
        let Some(u) = usr(origin(r)) else { return };
        if r.get_kind() == E::Method
            && !r.is_static_method()
            && !r.is_virtual_method()
            && let Some(class) = r.get_semantic_parent()
            && self.class(class).is_some()
        {
            let from = obj.map_or_else(
                || Self::this(owner).map_or(Origin::Top, Origin::Slot),
                |obj| self.expr(obj, owner),
            );
            self.facts
                .flows
                .push(Flow(Slot::Param(u.clone(), THIS), from));
        }
        for (i, (p, arg)) in r
            .get_arguments()
            .unwrap_or_default()
            .into_iter()
            .zip(args)
            .enumerate()
        {
            let Some(t) = p.get_type().map(|t| t.get_canonical_type()) else {
                continue;
            };
            let Some((shape, _)) = self.typed(t) else {
                continue;
            };
            if shape == Shape::Value {
                continue;
            }
            let to = Slot::Param(u.clone(), i);
            // Mutable pointer slots and container elements may also be written by the callee.
            if t.get_pointee_type().is_some_and(|p| {
                !p.is_const_qualified()
                    && (matches!(shape, Shape::Vector | Shape::Elements)
                        || (t.get_kind() != T::Pointer
                            && self.typed(p).is_some_and(|(s, _)| s == Shape::Handle)))
            }) && let Some(actual) = self.writable(arg, owner)
            {
                self.facts.flows.push(Flow(
                    actual,
                    Origin::Out {
                        usr: u.clone(),
                        index: i,
                    },
                ));
            }
            self.flow(to, arg, owner);
        }
    }
}

#[derive(Default)]
pub(crate) struct Origins<'a> {
    values: HashMap<&'a Slot, Val<'a>>,
    bases: HashMap<&'a str, &'a [String]>,
    methods: HashMap<&'a str, &'a Method>,
    defined: HashSet<&'a str>,
}

#[derive(Clone, PartialEq, Eq)]
enum Val<'a> {
    Set(BTreeSet<&'a str>),
    Top,
}

impl<'a> Val<'a> {
    fn extend(&mut self, other: Self) -> bool {
        let Self::Set(set) = self else { return false };
        if let Self::Set(other) = other {
            let before = set.len();
            set.extend(other);
            if set.len() <= SET_MAX {
                return set.len() != before;
            }
        }
        *self = Self::Top;
        true
    }
}

impl<'a> Origins<'a> {
    pub(crate) fn solve<'o>(
        tus: &'a [Tu],
        defined: impl Iterator<Item = &'a str>,
        overrides: &impl Fn(&str) -> &'o [&'o str],
    ) -> Self {
        let mut out = Self {
            defined: defined.collect(),
            ..Self::default()
        };
        let mut flows = HashSet::new();
        for t in tus {
            flows.extend(&t.poly.flows);
            out.bases
                .extend(t.poly.bases.iter().map(|(u, b)| (u.as_str(), b.as_slice())));
            out.methods
                .extend(t.poly.methods.iter().map(|(u, m)| (u.as_str(), m)));
        }
        for Flow(to, _) in &flows {
            out.values.insert(to, Val::Set(BTreeSet::new()));
        }
        let flows: Vec<&Flow> = flows.into_iter().collect();
        let mut readers: HashMap<Slot, Vec<usize>> = HashMap::new();
        for (i, Flow(_, from)) in flows.iter().enumerate() {
            out.source_slots(from, overrides, |slot| {
                readers.entry(slot.clone()).or_default().push(i)
            });
        }
        let mut queue: VecDeque<_> = (0..flows.len()).collect();
        let mut queued = vec![true; flows.len()];
        while let Some(i) = queue.pop_front() {
            queued[i] = false;
            let Flow(to, from) = flows[i];
            let value = out.eval(from, overrides);
            if out
                .values
                .get_mut(to)
                .expect("flow destination")
                .extend(value)
            {
                for &j in readers.get(to).into_iter().flatten() {
                    if !queued[j] {
                        queue.push_back(j);
                        queued[j] = true;
                    }
                }
            }
        }
        out
    }

    fn source_slots<'o>(
        &self,
        from: &Origin,
        overrides: &impl Fn(&str) -> &'o [&'o str],
        mut visit: impl FnMut(&Slot),
    ) {
        match from {
            Origin::Slot(slot) => visit(slot),
            Origin::Out { usr, index } => visit(&Slot::Param(usr.clone(), *index)),
            Origin::Ret { usr, dynamic } => {
                let candidates = if *dynamic { overrides(usr) } else { &[] };
                for method in std::iter::once(usr.as_str()).chain(candidates.iter().copied()) {
                    if !(*dynamic && self.methods.get(method).is_some_and(|m| m.pure)) {
                        visit(&Slot::Return(method.to_string()));
                    }
                }
            }
            _ => {}
        }
    }

    fn value(&self, slot: &Slot) -> Val<'a> {
        self.values.get(slot).cloned().unwrap_or(Val::Top)
    }

    fn eval<'o>(&self, from: &'a Origin, overrides: &impl Fn(&str) -> &'o [&'o str]) -> Val<'a> {
        match from {
            Origin::Top => Val::Top,
            Origin::Empty => Val::Set(BTreeSet::new()),
            Origin::Concrete(class) => Val::Set(BTreeSet::from([class.as_str()])),
            Origin::Slot(slot) => self.value(slot),
            Origin::Out { usr, .. } if !self.defined.contains(usr.as_str()) => Val::Top,
            _ => {
                let mut value = Val::Set(BTreeSet::new());
                self.source_slots(from, overrides, |slot| {
                    value.extend(self.value(slot));
                });
                value
            }
        }
    }

    pub(crate) fn targets<'o>(
        &self,
        recv: &'a Origin,
        method: &'a str,
        children: &[&'a str],
        overrides: &impl Fn(&str) -> &'o [&'o str],
    ) -> Option<BTreeSet<&'a str>> {
        if children.is_empty() {
            return None;
        }
        let Val::Set(classes) = self.eval(recv, overrides) else {
            return None;
        };
        let mut targets = BTreeSet::new();
        for class in classes {
            let mut seen = HashSet::new();
            let mut stack = vec![class];
            while let Some(c) = stack.pop() {
                // The call may name either base subobject in a repeated-base hierarchy.
                if !seen.insert(c) {
                    return None;
                }
                stack.extend(self.bases.get(c)?.iter().map(String::as_str));
            }
            let mut matches = Vec::new();
            for u in std::iter::once(method).chain(children.iter().copied()) {
                let m = self.methods.get(u)?;
                if seen.contains(m.class.as_str()) {
                    matches.push(u)
                }
            }
            if matches.is_empty() {
                return None;
            }
            targets.extend(
                matches
                    .iter()
                    .copied()
                    .filter(|u| !overrides(u).iter().any(|o| matches.contains(o))),
            );
        }
        (!targets.is_empty()
            && targets
                .iter()
                .all(|u| self.defined.contains(u) && !self.methods.get(u).is_some_and(|m| m.pure)))
        .then_some(targets)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_abstract_or_undefined_final_method_keeps_the_override_candidates() {
        let recv = Origin::Concrete("Base".into());
        let parents = vec!["Base".into()];
        let concrete = Method {
            class: "Child".into(),
            pure: false,
        };
        for (pure, defined) in [(true, true), (false, false), (false, true)] {
            let base = Method {
                class: "Base".into(),
                pure,
            };
            let origins = Origins {
                bases: HashMap::from([("Base", &[][..]), ("Child", parents.as_slice())]),
                methods: HashMap::from([("run", &base), ("override", &concrete)]),
                defined: ["override"]
                    .into_iter()
                    .chain(defined.then_some("run"))
                    .collect(),
                ..Origins::default()
            };
            let got = origins.targets(&recv, "run", &["override"], &|u| {
                if u == "run" { &["override"] } else { &[] }
            });
            assert_eq!(got, (!pure && defined).then(|| BTreeSet::from(["run"])));
        }
    }
}
