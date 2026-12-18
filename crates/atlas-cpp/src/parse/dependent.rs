use super::arguments::{is_builtin_operand, is_builtin_type_word, takes};
use super::dtors::class_members;
use super::{Walker, is_function, peel_type_param_name};
use clang::{Entity, EntityKind};

/// What a dependent call in a template names, found from the types written in the template
/// (C3-2). libclang does not show the bodies of instantiations, so the class a type names is
/// looked up as written: its primary template's members.
pub(super) enum Dependent<'tu> {
    /// the class's methods (or constructors) of that name and number of arguments, and the
    /// object's class when a subclass may override them (a pointer, a reference, `this`)
    Candidates(Vec<Entity<'tu>>, Option<Entity<'tu>>),
    // Candidate methods and the bound class of the lambda parameter used to call each.
    Lambda(Vec<(Entity<'tu>, Entity<'tu>)>),
    /// names no function: a conversion to a builtin type, a template parameter, an aggregate, or
    /// an operator on builtin types
    Conversion,
    /// a member of a class outside the repository
    Outside,
    /// a member call on an object of a template parameter's type
    TypeParam,
    Unknown,
}

pub(super) const TYPE_DEPTH: usize = 8;

/// A standard container's methods that give an iterator.
const ITERATORS: [&str; 11] = [
    "begin",
    "end",
    "cbegin",
    "cend",
    "rbegin",
    "rend",
    "crbegin",
    "crend",
    "find",
    "lower_bound",
    "upper_bound",
];

