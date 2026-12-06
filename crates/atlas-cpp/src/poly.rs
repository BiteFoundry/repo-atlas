//! Flow-insensitive concrete receivers for ordinary C++ virtual calls.
use crate::indirect::{binop, call_parts, std_class, std_name, tokens};
use crate::parse::{Receiver, Tu, origin};
use clang::{
    Accessibility, Entity, EntityKind as E, EntityVisitResult as Visit, TemplateArgument, Type,
    TypeKind as T,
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
    Written(String, usize),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Origin {
    Slot(Slot),
    Concrete(String),
    Ret {
        usr: String,
        dynamic: bool,
        // The call's static class, when no code outside the repository derives from it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        class: Option<String>,
    },
    Out {
        usr: String,
        index: usize,
    },
    Written {
        usr: String,
        index: usize,
    },
    Empty,
    OpenEntry,
    Top,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
struct Flow(Slot, Origin);

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Facts {
    flows: Vec<Flow>,
    #[serde(default)]
    // Empty owner denotes a namespace-scope initializer in this TU.
    pub(super) makers: HashMap<String, BTreeSet<String>>,
    #[serde(default)]
    pub(super) contains: HashMap<String, BTreeSet<String>>,
    #[serde(default)]
    bindings: HashMap<String, Vec<Flow>>,
    bases: HashMap<String, Vec<String>>,
    // Direct bases inherited `virtual`: one shared subobject however many paths reach it.
    #[serde(default)]
    virtual_bases: HashMap<String, Vec<String>>,
    #[serde(default)]
    specs: HashMap<String, String>,
    pub(super) methods: HashMap<String, Method>,
}

impl Facts {
    pub(super) fn made_in(&self, owner: &str) -> impl Iterator<Item = &String> {
        self.makers.get(owner).into_iter().flatten()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Method {
    pub(super) class: String,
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
    // Classes only the repository can derive from: internal concrete ones and `final` ones.
    closed: HashSet<String>,
    built: HashMap<Entity<'tu>, u64>,
}

fn usr(e: Entity) -> Option<String> {
    e.get_usr().map(|u| u.0)
}

fn children(e: Entity) -> impl Iterator<Item = Entity> {
    e.get_children().into_iter().filter(|e| e.is_expression())
}

fn public_api(e: Entity) -> bool {
    exported(e.get_canonical_entity())
}

fn exported(declaration: Entity) -> bool {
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

fn pointer(t: Type) -> bool {
    std_class(t).is_some_and(|s| matches!(s.as_str(), "unique_ptr" | "shared_ptr" | "weak_ptr"))
}

// Bits of the `params` `t` holds by value, by name: libclang gives their types no entity.
fn mentions(t: Type, params: &[Entity]) -> u64 {
    let name = t.get_display_name();
    let name = name.trim_start_matches("const ");
    if let Some(i) = params
        .iter()
        .position(|p| p.get_name().as_deref() == Some(name))
    {
        return 1 << i.min(63);
    }
    if pointer(t) {
        return 0;
    }
    let args = t.get_template_argument_types().into_iter().flatten();
    args.flatten().fold(0, |bits, a| bits | mentions(a, params))
}

fn indirect_type(t: Type) -> bool {
    matches!(
        t.get_kind(),
        T::Pointer | T::LValueReference | T::RValueReference
    )
}

// `&x`: the operand `x` whose address is taken.
fn address_of(e: Entity) -> Option<Entity> {
    let e = match e.get_kind() {
        E::UnexposedExpr | E::ParenExpr => return address_of(children(e).next()?),
        E::UnaryOperator if tokens(&e).first().is_some_and(|t| t == "&") => e,
        _ => return None,
    };
    children(e).next()
}

impl<'tu> Collect<'tu> {
    fn class(&mut self, e: Entity<'tu>) -> Option<String> {
        let e = e.get_definition().unwrap_or(e);
        if let Some(class) = self.classes.get(&e) {
            return class.clone();
        }
        let key = usr(e)?;
        // A recursive template base (Layer<N-1>) can point back to its primary cursor.
        self.classes.insert(e, None);
        let children = e.get_children();
        let mut shared = Vec::new();
        let mut bases: Vec<_> = children
            .iter()
            .filter(|e| e.get_kind() == E::BaseSpecifier)
            .filter_map(|b| {
                let base = b.get_type().and_then(|t| {
                    t.get_canonical_type()
                        .get_declaration()
                        .or_else(|| t.get_declaration())
                })?;
                let class = self.class(base)?;
                if b.is_virtual_base() {
                    shared.push(class.clone());
                }
                Some(class)
            })
            .collect();
        // libclang omits members of implicit class template instantiations. Keep the
        // specialization's identity and link it to the template that declares its methods.
        let primary = e.get_template().and_then(|p| self.class(p));
        if children.is_empty()
            && let Some(p) = &primary
        {
            bases.push(p.clone());
        }
        let exact = children.iter().any(|c| c.get_kind() == E::FinalAttr);
        let template = matches!(
            e.get_kind(),
            E::ClassTemplate | E::ClassTemplatePartialSpecialization
        );
        let mut methods = children
            .into_iter()
            .filter(|m| {
                m.is_virtual_method()
                    || (template
                        && matches!(m.get_kind(), E::Method | E::Destructor)
                        && m.get_children()
                            .iter()
                            .any(|c| matches!(c.get_kind(), E::OverrideAttr | E::FinalAttr)))
            })
            .peekable();
        let class = (!bases.is_empty() || methods.peek().is_some()).then_some(key);
        self.classes.insert(e, class.clone());
        if let Some(key) = &class {
            if let Some(p) = primary {
                self.facts.specs.insert(key.clone(), p);
            }
            // Only a public header's class gains subclasses elsewhere. A specialization's
            // subclasses through a template (`D<T> : B<T>`) record only the primary as a base.
            if exact
                || (matches!(e.get_kind(), E::ClassDecl | E::StructDecl)
                    && e.get_template().is_none()
                    && !e.is_abstract_record()
                    && !exported(e))
            {
                self.closed.insert(key.clone());
            }
            self.facts
                .contains
                .entry(key.clone())
                .or_default()
                .extend(bases.iter().cloned());
            self.facts.bases.insert(key.clone(), bases);
            if !shared.is_empty() {
                self.facts.virtual_bases.insert(key.clone(), shared);
            }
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

    pub(crate) fn record(&mut self, e: Entity<'tu>) {
        self.class(e);
        let Some(outer) = usr(e) else { return };
        let mut fields = Vec::new();
        for c in e.get_children() {
            if matches!(c.get_kind(), E::FieldDecl | E::BaseSpecifier)
                && let Some(t) = c.get_type()
            {
                fields.extend(Self::object(t, true));
                self.arguments(t, &mut fields);
            }
        }
        if !fields.is_empty() {
            self.facts.contains.entry(outer).or_default().extend(fields);
        }
    }

    // Classes a template holds by value (`Holder<T>`, `optional<T>`, a mixin `M<T> : T`).
    fn arguments(&mut self, t: Type<'tu>, out: &mut Vec<String>) {
        let t = t.get_canonical_type();
        let args = t.get_template_argument_types().filter(|_| !pointer(t));
        for arg in args.into_iter().flatten().flatten() {
            let arg = arg.get_canonical_type();
            if arg.get_kind() == T::Record
                && std_class(arg).is_none()
                && let Some(d) = arg.get_declaration()
            {
                self.class(d);
                out.extend(usr(d));
            }
            self.arguments(arg, out);
        }
    }

    fn made(&mut self, t: Type<'tu>, owner: &str) {
        let decl = t
            .get_canonical_type()
            .get_declaration()
            .filter(|_| std_class(t).is_none());
        // A template body constructs its own instantiations (`new Impl<T>`): the template.
        let template = decl.filter(|d| d.get_kind() == E::ClassTemplate);
        let mut classes: Vec<_> = Self::object(t, false)
            .or_else(|| usr(template?))
            .into_iter()
            .collect();
        // Relate a constructed specialization to its template's methods.
        if let Some(d) = decl {
            self.class(d);
        }
        self.arguments(t, &mut classes);
        if !classes.is_empty() {
            self.facts
                .makers
                .entry(owner.into())
                .or_default()
                .extend(classes);
        }
    }

    fn object(t: Type, field: bool) -> Option<String> {
        let t = t.get_canonical_type();
        if let Some(elem) = t.get_element_type() {
            return Self::object(elem, field);
        }
        if t.get_kind() != T::Record {
            return None;
        }
        if field
            && std_class(t).is_some_and(|s| {
                matches!(
                    s.as_str(),
                    "unique_ptr"
                        | "shared_ptr"
                        | "vector"
                        | "array"
                        | "optional"
                        | "deque"
                        | "list"
                )
            })
        {
            return Self::object(t.get_template_argument_types()?.into_iter().next()??, true);
        }
        usr(t.get_declaration()?)
    }

    fn maker(&mut self, e: Entity<'tu>, owner: &str) {
        let mut factory = Vec::new();
        let ty = match e.get_kind() {
            E::VarDecl if e.is_definition() => e.get_type(),
            E::NewExpr => e.get_type().and_then(|t| t.get_pointee_type()),
            E::CallExpr => e.get_reference().and_then(|r| {
                let std = std_name(&r);
                if r.get_kind() == E::Constructor {
                    e.get_type()
                } else if std
                    .as_deref()
                    .is_some_and(|s| matches!(s, "make_unique" | "make_shared" | "allocate_shared"))
                {
                    e.get_type()?
                        .get_template_argument_types()?
                        .into_iter()
                        .next()?
                } else {
                    // A repository template factory constructs the types it names: `Make<T>()`.
                    let built = r.get_template().filter(|_| std.is_none());
                    let built = built.map_or(0, |t| self.built(t));
                    match r.get_template_arguments() {
                        _ if built == 0 => {}
                        Some(args) => factory.extend(args.into_iter().enumerate().filter_map(
                            |(i, a)| match a {
                                TemplateArgument::Type(t) if built >> i.min(63) & 1 == 1 => Some(t),
                                _ => None,
                            },
                        )),
                        // libclang lists none for a method; read those written at the call.
                        None => {
                            let mut callee = e.get_children().into_iter().next();
                            while let Some(c) = callee.filter(|c| c.get_kind() == E::UnexposedExpr)
                            {
                                callee = c.get_children().into_iter().next();
                            }
                            factory.extend(
                                callee
                                    .into_iter()
                                    .flat_map(|c| c.get_children())
                                    .filter(|k| k.get_kind() == E::TypeRef)
                                    .filter_map(|k| k.get_type()),
                            );
                        }
                    }
                    None
                }
            }),
            _ => None,
        };
        for t in ty.into_iter().chain(factory) {
            self.made(t, owner);
        }
    }

    // Bits of the template parameters a template's body constructs or hands to another
    // template (`new T`, `T x;`, `std::vector<T>`, `Make<T>()`); every bit when unseen here.
    fn built(&mut self, template: Entity<'tu>) -> u64 {
        let Some(t) = template.get_definition() else {
            return u64::MAX;
        };
        if let Some(&bits) = self.built.get(&t) {
            return bits;
        }
        let parameters = |e: Entity<'tu>| {
            e.get_children().into_iter().filter(|c| {
                matches!(
                    c.get_kind(),
                    E::TemplateTypeParameter
                        | E::NonTypeTemplateParameter
                        | E::TemplateTemplateParameter
                )
            })
        };
        // A member of a class template constructs the class's parameters.
        let params: Vec<_> = parameters(t)
            .chain(t.get_semantic_parent().into_iter().flat_map(parameters))
            .collect();
        let mut bits = 0;
        t.visit_children(|e, parent| {
            let ty = match e.get_kind() {
                E::NewExpr => e.get_type().and_then(|t| t.get_pointee_type()),
                E::VarDecl | E::CallExpr => e.get_type(),
                E::TypeRef
                    if matches!(
                        parent.get_kind(),
                        E::DeclRefExpr | E::MemberRefExpr | E::OverloadedDeclRef
                    ) && parent
                        .get_reference()
                        .and_then(|r| std_name(&r))
                        .is_none_or(|s| s.starts_with("make_") || s == "allocate_shared") =>
                {
                    e.get_type()
                }
                _ => None,
            };
            bits |= ty.map_or(0, |ty| mentions(ty, &params));
            Visit::Recurse
        });
        self.built.insert(t, bits);
        bits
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
        if var.get_kind() == E::VarDecl
            && !crate::parse::is_function(owner.get_kind())
            && var.is_definition()
        {
            self.maker(var, "");
            var.visit_children(|e, _| {
                self.maker(e, "");
                Visit::Recurse
            });
        }
        // No constructor shows a default member initializer; it counts at namespace scope.
        if var.get_kind() == E::FieldDecl {
            var.visit_children(|e, _| {
                self.maker(e, "");
                Visit::Recurse
            });
        }
        if let Some((shape, _)) = var.get_type().and_then(|t| self.typed(t))
            && shape != Shape::Value
            && let Some(to) = Self::slot(var)
            && let Some(init) = children(var).last()
        {
            let reference = var.get_type().is_some_and(|t| {
                let t = t.get_canonical_type();
                t.get_kind() == T::LValueReference
                    && t.get_pointee_type()
                        .is_some_and(|p| !p.is_const_qualified())
            });
            // `Base*& r = p` and `Base** pp = &p` write `p` through `r` and `*pp`.
            let target = if reference {
                Some(init)
            } else {
                address_of(init)
            };
            if let Some(target) = target {
                self.alias(to.clone(), target, owner);
            }
            self.flow(to, init, owner);
        }
    }

    // What is written through `alias` reaches the slot `target` names.
    fn alias(&mut self, alias: Slot, target: Entity<'tu>, owner: Entity<'tu>) {
        if let Some(slot) = self.write_slot(target, owner) {
            self.facts.flows.push(Flow(slot, Origin::Slot(alias)));
        }
    }

    fn store(&mut self, target: Entity<'tu>, value: Entity<'tu>, owner: Entity<'tu>) {
        if let Some(to) = self.write_slot(target, owner) {
            self.flow(to, value, owner);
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
            E::InitListExpr if children(e).next().is_none() => Origin::Empty,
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
                "make_unique" | "make_shared" | "allocate_shared" => self
                    .typed(ty)
                    .map_or(Origin::Top, |(_, class)| Origin::Concrete(class)),
                "move" | "forward" | "exchange" => args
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
        // The call's own type bounds a summary shared by instantiations (`Make<Leaf>()`).
        let class = self.typed(ty).map(|(_, c)| c);
        Origin::Ret {
            usr,
            dynamic: e.is_dynamic_call() && r.is_virtual_method(),
            class: class.filter(|c| self.closed.contains(c)),
        }
    }

    pub(crate) fn receiver(
        &mut self,
        c: Entity<'tu>,
        method: Entity<'tu>,
        owner: Entity<'tu>,
    ) -> Option<Receiver> {
        self.class(method.get_semantic_parent()?)?;
        let obj = if c.get_kind() == E::DeleteExpr {
            children(c).next()
        } else {
            call_parts(&c).0
        };
        let (origin, recv_class) = if let Some(mut obj) = obj {
            while obj.get_kind() == E::UnexposedExpr {
                let Some(inner) = children(obj).next() else {
                    break;
                };
                obj = inner;
            }
            (
                self.expr(obj, owner),
                obj.get_type().and_then(|t| self.typed(t)).map(|(_, c)| c),
            )
        } else {
            (
                Origin::Slot(Self::this(owner)?),
                self.class(owner.get_semantic_parent()?),
            )
        };
        Some(Receiver { origin, recv_class })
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
                        .push(Flow(Slot::Param(u.clone(), i), Origin::OpenEntry));
                }
            }
            self.facts
                .flows
                .push(Flow(Slot::Param(u.clone(), THIS), Origin::OpenEntry));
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
        let owner = usr(origin(f)).unwrap_or_default();
        root.visit_children(|e, _| {
            self.maker(e, &owner);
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
                    if let Some(to) = self.write_slot(*lhs, f)
                        && binop(&e).as_deref() == Some("=")
                    {
                        if let Slot::Local(_) = to
                            && let Some(target) = address_of(*rhs)
                        {
                            self.alias(to.clone(), target, f);
                        }
                        self.flow(to, *rhs, f);
                    }
                }
                E::CallExpr => self.call(e, f),
                E::ClassDecl | E::StructDecl => {
                    self.record(e);
                    return Visit::Continue;
                }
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

    // A write through a formal changes its pointee, independently of the incoming handle.
    fn write_slot(&mut self, e: Entity<'tu>, owner: Entity<'tu>) -> Option<Slot> {
        if matches!(e.get_kind(), E::ParenExpr | E::UnexposedExpr) {
            return self.write_slot(children(e).next()?, owner);
        }
        let slot = self.writable(e, owner)?;
        if let Slot::Param(u, i) = &slot
            && e.get_kind() == E::UnaryOperator
            && tokens(&e).first().is_some_and(|t| t == "*")
        {
            return Some(Slot::Written(u.clone(), *i));
        }
        Some(slot)
    }

    fn bind(&mut self, owner: Entity, slot: Slot, from: Origin) {
        let flow = Flow(slot, from);
        if let Some(caller) = usr(origin(owner)) {
            self.facts.bindings.entry(caller).or_default().push(flow);
        } else {
            self.facts.flows.push(flow);
        }
    }

    fn call(&mut self, c: Entity<'tu>, owner: Entity<'tu>) {
        let Some(r) = c.get_reference() else { return };
        let (obj, mut args) = call_parts(&c);
        if let Some(name) = std_name(&r) {
            // A defaulted argument is not written at the call: `p.reset()` stores null.
            args.retain(|a| a.get_range().is_some());
            match (obj, name.as_str(), args.as_slice()) {
                (None, "swap", &[a, b]) => {
                    self.store(a, b, owner);
                    self.store(b, a, owner);
                }
                (None, "exchange", &[target, value]) => self.store(target, value, owner),
                _ => {}
            }
            if let Some(obj) = obj
                && let Some((shape, _)) = obj.get_type().and_then(|t| self.typed(t))
                && let Some(to) = self.write_slot(obj, owner)
            {
                // `out->reset(x)` writes the handle `out` points to, as `*out = x` does.
                let (shape, to) = match (shape, to) {
                    (Shape::Elements, Slot::Param(u, i)) => (Shape::Handle, Slot::Written(u, i)),
                    (Shape::Elements, to) => (Shape::Handle, to),
                    pair => pair,
                };
                match (shape, name.as_str()) {
                    // `reset(ptr, deleter)` stores its first argument.
                    (Shape::Handle, "reset") if let [value, ..] = args.as_slice() => {
                        self.flow(to, *value, owner);
                    }
                    (Shape::Vector, "push_back" | "emplace_back")
                    | (Shape::Handle, "operator=")
                        if let [value] = args.as_slice() =>
                    {
                        self.flow(to, *value, owner);
                    }
                    // Each side receives the other's handle.
                    (Shape::Handle | Shape::Vector, "swap") if let [other] = args.as_slice() => {
                        self.alias(to.clone(), *other, owner);
                        self.flow(to, *other, owner);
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
            self.bind(owner, Slot::Param(u.clone(), THIS), from);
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
                let written = t.get_kind() == T::Pointer
                    && t.get_pointee_type()
                        .and_then(|p| self.typed(p))
                        .is_some_and(|(s, _)| s == Shape::Handle);
                let source = if written {
                    Origin::Written {
                        usr: u.clone(),
                        index: i,
                    }
                } else {
                    Origin::Out {
                        usr: u.clone(),
                        index: i,
                    }
                };
                let actual = match actual {
                    Slot::Param(caller, j)
                        if written
                            && arg.get_type().is_some_and(|a| a.get_canonical_type() == t)
                            && !tokens(&arg).first().is_some_and(|t| t == "&") =>
                    {
                        Slot::Written(caller, j)
                    }
                    slot => slot,
                };
                self.facts.flows.push(Flow(actual, source));
            }
            let from = self.expr(arg, owner);
            self.bind(owner, to, from);
        }
    }
}

#[derive(Default)]
pub(crate) struct Origins<'a> {
    values: HashMap<&'a Slot, Val<'a>>,
    bases: HashMap<&'a str, &'a [String]>,
    virtual_bases: HashMap<&'a str, &'a [String]>,
    specs: HashMap<&'a str, &'a str>,
    by_primary: HashMap<&'a str, Vec<&'a str>>,
    ancestors: HashMap<&'a str, HashSet<&'a str>>,
    methods: HashMap<&'a str, &'a Method>,
    defined: HashSet<&'a str>,
    derived: HashSet<&'a str>,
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
            flows.extend(t.poly.bindings.values().flatten());
            out.bases
                .extend(t.poly.bases.iter().map(|(u, b)| (u.as_str(), b.as_slice())));
            out.virtual_bases.extend(
                t.poly
                    .virtual_bases
                    .iter()
                    .map(|(u, b)| (u.as_str(), b.as_slice())),
            );
            out.specs
                .extend(t.poly.specs.iter().map(|(s, p)| (s.as_str(), p.as_str())));
            out.methods
                .extend(t.poly.methods.iter().map(|(u, m)| (u.as_str(), m)));
        }
        for (&spec, &primary) in &out.specs {
            out.by_primary.entry(primary).or_default().push(spec);
        }
        for &class in out.bases.keys() {
            let mut ancestors = HashSet::new();
            let mut stack = vec![class];
            while let Some(c) = stack.pop() {
                if ancestors.insert(c)
                    && let Some(bases) = out.bases.get(c)
                {
                    stack.extend(bases.iter().map(String::as_str));
                }
            }
            out.derived
                .extend(ancestors.iter().filter(|&&a| a != class));
            out.ancestors.insert(class, ancestors);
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
            Origin::Written { usr, index } => visit(&Slot::Written(usr.clone(), *index)),
            Origin::Out { usr, index } => visit(&Slot::Param(usr.clone(), *index)),
            Origin::Ret { usr, dynamic, .. } => {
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
            Origin::Top | Origin::OpenEntry => Val::Top,
            Origin::Empty => Val::Set(BTreeSet::new()),
            Origin::Concrete(class) => Val::Set(BTreeSet::from([class.as_str()])),
            Origin::Slot(slot) => self.value(slot),
            Origin::Out { usr, .. } | Origin::Written { usr, .. }
                if !self.defined.contains(usr.as_str()) =>
            {
                Val::Top
            }
            // Nothing derives from an internal concrete class: the call returns exactly it.
            Origin::Ret { class: Some(c), .. } if !self.derived.contains(c.as_str()) => {
                Val::Set(BTreeSet::from([c.as_str()]))
            }
            _ => {
                let mut value = Val::Set(BTreeSet::new());
                self.source_slots(from, overrides, |slot| {
                    value.extend(self.value(slot));
                });
                // Keep the call's subclasses and those that may hide their bases (`Mixin<T> : T`).
                if let (Origin::Ret { class: Some(c), .. }, Val::Set(set)) = (from, &mut value)
                    && let Some(bound) = self.ancestors.get(c.as_str())
                {
                    set.retain(|x| {
                        self.ancestors
                            .get(x)
                            .is_none_or(|a| a.contains(c.as_str()) || a.is_disjoint(bound))
                    });
                }
                value
            }
        }
    }

    pub(crate) fn compatible(&self, class: &str, method: &str, overrides: &[&str]) -> bool {
        let (Some(ancestors), Some(m)) = (self.ancestors.get(class), self.methods.get(method))
        else {
            return true;
        };
        let owner = m.class.as_str();
        let owner_derives = self.ancestors.get(owner).is_some_and(|bases| {
            bases.contains(class)
                || self.specs.get(class).is_some_and(|&primary| {
                    bases.contains(primary)
                        && !self.by_primary.get(primary).is_some_and(|sibs| {
                            sibs.iter().any(|&s| s != class && bases.contains(s))
                        })
                })
        });
        owner_derives
            || (ancestors.contains(owner)
                && !overrides.iter().any(|o| {
                    self.methods
                        .get(o)
                        .is_some_and(|m| ancestors.contains(m.class.as_str()))
                }))
    }

    pub(crate) fn targets<'o>(
        &self,
        recv: &'a Origin,
        method: &'a str,
        children: &[&'a str],
        overrides: &impl Fn(&str) -> &'o [&'o str],
    ) -> Option<BTreeSet<&'a str>> {
        self.class_targets(self.eval(recv, overrides), method, children, overrides)
    }

    fn class_targets<'o>(
        &self,
        value: Val<'a>,
        method: &'a str,
        children: &[&'a str],
        overrides: &impl Fn(&str) -> &'o [&'o str],
    ) -> Option<BTreeSet<&'a str>> {
        if children.is_empty() {
            return None;
        }
        let Val::Set(classes) = value else {
            return None;
        };
        let mut targets = BTreeSet::new();
        for class in classes {
            // Each base reached, and whether through a virtual base edge.
            let mut seen = HashMap::new();
            let mut stack = vec![(class, false)];
            while let Some((c, shared)) = stack.pop() {
                if let Some(&before) = seen.get(c) {
                    // Virtual bases share one subobject; any other repeated base gives the call
                    // two, either of which it may name.
                    if before && shared {
                        continue;
                    }
                    return None;
                }
                seen.insert(c, shared);
                let virtuals = self.virtual_bases.get(c).copied().unwrap_or_default();
                stack.extend(
                    self.bases
                        .get(c)?
                        .iter()
                        .map(|b| (b.as_str(), virtuals.contains(b))),
                );
            }
            let mut matches = Vec::new();
            for u in std::iter::once(method).chain(children.iter().copied()) {
                let m = self.methods.get(u)?;
                if seen.contains_key(m.class.as_str()) {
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

/// Repository subclasses not kept abstract by a pure method of their own.
pub(super) fn concrete(tus: &[Tu]) -> HashSet<&str> {
    let facts = || tus.iter().map(|t| &t.poly);
    let pure: HashSet<_> = facts()
        .flat_map(|f| f.methods.values())
        .filter_map(|m| m.pure.then_some(m.class.as_str()))
        .collect();
    facts()
        .flat_map(|f| &f.bases)
        .filter(|(c, bases)| !bases.is_empty() && !pure.contains(c.as_str()))
        .map(|(c, _)| c.as_str())
        .collect()
}

/// For each direct entry, the virtual destinations excluded by all supporting sites in its callee.
pub(super) fn receiver_blocks<'a>(
    tus: &'a [Tu],
    defs: &'a [crate::Merged],
    bases: &'a HashMap<String, Vec<String>>,
) -> HashMap<(usize, usize), BTreeSet<String>> {
    let mut descendants: HashMap<&str, Vec<&str>> = HashMap::new();
    for (method, parents) in bases {
        let mut pending = parents.iter().collect::<Vec<_>>();
        let mut seen = HashSet::new();
        while let Some(base) = pending.pop() {
            if seen.insert(base) {
                descendants.entry(base).or_default().push(method);
                pending.extend(bases.get(base).into_iter().flatten());
            }
        }
    }
    let overrides = |u: &str| descendants.get(u).map_or(&[][..], Vec::as_slice);
    let mut helpers: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, d) in defs.iter().enumerate() {
        if d.calls.iter().any(|(c, _)| {
            c.dynamic
                && matches!(
                    c.recv_slot.as_ref().map(|r| &r.origin),
                    Some(Origin::Slot(Slot::Param(..)))
                )
        }) {
            helpers.entry(&d.def.usr).or_default().push(i);
        }
    }
    let mut blocked = HashMap::new();
    if helpers.is_empty() {
        return blocked;
    }
    let origins = Origins::solve(tus, defs.iter().map(|d| d.def.usr.as_str()), &overrides);
    // An incoming binding cannot replace explicit writes in the callee.
    let written: HashSet<_> = tus
        .iter()
        .flat_map(|t| &t.poly.flows)
        .filter(|f| f.1 != Origin::OpenEntry)
        .map(|f| &f.0)
        .collect();
    for (from, d) in defs.iter().enumerate() {
        let mut entries: HashMap<usize, HashMap<usize, Val>> = HashMap::new();
        for &unit in &d.units {
            for flow in tus[unit]
                .poly
                .bindings
                .get(&d.def.usr)
                .into_iter()
                .flatten()
            {
                let Slot::Param(callee, i) = &flow.0 else {
                    continue;
                };
                if written.contains(&flow.0) {
                    continue;
                }
                for &to in helpers.get(callee.as_str()).into_iter().flatten() {
                    entries
                        .entry(to)
                        .or_default()
                        .entry(*i)
                        .or_insert_with(|| Val::Set(BTreeSet::new()))
                        .extend(origins.eval(&flow.1, &overrides));
                }
            }
        }
        for (to, slots) in entries {
            let mut excluded = BTreeSet::new();
            let mut admitted = BTreeSet::new();
            for (c, _) in &defs[to].calls {
                let children = overrides(&c.usr);
                let narrowed = match c.recv_slot.as_ref().map(|r| &r.origin) {
                    Some(Origin::Slot(Slot::Param(u, i)))
                        if u == &defs[to].def.usr && c.dynamic =>
                    {
                        slots.get(i).and_then(|v| {
                            origins.class_targets(v.clone(), &c.usr, children, &overrides)
                        })
                    }
                    _ => None,
                };
                for target in std::iter::once(c.usr.as_str())
                    .chain(children.iter().copied().filter(|_| c.dynamic))
                {
                    if narrowed.as_ref().is_some_and(|ts| !ts.contains(target)) {
                        excluded.insert(target);
                    } else {
                        admitted.insert(target);
                    }
                }
            }
            excluded.retain(|u| !admitted.contains(u));
            if !excluded.is_empty() {
                blocked.insert(
                    (from, to),
                    excluded.into_iter().map(str::to_owned).collect(),
                );
            }
        }
    }
    blocked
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
