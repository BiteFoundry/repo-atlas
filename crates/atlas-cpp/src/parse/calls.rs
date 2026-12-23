use super::arguments::{filter_overloads, operator_callee, scalar_operand};
use super::conds;
use super::decls::virtual_like;
use super::dependent::{Dependent, function_address};
use super::dtors::{class_members, owned_value_class};
use super::{
    At, BridgeHints, Call, Receiver, TemplateBinding, Walker, at_of, class_of, first_child,
    is_function, origin,
};
use crate::sfinae;
use clang::source::Location;
use clang::{Entity, EntityKind, EntityVisitResult};

/// What is around a call in its function body: how many loops, and the branch frame (see
/// [`conds::Frames`]) of its guards.
#[derive(Clone, Copy)]
struct Place {
    loop_depth: u32,
    guard: Option<usize>,
}

#[derive(Default)]
pub(super) struct CallExpressions<'tu> {
    found: Vec<(Entity<'tu>, Option<Entity<'tu>>, Place)>,
    implicit: Vec<(Entity<'tu>, Entity<'tu>, Place)>,
}

struct CallSite<'a, 'tu> {
    caller: Entity<'tu>,
    expr: Entity<'tu>,
    /// where the call expands, and as [`at_of`] gives it
    loc: Option<Location<'tu>>,
    at: At,
    place: &'a Place,
}