impl<'tu> Walker<'_, 'tu> {
    fn lambda_methods(&self, callee: &Entity<'tu>, ty: clang::Type) -> Dependent<'tu> {
        let param = lambda_receiver_param(callee);
        if let (Some(w), Some(p)) = (self.s1, param) {
            w.looked_up(p);
        }
        let Some(classes) = param.and_then(|p| self.base_arguments.get(&p)) else {
            return Dependent::TypeParam;
        };
        let Some(name) = member_name(callee) else {
            return Dependent::Unknown;
        };
        let constant = is_const_object(ty);
        let mut targets = Vec::new();
        for &class in classes {
            for m in members(class, &name, None, 0) {
                if !constant || m.is_const_method() || m.is_static_method() {
                    targets.push((m, class));
                }
            }
        }
        Dependent::Lambda(targets)
    }

    /// A member call on an object declared `auto` in a template: the type its initializer names
    /// (`auto* p = static_cast<std::shared_ptr<T>*>(a)`), copied through `auto b = a`. A class of
    /// a system header is outside; anything else, the repository's own templates included, stays
    /// unknown. An iterator a standard container gives (`auto it = items_.begin()`) points to
    /// the container's element: a repository class's members are looked up.
    fn auto_object(
        &mut self,
        base: Entity<'tu>,
        mut t: clang::Type<'tu>,
    ) -> Result<(Entity<'tu>, bool), Dependent<'tu>> {
        use clang::TypeKind as K;
        // only pointers and references are taken off: an undeduced `auto`'s pointee is itself
        for _ in 0..TYPE_DEPTH {
            match (t.get_kind(), t.get_pointee_type()) {
                (K::Pointer | K::LValueReference | K::RValueReference, Some(p)) => t = p,
                _ => break,
            }
        }
        let is_auto = |v: &Entity| {
            v.get_kind() == EntityKind::VarDecl
                && v.get_type().is_some_and(|t| t.get_kind() == K::Auto)
        };
        let mut var = base
            .get_reference()
            .filter(|v| t.get_kind() == K::Auto && v.get_kind() == EntityKind::VarDecl);
        let mut init = None;
        for _ in 0..TYPE_DEPTH {
            init = var.and_then(|v| v.get_children().into_iter().rfind(Entity::is_expression));
            var = init.and_then(|i| i.get_reference()).filter(is_auto);
            if var.is_none() {
                break;
            }
        }
        let init = init.ok_or(Dependent::Unknown)?;
        match init.get_type().and_then(class_of) {
            Some(d)
                if d.get_location().is_some_and(|l| l.is_in_system_header())
                    && !self.in_repo(&d) =>
            {
                Err(Dependent::Outside)
            }
            Some(_) => Err(Dependent::Unknown),
            None => self.element(init).unwrap_or(Err(Dependent::Unknown)),
        }
    }

    /// The element an iterator from a standard container's `begin()` / `find(…)` call points to
    /// (`std::set<Interval<T>>` → `Interval`, const in a set or through a const container). A
    /// map's is a `std::pair`, outside.
    fn element(
        &mut self,
        call: Entity<'tu>,
    ) -> Option<Result<(Entity<'tu>, bool), Dependent<'tu>>> {
        use clang::TypeKind as K;
        let callee = call.get_children().into_iter().next()?;
        let name = member_name(&callee).filter(|_| {
            call.get_kind() == EntityKind::CallExpr
                && callee.get_kind() == EntityKind::MemberRefExpr
        })?;
        if !ITERATORS.contains(&name.as_str()) {
            return None;
        }
        let mut ct = member_base(&callee)?.get_type()?;
        for _ in 0..TYPE_DEPTH {
            match (ct.get_kind(), ct.get_pointee_type()) {
                (K::Pointer | K::LValueReference | K::RValueReference, Some(p)) => ct = p,
                _ => break,
            }
        }
        let container = class_of(ct)?;
        if !container.get_location()?.is_in_system_header() || self.in_repo(&container) {
            return None;
        }
        let set = match crate::indirect::std_name(&container)?.as_str() {
            "map" | "multimap" | "unordered_map" | "unordered_multimap" => {
                return Some(Err(Dependent::Outside));
            }
            "set" | "multiset" | "unordered_set" | "unordered_multiset" => true,
            "vector" | "deque" | "list" | "forward_list" | "array" => false,
            _ => return None,
        };
        let elem = class_of(ct.get_template_argument_types()?.first().copied()??)?;
        Some(if self.in_repo(&elem) {
            Ok((
                elem,
                set || name.starts_with('c') || ct.is_const_qualified(),
            ))
        } else {
            Err(Dependent::Outside)
        })
    }

    /// The functions a dependent call `c` in function `around` can mean, by the types written:
    /// `s.size()` on a `basic_string_view<Char>` names that template's `size` methods,
    /// `view<Char>(p, n)` its constructors.
    pub(super) fn dependent(
        &mut self,
        c: &Entity<'tu>,
        callee: Option<&Entity<'tu>>,
        around: &Entity<'tu>,
    ) -> Dependent<'tu> {
        // an operator on operands of builtin types (`node_ != nullptr` with a `Node*`): no
        // function. On a class or a parameter's type it stays unknown: which `operator==`
        // runs depends on the instantiation
        let kids = c.get_children();
        if let Some(op) = kids.iter().position(|k| {
            k.get_reference().is_some_and(|r| {
                r.get_kind() == EntityKind::OverloadedDeclRef
                    && r.get_name().is_some_and(|n| n.starts_with("operator"))
            })
        }) && op > 0
        {
            return operator_operands(&kids, op, around);
        }
        // a member call: `x.f(…)`, `p->f(…)`, `f(…)` on this
        if let Some(callee) = callee.filter(|k| k.get_kind() == EntityKind::MemberRefExpr) {
            return self.dependent_member(callee, around);
        }
        self.construction(c, &kids)
    }

    fn dependent_member(&mut self, callee: &Entity<'tu>, around: &Entity<'tu>) -> Dependent<'tu> {
        // a const object (`const view<Char>& s`, `this` in a const method) only takes const
        // methods
        let base = member_base(callee);
        let (class, constant) = match self.member_object(callee, base, around) {
            Ok(found) => found,
            Err(result) => return result,
        };
        if !self.in_repo(&class) {
            return Dependent::Outside;
        }
        // `b->Base<T>::run()` calls the class written; through a pointer, a reference or
        // `this` the object may be a subclass overriding the method
        let (name, qualified) = member(callee).unzip();
        let qualified = qualified == Some(true);
        let lookup = written_class(callee).filter(|_| qualified).unwrap_or(class);
        let dispatch = (!qualified && base.is_none_or(by_address)).then_some(class);
        let mut list = callee
            .get_reference()
            .filter(|r| r.get_kind() == EntityKind::OverloadedDeclRef)
            .and_then(|r| r.get_overloaded_declarations())
            .filter(|list| !list.is_empty())
            .unwrap_or_else(|| name.map_or_else(Vec::new, |name| members(lookup, &name, None, 0)));
        if constant {
            list.retain(|k| k.is_const_method() || k.is_static_method());
        }
        if list.is_empty() {
            Dependent::Unknown
        } else {
            Dependent::Candidates(list, dispatch)
        }
    }

    fn member_object(
        &mut self,
        callee: &Entity<'tu>,
        base: Option<Entity<'tu>>,
        around: &Entity<'tu>,
    ) -> Result<(Entity<'tu>, bool), Dependent<'tu>> {
        match base {
            Some(base) => {
                let t = base.get_type().ok_or(Dependent::Unknown)?;
                match class_of(t) {
                    Some(d) => Ok((d, is_const_object(t))),
                    None if is_type_param(t) => Err(self.lambda_methods(callee, t)),
                    None => match dependent_field(base, around) {
                        Some(found) => Ok(found),
                        None => self.auto_object(base, t),
                    },
                }
            }
            // implicit `this`: the class of the method around the call
            None => match around.get_semantic_parent() {
                Some(p) if is_class(p.get_kind()) => Ok((p, around.is_const_method())),
                _ => Err(Dependent::Unknown),
            },
        }
    }

    fn construction(&mut self, c: &Entity<'tu>, kids: &[Entity<'tu>]) -> Dependent<'tu> {
        // a construction or a conversion: `T(x)`, `char(c)`, `view<Char>(p, n)`, `S<T>{a, b}`
        let Some(t) = c.get_type() else {
            return Dependent::Unknown;
        };
        if is_builtin_operand(t)
            && kids.iter().take_while(|k| !k.is_expression()).any(|k| {
                k.get_kind() == EntityKind::TypeRef
                    && k.get_type()
                        .is_some_and(|ty| ty.get_canonical_type() == t.get_canonical_type())
            })
        {
            return Dependent::Conversion;
        }
        if t.get_kind() == clang::TypeKind::Dependent {
            return Dependent::Unknown;
        }
        let first = c
            .get_range()
            .and_then(|r| r.tokenize().first().map(|t| t.get_spelling()));
        if first.as_deref().is_some_and(is_builtin_type_word) {
            return Dependent::Conversion;
        }
        let Some(class) = class_of(t) else {
            return if is_type_param(t) || alias_conversion(kids, t) {
                Dependent::Conversion
            } else {
                Dependent::Unknown
            };
        };
        if !self.in_repo(&class) {
            return Dependent::Outside;
        }
        let all = constructors(class);
        if all.is_empty() {
            return Dependent::Conversion;
        }
        let list: Vec<Entity> = all
            .into_iter()
            .filter(|k| !k.is_copy_constructor() && !k.is_move_constructor())
            .collect();
        if list.is_empty() {
            Dependent::Unknown
        } else {
            Dependent::Candidates(list, None)
        }
    }
}

