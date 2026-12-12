use super::*;

impl Collect<'_> {
    pub(super) fn walk(&mut self, e: Entity) {
        let kind = e.get_kind();
        match kind {
            EntityKind::LambdaExpr => self.walk_lambda(e),
            EntityKind::VarDecl => self.var(e, None),
            EntityKind::DeclStmt => self.walk_children(&e.get_children()),
            EntityKind::CallExpr => self.walk_call(e),
            EntityKind::ForRangeStmt => self.walk_range(e),
            EntityKind::UnexposedDecl
            | EntityKind::ReturnStmt
            | EntityKind::TypeAliasDecl
            | EntityKind::TypedefDecl
            | EntityKind::ParmDecl => {
                let kids = e.get_children();
                match kind {
                    EntityKind::UnexposedDecl => self.structured_binding(&kids),
                    EntityKind::ReturnStmt => self.return_value(&kids),
                    _ => self.nttp(&kids),
                }
                self.walk_children(&kids);
            }
            EntityKind::BinaryOperator if binop(&e).as_deref() == Some("=") => {
                let kids = e.get_children();
                if let (Some(l), Some(r)) = (kids.first(), kids.get(1)) {
                    self.assign(*l, *r);
                }
                self.walk_children(&kids);
            }
            _ => self.visit_children(e),
        }
    }

    fn walk_lambda(&mut self, e: Entity) {
        if let Some(fs) = self.fs.as_mut() {
            fs.lambda += 1;
        }
        self.walk_children(&e.get_children());
        if let Some(fs) = self.fs.as_mut() {
            fs.lambda -= 1;
        }
    }

    fn walk_children(&mut self, kids: &[Entity]) {
        for &c in kids {
            self.walk(c);
        }
    }

    fn visit_children(&mut self, e: Entity) {
        match e.get_kind() {
            EntityKind::DeclRefExpr => {
                if let Some(r) = e
                    .get_reference()
                    .filter(|r| r.get_kind() == EntityKind::FunctionDecl)
                    && self.in_repo(&r)
                {
                    self.out.open_functions.insert(usr_of(&r));
                }
            }
            EntityKind::ForStmt | EntityKind::WhileStmt | EntityKind::DoStmt => {
                if let Some(fs) = self.fs.as_mut()
                    && fs.lambda == 0
                {
                    fs.has_loop = true;
                }
            }
            _ => {}
        }
        e.visit_children(|c, _| {
            self.walk(c);
            EntityVisitResult::Continue
        });
    }

    fn walk_call(&mut self, e: Entity) {
        self.call(e);
        let kids = e.get_children();
        self.nttp(&kids);
        if let Some(first) = kids.first().copied().map(strip)
            && first.get_kind() == EntityKind::DeclRefExpr
            && first
                .get_reference()
                .is_some_and(|r| r.get_kind() == EntityKind::FunctionDecl)
            && first.get_reference() == e.get_reference()
        {
            self.walk_children(&kids[1..]);
        } else {
            self.walk_children(&kids);
        }
    }

    fn walk_range(&mut self, e: Entity) {
        let kids = e.get_children();
        if let (Some(v), Some(range)) = (kids.first(), kids.get(1))
            && v.get_kind() == EntityKind::VarDecl
        {
            let key = format!("v:{}", usr_of(v));
            if v.get_type().is_some_and(|t| fnish(t, 0)) {
                let from = self.eval(*range);
                self.flow(key.clone(), from, None, None);
            }
            if let Some(x) = self.container_name(*range)
                && let Some(fs) = self.fs.as_mut()
            {
                fs.elem_of.insert(key, x);
            }
            self.walk_children(&kids[1..]);
        } else {
            self.walk_children(&kids);
        }
    }

    // `auto [a, b] = f();`: element k of the pair or tuple into binding k
    fn structured_binding(&mut self, kids: &[Entity]) {
        if let Some((init, binds)) = kids.split_last()
            && !binds.is_empty()
            && binds
                .iter()
                .all(|b| b.get_kind() == EntityKind::UnexposedDecl)
        {
            let items = elements(*init);
            let whole = self.eval(*init);
            for (k, b) in binds.iter().enumerate() {
                if !b.get_type().is_some_and(carries) {
                    continue;
                }
                let from = match &items {
                    Some(items) => items.get(k).map_or_else(Vec::new, |x| self.eval(*x)),
                    None => whole
                        .iter()
                        .map(|v| match v {
                            Val::Ret { usr, .. } => Val::Slot(format!("r:{usr}#{k}")),
                            v => v.clone(),
                        })
                        .collect(),
                };
                self.flow(format!("v:{}", usr_of(b)), from, None, None);
            }
        }
    }

    fn return_value(&mut self, kids: &[Entity]) {
        if let Some(v) = kids.iter().copied().find(is_expr)
            && let Some(fs) = self.fs.as_ref()
            && fs.lambda == 0
        {
            let key = format!("r:{}", fs.usr);
            // a pair or tuple returned: each element in its own slot too, for bindings
            for (k, item) in elements(v).into_iter().flatten().enumerate() {
                let from = self.eval(item);
                self.flow(format!("{key}#{k}"), from, None, None);
            }
            let from = self.eval(v);
            self.flow(key, from, None, None);
            let s = strip(v);
            let taken = s.get_reference().is_some_and(|r| {
                self.fs
                    .as_ref()
                    .is_some_and(|fs| fs.taken.contains(&format!("v:{}", usr_of(&r))))
            }) || self.is_take(s);
            if taken && let Some(fs) = self.fs.as_mut() {
                fs.q.returns = true;
            }
        }
    }

    pub(super) fn assign(&mut self, l: Entity, r: Entity) {
        let lhs = strip(l);
        if lhs.get_kind() == EntityKind::DeclRefExpr
            && let Some(var) = lhs.get_reference()
        {
            self.record_alias(var, r);
        }
        if lhs
            .get_type()
            .is_some_and(|t| t.get_canonical_type().get_kind() == TypeKind::Record)
            && let Some(obj) = self.object(lhs)
            && let Some(fs) = &self.fs
        {
            self.out.record_writes.push((fs.owner.clone(), obj, None));
        }
        let to = self.lhs(l);
        if !to.is_empty() {
            let mut from = self.eval(r);
            if from.is_empty() && r.get_type().is_some_and(|t| fnish(t, 0)) && is_null_literal(r) {
                from.push(Val::Null);
            }
            for k in to {
                if lhs.get_kind() == EntityKind::MemberRefExpr
                    && let Some(fs) = &self.fs
                    && let Some(obj) = self.field_object(lhs)
                {
                    self.out
                        .stores
                        .push((fs.owner.clone(), obj, k.clone(), from.clone()));
                }
                self.write_value(k, from.clone(), r);
            }
        }
        if self.fs.is_some() {
            self.assign_queue(lhs, r);
        }
    }

    fn assign_queue(&mut self, l: Entity, r: Entity) {
        // a store into a queue: `q[i] = x`, `slot->fn = x` with `slot = &q[i]`

        let target = match l.get_kind() {
            EntityKind::ArraySubscriptExpr => l
                .get_children()
                .first()
                .copied()
                .and_then(|b| self.queue_of(b)),
            EntityKind::MemberRefExpr => {
                let base = l.get_children().into_iter().find(is_expr).map(strip);
                base.and_then(|b| {
                    if b.get_kind() == EntityKind::ArraySubscriptExpr {
                        return b
                            .get_children()
                            .first()
                            .copied()
                            .and_then(|x| self.queue_of(x));
                    }
                    let r = b.get_reference()?;
                    let key = format!("v:{}", usr_of(&r));
                    self.fs.as_ref()?.ptr_of.get(&key).cloned()
                })
            }
            _ => None,
        };
        if let Some((q, t)) = target {
            let params = self.all_params(&[r]);
            self.push_use(q, t, params);
        }
        // `job.fn = fn` on a local struct
        if l.get_kind() == EntityKind::MemberRefExpr
            && let Some(b) = l.get_children().into_iter().find(is_expr).map(strip)
            && b.get_kind() == EntityKind::DeclRefExpr
            && let Some(v) = b.get_reference()
            && v.get_kind() == EntityKind::VarDecl
            && v.get_semantic_parent()
                .is_some_and(|p| is_function(p.get_kind()))
        {
            let params = self.all_params(&[r]);
            if let Some(fs) = self.fs.as_mut() {
                let e = fs.built.entry(format!("v:{}", usr_of(&v))).or_insert(true);
                *e &= params;
            }
        }
        // an element written through a parameter: `*out = q.front()`
        if l.get_kind() == EntityKind::UnaryOperator
            && self.is_take(r)
            && let Some(fs) = self.fs.as_mut()
        {
            fs.q.returns = true;
        }
    }
}
