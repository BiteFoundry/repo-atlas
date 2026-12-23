use super::decls::has_body;
use super::dependent::TYPE_DEPTH;
use super::{At, ImplicitDtor, Walker, at_of, class_of, function_body, is_class, origin};
use atlas_model::fx::{FxHashMap, FxHashSet};
use clang::{Entity, EntityKind, EntityVisitResult, StorageClass};
use std::collections::HashSet;

impl<'tu> Walker<'_, 'tu> {
    /// Collects implicit scope-exit destructors for automatic-storage local objects (and by-value
    /// parameters) in `e` whose construction can complete, and, when `e` is a destructor, those
    /// of its class's base and member subobjects.
    pub(super) fn collect_implicit_dtors(
        &mut self,
        e: Entity<'tu>,
        out: &mut Vec<ImplicitDtor>,
        dead: &mut Vec<String>,
    ) {
        let Some(body) = function_body(&e) else {
            return;
        };
        // By-value parameters are automatic objects already constructed by the caller.
        let mut vars: Vec<_> = e
            .get_children()
            .into_iter()
            .filter(|child| child.get_kind() == EntityKind::ParmDecl)
            .collect();
        // objects handed to a smart pointer's deleter, their exact class known
        let mut handed = Vec::new();
        // handles `return` gives the caller, prvalues, and each node with its parent
        let (mut returned, mut prvalues) = (Vec::new(), Vec::new());
        let mut nodes = std::mem::take(&mut self.cache.nodes);
        body.visit_children(|c, parent| {
            nodes.push((c, parent));
            if is_automatic_var(&c) {
                vars.push(c);
            } else if c.get_kind() == EntityKind::ReturnStmt {
                returned.extend(returned_var(c));
            } else if c.get_kind() == EntityKind::CallExpr {
                if let Some(class) = handed_class(&c) {
                    handed.push((class, c));
                }
                let r = c.get_reference();
                let value = r.and_then(|r| match r.get_kind() {
                    EntityKind::Constructor => c.get_type(),
                    _ => r.get_result_type(),
                });
                prvalues.extend(value.map(|t| (t, c)));
            }
            EntityVisitResult::Recurse
        });
        // a temporary destroyed at the end of its full expression here
        let prvalues: Vec<_> = (prvalues.into_iter())
            .map(|(t, c)| (self.owned_class(t), c))
            .filter(|(classes, _)| !classes.is_empty())
            .collect();
        let mut parents = FxHashMap::default();
        if !prvalues.is_empty() {
            for (c, parent) in nodes.drain(..).filter(|(c, p)| c != p) {
                parents.entry(c).or_insert(parent);
            }
        }
        nodes.clear();
        self.cache.nodes = nodes;
        let temporaries = prvalues
            .into_iter()
            .filter(|&(_, c)| temporary(c, &parents))
            .flat_map(|(classes, c)| classes.into_iter().map(move |class| (class, c)));
        let owned: Vec<_> = (vars.iter())
            .flat_map(|&var| {
                let classes = (var.get_type()).map_or_else(Vec::new, |t| self.owned_class(t));
                classes.into_iter().map(move |class| (class, var))
            })
            .collect();
        for (class, var) in owned.into_iter().chain(handed).chain(temporaries) {
            self.collect_object_dtors(class, var, out, dead);
        }
        self.collect_handle_dtors(vars, &returned, out);
        self.collect_subobject_dtors(e, out);
    }

    /// [`owned_class`], once per class type of the unit.
    fn owned_class(&mut self, t: clang::Type<'tu>) -> Vec<Entity<'tu>> {
        let t = t.get_canonical_type();
        match (t.get_declaration()).filter(|_| t.get_kind() == clang::TypeKind::Record) {
            Some(d) => (self.cache.owned.entry(d))
                .or_insert_with(|| owned_class(t))
                .clone(),
            None => owned_class(t),
        }
    }

    fn collect_handle_dtors(
        &mut self,
        vars: Vec<Entity<'tu>>,
        returned: &[Entity<'tu>],
        out: &mut Vec<ImplicitDtor>,
    ) {
        // a polymorphic handle (variable or by-value formal) destroys what it holds unless
        // `return` hands it on; a `shared_ptr` formal shares it with the caller's handle
        let shared = |v: &Entity| {
            v.get_kind() == EntityKind::ParmDecl
                && v.get_type()
                    .and_then(|t| crate::indirect::std_class(t.get_canonical_type()))
                    .as_deref()
                    == Some("shared_ptr")
        };
        for var in vars
            .into_iter()
            .filter(|v| !returned.contains(v) && !shared(v))
        {
            out.extend(self.handle_dtor(var, at_of(&var)));
        }
    }

    fn collect_object_dtors(
        &mut self,
        class: Entity<'tu>,
        var: Entity<'tu>,
        out: &mut Vec<ImplicitDtor>,
        dead: &mut Vec<String>,
    ) {
        let throws = std::cell::LazyCell::new(|| {
            var.get_kind() == EntityKind::VarDecl && local_init_always_throws(&var)
        });
        let (run, handles) = self.destructors_run(vec![class]);
        for (owner, usr) in run {
            if !*throws {
                out.push(ImplicitDtor {
                    usr,
                    at: at_of(&var),
                    base_cleanup: owner != class,
                    dynamic: false,
                    recv_slot: None,
                });
            } else if owner == class && !dead.contains(&usr) {
                dead.push(usr);
            }
        }
        if !*throws {
            for field in handles {
                out.extend(self.handle_dtor(field, at_of(&var)));
            }
        }
    }

    fn collect_subobject_dtors(&mut self, e: Entity<'tu>, out: &mut Vec<ImplicitDtor>) {
        // after a destructor's body, its class's bases and members are destroyed
        if e.get_kind() == EntityKind::Destructor
            && let Some(class) = e.get_semantic_parent()
        {
            let (subs, fields) = self.class_parts(class).clone();
            let (run, mut handles) = self.destructors_run(subs);
            for (_, usr) in run {
                out.push(ImplicitDtor {
                    usr,
                    at: at_of(&e),
                    base_cleanup: true,
                    dynamic: false,
                    recv_slot: None,
                });
            }
            handles.extend(fields);
            for field in handles {
                out.extend(self.handle_dtor(field, at_of(&e)));
            }
        }
    }

    /// What destroying a smart pointer `decl` (variable, formal or field) runs beyond an exact
    /// class's destructor: a custom deleter's call operator, or the virtual destructor of its
    /// polymorphic pointee, dispatched on the classes `decl` holds.
    fn handle_dtor(&mut self, decl: Entity<'tu>, at: At) -> Option<ImplicitDtor> {
        let t = decl.get_type()?;
        let (dtor, dynamic) = match deleter(t) {
            Some(d) => (
                class_members(d)
                    .into_iter()
                    .find(|m| m.get_name().as_deref() == Some("operator()"))?,
                false,
            ),
            None => (
                virtual_destructor(smart_pointee(t).filter(|&b| !exact_delete(b))?)?,
                true,
            ),
        };
        let dtor = origin(dtor);
        if !self.in_repo(&dtor) {
            return None;
        }
        Some(ImplicitDtor {
            base_cleanup: false,
            dynamic,
            recv_slot: if dynamic {
                self.poly.held(decl).map(Box::new)
            } else {
                None
            },
            usr: dtor.get_usr()?.0,
            at,
        })
    }

    /// The user-declared destructors destroying objects of the classes in `stack` runs, with the
    /// class each belongs to: a class's own, else (an implicit one) its bases' and members'; and
    /// the smart pointer fields those implicit ones destroy.
    #[allow(clippy::type_complexity)]
    pub(super) fn destructors_run(
        &mut self,
        mut stack: Vec<Entity<'tu>>,
    ) -> (Vec<(Entity<'tu>, String)>, Vec<Entity<'tu>>) {
        let mut seen = FxHashSet::default();
        let (mut found, mut handles) = (Vec::new(), Vec::new());
        while let Some(owner) = stack.pop() {
            if !seen.insert(owner) {
                continue;
            }
            if let Some(usr) = self.user_destructor(owner) {
                found.push((owner, usr));
            } else if self.in_repo(&owner) {
                let (subs, fields) = self.class_parts(owner);
                stack.extend(subs);
                handles.extend(fields);
            }
        }
        (found, handles)
    }

    /// [`subobjects`] and [`handle_fields`] of `class`, read once per class.
    #[allow(clippy::type_complexity)]
    fn class_parts(&mut self, class: Entity<'tu>) -> &(Vec<Entity<'tu>>, Vec<Entity<'tu>>) {
        self.class_parts
            .entry(class)
            .or_insert_with(|| (subobjects(class), handle_fields(class).collect()))
    }

    /// Finds the user-declared (non-defaulted, non-deleted) destructor declared directly on
    /// concrete class `class` (or its primary class template), when declared in the repository.
    fn user_destructor(&mut self, class: Entity<'tu>) -> Option<String> {
        if let Some(cached) = self.user_destructors.get(&class) {
            return cached.clone();
        }
        let def = class.get_definition().unwrap_or(class);
        let usr = find_destructor(def)
            .or_else(|| {
                let primary = origin(def);
                (primary != def).then(|| find_destructor(primary)).flatten()
            })
            .and_then(|dtor| {
                let dtor = origin(dtor);
                self.in_repo(&dtor).then(|| dtor.get_usr().map(|u| u.0))?
            });
        self.user_destructors.insert(class, usr.clone());
        usr
    }
}

/// Local AST check for an object whose construction provably cannot complete: either its
/// initializer directly executes `throw`, or its invoked constructor has a visible body in this
/// translation unit that unconditionally throws at top level before any `return`.
fn local_init_always_throws(var: &Entity) -> bool {
    var.get_children()
        .iter()
        .filter(|c| c.is_expression())
        .any(direct_init_throws)
}

fn direct_init_throws(expr: &Entity) -> bool {
    match expr.get_kind() {
        EntityKind::ThrowExpr => true,
        EntityKind::LambdaExpr | EntityKind::ConditionalOperator | EntityKind::BinaryOperator => {
            false
        }
        EntityKind::CallExpr => {
            if let Some(r) = expr.get_reference()
                && r.get_kind() == EntityKind::Constructor
            {
                let def = r.get_definition().unwrap_or(r);
                if let Some(body) = function_body(&def)
                    && compound_always_throws(&body)
                {
                    return true;
                }
            }
            expr.get_children()
                .iter()
                .filter(|c| c.is_expression())
                .any(direct_init_throws)
        }
        _ => expr
            .get_children()
            .iter()
            .filter(|c| c.is_expression())
            .any(direct_init_throws),
    }
}

/// True when a constructor's top-level block unconditionally hits `throw` before any `return`.
fn compound_always_throws(stmt: &Entity) -> bool {
    match stmt.get_kind() {
        EntityKind::ThrowExpr => true,
        EntityKind::CompoundStmt => {
            for c in stmt.get_children() {
                if c.get_kind() == EntityKind::ReturnStmt {
                    return false;
                }
                if compound_always_throws(&c) {
                    return true;
                }
            }
            false
        }
        _ => false,
    }
}

fn is_automatic_var(e: &Entity) -> bool {
    e.get_kind() == EntityKind::VarDecl
        && e.get_tls_kind().is_none()
        && matches!(
            e.get_storage_class(),
            None | Some(StorageClass::None | StorageClass::Auto | StorageClass::Register)
        )
}

/// Implicit template instantiations expose member declarations on their primary.
pub(super) fn class_members(class: Entity) -> Vec<Entity> {
    let def = class.get_definition().unwrap_or(class);
    let members = def.get_children();
    if members.is_empty()
        && let Some(primary) = def.get_template()
    {
        return primary.get_children();
    }
    members
}

fn find_destructor<'tu>(owner: Entity<'tu>) -> Option<Entity<'tu>> {
    owner.get_children().into_iter().find(|c| {
        c.get_kind() == EntityKind::Destructor && !c.is_defaulted() && !is_deleted_decl(c)
    })
}