fn operator_operands<'tu>(kids: &[Entity<'tu>], op: usize, around: &Entity<'tu>) -> Dependent<'tu> {
    let operands: Vec<&Entity> = kids
        .iter()
        .enumerate()
        .filter(|(i, k)| *i != op && k.is_expression())
        .map(|(_, k)| k)
        .collect();
    if !operands.is_empty()
        && operands.iter().all(|k| {
            k.get_type().is_some_and(|t| {
                if t.get_kind() == clang::TypeKind::Dependent {
                    dependent_field_type(**k, Some(around)).is_some_and(is_builtin_operand)
                } else {
                    is_builtin_operand(t)
                }
            })
        })
    {
        return Dependent::Conversion;
    }
    if operands
        .iter()
        .any(|k| k.get_type().is_some_and(is_type_param))
    {
        return Dependent::TypeParam;
    }
    Dependent::Unknown
}

pub(crate) fn is_class(k: EntityKind) -> bool {
    matches!(
        k,
        EntityKind::ClassDecl
            | EntityKind::StructDecl
            | EntityKind::UnionDecl
            | EntityKind::ClassTemplate
            | EntityKind::ClassTemplatePartialSpecialization
    )
}

/// The class (or class template) a type names: through pointers, references, typedefs and
/// `Elaborated` types. A specialization of a class template that is still dependent names the
/// template.
pub(crate) fn class_of<'tu>(mut t: clang::Type<'tu>) -> Option<Entity<'tu>> {
    for _ in 0..TYPE_DEPTH {
        use clang::TypeKind as K;
        if matches!(
            t.get_kind(),
            K::Pointer | K::LValueReference | K::RValueReference
        ) {
            t = t.get_pointee_type()?;
            continue;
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

/// Whether an object of type `t` (or the one it points or refers to) is const.
pub(super) fn is_const_object(mut t: clang::Type) -> bool {
    use clang::TypeKind as K;
    // the pointer's own `const` (`T* const p`) does not make the object const
    for _ in 0..TYPE_DEPTH {
        match t.get_kind() {
            K::Pointer | K::LValueReference | K::RValueReference => match t.get_pointee_type() {
                Some(p) => t = p,
                None => return false,
            },
            _ => return t.is_const_qualified(),
        }
    }
    false
}

/// A type that is (a pointer or reference to) a template's type parameter: nothing written says
/// what it is.
pub(super) fn is_type_param(mut t: clang::Type) -> bool {
    use clang::TypeKind as K;
    for _ in 0..TYPE_DEPTH {
        match t.get_kind() {
            K::Pointer | K::LValueReference | K::RValueReference => match t.get_pointee_type() {
                Some(p) => t = p,
                None => return false,
            },
            K::Unexposed => return t.get_declaration().is_none(),
            _ => return false,
        }
    }
    false
}

/// `U{1}`, `U(b)` with `using U = typename T::U`: a type nothing written says, made from one
/// builtin value, is a conversion as a type parameter's is.
fn alias_conversion(kids: &[Entity], t: clang::Type) -> bool {
    let mut args: Vec<Entity> = kids.iter().filter(|k| k.is_expression()).copied().collect();
    if let [list] = args[..]
        && list.get_kind() == EntityKind::InitListExpr
    {
        args = list.get_children();
    }
    !kids.first().is_some_and(Entity::is_expression)
        && is_type_param(t.get_canonical_type())
        && matches!(args[..], [arg] if arg.get_type().is_some_and(is_builtin_operand))
}

/// The class of the field a dependent expression names: `RelaxedAtomic<T>::v_` or `Base::v_` in
/// the class written, `this->v_` in the object's class, either or their bases declaring it.
fn dependent_field<'tu>(base: Entity<'tu>, around: &Entity<'tu>) -> Option<(Entity<'tu>, bool)> {
    let t = match base.get_kind() {
        _ if base.get_reference().is_some() => return None,
        EntityKind::DeclRefExpr => {
            let name = base.get_range()?.tokenize().last()?.get_spelling();
            field(written_class(&base)?, &name, 0)?.get_type()?
        }
        EntityKind::MemberRefExpr => dependent_field_type(base, Some(around))?,
        _ => return None,
    };
    Some((class_of(t)?, is_const_object(t)))
}

pub(super) fn dependent_field_type<'tu>(
    e: Entity<'tu>,
    around: Option<&Entity<'tu>>,
) -> Option<clang::Type<'tu>> {
    if e.get_kind() != EntityKind::MemberRefExpr {
        return None;
    }
    if let Some(r) = e.get_reference() {
        return (r.get_kind() == EntityKind::FieldDecl).then(|| r.get_type())?;
    }
    let class = match member_base(&e) {
        Some(object) => class_of(object.get_type()?)?,
        None => around?
            .get_semantic_parent()
            .filter(|p| is_class(p.get_kind()))?,
    };
    field(class, &member_name(&e)?, 0)?.get_type()
}

