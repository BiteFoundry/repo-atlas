use super::*;

impl Collect<'_> {
    /// What an expression's value can be.
    pub(super) fn eval(&mut self, e: Entity) -> Vec<Val> {
        let mut out = Vec::new();
        self.eval_into(e, &mut out, 0);
        out.sort_by_key(|v| format!("{v:?}"));
        out.dedup();
        out
    }

    fn eval_into(&mut self, e: Entity, out: &mut Vec<Val>, depth: u8) {
        if depth > 16 {
            return;
        }
        let e = strip(e);
        match e.get_kind() {
            EntityKind::DeclRefExpr | EntityKind::MemberRefExpr => {
                self.eval_reference(e, out, depth)
            }
            EntityKind::UnaryOperator | EntityKind::ArraySubscriptExpr => {
                if let Some(c) = e.get_children().into_iter().find(is_expr) {
                    self.eval_into(c, out, depth + 1);
                }
            }
            EntityKind::ConditionalOperator => {
                self.eval_conditional(e, out, depth);
            }
            EntityKind::InitListExpr => {
                for c in e.get_children() {
                    self.eval_into(c, out, depth + 1);
                }
            }
            EntityKind::BinaryOperator => self.eval_binary(e, out, depth),
            EntityKind::UnexposedExpr => {
                if let Some(storage) = exchange_operand(e) {
                    self.eval_into(storage, out, depth + 1);
                }
            }
            EntityKind::CallExpr => self.eval_call(e, out, depth),
            // A lambda stands for the repository functions its body calls (as in the call graph,
            // not copies and moves) and for what the values it calls hold.
            EntityKind::LambdaExpr => self.eval_lambda(e, out, depth),
            _ => {}
        }
    }

    fn eval_conditional(&mut self, e: Entity, out: &mut Vec<Val>, depth: u8) {
        for c in e.get_children().into_iter().skip(1) {
            if is_null_literal(c) {
                out.push(Val::Null);
            } else {
                self.eval_into(c, out, depth + 1);
            }
        }
    }

    fn eval_reference(&mut self, e: Entity, out: &mut Vec<Val>, depth: u8) {
        let Some(r) = e.get_reference() else {
            if let Some(b) = e.get_children().into_iter().find(is_expr) {
                self.eval_into(b, out, depth + 1);
            }
            return;
        };
        match r.get_kind() {
            // a virtual method's address calls the override of the object it is called on
            k if is_function(k) => {
                let virt = k == EntityKind::Method && r.is_virtual_method();
                if let Some(v) = self.fn_val(r, virt) {
                    out.push(v);
                }
            }
            // a structured binding is an unexposed declaration
            EntityKind::VarDecl | EntityKind::UnexposedDecl => {
                self.eval_variable(r, out, depth);
            }
            EntityKind::ParmDecl => {
                if r.get_type().is_some_and(carries)
                    && let Some(k) = param_key(&r)
                {
                    out.push(Val::Slot(k));
                }
            }
            // `template <auto Fn>` called as `Fn(a)`: the functions written as its argument
            EntityKind::NonTypeTemplateParameter => {
                out.push(Val::Slot(format!("nttp_fn:{}", usr_of(&r))));
            }
            EntityKind::FieldDecl => {
                self.eval_field(e, r, out, depth);
            }
            _ => {}
        }
    }

    fn eval_field(&mut self, e: Entity, r: Entity, out: &mut Vec<Val>, depth: u8) {
        if self.in_repo(&r) {
            if r.get_type().is_some_and(carries) {
                let field = format!("v:{}", usr_of(&r));
                out.push(match self.field_object(e) {
                    Some(object) => Val::Member { object, field },
                    None => Val::Slot(field),
                });
            }
        } else if let Some(b) = e.get_children().into_iter().find(is_expr) {
            // `it->second`, `p.first`: what the object holds
            self.eval_into(b, out, depth + 1);
        }
    }

    fn eval_variable(&mut self, r: Entity, out: &mut Vec<Val>, depth: u8) {
        let key = format!("v:{}", usr_of(&r));
        if r.get_type().is_some_and(carries)
            || self
                .fs
                .as_ref()
                .is_some_and(|fs| fs.iter_slots.contains(&key))
        {
            out.push(Val::Slot(key));
        } else if let Some(init) = r.get_children().into_iter().rev().find(is_expr)
            && strip(init).get_kind() == EntityKind::LambdaExpr
        {
            // `auto f = [..] { .. };`: a closure type holds only its own lambda
            self.eval_into(init, out, depth + 1);
        }
    }

    fn eval_binary(&mut self, e: Entity, out: &mut Vec<Val>, depth: u8) {
        let op = binop(&e);
        let kids = e.get_children();
        match op.as_deref() {
            Some(".*" | "->*") => {
                if let Some(r) = kids.get(1) {
                    // `(owner->*Fn)(p)` with `template <auto Fn>`: the member functions written
                    let nttp = strip(*r)
                        .get_reference()
                        .filter(|p| p.get_kind() == EntityKind::NonTypeTemplateParameter);
                    match nttp {
                        Some(p) => out.push(Val::Slot(format!("nttp_pmf:{}", usr_of(&p)))),
                        None => self.eval_into(*r, out, depth + 1),
                    }
                }
            }
            Some("=") | Some(",") => {
                if let Some(r) = kids.get(1) {
                    self.eval_into(*r, out, depth + 1);
                }
            }
            _ => {}
        }
    }

    fn eval_lambda(&mut self, e: Entity, out: &mut Vec<Val>, depth: u8) {
        let (before, mut unknown) = (out.len(), false);
        e.visit_children(|x, _| {
            match x.get_kind() {
                EntityKind::LambdaExpr => return EntityVisitResult::Continue,
                EntityKind::CallExpr => {}
                _ => return EntityVisitResult::Recurse,
            }
            unknown |= self.eval_lambda_call(x, out, depth);
            EntityVisitResult::Recurse
        });
        // Only calls clang names: a dependent call may still reach the repository.
        if out.len() == before && !unknown {
            out.push(Val::Leaf);
        }
    }

    // Return whether this call could have an unaccounted target.
    fn eval_lambda_call(&mut self, x: Entity, out: &mut Vec<Val>, depth: u8) -> bool {
        let mut unknown = false;
        let first = x.get_children().into_iter().next();
        let object = call_parts(&x).0.filter(|o| fn_object(strip(*o)));
        let callee = match x.get_reference() {
            // `sf()`: what the standard function object holds
            Some(r) if object.is_some() && r.get_name().as_deref() == Some("operator()") => object,
            Some(r) if is_function(r.get_kind()) => {
                if !r.is_copy_constructor()
                    && !r.is_move_constructor()
                    && let Some(v) = self.fn_val(r, x.is_dynamic_call())
                {
                    out.push(v);
                }
                None
            }
            // `cb()` on a variable, a parameter or a field
            Some(r) => first.filter(|_| {
                matches!(
                    r.get_kind(),
                    EntityKind::VarDecl | EntityKind::ParmDecl | EntityKind::FieldDecl
                )
            }),
            // `(b.*pm)()`, `(*fp)()`, `tbl[i]()`; a dependent member call names no value
            None => {
                let dependent = dependent_member(&x).is_some();
                unknown |= dependent;
                first.filter(|_| !dependent)
            }
        };
        if let Some(callee) = callee {
            let n = out.len();
            self.eval_into(callee, out, depth + 1);
            unknown |= out.len() == n;
        }
        unknown
    }

    fn eval_call(&mut self, c: Entity, out: &mut Vec<Val>, depth: u8) {
        let Some(r) = c.get_reference() else {
            self.eval_dependent_call(c, out, depth);
            return;
        };
        let (obj, args) = call_parts(&c);
        let name = r.get_name().unwrap_or_default();
        if let Some(storage) = exchange_operand(c) {
            self.eval_exchange(storage, out, depth);
            return;
        }
        if !is_function(r.get_kind()) {
            return;
        }
        let o = origin(r);
        if self.in_repo(&o) {
            if r.get_kind() == EntityKind::Constructor {
                return;
            }
            // An inline exchange wrapper returns the old value of this actual array slot.
            // Pooling its return across calls would mix independent callback registries.
            if let Some(storage) = exchanged_array(r, &args) {
                self.eval_into(storage, out, depth + 1);
                return;
            }
            if let Some(u) = o.get_usr() {
                out.push(Val::Ret {
                    usr: u.0,
                    dynamic: c.is_dynamic_call(),
                });
            }
            return;
        }
        if r.get_kind() == EntityKind::Constructor {
            self.eval_constructor(r, &args, out, depth);
            return;
        }
        if std_name(&o).is_some() && PASS.contains(&name.as_str()) {
            if let Some(a) = args.first() {
                self.eval_into(*a, out, depth + 1);
            }
            return;
        }
        if r.get_kind() == EntityKind::Method {
            self.eval_method(&name, obj, out, depth);
        }
    }

    fn eval_method(&mut self, name: &str, obj: Option<Entity>, out: &mut Vec<Val>, depth: u8) {
        // `a.load()`, `a.exchange(f)` on a `std::atomic`: the value it holds (the old one)
        if matches!(name, "load" | "exchange")
            && let Some(a) = obj.and_then(atomic)
        {
            self.eval_into(a, out, depth + 1);
            return;
        }
        if ELEM.contains(&name)
            && let Some(obj) = obj
        {
            self.eval_into(obj, out, depth + 1);
        }
    }

    fn eval_dependent_call(&mut self, c: Entity, out: &mut Vec<Val>, depth: u8) {
        // a dependent call: `std::move(x)`, `items_.front()` in a template
        let kids = c.get_children();
        if callee_name(&c).is_some_and(|n| PASS.contains(&n.as_str()))
            && let Some(a) = kids.get(1)
        {
            self.eval_into(*a, out, depth + 1);
            return;
        }
        if let Some((name, obj, _)) = dependent_member(&c)
            && ELEM.contains(&name.as_str())
        {
            self.eval_into(obj, out, depth + 1);
        }
    }

    fn eval_exchange(&mut self, storage: Entity, out: &mut Vec<Val>, depth: u8) {
        let operand = strip(storage);
        if let Some(p) = operand
            .get_reference()
            .filter(|p| p.get_kind() == EntityKind::ParmDecl)
            && let Some(slot) = param_key(&p)
        {
            // InterlockedExchangePointer erases the callback's type to void *.
            out.push(Val::Slot(slot));
        } else {
            self.eval_into(storage, out, depth + 1);
        }
    }

    fn eval_constructor(&mut self, r: Entity, args: &[Entity], out: &mut Vec<Val>, depth: u8) {
        // `std::function<…>(f)`, a copy, a container from a list: what it is made of
        if r.is_copy_constructor() || r.is_move_constructor() {
            if let Some(a) = args.first() {
                self.eval_into(*a, out, depth + 1);
            }
            return;
        }
        let class = r.get_semantic_parent();
        let std = class
            .as_ref()
            .and_then(|p| std_name(&origin(*p)).or_else(|| std_name(p)));
        if std
            .as_deref()
            .is_some_and(|n| FN_OBJECTS.contains(&n) || CONTAINERS.contains(&n))
        {
            for a in args {
                self.eval_into(*a, out, depth + 1);
            }
        }
    }

    pub(super) fn fn_val(&mut self, r: Entity, dynamic: bool) -> Option<Val> {
        let o = origin(r);
        if !self.in_repo(&o) {
            return None;
        }
        let usr = o.get_usr()?.0;
        let def = o.get_definition().and_then(|d| {
            let file = self.file_of(&d)?;
            let line = d.get_range()?.get_start().get_expansion_location().line;
            Some((file, line))
        });
        Some(Val::Fn { usr, def, dynamic })
    }

    /// The slots a store into `e` reaches.
    pub(super) fn lhs(&mut self, e: Entity) -> Vec<String> {
        let e = strip(e);
        match e.get_kind() {
            EntityKind::DeclRefExpr | EntityKind::MemberRefExpr => {
                let Some(r) = e.get_reference() else {
                    return Vec::new();
                };
                let fits = r.get_type().is_some_and(carries);
                match r.get_kind() {
                    EntityKind::VarDecl if fits => vec![format!("v:{}", usr_of(&r))],
                    EntityKind::ParmDecl if fits => param_key(&r).into_iter().collect(),
                    EntityKind::FieldDecl if fits && self.in_repo(&r) => {
                        vec![format!("v:{}", usr_of(&r))]
                    }
                    _ => Vec::new(),
                }
            }
            EntityKind::ArraySubscriptExpr | EntityKind::UnaryOperator => e
                .get_children()
                .into_iter()
                .find(is_expr)
                .map(|c| self.lhs(c))
                .unwrap_or_default(),
            EntityKind::CallExpr => {
                let (obj, _) = call_parts(&e);
                let elem = e
                    .get_reference()
                    .and_then(|r| r.get_name())
                    .is_some_and(|n| ELEM.contains(&n.as_str()));
                match obj {
                    Some(o) if elem => self.lhs(o),
                    _ => Vec::new(),
                }
            }
            _ => Vec::new(),
        }
    }

    pub(super) fn record_alias(&mut self, var: Entity, rhs: Entity) {
        let Some(t) = var
            .get_type()
            .filter(|_| var.get_kind() == EntityKind::VarDecl)
        else {
            return;
        };
        let record = match t.get_canonical_type().get_kind() {
            TypeKind::Pointer | TypeKind::LValueReference => record_of(t),
            _ if smart(t) => t
                .get_canonical_type()
                .get_template_argument_types()
                .and_then(|a| a.into_iter().next().flatten())
                .and_then(record_of),
            _ => None,
        };
        let Some(record) = record else { return };
        // A new heap object is this variable's own; a second one in the same variable is another.
        let fresh = if self.in_repo(&record) {
            self.fresh(rhs)
        } else {
            None
        };
        let usr = usr_of(&var);
        let object = match fresh {
            Some(_) => Some(format!("v:{usr}")),
            None => self.object(rhs),
        };
        let Some(fs) = &mut self.fs else { return };
        let alias = fs
            .aliases
            .entry(usr)
            .and_modify(|old| {
                if fresh.is_some() || *old != object {
                    *old = None;
                }
            })
            .or_insert(object)
            .clone();
        // `new R{f}`, `std::make_unique<R>(f)`: an aggregate's fields, for this object too
        let record = record.get_definition().unwrap_or(record);
        let members = record.get_children();
        if let Some(inits) = fresh
            && !members
                .iter()
                .any(|m| m.get_kind() == EntityKind::Constructor)
        {
            let fields = members
                .into_iter()
                .filter(|f| f.get_kind() == EntityKind::FieldDecl);
            for (f, a) in fields.zip(inits) {
                if f.get_type().is_some_and(|t| fnish(t, 0)) {
                    let field = format!("v:{}", usr_of(&f));
                    let from = if is_null_literal(a) {
                        vec![Val::Null]
                    } else {
                        self.eval(a)
                    };
                    if let Some(o) = &alias {
                        self.flow(format!("{o}|{field}"), from.clone(), None, None);
                    }
                    self.flow(field, from, None, None);
                }
            }
        }
    }

    /// A new heap object: `new R{…}`, `malloc`, `calloc`, `std::make_unique<R>(…)`,
    /// `std::make_shared<R>(…)`, or a smart pointer made from one. The values written for its fields.
    pub(super) fn fresh<'tu>(&mut self, e: Entity<'tu>) -> Option<Vec<Entity<'tu>>> {
        let e = strip(e);
        if e.get_kind() == EntityKind::NewExpr {
            let list = e
                .get_children()
                .into_iter()
                .find(|k| k.get_kind() == EntityKind::InitListExpr);
            return Some(list.map_or_else(Vec::new, |l| {
                l.get_children().into_iter().filter(is_expr).collect()
            }));
        }
        let r = e
            .get_reference()
            .filter(|_| e.get_kind() == EntityKind::CallExpr)?;
        if self.in_repo(&r) {
            return None;
        }
        if r.get_kind() == EntityKind::Constructor {
            return (!r.is_copy_constructor() && !r.is_move_constructor())
                .then(|| self.fresh(*e.get_arguments()?.first()?))
                .flatten();
        }
        match r.get_name()?.as_str() {
            "make_unique" | "make_shared" => e.get_arguments(),
            "malloc" | "calloc" => Some(Vec::new()),
            _ => None,
        }
    }

    pub(super) fn field_object(&self, e: Entity) -> Option<String> {
        self.object(e.get_children().into_iter().find(is_expr)?)
    }

    pub(super) fn object(&self, e: Entity) -> Option<String> {
        let e = strip(e);
        if e.get_kind() == EntityKind::UnaryOperator {
            return self.field_object(e);
        }
        // `u->fp`, `u.get()` on a standard smart pointer: the object it points to
        if e.get_kind() == EntityKind::CallExpr
            && e.get_reference()
                .and_then(|r| r.get_name())
                .is_some_and(|n| n == "operator->" || n == "get")
            && let (Some(obj), _) = call_parts(&e)
            && obj.get_type().is_some_and(smart)
        {
            return self.object(obj);
        }
        let r = e.get_reference()?;
        let t = r.get_type()?.get_canonical_type();
        let usr = usr_of(&r);
        match r.get_kind() {
            EntityKind::ParmDecl if record_of(t).is_some() => param_key(&r),
            EntityKind::VarDecl if t.get_kind() == TypeKind::Record && !smart(t) => {
                Some(format!("v:{usr}"))
            }
            EntityKind::VarDecl => self.fs.as_ref()?.aliases.get(&usr)?.clone(),
            EntityKind::FieldDecl if t.get_kind() == TypeKind::Record => {
                match self.field_object(e) {
                    Some(base) => Some(format!("{base}|{usr}")),
                    None => Some(format!("f:{usr}")),
                }
            }
            _ => None,
        }
    }

    /// The slot an object expression names, and whether it is a field of `this`.
    pub(super) fn place(&mut self, e: Entity) -> Option<(String, bool)> {
        let e = strip(e);
        match e.get_kind() {
            EntityKind::UnaryOperator => self.place(e.get_children().into_iter().find(is_expr)?),
            EntityKind::DeclRefExpr => {
                let r = e.get_reference()?;
                match r.get_kind() {
                    EntityKind::VarDecl => Some((format!("v:{}", usr_of(&r)), false)),
                    EntityKind::ParmDecl => Some((param_key(&r)?, false)),
                    _ => None,
                }
            }
            EntityKind::MemberRefExpr => {
                let r = e.get_reference()?;
                if r.get_kind() != EntityKind::FieldDecl {
                    return None;
                }
                let own = match e.get_children().into_iter().find(is_expr) {
                    None => true,
                    Some(b) => strip(b).get_kind() == EntityKind::ThisExpr,
                };
                Some((format!("v:{}", usr_of(&r)), own))
            }
            _ => None,
        }
    }

    /// Slot name for `via` rule 3.
    pub(super) fn name_of(&mut self, e: Entity) -> Option<String> {
        let e = strip(e);
        match e.get_kind() {
            EntityKind::DeclRefExpr | EntityKind::MemberRefExpr => {
                let r = e.get_reference()?;
                match r.get_kind() {
                    EntityKind::VarDecl | EntityKind::ParmDecl | EntityKind::UnexposedDecl => {
                        r.get_name()
                    }
                    EntityKind::FieldDecl => Some(field_name(&r)),
                    _ => None,
                }
            }
            EntityKind::UnaryOperator => self.name_of(e.get_children().into_iter().find(is_expr)?),
            EntityKind::BinaryOperator => self.name_of(*e.get_children().get(1)?),
            _ => None,
        }
    }
}
