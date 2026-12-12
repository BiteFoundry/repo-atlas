use super::*;

impl Collect<'_> {
    /// The container a value is named after: a variable, a field, a function returning it.
    pub(super) fn container_name(&mut self, e: Entity) -> Option<String> {
        let e = strip(e);
        match e.get_kind() {
            EntityKind::DeclRefExpr | EntityKind::MemberRefExpr => {
                let r = e.get_reference()?;
                match r.get_kind() {
                    EntityKind::VarDecl | EntityKind::ParmDecl => r.get_name(),
                    EntityKind::FieldDecl => Some(field_name(&r)),
                    _ => None,
                }
            }
            EntityKind::CallExpr => {
                let r = e.get_reference()?;
                let o = origin(r);
                (is_function(r.get_kind()) && self.in_repo(&o))
                    .then(|| o.get_name())
                    .flatten()
            }
            _ => None,
        }
    }

    /// The container whose element an expression reads (`via` rule 2).
    pub(super) fn elem_container(&mut self, e: Entity) -> Option<String> {
        let e = strip(e);
        match e.get_kind() {
            EntityKind::ArraySubscriptExpr => self.container_name(*e.get_children().first()?),
            EntityKind::CallExpr => {
                let r = e.get_reference()?;
                let name = r.get_name()?;
                if self.in_repo(&origin(r)) || !ELEM.contains(&name.as_str()) {
                    return None;
                }
                let (obj, _) = call_parts(&e);
                let obj = obj?;
                self.container_name(obj)
                    .or_else(|| self.elem_container(obj))
            }
            EntityKind::DeclRefExpr => {
                let r = e.get_reference()?;
                let key = format!("v:{}", usr_of(&r));
                self.fs.as_ref()?.elem_of.get(&key).cloned()
            }
            EntityKind::MemberRefExpr => {
                self.elem_container(e.get_children().into_iter().find(is_expr)?)
            }
            EntityKind::UnaryOperator => {
                self.elem_container(e.get_children().into_iter().find(is_expr)?)
            }
            EntityKind::BinaryOperator => self.elem_container(*e.get_children().get(1)?),
            _ => None,
        }
    }

    /// Whether an expression takes an element from a queue; the take is kept as a pop.
    pub(super) fn is_take(&mut self, e: Entity) -> bool {
        let e = strip(e);
        let taken = match e.get_kind() {
            EntityKind::ArraySubscriptExpr => e
                .get_children()
                .first()
                .copied()
                .and_then(|b| self.queue_of(b)),
            EntityKind::CallExpr => {
                let Some(name) = callee_name(&e) else {
                    return false;
                };
                if PASS.contains(&name.as_str()) {
                    // `std::move(q.front())`
                    let last = e.get_children().into_iter().rev().find(is_expr);
                    return last.is_some_and(|a| a != e && self.is_take(a));
                }
                let name = dependent_member(&e).map_or(name, |(n, _, _)| n);
                if !POP.contains(&name.as_str()) && name != "operator[]" {
                    return false;
                }
                let obj = call_parts(&e)
                    .0
                    .or_else(|| dependent_member(&e).map(|(_, o, _)| o));
                obj.and_then(|o| self.queue_of(o))
            }
            EntityKind::MemberRefExpr => {
                return e
                    .get_children()
                    .into_iter()
                    .find(is_expr)
                    .is_some_and(|b| self.is_take(b));
            }
            _ => None,
        };
        let Some((q, t)) = taken else { return false };
        if let Some(fs) = self.fs.as_mut() {
            fs.q.pop.push(QueueUse {
                q,
                t,
                params: false,
            });
        }
        true
    }

    /// A queue: a container or array field or a global variable, with its element type.
    pub(super) fn queue_of(&mut self, e: Entity) -> Option<(String, Option<String>)> {
        let e = strip(e);
        let r = e.get_reference()?;
        let global = match r.get_kind() {
            EntityKind::FieldDecl => true,
            EntityKind::VarDecl => r
                .get_semantic_parent()
                .is_none_or(|p| !is_function(p.get_kind())),
            _ => false,
        };
        if !global || !self.in_repo(&r) {
            return None;
        }
        let t = r.get_type()?;
        let c = t.get_canonical_type();
        let queue = match c.get_kind() {
            TypeKind::ConstantArray | TypeKind::IncompleteArray | TypeKind::Pointer => true,
            _ => {
                std_class(t).is_some_and(|n| CONTAINERS.contains(&n.as_str()))
                    || t.get_display_name().starts_with("std::")
            }
        };
        queue.then(|| (format!("v:{}", usr_of(&r)), element_type(t)))
    }

    /// Whether every expression is a parameter of the function being read.
    pub(super) fn all_params(&self, es: &[Entity]) -> bool {
        !es.is_empty()
            && es.iter().all(|a| {
                let mut a = strip(*a);
                // through `std::move`
                for _ in 0..3 {
                    if a.get_kind() == EntityKind::CallExpr {
                        let kids = a.get_children();
                        let pass = callee_name(&a).is_some_and(|n| PASS.contains(&n.as_str()));
                        if pass && let Some(x) = kids.last() {
                            a = strip(*x);
                            continue;
                        }
                    }
                    break;
                }
                a.get_kind() == EntityKind::ThisExpr
                    || a.get_reference().is_some_and(|r| {
                        r.get_kind() == EntityKind::ParmDecl
                            || r.get_kind() == EntityKind::VarDecl
                                && self.fs.as_ref().is_some_and(|fs| {
                                    fs.built.get(&format!("v:{}", usr_of(&r))) == Some(&true)
                                })
                    })
            })
    }

    pub(super) fn push_use(&mut self, q: String, t: Option<String>, params: bool) {
        let Some(fs) = self.fs.as_mut() else { return };
        // one function putting both parameters and other values does not only pass them on
        if let Some(u) = fs.q.push.iter_mut().find(|u| u.q == q) {
            u.params &= params;
            return;
        }
        fs.q.push.push(QueueUse { q, t, params });
    }

    pub(super) fn cv_op(&mut self, name: &str, obj: Entity) {
        let Some((key, own)) = self.place(obj) else {
            return;
        };
        let Some(fs) = self.fs.as_mut() else { return };
        match name {
            "notify_one" | "notify_all" => fs.q.notify.push(Cv { key, own }),
            "wait" | "wait_for" | "wait_until" => fs.q.wait.push(Cv { key, own }),
            _ => {}
        }
    }

    /// A standard container's method: a store, a queue's put or take, a thread started in it.
    pub(super) fn container_op(
        &mut self,
        owner: Option<Owner>,
        name: &str,
        obj: Entity,
        args: &[Entity],
        c: &Entity,
    ) {
        if PUSH.contains(&name) {
            let ot = obj.get_type();
            let elem = ot
                .and_then(|t| {
                    let t = record_of(t)?.get_type()?;
                    t.get_template_argument_types()
                })
                .and_then(|a| a.into_iter().next().flatten());
            self.push_values(obj, args);
            // a container of threads: `pool.emplace_back(f)`
            if name.starts_with("emplace")
                && elem
                    .and_then(std_class)
                    .is_some_and(|n| n == "thread" || n == "jthread")
                && let Some(a) = args.first()
            {
                if let Some(owner) = owner {
                    self.spawn(owner, *a, &args[1..], SiteKind::Spawn, c, None);
                }
                return;
            }
            // an element of a repository class: `{name, fn}` by field, `emplace(a, b)` into its
            // constructor's parameters or, without one, its fields
            if let Some(et) = elem
                && let Some(d) = et.get_canonical_type().get_declaration()
                && self.in_repo(&d)
            {
                for a in args {
                    let a = strip(*a);
                    if a.get_kind() == EntityKind::InitListExpr {
                        self.init_list("", et, a, None, 0);
                    }
                }
                if name == "emplace_back" {
                    self.possible_spawn(owner.as_ref(), args, c, origin(d));
                }
                if name.starts_with("emplace") {
                    self.emplace(d, args);
                }
            }
            if let Some((q, t)) = self.queue_of(obj) {
                let params = self.all_params(args);
                self.push_use(q, t, params);
            }
            return;
        }

        if POP.contains(&name)
            && let Some((q, t)) = self.queue_of(obj)
            && let Some(fs) = self.fs.as_mut()
        {
            fs.q.pop.push(QueueUse {
                q,
                t,
                params: false,
            });
        }
    }

    fn push_values(&mut self, obj: Entity, args: &[Entity]) {
        let to = self.lhs(obj);
        if !to.is_empty() {
            let mut from = Vec::new();
            for a in args {
                from.extend(self.eval(*a));
            }
            for k in to {
                self.flow(k, from.clone(), None, None);
            }
        }
    }

    fn emplace(&mut self, d: Entity, args: &[Entity]) {
        let ctor = d.get_children().into_iter().find(|k| {
            k.get_kind() == EntityKind::Constructor
                && k.get_arguments().is_some_and(|p| p.len() == args.len())
        });
        if let Some(ctor) = ctor
            && let Some(u) = ctor.get_usr()
        {
            for (i, a) in args.iter().enumerate() {
                let from = self.eval(*a);
                self.flow(format!("p:{}#{i}", u.0), from, None, None);
            }
        } else {
            let fields: Vec<Entity> = d
                .get_children()
                .into_iter()
                .filter(|f| f.get_kind() == EntityKind::FieldDecl)
                .collect();
            for (a, f) in args.iter().zip(fields) {
                if f.get_type().is_some_and(|t| fnish(t, 0)) {
                    let from = self.eval(*a);
                    self.flow(format!("v:{}", usr_of(&f)), from, None, None);
                }
            }
        }
    }
}