fn is_deleted_decl(e: &Entity) -> bool {
    if has_body(e) {
        return false;
    }
    let Some(range) = e.get_range() else {
        return false;
    };
    let tokens: Vec<String> = range
        .tokenize()
        .into_iter()
        .map(|t| t.get_spelling())
        .collect();
    tokens.windows(2).any(|w| w[0] == "=" && w[1] == "delete")
}

/// The class a `std::unique_ptr<T>` / `std::shared_ptr<T>` value (not a reference) owns.
fn smart_pointee<'tu>(t: clang::Type<'tu>) -> Option<Entity<'tu>> {
    let t = t.get_canonical_type();
    if t.get_kind() != clang::TypeKind::Record
        || !matches!(
            crate::indirect::std_class(t).as_deref(),
            Some("unique_ptr" | "shared_ptr")
        )
        || deleter(t).is_some()
    {
        return None;
    }
    owned_value_class(t.get_template_argument_types()?.into_iter().next()??)
}

/// A `std::unique_ptr<T, D>`'s deleter class `D` when it is not the standard one.
fn deleter<'tu>(t: clang::Type<'tu>) -> Option<Entity<'tu>> {
    let t = t.get_canonical_type();
    if crate::indirect::std_class(t).as_deref() != Some("unique_ptr")
        || t.get_kind() != clang::TypeKind::Record
    {
        return None;
    }
    let d = t.get_template_argument_types()?.get(1).copied()??;
    crate::indirect::std_class(d)
        .is_none()
        .then(|| owned_value_class(d))
        .flatten()
}