impl<'tu> Walker<'_, 'tu> {
    /// The macro whose body wrote the call `expr`: the call starts where the macro expands. A
    /// call written in a macro's argument (`WRAP(g())`) starts in the file instead.
    fn macro_name_at(&self, site: &CallSite<'_, 'tu>) -> Option<String> {
        if self.macro_expansions.is_empty() || site.expr.get_kind() != EntityKind::CallExpr {
            return None;
        }
        let exp = site.loc?;
        let id = exp.file?.get_id();
        let name = (self.macro_expansions).get(&(id, exp.line, exp.column))?;
        let fl = site.expr.get_location()?.get_file_location();
        let same = (exp.line, exp.column) == (fl.line, fl.column)
            && fl.file.map(|f| f.get_id()) == Some(id);
        same.then(|| name.clone())
    }

    /// Notes what the call `c` of `callee` can be to the Tcl and Python readers.
    fn hint_call(&mut self, c: &Entity<'tu>, callee: Option<Entity<'tu>>) {
        const TCL: u8 = BridgeHints::TCL;
        let Some(r) = callee else {
            self.bridges.seen |= TCL;
            return;
        };
        let bits = match self.bridges.callees.get(&r) {
            Some(bits) => *bits,
            None => {
                let mut bits = 0;
                if r.get_name()
                    .is_some_and(|n| n.starts_with("Tcl_") || n.starts_with("tcl_"))
                {
                    bits |= TCL;
                }
                if crate::py_bridge::embeds(r) {
                    bits |= BridgeHints::PY;
                }
                let o = origin(r);
                if is_function(o.get_kind()) && self.in_repo(&o) {
                    bits |= BridgeHints::REPO;
                }
                self.bridges.callees.insert(r, bits);
                bits
            }
        };
        self.bridges.seen |= bits & (TCL | BridgeHints::PY);
        if bits & BridgeHints::REPO != 0
            && self.bridges.seen & TCL == 0
            && c.get_arguments().is_some_and(|args| args.len() >= 2)
        {
            self.bridges.seen |= TCL;
        }
    }

    /// Every call expression under `e`, lambdas and local classes included.
    pub(super) fn calls(
        &mut self,
        e: Entity<'tu>,
        out: &mut Vec<Call>,
        template_bindings: &mut Vec<TemplateBinding>,
    ) {
        let mut found = std::mem::take(&mut self.found);
        self.frames.clear();
        self.walk_calls(e, e.get_children(), 0, None, &mut found);
        for (c, class, place) in found.implicit.drain(..) {
            for (_, usr) in self.destructors_run(vec![class]).0 {
                out.push(Call {
                    usr,
                    dynamic: false,
                    inferred: false,
                    at: at_of(&c),
                    recv_slot: None,
                    pending: Vec::new(),
                    macro_name: None,
                    loop_depth: place.loop_depth,
                    cond: self.cond(&place),
                    external: false,
                    generated: false,
                });
            }
        }
        for (c, reference, place) in found.found.drain(..) {
            self.tu.sites.total += 1;
            self.hint_call(&c, reference);
            let loc = c.get_location().map(|l| l.get_expansion_location());
            let site = CallSite {
                caller: e,
                expr: c,
                loc,
                at: loc.map_or(At { line: 0, col: 0 }, |l| At {
                    line: l.line,
                    col: l.column,
                }),
                place: &place,
            };
            // a value a call returns or a subscript reads, called (`get_fn()()`, `v[i]()`): libclang
            // names the inner call's function
            if reference.is_some_and(|r| r.get_kind() != EntityKind::Constructor)
                && first_child(&c).is_some_and(|first| {
                    crate::indirect::strip(first).get_kind() == EntityKind::CallExpr
                        && pointer_callee(&first)
                })
            {
                self.indirect_call(&site);
                continue;
            }
            let Some(r) = reference else {
                self.unreferenced_call(&site, out);
                continue;
            };
            if !is_function(r.get_kind()) {
                self.indirect_call(&site);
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
                self.indirect_call(&site);
                continue;
            }
            self.referenced_call(&site, r, out, template_bindings);
        }
        self.found = found;
    }

    /// The guards around a call's place, outermost first.
    fn cond(&mut self, place: &Place) -> Vec<String> {
        self.frames.guards(place.guard, self.scope)
    }

    /// The call expressions under `e` (its children `kids`) with the loops and branches around
    /// each, lambdas and local classes included; `at` is the branch frame around `e`.
    fn walk_calls(
        &mut self,
        e: Entity<'tu>,
        kids: Vec<Entity<'tu>>,
        depth: u32,
        at: Option<usize>,
        found: &mut CallExpressions<'tu>,
    ) {
        if e.get_kind() == EntityKind::SwitchStmt
            && let Some((&body, head)) = kids.split_last()
        {
            for &k in head {
                self.walk_call(k, depth, at, found);
            }
            let subject = head.last().and_then(|c| conds::text_of(&e, c, self.scope));
            return self.walk_cases(body, subject.as_deref(), depth, at, found);
        }
        let branch = conds::branch(&e, &kids, self.scope)
            .map(|(then, other, cond)| (then, other, self.frames.branch(at, e, cond)));
        for (i, k) in kids.into_iter().enumerate() {
            let at = match branch {
                Some((then, _, f)) if i == then => Some(f),
                Some((_, other, f)) if Some(i) == other => Some(f + 1),
                _ => at,
            };
            self.walk_call(k, depth, at, found);
        }
    }

    /// One node of a body, then what is under it.
    fn walk_call(
        &mut self,
        c: Entity<'tu>,
        depth: u32,
        at: Option<usize>,
        found: &mut CallExpressions<'tu>,
    ) {
        if self.walk_node(c, depth, at, found) {
            return;
        }
        // what adds no loop and no guard: one libclang walk
        c.visit_children(|n, _| {
            if self.walk_node(n, depth, at, found) {
                EntityVisitResult::Continue
            } else {
                EntityVisitResult::Recurse
            }
        });
    }

    /// The call of node `c`. True when `c` is a loop, a branch or a `delete`, walked here with
    /// what is under it.
    fn walk_node(
        &mut self,
        c: Entity<'tu>,
        depth: u32,
        at: Option<usize>,
        found: &mut CallExpressions<'tu>,
    ) -> bool {
        let kind = c.get_kind();
        if !self.tu.c {
            self.cpp_node(c, kind);
        }
        if kind == EntityKind::VarDecl
            && self.bridges.seen & BridgeHints::PY == 0
            && (c.get_type())
                .is_some_and(|t| crate::py_bridge::cpython_type(t, &mut self.bridges.types))
        {
            self.bridges.seen |= BridgeHints::PY;
        }
        let place = Place {
            loop_depth: depth,
            guard: at,
        };
        match kind {
            EntityKind::CallExpr => found.found.push((c, c.get_reference(), place)),
            EntityKind::DeleteExpr => self.walk_delete(c, place, found),
            EntityKind::ForStmt
            | EntityKind::ForRangeStmt
            | EntityKind::WhileStmt
            | EntityKind::DoStmt => self.walk_calls(c, c.get_children(), depth + 1, at, found),
            EntityKind::SwitchStmt
            | EntityKind::IfStmt
            | EntityKind::ConditionalOperator
            | EntityKind::CaseStmt
            | EntityKind::DefaultStmt => self.walk_calls(c, c.get_children(), depth, at, found),
            _ => return false,
        }
        kind != EntityKind::CallExpr
    }

    /// A `delete` and what is under it. Of a class without a user-provided destructor: its
    /// members' and bases'.
    fn walk_delete(&mut self, c: Entity<'tu>, place: Place, found: &mut CallExpressions<'tu>) {
        let kids = c.get_children();
        if let Some(class) = kids.iter().find_map(|arg| {
            owned_value_class(arg.get_type()?.get_canonical_type().get_pointee_type()?)
        }) {
            let dtor = class_members(class)
                .into_iter()
                .find(|m| m.get_kind() == EntityKind::Destructor);
            if dtor.is_none_or(|d| d.is_defaulted()) {
                found.implicit.push((c, class, place));
            }
            found.found.extend(dtor.map(|d| (c, Some(d), place)));
        }
        self.walk_calls(c, kids, place.loop_depth, place.guard, found);
    }

    /// A `switch` body's statements, each guarded by the case labels that lead to it: those of
    /// its own case, and of the cases before that fall through into it.
    fn walk_cases(
        &mut self,
        body: Entity<'tu>,
        subject: Option<&str>,
        depth: u32,
        at: Option<usize>,
        found: &mut CallExpressions<'tu>,
    ) {
        let stmts = if body.get_kind() == EntityKind::CompoundStmt {
            body.get_children()
        } else {
            vec![body]
        };
        let (mut active, mut exits): (Option<Vec<String>>, bool) = (Some(Vec::new()), true);
        for stmt in stmts {
            let (labels, inner) = self.case_labels(stmt, depth, at, found);
            if inner != stmt {
                active = match (exits, active, labels) {
                    (true, _, labels) => labels,
                    (false, Some(mut before), Some(labels)) => {
                        before.extend(labels);
                        Some(before)
                    }
                    _ => None,
                };
            }
            let guard = conds::case_guard(subject, active.as_deref());
            let at = self.frames.case(at, guard).or(at);
            self.walk_call(inner, depth, at, found);
            exits = crate::member_ptr::exits(inner);
        }
    }

    /// The `case` and `default` labels on `stmt` (stacked ones nest), and the statement under
    /// them. None: a label without source text.
    fn case_labels(
        &mut self,
        mut stmt: Entity<'tu>,
        depth: u32,
        at: Option<usize>,
        found: &mut CallExpressions<'tu>,
    ) -> (Option<Vec<String>>, Entity<'tu>) {
        let mut labels = Some(Vec::new());
        while matches!(
            stmt.get_kind(),
            EntityKind::CaseStmt | EntityKind::DefaultStmt
        ) {
            let kids = stmt.get_children();
            let Some((&inner, values)) = kids.split_last() else {
                break;
            };
            for &v in values {
                self.walk_call(v, depth, at, found);
            }
            let label = conds::label(&stmt, values, self.scope);
            labels = labels.zip(label).map(|(mut l, one)| {
                l.push(one);
                l
            });
            stmt = inner;
        }
        (labels, stmt)
    }

    /// A call through a value: the indirect step resolves it.
    fn indirect_call(&mut self, site: &CallSite<'_, 'tu>) {
        self.tu.sites.indirect += 1;
        self.off_graph(site);
    }

    /// A call this step makes no `Call` of: the guards of its place, for the edges other
    /// steps find there.
    fn off_graph(&mut self, site: &CallSite<'_, 'tu>) {
        let cond = self.cond(site.place);
        self.cond_at.push((site.at, cond));
    }

    /// A call to a function declared outside the repository.
    fn external_call(&mut self, site: &CallSite<'_, 'tu>) {
        self.tu.sites.external += 1;
        self.external_at.push(site.at);
        self.off_graph(site);
    }

    fn unreferenced_call(&mut self, site: &CallSite<'_, 'tu>, out: &mut Vec<Call>) {
        let CallSite {
            caller: e,
            expr: c,
            at,
            ..
        } = *site;
        let children = c.get_children();
        // In operator syntax libclang can put the overload reference after the operand.
        let callee = operator_callee(&children, &c).or_else(|| children.first().copied());
        let dispatch = children
            .first()
            .copied()
            .and_then(|op| crate::member_ptr::dispatch(e, c, op, at));
        if dispatch.is_some() || callee.as_ref().is_some_and(pointer_callee) {
            self.tu.member_ptr.extend(dispatch);
            self.indirect_call(site);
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
            self.tu.sites.conversions += 1;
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
            self.external_call(site);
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
            place,
            ..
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
                    recv_slot: class.filter(|_| dynamic).map(|class| {
                        Box::new(Receiver {
                            origin: crate::poly::Origin::Top,
                            recv_class: class.get_usr().map(|u| u.0),
                        })
                    }),
                    pending: crate::tpl_inst::constraints(e, c, d),
                    macro_name: None,
                    loop_depth: place.loop_depth,
                    cond: self.cond(place),
                    external: false,
                    generated: false,
                });
            }
        }
    }

    fn unresolved_call(&mut self, site: &CallSite<'_, 'tu>, found: Dependent) {
        let CallSite { expr: c, at, .. } = *site;
        self.tu.sites.unresolved += 1;
        self.unresolved.push(at);
        self.off_graph(site);
        if matches!(found, Dependent::TypeParam) {
            self.tu.sites.type_param += 1;
        }
        let file = (site.loc)
            .and_then(|l| l.file)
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
            place,
            ..
        } = *site;
        let r = origin(r_spec);
        let dynamic = dynamic_call(c, r_spec, r);
        if !self.in_repo(&r) {
            if !self.tu.c
                && let Some(f) = (self.cache.std_name(r)).and_then(|n| algorithm_callback(&c, r, n))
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
                self.tu.sites.external += 1;
                self.off_graph(site);
                out.push(Call {
                    usr: usr.0,
                    dynamic: true,
                    inferred: false,
                    at,
                    recv_slot: self.poly.receiver(c, r, e).map(Box::new),
                    pending: Vec::new(),
                    macro_name: self.macro_name_at(site),
                    loop_depth: place.loop_depth,
                    cond: self.cond(place),
                    external: true,
                    generated: false,
                });
            } else {
                self.external_call(site);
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
            recv_slot: dynamic
                .then(|| self.poly.receiver(c, r, e))
                .flatten()
                .map(Box::new),
            pending: Vec::new(),
            macro_name: self.macro_name_at(site),
            loop_depth: place.loop_depth,
            cond: self.cond(place),
            external: false,
            generated: r.is_defaulted() || self.builtin(r),
        });
    }
}

