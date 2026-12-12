use super::arguments::{filter_overloads, operator_callee, scalar_operand};
use super::decls::virtual_like;
use super::dependent::{Dependent, function_address};
use super::dtors::{class_members, owned_value_class};
use super::{At, Call, Receiver, TemplateBinding, Walker, at_of, class_of, is_function, origin};
use crate::sfinae;
use clang::{Entity, EntityKind, EntityVisitResult};

type LoopRange = ((u32, u32), (u32, u32));

struct CallExpressions<'tu> {
    found: Vec<(Entity<'tu>, Option<Entity<'tu>>)>,
    implicit: Vec<(Entity<'tu>, Entity<'tu>)>,
    loops: Vec<LoopRange>,
}

struct CallSite<'a, 'tu> {
    caller: Entity<'tu>,
    expr: Entity<'tu>,
    at: At,
    loops: &'a [LoopRange],
}

fn loop_depth(loops: &[LoopRange], at: At) -> u32 {
    let at = (at.line, at.col);
    loops.iter().filter(|(s, e)| *s <= at && at <= *e).count() as u32
}

impl<'tu> Walker<'_, 'tu> {
    /// The macro whose body wrote the call `expr`: the call starts where the macro expands. A
    /// call written in a macro's argument (`WRAP(g())`) starts in the file instead.
    fn macro_name_at(&self, expr: &Entity) -> Option<String> {
        if self.macro_expansions.is_empty() || expr.get_kind() != EntityKind::CallExpr {
            return None;
        }
        let loc = expr.get_location()?;
        let (exp, fl) = (loc.get_expansion_location(), loc.get_file_location());
        let id = exp.file?.get_id();
        if (exp.line, exp.column) != (fl.line, fl.column) || fl.file.map(|f| f.get_id()) != Some(id)
        {
            return None;
        }
        self.macro_expansions
            .get(&(id, exp.line, exp.column))
            .cloned()
    }

    /// Every call expression under `e`, lambdas and local classes included.
    pub(super) fn calls(
        &mut self,
        e: Entity<'tu>,
        out: &mut Vec<Call>,
        template_bindings: &mut Vec<TemplateBinding>,
    ) {
        let CallExpressions {
            found,
            implicit,
            loops,
        } = self.call_expressions(e);
        for (c, class) in implicit {
            for (_, usr) in self.destructors_run(vec![class]).0 {
                out.push(Call {
                    usr,
                    dynamic: false,
                    inferred: false,
                    at: at_of(&c),
                    recv_slot: None,
                    pending: Vec::new(),
                    macro_name: None,
                    loop_depth: loop_depth(&loops, at_of(&c)),
                });
            }
        }
        for (c, reference) in found {
            let sites = &mut self.tu.sites;
            sites.total += 1;
            let at = at_of(&c);
            // a value a call returns or a subscript reads, called (`get_fn()()`, `v[i]()`): libclang
            // names the inner call's function
            if reference.is_some_and(|r| r.get_kind() != EntityKind::Constructor)
                && c.get_children().first().is_some_and(|first| {
                    crate::indirect::strip(*first).get_kind() == EntityKind::CallExpr
                        && pointer_callee(first)
                })
            {
                sites.indirect += 1;
                continue;
            }
            let site = CallSite {
                caller: e,
                expr: c,
                at,
                loops: &loops,
            };
            let Some(r) = reference else {
                self.unreferenced_call(&site, out);
                continue;
            };
            if !is_function(r.get_kind()) {
                self.tu.sites.indirect += 1;
                continue;
            }
            if r.is_copy_constructor() || r.is_move_constructor() {
                self.tu.sites.copies += 1;
                continue;
            }
            if r.get_kind() == EntityKind::Method
                && r.get_name().as_deref() == Some("operator()")
                && r.get_semantic_parent()
                    .is_some_and(|p| p.get_name().is_none())
            {
                // a lambda called by name: its body is part of the function around it
                self.tu.sites.indirect += 1;
                continue;
            }
            self.referenced_call(&site, r, out, template_bindings);
        }
    }

    fn call_expressions(&mut self, e: Entity<'tu>) -> CallExpressions<'tu> {
        let mut found = Vec::new();
        // `delete` / `delete[]` of a class without a user-provided destructor: its members' and bases'
        let mut implicit = Vec::new();
        // source ranges of the loop statements, to count the ones around each call
        let mut loops = Vec::new();
        e.visit_children(|c, _| {
            if matches!(
                c.get_kind(),
                EntityKind::ForStmt
                    | EntityKind::ForRangeStmt
                    | EntityKind::WhileStmt
                    | EntityKind::DoStmt
            ) && let Some(r) = c.get_range()
            {
                let (start, end) = (
                    r.get_start().get_expansion_location(),
                    r.get_end().get_expansion_location(),
                );
                loops.push(((start.line, start.column), (end.line, end.column)));
            }
            if !self.tu.c {
                crate::member_ptr::row(c, &mut self.tu.member_ptr);
                self.collect_tpl_inst(c);
            }
            if c.get_kind() == EntityKind::CallExpr {
                found.push((c, c.get_reference()));
            } else if c.get_kind() == EntityKind::DeleteExpr
                && let Some(class) = c.get_children().iter().find_map(|arg| {
                    owned_value_class(arg.get_type()?.get_canonical_type().get_pointee_type()?)
                })
            {
                let dtor = class_members(class)
                    .into_iter()
                    .find(|m| m.get_kind() == EntityKind::Destructor);
                if dtor.is_none_or(|d| d.is_defaulted()) {
                    implicit.push((c, class));
                }
                found.extend(dtor.map(|d| (c, Some(d))));
            }
            EntityVisitResult::Recurse
        });
        CallExpressions {
            found,
            implicit,
            loops,
        }
    }

    fn unreferenced_call(&mut self, site: &CallSite<'_, 'tu>, out: &mut Vec<Call>) {
        let CallSite {
            caller: e,
            expr: c,
            at,
            ..
        } = *site;
        let sites = &mut self.tu.sites;
        let children = c.get_children();
        // In operator syntax libclang can put the overload reference after the operand.
        let callee = operator_callee(&children, &c).or_else(|| children.first().copied());
        let dispatch = children
            .first()
            .copied()
            .and_then(|op| crate::member_ptr::dispatch(e, c, op, at));
        if dispatch.is_some() || callee.as_ref().is_some_and(pointer_callee) {
            self.tu.member_ptr.extend(dispatch);
            sites.indirect += 1;
            return;
        }
        // an operator on pointers and numbers (`vect_ == other.vect_` with `T* vect_`) is
        // the builtin one, whatever `operator==` its name finds
        if callee
            .and_then(|k| k.get_reference()?.get_name())
            .and_then(|n| n.strip_prefix("operator").map(str::to_string))
            .is_some_and(|op| op.chars().all(|ch| "+-*/%^&|~!=<>".contains(ch)))
            && c.get_arguments()
                .is_some_and(|args| args.iter().all(|arg| scalar_operand(arg, Some(&e))))
        {
            sites.conversions += 1;
            return;
        }
        self.dependent_call(site, callee, out);
    }

    fn dependent_call(
        &mut self,
        site: &CallSite<'_, 'tu>,
        callee: Option<Entity<'tu>>,
        out: &mut Vec<Call>,
    ) {
        let CallSite {
            caller: e, expr: c, ..
        } = *site;
        let mut candidates = callee.as_ref().and_then(overload_set).unwrap_or_default();
        // C3-2: a member call or a construction in a template, looked up in the class
        // its object's type names
        let mut found = Dependent::Unknown;
        let mut dispatch = None;
        if candidates.is_empty() {
            found = self.dependent(&c, callee.as_ref(), &e);
            match &found {
                Dependent::Candidates(list, class) => {
                    candidates = list.clone();
                    dispatch = *class;
                }
                Dependent::Lambda(methods) => candidates.extend(methods.iter().map(|(m, _)| *m)),
                Dependent::Conversion => {
                    self.tu.sites.conversions += 1;
                    return;
                }
                _ => {}
            }
        }
        if !candidates.is_empty() {
            filter_overloads(&mut candidates, &c, callee.as_ref());
        }
        // `&Helper::Delete`, `&fwd<T>`: the builtin `&` once no `operator&` the name finds
        // takes one operand, as a function has no class or enum type for one to take
        if candidates.is_empty()
            && callee
                .as_ref()
                .and_then(|k| k.get_reference()?.get_name())
                .as_deref()
                == Some("operator&")
            && let Some([operand]) = c.get_arguments().as_deref()
            && function_address(operand)
        {
            self.tu.sites.conversions += 1;
            return;
        }
        let outside = !candidates.is_empty() || matches!(found, Dependent::Outside);
        let viable: Vec<_> = match found {
            Dependent::Lambda(ref methods) => methods
                .iter()
                .filter(|(m, _)| candidates.contains(m))
                .map(|(m, class)| (*m, Some(*class)))
                .collect(),
            _ => candidates.into_iter().map(|m| (m, dispatch)).collect(),
        };
        let before = out.len();
        self.record_candidates(site, viable, out);
        if out.len() != before {
            self.tu.sites.dependent += 1;
            return;
        }
        if outside {
            // a dependent call whose name only means functions outside (`memcpy`), a
            // member of a class outside (`std::vector<T>::push_back`)
            self.tu.sites.external += 1;
            return;
        }
        self.unresolved_call(site, found);
    }

    fn record_candidates(
        &mut self,
        site: &CallSite<'_, 'tu>,
        viable: Vec<(Entity<'tu>, Option<Entity<'tu>>)>,
        out: &mut Vec<Call>,
    ) {
        let CallSite {
            caller: e,
            expr: c,
            at,
            loops,
        } = *site;
        for (candidate, class) in viable {
            let d = origin(candidate);
            if is_function(d.get_kind())
                && self.in_repo(&d)
                && let Some(u) = d.get_usr()
            {
                let dynamic = class.is_some() && virtual_like(&candidate);
                out.push(Call {
                    usr: u.0,
                    dynamic,
                    inferred: true,
                    at,
                    recv_slot: class.filter(|_| dynamic).map(|class| Receiver {
                        origin: crate::poly::Origin::Top,
                        recv_class: class.get_usr().map(|u| u.0),
                    }),
                    pending: crate::tpl_inst::constraints(e, c, d),
                    macro_name: None,
                    loop_depth: loop_depth(loops, at),
                });
            }
        }
    }

    fn unresolved_call(&mut self, site: &CallSite<'_, 'tu>, found: Dependent) {
        let CallSite { expr: c, at, .. } = *site;
        self.tu.sites.unresolved += 1;
        self.unresolved.push(at);
        if matches!(found, Dependent::TypeParam) {
            self.tu.sites.type_param += 1;
        }
        let file = c
            .get_location()
            .and_then(|l| l.get_expansion_location().file)
            .and_then(|f| self.scope.relative(&f.get_path()))
            .unwrap_or_default();
        let name = called_name(&c).unwrap_or_else(|| format!("{}:{}", at.line, at.col));
        self.tu
            .sites
            .unresolved_at
            .push(format!("{file}:{} {name}", at.line));
    }

    fn referenced_call(
        &mut self,
        site: &CallSite<'_, 'tu>,
        r_spec: Entity<'tu>,
        out: &mut Vec<Call>,
        template_bindings: &mut Vec<TemplateBinding>,
    ) {
        let CallSite {
            caller: e,
            expr: c,
            at,
            loops,
        } = *site;
        let r = origin(r_spec);
        let dynamic = dynamic_call(c, r_spec, r);
        if !self.in_repo(&r) {
            self.tu.sites.external += 1;
            if !self.tu.c
                && let Some(f) = algorithm_callback(&c, r)
                && let Some(class) = f.get_type().and_then(class_of)
            {
                self.external_template_cb |= self.in_repo(&class);
            }
            // a virtual call to a method declared outside (a generated gRPC stub interface)
            // can still reach the repository's overrides of it
            if dynamic
                && matches!(r.get_kind(), EntityKind::Method | EntityKind::Destructor)
                && let Some(usr) = r.get_usr()
            {
                out.push(Call {
                    usr: usr.0,
                    dynamic: true,
                    inferred: false,
                    at,
                    recv_slot: self.poly.receiver(c, r, e),
                    pending: Vec::new(),
                    macro_name: self.macro_name_at(&c),
                    loop_depth: loop_depth(loops, at),
                });
            }
            return;
        }
        self.tu.sites.repo += 1;
        let Some(usr) = r.get_usr() else { return };
        if r_spec != r {
            self.resolve_template_specialization(&c, r_spec, r, &usr.0, at, template_bindings);
        }
        out.push(Call {
            usr: usr.0,
            dynamic,
            inferred: false,
            at,
            recv_slot: dynamic.then(|| self.poly.receiver(c, r, e)).flatten(),
            pending: Vec::new(),
            macro_name: self.macro_name_at(&c),
            loop_depth: loop_depth(loops, at),
        });
    }
}