/// The nearest virtual destructor declared in `class` or its bases.
fn virtual_destructor(class: Entity) -> Option<Entity> {
    fn walk(class: Entity, depth: usize) -> Option<Entity> {
        if depth > TYPE_DEPTH {
            return None;
        }
        let members = class_members(class);
        let own = members
            .iter()
            .find(|m| m.get_kind() == EntityKind::Destructor && m.is_virtual_method());
        own.copied().or_else(|| {
            (members.into_iter())
                .filter(|m| m.get_kind() == EntityKind::BaseSpecifier)
                .find_map(|b| walk(class_of(b.get_type()?)?, depth + 1))
        })
    }
    walk(class, 0)
}

/// The classes whose destructors destroying a `t` value runs: its own, the elements a standard
/// container, `pair`, `tuple`, `optional` or `variant` holds (not its allocator, comparator or
/// hash, nor a `std::array<T, 0>`'s), or the one a `std::unique_ptr<T>` / `std::shared_ptr<T>`
/// owns when deleting a `T*` cannot run a subclass's.
fn owned_class(t: clang::Type) -> Vec<Entity> {
    fn walk(t: clang::Type, depth: usize) -> Vec<Entity> {
        if depth > TYPE_DEPTH {
            return Vec::new();
        }
        let mut t = t.get_canonical_type();
        for _ in 0..TYPE_DEPTH {
            let Some(element) = t
                .get_element_type()
                .filter(|_| t.get_kind() != clang::TypeKind::Record)
            else {
                break;
            };
            let next = element.get_canonical_type();
            if next == t {
                break;
            }
            t = next;
        }
        if let Some(class) = smart_pointee(t) {
            return exact_delete(class).then_some(class).into_iter().collect();
        }
        let args = || {
            t.get_template_argument_types()
                .unwrap_or_default()
                .into_iter()
                .flatten()
        };
        let indirect = matches!(
            t.get_kind(),
            clang::TypeKind::Pointer
                | clang::TypeKind::LValueReference
                | clang::TypeKind::RValueReference
        );
        let held: Vec<_> = match crate::indirect::std_class(t)
            .filter(|_| !indirect)
            .as_deref()
        {
            Some(
                "vector" | "deque" | "list" | "forward_list" | "set" | "multiset" | "unordered_set"
                | "unordered_multiset" | "optional",
            ) => args().take(1).collect(),
            Some("map" | "multimap" | "unordered_map" | "unordered_multimap") => {
                args().take(2).collect()
            }
            Some("pair" | "tuple" | "variant") => args().collect(),
            Some("array") if !t.get_display_name().trim_end_matches('>').ends_with(" 0") => {
                args().take(1).collect()
            }
            Some("array") => Vec::new(),
            _ => return owned_value_class(t).into_iter().collect(),
        };
        held.into_iter()
            .flat_map(|arg| walk(arg, depth + 1))
            .collect()
    }
    walk(t, 0)
}