/// The data member named `name` of `class`, else of its bases.
fn field<'tu>(class: Entity<'tu>, name: &str, depth: usize) -> Option<Entity<'tu>> {
    let all = class_members(class);
    let own = all.iter().find(|k| {
        matches!(k.get_kind(), EntityKind::FieldDecl | EntityKind::VarDecl)
            && k.get_name().as_deref() == Some(name)
    });
    own.copied().or_else(|| {
        (depth < TYPE_DEPTH).then_some(())?;
        all.iter()
            .filter(|k| k.get_kind() == EntityKind::BaseSpecifier)
            .find_map(|b| field(class_of(b.get_type()?)?, name, depth + 1))
    })
}

pub(crate) fn member_base<'tu>(callee: &Entity<'tu>) -> Option<Entity<'tu>> {
    callee
        .get_children()
        .into_iter()
        .find(Entity::is_expression)
}

fn lambda_receiver_param<'tu>(callee: &Entity<'tu>) -> Option<Entity<'tu>> {
    let decl = member_base(callee)?.get_reference()?;
    if decl.get_kind() != EntityKind::ParmDecl
        || decl.get_semantic_parent()?.get_name().as_deref() != Some("operator()")
    {
        return None;
    }
    let name = peel_type_param_name(decl.get_type()?)?;
    decl.get_children()
        .into_iter()
        .filter_map(|c| c.get_reference())
        .find(|p| {
            p.get_kind() == EntityKind::TemplateTypeParameter
                && p.get_name().as_ref() == Some(&name)
        })
}

/// The member a dependent member expression names (`s.size`, `p->template get<T>`,
/// `b->Base<T>::run`): libclang gives it no name, so it is read from the tokens after the object's.
pub(crate) fn member_name(callee: &Entity) -> Option<String> {
    member(callee).map(|(name, _)| name)
}

