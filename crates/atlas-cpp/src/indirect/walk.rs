use super::*;
use crate::parse::{childless, first_child};
use std::cell::LazyCell;

impl Collect<'_> {
    pub(super) fn walk(&mut self, e: Entity) {
        self.walk_node(e, &mut Vec::new());
    }

    /// One node, then what is under it. `buf` ends with the children of the nodes being read,
    /// the innermost's last: a node adds its own and takes them off again.
    fn walk_node<'tu>(&mut self, e: Entity<'tu>, buf: &mut Vec<Entity<'tu>>) {
        let kind = e.get_kind();
        let base = buf.len();
        match kind {
            k if childless(k) => {}
            EntityKind::LambdaExpr => self.walk_lambda(e, buf),
            EntityKind::VarDecl => self.var(e, None),
            EntityKind::CallExpr => self.walk_call(e, buf),
            EntityKind::ForRangeStmt => self.walk_range(e, buf),
            EntityKind::UnexposedDecl
            | EntityKind::ReturnStmt
            | EntityKind::TypeAliasDecl
            | EntityKind::TypedefDecl
            | EntityKind::ParmDecl
            | EntityKind::BinaryOperator => {
                push_children(e, buf);
                let kids = &buf[base..];
                match kind {
                    EntityKind::UnexposedDecl => self.structured_binding(kids),
                    EntityKind::ReturnStmt => self.return_value(kids),
                    EntityKind::BinaryOperator => {
                        if let [l, r, ..] = *kids
                            && binop_kids(&e, kids).as_deref() == Some("=")
                        {
                            self.assign(l, r);
                        }
                    }
                    _ => self.nttp(kids),
                }
                self.walk_children(base, base, buf);
            }
            _ => self.visit_children(e, kind, buf),
        }
    }

    fn walk_lambda<'tu>(&mut self, e: Entity<'tu>, buf: &mut Vec<Entity<'tu>>) {
        if let Some(fs) = self.fs.as_mut() {
            fs.lambda += 1;
        }
        self.visit_children(e, EntityKind::LambdaExpr, buf);
        if let Some(fs) = self.fs.as_mut() {
            fs.lambda -= 1;
        }
    }

    /// Walks the nodes of `buf` from `from` on, then takes off those from `base` on.
    fn walk_children<'tu>(&mut self, from: usize, base: usize, buf: &mut Vec<Entity<'tu>>) {
        for i in from..buf.len() {
            let c = buf[i];
            self.walk_node(c, buf);
        }
        buf.truncate(base);
    }

    fn visit_children<'tu>(
        &mut self,
        e: Entity<'tu>,
        kind: EntityKind,
        buf: &mut Vec<Entity<'tu>>,
    ) {
        match kind {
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
            self.walk_node(c, buf);
            EntityVisitResult::Continue
        });
    }

    fn walk_call<'tu>(&mut self, e: Entity<'tu>, buf: &mut Vec<Entity<'tu>>) {
        self.call(e);
        let base = buf.len();
        push_children(e, buf);
        let kids = &buf[base..];
        self.nttp(kids);
        // the function called by its name is not one whose address is taken
        let named = kids.first().copied().map(strip).is_some_and(|first| {
            first.get_kind() == EntityKind::DeclRefExpr
                && first.get_reference().is_some_and(|r| {
                    r.get_kind() == EntityKind::FunctionDecl && Some(r) == e.get_reference()
                })
        });
        self.walk_children(base + usize::from(named), base, buf);
    }

    fn walk_range<'tu>(&mut self, e: Entity<'tu>, buf: &mut Vec<Entity<'tu>>) {
        let base = buf.len();
        push_children(e, buf);
        let mut from = base;
        if let [v, range, ..] = buf[base..]
            && v.get_kind() == EntityKind::VarDecl
        {
            let key = LazyCell::new(|| format!("v:{}", usr_of(&v)));
            if v.get_type().is_some_and(|t| fnish(t, 0)) {
                let from = self.eval(range);
                self.flow(key.clone(), from, None, None);
            }
            if let Some(x) = self.container_name(range)
                && let Some(fs) = self.fs.as_mut()
            {
                fs.elem_of.insert(key.clone(), x);
            }
            from += 1;
        }
        self.walk_children(from, base, buf);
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
                    .filter(|fs| !fs.taken.is_empty())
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
            EntityKind::ArraySubscriptExpr => first_child(&l).and_then(|b| self.queue_of(b)),
            EntityKind::MemberRefExpr => {
                let base = l.get_children().into_iter().find(is_expr).map(strip);
                base.and_then(|b| {
                    if b.get_kind() == EntityKind::ArraySubscriptExpr {
                        return first_child(&b).and_then(|x| self.queue_of(x));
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

fn push_children<'tu>(e: Entity<'tu>, buf: &mut Vec<Entity<'tu>>) {
    e.visit_children(|c, _| {
        buf.push(c);
        EntityVisitResult::Continue
    });
}
