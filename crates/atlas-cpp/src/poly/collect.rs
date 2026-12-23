use super::{Facts, Slot, THIS, facts::Method};
use crate::indirect::{std_class, std_name};
use crate::parse::file_cache::{FileCache, TuCache};
use crate::parse::{Scope, origin};
use atlas_model::fx::{FxHashMap, FxHashSet};
use clang::{
    Accessibility, Entity, EntityKind as E, EntityVisitResult as Visit, TemplateArgument, Type,
    TypeKind as T,
};
use std::collections::HashMap;

type Bases = HashMap<String, Vec<String>>;

// What the units say of each class, for `gather` to keep once.
impl Facts {
    /// The direct bases, the virtual ones, and the primary template of each specialization.
    pub(crate) fn classes(&self) -> (&Bases, &Bases, &HashMap<String, String>) {
        (&self.bases, &self.virtual_bases, &self.specs)
    }

    pub(crate) fn classes_mut(&mut self) -> (&mut Bases, &mut Bases, &mut HashMap<String, String>) {
        (&mut self.bases, &mut self.virtual_bases, &mut self.specs)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Shape {
    Value,
    Handle,
    // For arrays, pointer ranges, and vectors the slot summarizes the elements.
    Elements,
    Vector,
}

pub(crate) struct Collect<'a, 'tu> {
    scope: &'a Scope,
    pub(crate) facts: Facts,
    classes: FxHashMap<Entity<'tu>, Option<String>>,
    // Classes only the repository can derive from: internal concrete ones and `final` ones.
    pub(super) closed: FxHashSet<String>,
    built: FxHashMap<Entity<'tu>, u64>,
    // A file's path relative to the repository; None outside it.
    files: FileCache,
    pub(super) names: TuCache<'tu>,
}

impl<'a, 'tu> Collect<'a, 'tu> {
    pub(crate) fn new(scope: &'a Scope) -> Self {
        Self {
            scope,
            facts: Facts::default(),
            classes: FxHashMap::default(),
            closed: FxHashSet::default(),
            built: FxHashMap::default(),
            files: FileCache::default(),
            names: TuCache::default(),
        }
    }
}

pub(super) fn usr(e: Entity) -> Option<String> {
    e.get_usr().map(|u| u.0)
}

pub(super) fn children(e: Entity) -> impl Iterator<Item = Entity> {
    e.get_children().into_iter().filter(|e| e.is_expression())
}

pub(super) fn unwrap_implicit(mut obj: Entity) -> Entity {
    while obj.get_kind() == E::UnexposedExpr
        && let Some(inner) = children(obj).next()
    {
        obj = inner;
    }
    obj
}

// Whether `f` names the parameter `p`.
pub(super) fn named(f: Entity, p: Entity) -> bool {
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
impl<'tu> Collect<'_, 'tu> {
    // The repository-relative path of the file declaring `d`: None outside the repository.
    fn relative(&mut self, d: Entity) -> Option<Option<String>> {
        let file = d.get_location()?.get_file_location().file?;
        let scope = self.scope;
        Some(
            self.files
                .get(file, |p| scope.relative(p))
                .map(str::to_owned),
        )
    }

    pub(super) fn public_api(&mut self, e: Entity) -> bool {
        self.exported(e.get_canonical_entity())
    }

    // Code outside the repository sees a declaration in a public header or outside the
    // repository, and one the binary exports (`__declspec(dllexport)`, `visibility("default")`).
    pub(super) fn exported(&mut self, declaration: Entity) -> bool {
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
    pub(super) fn called_outside(&mut self, f: Entity) -> bool {
        (self.public_api(f) && f.get_accessibility() != Some(Accessibility::Private))
            || f.get_overridden_methods()
                .unwrap_or_default()
                .into_iter()
                .any(|b| self.relative(b).is_some_and(|r| r.is_none()) || self.called_outside(b))
    }

    pub(super) fn class(&mut self, e: Entity<'tu>) -> Option<String> {
        let e = e.get_definition().unwrap_or(e);
        if let Some(class) = self.classes.get(&e) {
            return class.clone();
        }
        let key = usr(e)?;
        // A recursive template base (Layer<N-1>) can point back to its primary cursor.
        self.classes.insert(e, None);
        let children = e.get_children();

        let (mut bases, shared) = self.base_classes(&children);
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
            if !bases.is_empty() {
                (self.facts.contains.entry(key.clone()).or_default()).extend(bases.iter().cloned());
            }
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

    fn base_classes(&mut self, children: &[Entity<'tu>]) -> (Vec<String>, Vec<String>) {
        let mut shared = Vec::new();
        let bases: Vec<_> = children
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

        (bases, shared)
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

    pub(super) fn maker(&mut self, e: Entity<'tu>, owner: &str) {
        let mut factory = Vec::new();
        let ty = match e.get_kind() {
            E::VarDecl if e.is_definition() => e.get_type(),
            E::NewExpr => e.get_type().and_then(|t| t.get_pointee_type()),
            E::CallExpr => e.get_reference().and_then(|r| {
                let std = self.names.std_name(r);
                let named = std.is_some();
                let make = std.is_some_and(|s| {
                    matches!(s, "make_unique" | "make_shared" | "allocate_shared")
                });
                if r.get_kind() == E::Constructor {
                    e.get_type()
                } else if make {
                    e.get_type()?
                        .get_template_argument_types()?
                        .into_iter()
                        .next()?
                } else {
                    self.factory_types(e, r, !named, &mut factory);
                    None
                }
            }),
            _ => None,
        };
        for t in ty.into_iter().chain(factory) {
            self.made(t, owner);
        }
    }

    fn factory_types(
        &mut self,
        e: Entity<'tu>,
        r: Entity<'tu>,
        repository: bool,
        factory: &mut Vec<Type<'tu>>,
    ) {
        // A repository template factory constructs the types it names: `Make<T>()`.
        let built = r.get_template().filter(|_| repository);
        let built = built.map_or(0, |t| self.built(t));
        match r.get_template_arguments() {
            _ if built == 0 => {}
            Some(args) => {
                factory.extend(args.into_iter().enumerate().filter_map(|(i, a)| match a {
                    TemplateArgument::Type(t) if built >> i.min(63) & 1 == 1 => Some(t),
                    _ => None,
                }))
            }
            // libclang lists none for a method; read those written at the call.
            None => {
                let mut callee = e.get_children().into_iter().next();
                while let Some(c) = callee.filter(|c| c.get_kind() == E::UnexposedExpr) {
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

    pub(super) fn typed(&mut self, ty: Type<'tu>) -> Option<(Shape, String)> {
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
        let shape = match self.names.std_class(t)? {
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

    pub(super) fn slot(e: Entity) -> Option<Slot> {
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

    pub(super) fn this(owner: Entity) -> Option<Slot> {
        Some(Slot::Param(usr(origin(owner))?, THIS))
    }
}
