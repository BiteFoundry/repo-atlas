//! Flow-insensitive concrete receivers for ordinary C++ virtual calls.
use crate::indirect::{binop, call_parts, std_class, std_name, tokens};
use crate::parse::{Receiver, Scope, Tu, origin};
use clang::{
    Accessibility, Entity, EntityKind as E, EntityVisitResult as Visit, StorageClass,
    TemplateArgument, Type, TypeKind as T,
};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::PathBuf;

const SET_MAX: usize = 64;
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
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        dynamic: bool,
    },
    Written {
        usr: String,
        index: usize,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        dynamic: bool,
    },
    Either(Box<Origin>, Box<Origin>),
    // `dynamic_cast<D*>(value)`: those of the value's classes that are `D` or derive from it.
    Cast(Box<Origin>, String),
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
    // Functions called by namespace-scope initializers or constructor attributes in this TU.
    pub(super) init_calls: BTreeSet<String>,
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
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    static_locals: BTreeSet<String>,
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

pub(crate) struct Collect<'a, 'tu> {
    scope: &'a Scope,
    pub(crate) facts: Facts,
    classes: HashMap<Entity<'tu>, Option<String>>,
    // Classes only the repository can derive from: internal concrete ones and `final` ones.
    closed: HashSet<String>,
    built: HashMap<Entity<'tu>, u64>,
    // A file's path relative to the repository; None outside it.
    files: HashMap<PathBuf, Option<String>>,
}

impl<'a, 'tu> Collect<'a, 'tu> {
    pub(crate) fn new(scope: &'a Scope) -> Self {
        Self {
            scope,
            facts: Facts::default(),
            classes: HashMap::new(),
            closed: HashSet::new(),
            built: HashMap::new(),
            files: HashMap::new(),
        }
    }
}

fn usr(e: Entity) -> Option<String> {
    e.get_usr().map(|u| u.0)
}

fn children(e: Entity) -> impl Iterator<Item = Entity> {
    e.get_children().into_iter().filter(|e| e.is_expression())
}