/// The classes of the base and member subobjects of a `class` object ([`owned_class`]).
fn subobjects(class: Entity) -> Vec<Entity> {
    let def = class.get_definition().unwrap_or(class);
    def.get_children()
        .into_iter()
        .flat_map(|k| match k.get_kind() {
            EntityKind::BaseSpecifier => k.get_type().and_then(class_of).into_iter().collect(),
            EntityKind::FieldDecl => k.get_type().map(owned_class).unwrap_or_default(),
            _ => Vec::new(),
        })
        .collect()
}

/// A class's smart pointer fields ([`Walker::handle_dtor`]).
fn handle_fields(class: Entity) -> impl Iterator<Item = Entity> {
    let def = class.get_definition().unwrap_or(class);
    def.get_children().into_iter().filter(|k| {
        k.get_kind() == EntityKind::FieldDecl
            && k.get_type().is_some_and(|t| {
                matches!(
                    crate::indirect::std_class(t.get_canonical_type()).as_deref(),
                    Some("unique_ptr" | "shared_ptr")
                ) && t.get_canonical_type().get_kind() == clang::TypeKind::Record
            })
    })
}

/// The variable `return` hands to the caller: `return p;`, `return std::move(p);`.
fn returned_var(ret: Entity) -> Option<Entity> {
    let mut e = ret.get_children().into_iter().find(Entity::is_expression)?;
    for _ in 0..TYPE_DEPTH {
        match e.get_kind() {
            EntityKind::DeclRefExpr => return e.get_reference(),
            EntityKind::CallExpr
                if !e.get_reference().is_some_and(|r| {
                    r.get_kind() == EntityKind::Constructor
                        || crate::indirect::std_name(&r).as_deref() == Some("move")
                }) =>
            {
                return None;
            }
            EntityKind::UnexposedExpr | EntityKind::ParenExpr | EntityKind::CallExpr => {
                e = e.get_children().into_iter().rfind(Entity::is_expression)?;
            }
            _ => return None,
        }
    }
    None
}