fn dynamic_call(c: Entity, r_spec: Entity, r: Entity) -> bool {
    if c.get_kind() == EntityKind::DeleteExpr {
        r.is_virtual_method()
            && !sfinae::tokens(&c)
                .iter()
                .skip_while(|t| *t != "delete")
                .nth(1)
                .is_some_and(|t| t == "[")
            && !r_spec.get_semantic_parent().is_some_and(|class| {
                class
                    .get_definition()
                    .unwrap_or(class)
                    .get_children()
                    .iter()
                    .any(|a| a.get_kind() == EntityKind::FinalAttr)
            })
    } else {
        c.is_dynamic_call() && !on_value_object(&c)
    }
}

/// The argument a standard algorithm calls back: `std::visit`'s first, `std::sort`'s,
/// `std::for_each`'s, `std::find_if`'s and `std::transform`'s last, `std::ranges::sort`'s
/// comparator after its range or iterator pair.
fn algorithm_callback<'tu>(c: &Entity<'tu>, r: Entity<'tu>) -> Option<Entity<'tu>> {
    let args = c.get_arguments()?;
    match crate::indirect::std_name(&r)?.as_str() {
        "visit" => args.first().copied(),
        "sort" | "for_each" | "find_if" | "transform" if args.len() >= 3 => args.last().copied(),
        // a niebloid: the call operator of `std::ranges::_Sort_fn` / `__sort_fn` / `__sort::__fn`
        "operator()"
            if r.get_semantic_parent()
                .and_then(|p| p.get_type())
                .is_some_and(|t| {
                    t.get_display_name().contains("ranges::")
                        && t.get_display_name().to_lowercase().contains("sort")
                }) =>
        {
            let ty = |i: usize| {
                args.get(i)
                    .and_then(|a| a.get_type())
                    .map(|t| t.get_canonical_type())
            };
            let pair = args.len() >= 3 && ty(0) == ty(1);
            args.get(if pair { 2 } else { 1 }).copied()
        }
        _ => None,
    }
}