// Whether `f` names the parameter `p`.
fn named(f: Entity, p: Entity) -> bool {
    let mut found = false;
    f.visit_children(|e, _| {
        found = e.get_kind() == E::DeclRefExpr && e.get_reference() == Some(p);
        if found { Visit::Break } else { Visit::Recurse }
    });
    found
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

impl<'tu> Collect<'_, 'tu> {
    // The repository-relative path of the file declaring `d`: None outside the repository.
    fn relative(&mut self, d: Entity) -> Option<Option<String>> {
        let file = d.get_location()?.get_file_location().file?;
        let scope = self.scope;
        let rel = self
            .files
            .entry(file.get_path())
            .or_insert_with_key(|p| scope.relative(&crate::paths::canonical(p)));
        Some(rel.clone())
    }

    fn public_api(&mut self, e: Entity) -> bool {
        self.exported(e.get_canonical_entity())
    }

    // Code outside the repository sees a declaration in a public header or outside the
    // repository, and one the binary exports (`__declspec(dllexport)`, `visibility("default")`).
    fn exported(&mut self, declaration: Entity) -> bool {
        let scope = self.scope;
        let class = declaration.get_semantic_parent().filter(|p| {
            crate::parse::is_function(declaration.get_kind())
                && matches!(
                    p.get_kind(),
                    E::ClassDecl
                        | E::StructDecl
                        | E::ClassTemplate
                        | E::ClassTemplatePartialSpecialization
                )
        });
        self.relative(declaration)
            .is_some_and(|rel| rel.is_none_or(|r| scope.is_public(&r)))
            || std::iter::once(declaration)
                .chain(class)
                .flat_map(|d| d.get_children())
                .any(|a| {
                    a.get_kind() == E::DllExport
                        || (a.get_kind() == E::VisibilityAttr
                            && a.get_name().as_deref() == Some("default"))
                })
    }

    // Code outside the repository may call `f`: it is public and not private, or a virtual
    // method overriding one outside the repository or one such code may call.
    fn called_outside(&mut self, f: Entity) -> bool {
        (self.public_api(f) && f.get_accessibility() != Some(Accessibility::Private))
            || f.get_overridden_methods()
                .unwrap_or_default()
                .into_iter()
                .any(|b| self.relative(b).is_some_and(|r| r.is_none()) || self.called_outside(b))
    }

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
                    && !self.exported(e))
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
            "unique_ptr" | "shared_ptr" | "weak_ptr" => Shape::Handle,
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
                if e.get_kind() == E::InitListExpr {
                    self.initialize(e, owner);
                }
                Visit::Recurse
            });
            self.initializers(var, false);
        }
        // No constructor shows a default member initializer; it counts at namespace scope.
        if var.get_kind() == E::FieldDecl {
            var.visit_children(|e, _| {
                self.maker(e, "");
                Visit::Recurse
            });
        }
        self.declare(var, children(var).last(), owner);
    }

    // Functions a namespace-scope initializer calls: a lambda's body only where it is called
    // (`[] { Register(); }()`).
    fn initializers(&mut self, e: Entity<'tu>, invoked: bool) {
        for c in e.get_children() {
            match c.get_kind() {
                E::LambdaExpr if !invoked => {}
                E::CallExpr => {
                    let r = c.get_reference();
                    let lambda = r.is_some_and(|r| {
                        r.get_name().as_deref() == Some("operator()")
                            && r.get_semantic_parent().is_some_and(|p| p.is_anonymous())
                    });
                    if !lambda
                        && let Some(u) = r
                            .filter(|r| crate::parse::is_function(r.get_kind()))
                            .and_then(|r| usr(origin(r)))
                    {
                        self.facts.init_calls.insert(u);
                    }
                    self.initializers(c, lambda);
                }
                E::UnexposedExpr | E::ParenExpr => self.initializers(c, invoked),
                _ => self.initializers(c, false),
            }
        }
    }

    /// `__attribute__((constructor))` runs a function before `main`.
    pub(crate) fn constructor(&mut self, f: Entity<'tu>) {
        if f.get_children().iter().any(|a| {
            a.get_kind() == E::UnexposedAttr
                && tokens(a).first().is_some_and(|t| t == "constructor")
        }) && let Some(u) = usr(origin(f))
        {
            self.facts.init_calls.insert(u);
        }
    }

    // `Holder{new A, …}`: an aggregate's bases, then its fields, in order.
    fn initialize(&mut self, list: Entity<'tu>, owner: Entity<'tu>) {
        let class = list
            .get_type()
            .filter(|t| std_class(*t).is_none())
            .and_then(|t| t.get_canonical_type().get_declaration());
        if let Some(class) = class {
            self.members(class, &children(list).collect::<Vec<_>>(), owner);
        }
    }

    fn members(&mut self, class: Entity<'tu>, values: &[Entity<'tu>], owner: Entity<'tu>) {
        let members = class.get_definition().unwrap_or(class).get_children();
        let members = members
            .into_iter()
            .filter(|m| matches!(m.get_kind(), E::BaseSpecifier | E::FieldDecl));
        for (m, &value) in members.zip(values) {
            if let Some(to @ Slot::Field(_)) = Self::slot(m)
                && m.get_type()
                    .and_then(|t| self.typed(t))
                    .is_some_and(|(s, _)| s != Shape::Value)
            {
                self.flow(to, value, owner);
            }
        }
    }

    // `var` initialized with `init`. Typing `var` also relates a held instantiation
    // (`Tagged<int> tagged;`) to its template's bases.
    fn declare(&mut self, var: Entity<'tu>, init: Option<Entity<'tu>>, owner: Entity<'tu>) {
        if let Some((shape, _)) = var.get_type().and_then(|t| self.typed(t))
            && shape != Shape::Value
            && let Some(to) = Self::slot(var)
        {
            if var.get_storage_class() == Some(StorageClass::Static)
                && let Slot::Local(u) = &to
            {
                self.facts.static_locals.insert(u.clone());
            }
            if let Some(init) = init {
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
            // The elements: `std::vector<Base*>{new A, new B}`, `Base* p{q}`.
            E::InitListExpr => children(e)
                .map(|c| self.expr(c, owner))
                .reduce(|a, b| Origin::Either(Box::new(a), Box::new(b)))
                .unwrap_or(Origin::Empty),
            E::ConditionalOperator => match children(e).collect::<Vec<_>>().as_slice() {
                &[_, a, b] => {
                    Origin::Either(Box::new(self.expr(a, owner)), Box::new(self.expr(b, owner)))
                }
                _ => Origin::Top,
            },
            E::DynamicCastExpr => match e.get_type().and_then(|t| self.typed(t)) {
                Some((_, class)) => Origin::Cast(Box::new(inner(self)), class),
                None => Origin::Top,
            },
            E::ThisExpr => Self::this(owner).map_or(Origin::Top, Origin::Slot),
            E::DeclRefExpr | E::MemberRefExpr => match e.get_reference() {
                Some(d) => self.declared(d),
                None => Origin::Top,
            },
            E::NewExpr => match e.get_type().and_then(|t| self.typed(t)) {
                Some((Shape::Handle, class)) => Origin::Concrete(class),
                Some((Shape::Elements, _)) => Origin::Empty,
                // `new Iter<Mode>` in a template: the class template its instantiations share.
                None => e
                    .get_type()
                    .and_then(|t| t.get_pointee_type()?.get_declaration())
                    .filter(|d| d.get_kind() == E::ClassTemplate)
                    .and_then(|d| self.class(d))
                    .map_or(Origin::Top, Origin::Concrete),
                _ => Origin::Top,
            },
            // libclang exposes CXXConstructExpr (including direct initialization) as CallExpr.
            E::CallExpr => self.call_value(e, owner),
            _ => Origin::Top,
        }
    }

    // What a declaration holds: its own class, or what its slot receives (anything for a public
    // field code outside may write).
    fn declared(&mut self, d: Entity<'tu>) -> Origin {
        match d.get_type().and_then(|t| self.typed(t)) {
            Some((Shape::Value, class)) => Origin::Concrete(class),
            Some(_)
                if d.get_kind() == E::FieldDecl
                    && self.public_api(d)
                    && d.get_accessibility() != Some(Accessibility::Private) =>
            {
                Origin::Top
            }
            Some(_) => Self::slot(d).map_or(Origin::Top, Origin::Slot),
            None => Origin::Top,
        }
    }

    /// The receiver a variable, formal or field (`std::unique_ptr<Base> p`) destroys at its end.
    pub(crate) fn held(&mut self, d: Entity<'tu>) -> Option<Receiver> {
        let (_, class) = d.get_type().and_then(|t| self.typed(t))?;
        Some(Receiver {
            origin: self.declared(d),
            recv_class: Some(class),
        })
    }

    fn call_value(&mut self, e: Entity<'tu>, owner: Entity<'tu>) -> Origin {
        let Some(r) = e.get_reference() else {
            return Origin::Top;
        };
        let Some(ty) = e.get_type() else {
            return Origin::Top;
        };
        if let Some(name) = std_name(&r) {
            let (obj, mut args) = call_parts(&e);
            // A defaulted argument is not written at the call: `vector`'s allocator.
            args.retain(|a| a.get_range().is_some());
            return match name.as_str() {
                "make_unique" | "make_shared" | "allocate_shared" => self
                    .typed(ty)
                    .map_or(Origin::Top, |(_, class)| Origin::Concrete(class)),
                "move"
                | "forward"
                | "exchange"
                | "static_pointer_cast"
                | "const_pointer_cast"
                | "reinterpret_pointer_cast" => args
                    .first()
                    .map_or(Origin::Top, |&arg| self.expr(arg, owner)),
                "dynamic_pointer_cast" => match (args.first(), self.typed(ty)) {
                    (Some(&arg), Some((_, class))) => {
                        Origin::Cast(Box::new(self.expr(arg, owner)), class)
                    }
                    _ => Origin::Top,
                },
                "operator[]" | "operator*" | "operator->" | "get" | "data" | "lock" | "release" => {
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

    /// A declaration without a body (`virtual void f(Dep*) = 0;`): what callers outside may pass.
    pub(crate) fn declaration(&mut self, f: Entity<'tu>) {
        if let Some(u) = usr(origin(f)) {
            self.open(f, &u);
        }
    }

    fn open(&mut self, f: Entity<'tu>, u: &str) {
        if !(self.called_outside(f)
            || (f.get_kind() == E::FunctionDecl && f.get_mangled_name() == f.get_name()))
        {
            return;
        }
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
                    .push(Flow(Slot::Param(u.to_owned(), i), Origin::OpenEntry));
            }
        }
        // Code outside derives only from an exported class: `this` in a virtual method of
        // another is an object of it or of a repository subclass (`Origins::value`).
        if !f.is_virtual_method() || f.get_semantic_parent().is_some_and(|c| self.exported(c)) {
            self.facts
                .flows
                .push(Flow(Slot::Param(u.to_owned(), THIS), Origin::OpenEntry));
        }
    }

    // `Handle* out`: the callee may store a handle through it.
    fn written(&mut self, t: Type<'tu>) -> bool {
        t.get_kind() == T::Pointer
            && t.get_pointee_type()
                .and_then(|p| self.typed(p))
                .is_some_and(|(s, _)| s == Shape::Handle)
    }

    pub(crate) fn function(&mut self, f: Entity<'tu>) {
        let Some(u) = usr(origin(f)) else { return };
        self.open(f, &u);
        let params = f.get_arguments().unwrap_or_default();
        for (i, p) in params.into_iter().enumerate() {
            // A formal the body never names: the call stores nothing through it.
            if p.get_type()
                .is_some_and(|t| self.written(t.get_canonical_type()))
                && !named(f, p)
            {
                self.facts
                    .flows
                    .push(Flow(Slot::Written(u.clone(), i), Origin::Empty));
            }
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
        root.visit_children(|e, parent| {
            self.maker(e, &owner);
            match e.get_kind() {
                // `for (Base* q : xs)` holds xs's elements, not its hidden iterator's.
                E::VarDecl if parent.get_kind() == E::ForRangeStmt => {
                    self.declare(e, children(parent).next(), f);
                }
                E::VarDecl => self.variable(e, f),
                E::InitListExpr => self.initialize(e, f),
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
                (None, "make_unique" | "make_shared", args)
                | (None, "allocate_shared", [_, args @ ..]) => self.construct(c, args, owner),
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
                    | (Shape::Handle, "reset" | "release") => {}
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
        let dynamic = c.is_dynamic_call() && r.is_virtual_method();
        self.pass(r, &u, dynamic, &args, owner);
    }

    // `std::make_unique<T>(args…)` passes its arguments to each constructor of `T` that takes
    // as many, or in order to the bases and fields of an aggregate.
    fn construct(&mut self, c: Entity<'tu>, args: &[Entity<'tu>], owner: Entity<'tu>) {
        let class = c
            .get_type()
            .and_then(|t| t.get_template_argument_types()?.into_iter().next()?)
            .and_then(|t| t.get_canonical_type().get_declaration());
        let Some(class) = class.map(|c| c.get_definition().unwrap_or(c)) else {
            return;
        };
        let members = class.get_children();
        let mut ctors = members
            .iter()
            .filter(|m| m.get_kind() == E::Constructor)
            .peekable();
        if ctors.peek().is_none()
            && !members
                .iter()
                .any(|m| m.get_kind() == E::FunctionTemplate && m.get_name() == class.get_name())
        {
            return self.members(class, args, owner);
        }
        for &ctor in ctors {
            let params = ctor.get_arguments().unwrap_or_default();
            let required = params
                .iter()
                .take_while(|p| !p.get_children().iter().any(|d| d.is_expression()))
                .count();
            if args.len() >= required
                && (args.len() <= params.len() || ctor.is_variadic())
                && let Some(u) = usr(origin(ctor))
            {
                self.pass(ctor, &u, false, args, owner);
            }
        }
    }

    // A call of `r` (`u`) binds its arguments to the parameters, and what the callee may store
    // through them reaches the arguments.
    fn pass(
        &mut self,
        r: Entity<'tu>,
        u: &str,
        dynamic: bool,
        args: &[Entity<'tu>],
        owner: Entity<'tu>,
    ) {
        let params = r.get_arguments().unwrap_or_default();
        for (i, (p, &arg)) in params.into_iter().zip(args).enumerate() {
            let Some(t) = p.get_type().map(|t| t.get_canonical_type()) else {
                continue;
            };
            let Some((shape, _)) = self.typed(t) else {
                continue;
            };
            if shape == Shape::Value {
                continue;
            }
            let to = Slot::Param(u.to_owned(), i);
            // Mutable pointer slots and container elements may also be written by the callee.
            if t.get_pointee_type().is_some_and(|p| {
                !p.is_const_qualified()
                    && (matches!(shape, Shape::Vector | Shape::Elements)
                        || (t.get_kind() != T::Pointer
                            && self.typed(p).is_some_and(|(s, _)| s == Shape::Handle)))
            }) && let Some(actual) = self.writable(arg, owner)
            {
                let written = self.written(t);
                let (usr, index) = (u.to_owned(), i);
                let source = if written {
                    Origin::Written {
                        usr,
                        index,
                        dynamic,
                    }
                } else {
                    Origin::Out {
                        usr,
                        index,
                        dynamic,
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
    values: HashMap<Cow<'a, Slot>, Val<'a>>,
    bases: HashMap<&'a str, &'a [String]>,
    virtual_bases: HashMap<&'a str, &'a [String]>,
    specs: HashMap<&'a str, &'a str>,
    by_primary: HashMap<&'a str, Vec<&'a str>>,
    ancestors: HashMap<&'a str, HashSet<&'a str>>,
    methods: HashMap<&'a str, &'a Method>,
    defined: HashSet<&'a str>,
    derived: HashSet<&'a str>,
    // Each class and its repository subclasses, without those a pure method of their own keeps
    // abstract: the objects `this` may be in its virtual methods.
    below: HashMap<&'a str, Val<'a>>,
    // Class templates a specialization declaring methods of its own replaces for some arguments.
    respecialized: HashSet<&'a str>,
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
        test_units: &[bool],
        defined: impl Iterator<Item = &'a str>,
        overrides: &impl Fn(&str) -> &'o [&'o str],
    ) -> Self {
        let mut out = Self {
            defined: defined.collect(),
            ..Self::default()
        };
        let mut flows: HashSet<(Cow<'a, Slot>, &'a Origin)> = HashSet::new();
        for (i, t) in tus.iter().enumerate() {
            if test_units.get(i).copied().unwrap_or(false) {
                continue;
            }
            let facts = t
                .poly
                .flows
                .iter()
                .chain(t.poly.bindings.values().flatten());
            flows.extend(facts.map(|Flow(to, from)| (Cow::Borrowed(to), from)));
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
        // What a call passes a virtual method reaches the overrides it may dispatch to.
        let passed: Vec<_> = flows
            .iter()
            .filter_map(|(to, from)| match to.as_ref() {
                Slot::Param(m, i) if *i != THIS => Some((overrides(m), *i, *from)),
                _ => None,
            })
            .flat_map(|(methods, i, from)| {
                methods
                    .iter()
                    .map(move |o| (Cow::Owned(Slot::Param((*o).to_owned(), i)), from))
            })
            .collect();
        flows.extend(passed);
        for (&spec, &primary) in &out.specs {
            out.by_primary.entry(primary).or_default().push(spec);
        }
        out.respecialized = (out.methods.values())
            .filter_map(|m| out.specs.get(m.class.as_str()).copied())
            .collect();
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
        let pure: HashSet<_> = (out.methods.values())
            .filter_map(|m| m.pure.then_some(m.class.as_str()))
            .collect();
        for (&class, ancestors) in &out.ancestors {
            for &a in ancestors.iter().filter(|_| !pure.contains(class)) {
                (out.below.entry(a))
                    .or_insert_with(|| Val::Set(BTreeSet::new()))
                    .extend(Val::Set(BTreeSet::from([class])));
            }
        }
        for (to, _) in &flows {
            out.values.insert(to.clone(), Val::Set(BTreeSet::new()));
        }
        let flows: Vec<_> = flows.into_iter().collect();
        let mut readers: HashMap<Slot, Vec<usize>> = HashMap::new();
        for (i, (_, from)) in flows.iter().enumerate() {
            out.source_slots(from, overrides, &mut |slot| {
                readers.entry(slot.clone()).or_default().push(i)
            });
        }
        let mut queue: VecDeque<_> = (0..flows.len()).collect();
        let mut queued = vec![true; flows.len()];
        while let Some(i) = queue.pop_front() {
            queued[i] = false;
            let (to, from) = &flows[i];
            let value = out.eval(from, overrides);
            if out
                .values
                .get_mut(to.as_ref())
                .expect("flow destination")
                .extend(value)
            {
                for &j in readers.get(to.as_ref()).into_iter().flatten() {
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
        visit: &mut impl FnMut(&Slot),
    ) {
        match from {
            Origin::Slot(slot) => visit(slot),
            Origin::Ret { usr, dynamic, .. }
            | Origin::Out { usr, dynamic, .. }
            | Origin::Written { usr, dynamic, .. } => {
                for method in self.runs(usr, *dynamic, overrides(usr)) {
                    let method = method.to_owned();
                    visit(&match from {
                        Origin::Out { index, .. } => Slot::Param(method, *index),
                        Origin::Written { index, .. } => Slot::Written(method, *index),
                        _ => Slot::Return(method),
                    });
                }
            }
            Origin::Either(a, b) => {
                self.source_slots(a, overrides, visit);
                self.source_slots(b, overrides, visit);
            }
            Origin::Cast(value, _) => self.source_slots(value, overrides, visit),
            _ => {}
        }
    }

    // The methods a call of `usr` runs: when dispatched, also its overrides but pure ones.
    fn runs<'s>(
        &'s self,
        usr: &'s str,
        dynamic: bool,
        overrides: &'s [&'s str],
    ) -> impl Iterator<Item = &'s str> {
        let overrides = if dynamic { overrides } else { &[] };
        std::iter::once(usr)
            .chain(overrides.iter().copied())
            .filter(move |m| !(dynamic && self.methods.get(m).is_some_and(|m| m.pure)))
    }

    fn value(&self, slot: &Slot) -> Val<'a> {
        if let Some(value) = self.values.get(slot) {
            return value.clone();
        }
        match slot {
            // Only dispatch calls a virtual method code outside may not call.
            Slot::Param(m, THIS) => (self.methods.get(m.as_str()))
                .and_then(|m| self.below.get(m.class.as_str()))
                .cloned()
                .unwrap_or(Val::Top),
            _ => Val::Top,
        }
    }

    fn eval<'o>(&self, from: &'a Origin, overrides: &impl Fn(&str) -> &'o [&'o str]) -> Val<'a> {
        match from {
            Origin::Top | Origin::OpenEntry => Val::Top,
            Origin::Empty => Val::Set(BTreeSet::new()),
            Origin::Concrete(class) => Val::Set(BTreeSet::from([class.as_str()])),
            Origin::Slot(slot) => self.value(slot),
            Origin::Out { usr, dynamic, .. } | Origin::Written { usr, dynamic, .. }
                if (self.runs(usr, *dynamic, overrides(usr)))
                    .any(|m| !self.defined.contains(m)) =>
            {
                Val::Top
            }
            // Nothing derives from an internal concrete class: the call returns exactly it.
            Origin::Ret { class: Some(c), .. } if !self.derived.contains(c.as_str()) => {
                Val::Set(BTreeSet::from([c.as_str()]))
            }
            Origin::Either(a, b) => {
                let mut value = self.eval(a, overrides);
                value.extend(self.eval(b, overrides));
                value
            }
            Origin::Cast(value, class) => match self.eval(value, overrides) {
                Val::Set(set) => Val::Set(
                    (set.into_iter())
                        .filter(|c| {
                            self.ancestors
                                .get(c)
                                .is_none_or(|a| a.contains(class.as_str()))
                        })
                        .collect(),
                ),
                top => top,
            },
            _ => {
                let mut value = Val::Set(BTreeSet::new());
                self.source_slots(from, overrides, &mut |slot| {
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
            if self.respecialized.contains(class) {
                return None;
            }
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
pub(super) fn concrete<'a>(tus: &'a [Tu], test_units: &[bool]) -> HashSet<&'a str> {
    let facts = || {
        tus.iter()
            .enumerate()
            .filter(|&(i, _)| !test_units.get(i).copied().unwrap_or(false))
            .map(|(_, t)| &t.poly)
    };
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

/// A function's dispatches: its calls, and the destructors its polymorphic handles run at their
/// end (`std::unique_ptr<Base>`).
fn dispatched(d: &crate::Merged) -> impl Iterator<Item = (&str, bool, Option<&Receiver>)> {
    let calls = d
        .calls
        .iter()
        .map(|(c, _)| (c.usr.as_str(), c.dynamic, c.recv_slot.as_ref()));
    let dtors =
        (d.implicit_dtors.iter()).map(|(t, _)| (t.usr.as_str(), t.dynamic, t.recv_slot.as_ref()));
    calls.chain(dtors)
}

/// A receiver state's index in a [`ReceiverPlan`].
pub(super) type RecvStateId = usize;

/// The classes a function's formals receive in one calling context, for the virtual calls it makes
/// on them and on locals they reach. A direct call enters its callee's state from the caller's base
/// state (one hop) or from the caller's own state (two hops); further hops take the base transition.
#[derive(Default)]
pub(super) struct ReceiverPlan {
    // the virtual destinations each state's function cannot dispatch to
    blocked: Vec<BTreeSet<String>>,
    // (caller's state, caller, callee) → callee's state; `None` is the caller's base state
    enter: HashMap<(Option<RecvStateId>, usize, usize), RecvStateId>,
}

/// A variable of one call: Clang names a function's locals by their offset in the file
/// (`c:f.cc@120@F@g#@q`), namespace-scope variables by name alone; `static` locals persist across
/// calls and stay global.
fn call_local(usr: &str, static_locals: &HashSet<&str>) -> bool {
    !static_locals.contains(usr)
        && usr
            .split('@')
            .nth(1)
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
}

fn uses_own(f: &str, from: &Origin, static_locals: &HashSet<&str>) -> bool {
    match from {
        Origin::Slot(Slot::Param(g, _)) => g == f,
        Origin::Slot(Slot::Local(u)) => call_local(u, static_locals),
        Origin::Either(a, b) => uses_own(f, a, static_locals) || uses_own(f, b, static_locals),
        Origin::Cast(v, _) => uses_own(f, v, static_locals),
        _ => false,
    }
}

/// One function in one calling context: the classes its narrowed formals receive, and the values of
/// those formals and of its locals, each the union of that and every write in the function.
struct Frame<'a, 'f> {
    usr: &'f str,
    formals: &'f [(usize, BTreeSet<&'a str>)],
    static_locals: &'f HashSet<&'a str>,
    values: indexmap::IndexMap<&'a Slot, Val<'a>>,
}

impl<'a> Frame<'a, '_> {
    fn start(&self, slot: &Slot) -> Option<Val<'a>> {
        match slot {
            Slot::Param(f, i) if f == self.usr => self
                .formals
                .iter()
                .find(|(j, _)| j == i)
                .map(|(_, set)| Val::Set(set.clone())),
            Slot::Local(u) if call_local(u, self.static_locals) => Some(Val::Set(BTreeSet::new())),
            _ => None,
        }
    }

    fn eval<'o>(
        &mut self,
        origins: &Origins<'a>,
        overrides: &impl Fn(&str) -> &'o [&'o str],
        from: &'a Origin,
    ) -> Val<'a> {
        match from {
            Origin::Slot(slot) => {
                if let Some(v) = self.values.get(slot) {
                    return v.clone();
                }
                let Some(v) = self.start(slot) else {
                    return origins.eval(from, overrides);
                };
                self.values.insert(slot, v.clone());
                v
            }
            Origin::Either(a, b) => {
                let mut v = self.eval(origins, overrides, a);
                v.extend(self.eval(origins, overrides, b));
                v
            }
            Origin::Cast(value, class) => match self.eval(origins, overrides, value) {
                Val::Set(set) => Val::Set(
                    (set.into_iter())
                        .filter(|c| {
                            origins
                                .ancestors
                                .get(c)
                                .is_none_or(|a| a.contains(class.as_str()))
                        })
                        .collect(),
                ),
                top => top,
            },
            _ => origins.eval(from, overrides),
        }
    }

    fn solve<'o>(
        &mut self,
        origins: &Origins<'a>,
        overrides: &impl Fn(&str) -> &'o [&'o str],
        writes: &HashMap<&'a Slot, Vec<&'a Origin>>,
        roots: impl IntoIterator<Item = &'a Origin>,
    ) {
        for from in roots {
            self.eval(origins, overrides, from);
        }
        let mut changed = true;
        while changed {
            changed = false;
            let mut k = 0;
            while let Some((&slot, _)) = self.values.get_index(k) {
                let mut v = self.start(slot).expect("a frame slot");
                for &from in writes.get(slot).into_iter().flatten() {
                    v.extend(self.eval(origins, overrides, from));
                }
                if self.values[k] != v {
                    self.values[k] = v;
                    changed = true;
                }
                k += 1;
            }
        }
    }
}

/// Formals by index, each with the classes it receives.
type Formals<'a> = Vec<(usize, BTreeSet<&'a str>)>;

/// Each callee's formals as a caller's sites pass them, sorted by callee then formal: per formal,
/// the union over every site, leaving out formals that may receive any class.
fn incoming<'a>(
    sites: &[(usize, usize, &'a Origin)],
    keep: impl Fn(usize) -> bool,
    mut eval: impl FnMut(&'a Origin) -> Val<'a>,
) -> Vec<(usize, Formals<'a>)> {
    let mut out = Vec::new();
    for callee in sites.chunk_by(|a, b| a.0 == b.0) {
        if !keep(callee[0].0) {
            continue;
        }
        let mut formals = Vec::new();
        for formal in callee.chunk_by(|a, b| a.1 == b.1) {
            let mut value = Val::Set(BTreeSet::new());
            for &(_, _, from) in formal {
                value.extend(eval(from));
            }
            if let Val::Set(set) = value {
                formals.push((formal[0].1, set));
            }
        }
        if !formals.is_empty() {
            out.push((callee[0].0, formals));
        }
    }
    out
}

impl ReceiverPlan {
    pub(super) fn new<'a>(
        tus: &'a [Tu],
        test_units: &[bool],
        defs: &'a [crate::Merged],
        bases: &'a HashMap<String, Vec<String>>,
    ) -> Self {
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
        let prod = |unit: usize| !test_units.get(unit).copied().unwrap_or(false);
        let prod_def = |d: &crate::Merged| d.units.is_empty() || d.units.iter().any(|&u| prod(u));
        let static_locals: HashSet<&str> = tus
            .iter()
            .enumerate()
            .filter(|&(i, _)| prod(i))
            .flat_map(|(_, t)| t.poly.static_locals.iter().map(String::as_str))
            .collect();
        // a formal of `f` or a local of a call: its value may differ per calling context
        let own = |f: &str, from: &Origin| uses_own(f, from, &static_locals);
        let dispatches: Vec<bool> = defs
            .iter()
            .map(|d| {
                prod_def(d)
                    && dispatched(d).any(|(_, dynamic, recv)| {
                        dynamic && recv.is_some_and(|r| own(&d.def.usr, &r.origin))
                    })
            })
            .collect();
        if !dispatches.contains(&true) {
            return Self::default();
        }
        let mut by_usr: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, d) in defs.iter().enumerate() {
            if prod_def(d) {
                by_usr.entry(&d.def.usr).or_default().push(i);
            }
        }
        // Every write of a slot. A function's calls of itself write its formals too: the
        // recursive entry joins the incoming one (`direct_sites` keeps no self edge).
        let mut flows: HashSet<&Flow> = HashSet::new();
        // each function's direct calls: (callee, formal, actual), sorted by callee then formal
        let mut calls = Vec::with_capacity(defs.len());
        for (i, t) in tus.iter().enumerate() {
            if prod(i) {
                flows.extend(&t.poly.flows);
            }
        }
        for (u, d) in defs.iter().enumerate() {
            let sites: HashSet<&Flow> = d
                .units
                .iter()
                .filter(|&&unit| prod(unit))
                .flat_map(|&unit| tus[unit].poly.bindings.get(&d.def.usr))
                .flatten()
                .collect();
            let mut out = Vec::new();
            for flow in sites {
                let Flow(Slot::Param(callee, i), from) = flow else {
                    continue;
                };
                if callee == &d.def.usr {
                    flows.insert(flow);
                }
                for &v in by_usr.get(callee.as_str()).into_iter().flatten() {
                    if v != u {
                        out.push((v, *i, from));
                    }
                }
            }
            out.sort_by_key(|&(v, i, _)| (v, i));
            calls.push(out);
        }
        let mut writes: HashMap<&Slot, Vec<&Origin>> = HashMap::new();
        for Flow(slot, from) in flows {
            if *from != Origin::OpenEntry {
                writes.entry(slot).or_default().push(from);
            }
        }
        let forwards: Vec<bool> = calls
            .iter()
            .zip(defs)
            .map(|(sites, d)| {
                sites
                    .iter()
                    .any(|&(v, _, from)| dispatches[v] && own(&d.def.usr, from))
            })
            .collect();
        let origins = Origins::solve(
            tus,
            test_units,
            defs.iter()
                .filter(|d| prod_def(d))
                .map(|d| d.def.usr.as_str()),
            &overrides,
        );

        // One id per (callee, formals) however many callers pass the same classes.
        let mut states = indexmap::IndexSet::new();
        let mut transitions = Vec::new();
        for (u, sites) in calls.iter().enumerate() {
            let keep = |v: usize| dispatches[v] || forwards[v];
            for state in incoming(sites, keep, |from| origins.eval(from, &overrides)) {
                let v = state.0;
                let (id, _) = states.insert_full(state);
                transitions.push((None, u, v, id));
            }
        }
        let first_hop = states.len();
        let mut blocked = Vec::new();
        let mut k = 0;
        while let Some((v, formals)) = states.get_index(k) {
            let (v, formals) = (*v, formals.clone());
            let d = &defs[v];
            let mut frame = Frame {
                usr: &d.def.usr,
                formals: &formals,
                static_locals: &static_locals,
                values: indexmap::IndexMap::new(),
            };
            let receivers = dispatched(d).filter_map(|(_, dynamic, recv)| {
                recv.filter(|r| dynamic && own(&d.def.usr, &r.origin))
                    .map(|r| &r.origin)
            });
            let forwarded = calls[v].iter().map(|&(_, _, from)| from);
            let forwarded = forwarded.filter(|_| k < first_hop);
            frame.solve(&origins, &overrides, &writes, receivers.chain(forwarded));
            let mut excluded = BTreeSet::new();
            let mut admitted = BTreeSet::new();
            for (usr, dynamic, recv) in dispatched(d) {
                let children = overrides(usr);
                let base = recv
                    .filter(|_| dynamic)
                    .and_then(|r| origins.targets(&r.origin, usr, children, &overrides));
                let narrowed = recv
                    .filter(|r| dynamic && own(&d.def.usr, &r.origin))
                    .and_then(|r| {
                        let value = frame.eval(&origins, &overrides, &r.origin);
                        origins.class_targets(value, usr, children, &overrides)
                    });
                for target in std::iter::once(usr)
                    .chain(children.iter().copied().filter(|_| dynamic))
                    .filter(|t| {
                        by_usr.contains_key(t) && base.as_ref().is_none_or(|b| b.contains(t))
                    })
                {
                    if narrowed.as_ref().is_some_and(|ts| !ts.contains(target)) {
                        excluded.insert(target);
                    } else {
                        admitted.insert(target);
                    }
                }
            }
            excluded.retain(|u| !admitted.contains(u));
            blocked.push(excluded.into_iter().map(str::to_owned).collect());
            if k < first_hop {
                let keep = |w: usize| dispatches[w];
                let eval = |from| frame.eval(&origins, &overrides, from);
                for state in incoming(&calls[v], keep, eval) {
                    let w = state.0;
                    let (id, _) = states.insert_full(state);
                    transitions.push((Some(k), v, w, id));
                }
            }
            k += 1;
        }
        // A state matters when its function blocks a destination or enters a state that does.
        let mut useful: Vec<bool> = blocked
            .iter()
            .map(|b: &BTreeSet<_>| !b.is_empty())
            .collect();
        let mut changed = true;
        while changed {
            changed = false;
            for &(from, _, _, to) in &transitions {
                if let Some(s) = from
                    && useful[to]
                    && !useful[s]
                {
                    useful[s] = true;
                    changed = true;
                }
            }
        }
        Self {
            blocked,
            enter: transitions
                .into_iter()
                .filter(|&(_, _, _, to)| useful[to])
                .map(|(from, u, v, to)| ((from, u, v), to))
                .collect(),
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.enter.is_empty()
    }

    /// The state a direct call from `u` in `state` enters `v` with.
    pub(super) fn enter(
        &self,
        state: Option<RecvStateId>,
        u: usize,
        v: usize,
    ) -> Option<RecvStateId> {
        state
            .and_then(|s| self.enter.get(&(Some(s), u, v)))
            .or_else(|| self.enter.get(&(None, u, v)))
            .copied()
    }

    /// Whether the function in `state` cannot dispatch to `target`.
    pub(super) fn blocks(&self, state: Option<RecvStateId>, target: &str) -> bool {
        state.is_some_and(|s| self.blocked[s].contains(target))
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

    /// The facts of `source`, a repository's only file, parsed with real libclang.
    fn facts(name: &str, source: &str) -> Facts {
        crate::libclang_available().expect("libclang");
        let dir = std::env::temp_dir().join(format!("atlas-poly-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.cpp"), source).unwrap();
        let root = std::fs::canonicalize(&dir).unwrap();
        let file = root.join("a.cpp");
        let unit = crate::parse::Unit {
            args: vec![
                "clang++".into(),
                "-std=c++17".into(),
                "-c".into(),
                file.display().to_string(),
            ],
            file,
            dir: root.clone(),
            outputs: Vec::new(),
        };
        let scope = Scope {
            root,
            exclude: Vec::new(),
            generated: Vec::new(),
            public: Vec::new(),
        };
        let tu = {
            let _guard = crate::lock();
            crate::parse::Parser::new()
                .expect("libclang")
                .parse(&unit, &scope)
        };
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(tu.error_count, 0, "{:?}", tu.errors);
        tu.poly
    }

    #[test]
    fn init_calls_are_what_runs_before_main() {
        let facts = facts(
            "init-calls",
            r#"
int reg_a(); int reg_b(); int reg_c(); int reg_d(); int dormant();
static int a = (reg_a(), 0);
struct S { static int b; };
int S::b = reg_b();
static int c = [] { return reg_c(); }();
static auto lazy = [] { return dormant(); };
__attribute__((constructor)) static void boot() {}
__attribute__((unused)) static void spare() {}
int f() { return reg_d(); }
"#,
        );
        let names: BTreeSet<_> = facts
            .init_calls
            .iter()
            .map(|u| u.rsplit_once("@F@").map_or(u.as_str(), |(_, n)| n))
            .collect();
        assert_eq!(
            names,
            BTreeSet::from(["boot#", "reg_a#", "reg_b#", "reg_c#"])
        );
    }

    #[test]
    fn a_set_holds_set_max_classes_and_one_more_is_top() {
        assert_eq!(SET_MAX, 64);
        let names: Vec<_> = (0..=SET_MAX).map(|i| format!("C{i}")).collect();
        let mut val = Val::Set(BTreeSet::new());
        for name in &names[..SET_MAX] {
            val.extend(Val::Set(BTreeSet::from([name.as_str()])));
        }
        assert!(matches!(&val, Val::Set(s) if s.len() == SET_MAX));
        assert!(val.extend(Val::Set(BTreeSet::from([names[SET_MAX].as_str()]))));
        assert!(val == Val::Top);
    }
}