/// Whether the object a class prvalue `e` makes is a temporary of this function: it does not go
/// on to initialize a variable (one bound by reference keeps it to the scope's end), a by-value
/// formal, a returned or thrown value, a heap object, or a member.
fn temporary<'tu>(e: Entity<'tu>, parents: &FxHashMap<Entity<'tu>, Entity<'tu>>) -> bool {
    let mut child = e;
    let mut seen = HashSet::new();
    while seen.insert(child)
        && let Some(&parent) = parents.get(&child)
    {
        match parent.get_kind() {
            EntityKind::UnexposedExpr | EntityKind::ParenExpr => child = parent,
            EntityKind::VarDecl => {
                return parent.get_type().is_some_and(|t| {
                    matches!(
                        t.get_kind(),
                        clang::TypeKind::LValueReference | clang::TypeKind::RValueReference
                    )
                });
            }
            EntityKind::ReturnStmt | EntityKind::ThrowExpr | EntityKind::NewExpr => return false,
            EntityKind::CallExpr => {
                let args = parent.get_arguments().unwrap_or_default();
                let Some(i) = args.iter().position(|&a| a == child) else {
                    return true;
                };
                // a by-value formal is constructed from it; a reference one borrows it
                let formal = parent
                    .get_reference()
                    .and_then(|r| r.get_arguments()?.get(i)?.get_type());
                return formal.is_none_or(|t| {
                    matches!(
                        t.get_canonical_type().get_kind(),
                        clang::TypeKind::LValueReference | clang::TypeKind::RValueReference
                    )
                });
            }
            _ => return parent.is_expression() || parent.is_statement(),
        }
    }
    false
}