impl<'tu> Walker<'_, 'tu> {
    /// [`builtin`], for a function only, once per function.
    fn builtin(&mut self, r: Entity<'tu>) -> bool {
        r.get_kind() == EntityKind::FunctionDecl
            && *self.builtins.entry(r).or_insert_with(|| builtin(&r))
    }
}

/// A function the compiler declares where it is first used (`__builtin_expect`,
/// `__atomic_load_n`, `__sync_synchronize`).
fn builtin(r: &Entity) -> bool {
    (r.get_name()).is_some_and(|n| {
        ["__builtin_", "__atomic_", "__sync_"]
            .iter()
            .any(|p| n.starts_with(p))
    })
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
fn algorithm_callback<'tu>(c: &Entity<'tu>, r: Entity<'tu>, name: &str) -> Option<Entity<'tu>> {
    if !matches!(
        name,
        "visit" | "sort" | "for_each" | "find_if" | "transform" | "operator()"
    ) {
        return None;
    }
    let args = c.get_arguments()?;
    match name {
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
    let Some(callee) = first_child(c) else {
        return false;
    };
    if callee.get_kind() != EntityKind::MemberRefExpr {
        return false;
    }
    let Some(mut base) = first_child(&callee) else {
        return false;
    };
    // `UnexposedExpr` wraps implicit casts
    for _ in 0..4 {
        if base.get_kind() != EntityKind::UnexposedExpr {
            break;
        }
        match first_child(&base) {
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