/// [`member_name`], and whether a class qualifies it: a `::` outside template arguments after the
/// object (`ns::p->run` is not qualified).
fn member(callee: &Entity) -> Option<(String, bool)> {
    let all = callee.get_range()?.tokenize();
    let skip = match member_base(callee) {
        Some(base) => base.get_range()?.tokenize().len(),
        None => 0,
    };
    let rest: Vec<String> = all.iter().skip(skip).map(|t| t.get_spelling()).collect();
    let (mut depth, mut start) = (0, 0);
    for (i, w) in rest.iter().enumerate() {
        match w.as_str() {
            "<" => depth += 1,
            ">" => depth -= 1,
            ">>" => depth -= 2,
            "::" if depth == 0 => start = i + 1,
            _ => {}
        }
    }
    let w = rest[start..]
        .iter()
        .find(|w| !matches!(w.as_str(), "." | "->" | "template"))?;
    (w.chars().all(|c| c.is_alphanumeric() || c == '_')
        && w.chars().next().is_some_and(|c| !c.is_ascii_digit()))
    .then(|| (w.clone(), start > 0))
}

/// The class a qualified name writes first: `Base<T>` in `b->Base<T>::run`, `Helper` in
/// `Helper::Delete`.
fn written_class<'tu>(e: &Entity<'tu>) -> Option<Entity<'tu>> {
    e.get_children()
        .into_iter()
        .find_map(|k| match k.get_kind() {
            EntityKind::TemplateRef => k.get_reference().filter(|r| is_class(r.get_kind())),
            EntityKind::TypeRef => class_of(k.get_type()?),
            _ => None,
        })
}

/// An object reached through a pointer or a reference (`b->`, `this->`, `r.` with `Base<T>& r`),
/// which may be a subclass. A dependent value's type is `Unexposed`, not a record, and an
/// expression's type is never a reference, so a reference is told by its declaration.
fn by_address(base: Entity) -> bool {
    use clang::TypeKind as K;
    let kind = |t: Option<clang::Type>| t.map(|t| t.get_canonical_type().get_kind());
    kind(base.get_type()) == Some(K::Pointer)
        || matches!(
            kind(base.get_reference().and_then(|d| d.get_type())),
            Some(K::LValueReference | K::RValueReference)
        )
}

/// An operand naming only static or free functions (`Helper::Delete` of a dependent base,
/// `fwd<T>`), not a data member of that name.
pub(super) fn function_address(operand: &Entity) -> bool {
    if operand.get_kind() != EntityKind::DeclRefExpr {
        return false;
    }
    let named = match operand.get_reference() {
        Some(r) if r.get_kind() == EntityKind::OverloadedDeclRef => {
            r.get_overloaded_declarations().unwrap_or_default()
        }
        Some(r) => vec![r],
        None => {
            let (Some(class), Some(name)) = (
                written_class(operand),
                operand
                    .get_range()
                    .and_then(|r| Some(r.tokenize().last()?.get_spelling())),
            ) else {
                return false;
            };
            if field(class, &name, 0).is_some() {
                return false;
            }
            members(class, &name, None, 0)
        }
    };
    !named.is_empty()
        && named.iter().all(|f| {
            f.is_static_method()
                || (is_function(f.get_kind())
                    && !f
                        .get_semantic_parent()
                        .is_some_and(|p| is_class(p.get_kind())))
        })
}

/// The methods named `name` that take `nargs` arguments in `class`, else in its bases (a name
/// found in the class hides the bases').
pub(super) fn members<'tu>(
    class: Entity<'tu>,
    name: &str,
    nargs: Option<usize>,
    depth: usize,
) -> Vec<Entity<'tu>> {
    if depth > TYPE_DEPTH {
        return Vec::new();
    }
    let mut named = Vec::new();
    let mut bases = Vec::new();
    for k in class_members(class) {
        match k.get_kind() {
            EntityKind::Method | EntityKind::FunctionTemplate | EntityKind::ConversionFunction
                if k.get_name().as_deref() == Some(name) =>
            {
                named.push(k)
            }
            EntityKind::BaseSpecifier => bases.push(k),
            _ => {}
        }
    }
    if !named.is_empty() {
        return named
            .into_iter()
            .filter(|k| nargs.is_none_or(|n| takes(k, n)))
            .collect();
    }
    let mut out = Vec::new();
    for b in bases {
        if let Some(d) = b.get_type().and_then(class_of) {
            out.extend(members(d, name, nargs, depth + 1));
        }
    }
    out
}

/// The constructors written in `class` (constructor templates too).
fn constructors(class: Entity) -> Vec<Entity> {
    class
        .get_children()
        .into_iter()
        .filter(|k| {
            k.get_kind() == EntityKind::Constructor
                || (k.get_kind() == EntityKind::FunctionTemplate
                    && k.get_template_kind() == Some(EntityKind::Constructor))
        })
        .collect()
}