/// A virtual call on an object that is not a pointer or reference (`Circle c; c.area()`,
/// a member `env_.f()` of class type): the object's own type is known, so it is not dynamic.
/// `clang_Cursor_isDynamicCall` says true for these too.
fn on_value_object(c: &Entity) -> bool {
    let Some(callee) = c.get_children().into_iter().next() else {
        return false;
    };
    if callee.get_kind() != EntityKind::MemberRefExpr {
        return false;
    }
    let Some(mut base) = callee.get_children().into_iter().next() else {
        return false;
    };
    // `UnexposedExpr` wraps implicit casts
    for _ in 0..4 {
        if base.get_kind() != EntityKind::UnexposedExpr {
            break;
        }
        match base.get_children().into_iter().next() {
            Some(b) => base = b,
            None => return false,
        }
    }
    if !matches!(
        base.get_kind(),
        EntityKind::DeclRefExpr | EntityKind::MemberRefExpr
    ) {
        return false;
    }
    let Some(d) = base.get_reference() else {
        return false;
    };
    if !matches!(
        d.get_kind(),
        EntityKind::VarDecl | EntityKind::ParmDecl | EntityKind::FieldDecl
    ) {
        return false;
    }
    d.get_type()
        .map(|t| t.get_canonical_type())
        .is_some_and(|t| t.get_kind() == clang::TypeKind::Record)
}