/// Deleting a `T*` runs `T`'s own destructor: `T` is final, or no destructor of it or its bases
/// is virtual.
fn exact_delete(class: Entity) -> bool {
    fn virtual_dtor(class: Entity, depth: usize) -> bool {
        depth <= TYPE_DEPTH
            && class_members(class)
                .into_iter()
                .any(|m| match m.get_kind() {
                    EntityKind::Destructor => m.is_virtual_method(),
                    EntityKind::BaseSpecifier => m
                        .get_type()
                        .and_then(class_of)
                        .is_some_and(|b| virtual_dtor(b, depth + 1)),
                    _ => false,
                })
    }
    class_members(class)
        .iter()
        .any(|a| a.get_kind() == EntityKind::FinalAttr)
        || !virtual_dtor(class, 0)
}

/// The class of the object a call gives a smart pointer to destroy, its type written:
/// `std::make_shared<T>(…)`, `std::unique_ptr<B>(new T(…))`, `p.reset(new T(…))`.
fn handed_class<'tu>(c: &Entity<'tu>) -> Option<Entity<'tu>> {
    let r = c.get_reference()?;
    let name = r.get_name()?;
    if matches!(
        name.as_str(),
        "make_shared" | "make_unique" | "allocate_shared"
    ) {
        crate::indirect::std_name(&r)?;
        return smart_pointee(c.get_type()?);
    }
    if r.get_kind() != EntityKind::Constructor && name != "reset"
        || !matches!(
            crate::indirect::std_class(r.get_semantic_parent()?.get_type()?).as_deref(),
            Some("unique_ptr" | "shared_ptr")
        )
    {
        return None;
    }
    c.get_arguments()?.into_iter().find_map(|mut a| {
        for _ in 0..TYPE_DEPTH {
            match a.get_kind() {
                EntityKind::NewExpr => {
                    return owned_value_class(a.get_type()?.get_pointee_type()?);
                }
                EntityKind::UnexposedExpr | EntityKind::ParenExpr => {
                    a = a.get_children().into_iter().find(Entity::is_expression)?;
                }
                _ => return None,
            }
        }
        None
    })
}

/// The concrete class owned by value by type `t` (unwrapping typedefs, elaborated types, and
/// arrays, but NEVER pointers or references).
pub(super) fn owned_value_class<'tu>(mut t: clang::Type<'tu>) -> Option<Entity<'tu>> {
    for _ in 0..TYPE_DEPTH {
        use clang::TypeKind as K;
        match t.get_kind() {
            K::Pointer | K::LValueReference | K::RValueReference => return None,
            K::ConstantArray | K::IncompleteArray | K::VariableArray => {
                t = t.get_element_type()?;
                continue;
            }
            _ => {}
        }
        let d = t.get_declaration()?;
        match d.get_kind() {
            EntityKind::TypedefDecl | EntityKind::TypeAliasDecl => {
                t = d.get_typedef_underlying_type()?;
            }
            k if is_class(k) => return Some(d),
            _ => return None,
        }
    }
    None
}