/// The declarations an unresolved name in a template can mean: the `OverloadedDeclRef` under the
/// callee expression (`f(x)`, `ns::f(x)`), not a member of a dependent object.
pub(super) fn overload_set<'tu>(callee: &Entity<'tu>) -> Option<Vec<Entity<'tu>>> {
    let mut found = None;
    if callee.get_kind() == EntityKind::OverloadedDeclRef {
        return callee.get_overloaded_declarations();
    }
    if callee.get_kind() == EntityKind::MemberRefExpr {
        return None;
    }
    callee.visit_children(|c, _| match c.get_kind() {
        EntityKind::OverloadedDeclRef => {
            found = c.get_overloaded_declarations();
            EntityVisitResult::Break
        }
        EntityKind::MemberRefExpr | EntityKind::CallExpr => EntityVisitResult::Continue,
        _ => EntityVisitResult::Recurse,
    });
    found
}

fn pointer_callee(c: &Entity) -> bool {
    use clang::TypeKind as K;
    let Some(t) = c.get_type().map(|t| t.get_canonical_type()) else {
        return false;
    };
    if matches!(t.get_kind(), K::Pointer | K::MemberPointer) {
        return t.get_pointee_type().is_some_and(|p| {
            matches!(p.get_kind(), K::FunctionPrototype | K::FunctionNoPrototype)
        });
    }
    c.get_kind() == EntityKind::ParenExpr
        && (matches!(t.get_kind(), K::FunctionPrototype | K::FunctionNoPrototype)
            && c.get_children().iter().any(|k| {
                matches!(
                    k.get_kind(),
                    EntityKind::UnaryOperator | EntityKind::ConditionalOperator
                )
            })
            || c.get_children().iter().any(|k| {
                k.get_kind() == EntityKind::BinaryOperator
                    && k.get_children()
                        .last()
                        .and_then(Entity::get_type)
                        .is_some_and(|rhs| rhs.get_canonical_type().get_kind() == K::MemberPointer)
            }))
}

/// The call as written up to its first `(` (`f`, `x.f`, `new T`), for the report.
fn called_name(c: &Entity) -> Option<String> {
    let tokens = c.get_range()?.tokenize();
    let words: Vec<String> = tokens
        .iter()
        .map(|t| t.get_spelling())
        .take_while(|t| t != "(")
        .take(8)
        .collect();
    let mut s = String::new();
    for w in &words {
        let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
        if word(s.chars().last()) && word(w.chars().next()) {
            s.push(' ');
        }
        s.push_str(w);
    }
    if s.is_empty() {
        s = tokens
            .iter()
            .take(8)
            .map(|t| t.get_spelling())
            .collect::<String>()
            .chars()
            .take(80)
            .collect();
    }
    (!s.is_empty()).then_some(s)
}
