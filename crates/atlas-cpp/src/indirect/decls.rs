use super::*;
use std::cell::LazyCell;
use std::ops::Deref;

impl Collect<'_> {
    pub(super) fn file_of(&mut self, e: &Entity) -> Option<String> {
        self.file_ref(e).map(str::to_owned)
    }

    /// The repository-relative file an entity is written in (its expansion location). A repository
    /// file counts even when an `-isystem` path reaches it (CMake gives test targets the repository
    /// root that way).
    fn file_ref(&mut self, e: &Entity) -> Option<&str> {
        let file = e.get_location()?.get_expansion_location().file?;
        self.files
            .entry(file.get_id())
            .or_insert_with(|| self.scope.relative(&file.get_path()))
            .as_deref()
    }

    pub(super) fn in_repo(&mut self, e: &Entity) -> bool {
        self.file_ref(e).is_some()
    }

    pub(super) fn decls(&mut self, children: &[Entity]) {
        for &e in children {
            let k = e.get_kind();
            match e.get_location() {
                Some(l) if l.is_in_system_header() && !self.in_repo(&e) => continue,
                None => continue,
                _ => {}
            }
            if is_function(k) {
                self.function(e);
            } else if k == EntityKind::FieldDecl {
                self.field_decl(e);
            } else if matches!(k, EntityKind::TypeAliasDecl | EntityKind::TypedefDecl) {
                if self.in_repo(&e) {
                    self.nttp(&e.get_children());
                }
            } else if k == EntityKind::VarDecl {
                self.global_var(e);
            } else if is_container(k) {
                let open = matches!(
                    k,
                    EntityKind::Namespace | EntityKind::LinkageSpec | EntityKind::UnexposedDecl
                );
                if open || self.in_repo(&e) {
                    self.decls(&e.get_children());
                }
            }
        }
    }

    fn field_decl(&mut self, e: Entity) {
        if !self.in_repo(&e) {
            return;
        }
        let kids = e.get_children();
        self.nttp(&kids);
        // a default member initializer: `std::function<void()> cb = f;`
        if e.get_type().is_some_and(|t| fnish(t, 0))
            && let Some(init) = kids.into_iter().rev().find(is_expr)
        {
            self.fs = None;
            let from = self.eval(init);
            self.flow(format!("v:{}", usr_of(&e)), from, None, None);
        }
    }

    fn global_var(&mut self, e: Entity) {
        if self.in_repo(&e) {
            self.fs = None;
            if e.is_definition()
                && e.get_linkage() == Some(clang::Linkage::External)
                && crate::tables::record_array(e)
                && let Some(t) = crate::tables::table_of(e, &mut |x| self.file_of(x))
            {
                self.out.table_defs.push(t);
            }
            self.var(e, None);
        }
    }

    fn function(&mut self, e: Entity) {
        let Some(file) = self.file_of(&e) else { return };
        if e.get_kind() == EntityKind::FunctionDecl
            && self.scope.is_public(&file)
            && e.get_linkage() == Some(clang::Linkage::External)
        {
            self.out.open_functions.insert(usr_of(&e));
        }
        if !e.is_definition() || e.is_defaulted() {
            return;
        }
        let kids = e.get_children();
        if !kids
            .iter()
            .any(|c| matches!(c.get_kind(), EntityKind::CompoundStmt | EntityKind::TryStmt))
        {
            return;
        }
        let (Some(usr), Some(range)) = (e.get_usr(), e.get_range()) else {
            return;
        };
        let line = range.get_start().get_expansion_location().line;
        let owner = Owner {
            usr: usr.0.clone(),
            file,
            line,
        };
        if (e.get_kind() == EntityKind::Constructor
            || e.get_template_kind() == Some(EntityKind::Constructor))
            && let Some(summary) = thread_constructor(e)
        {
            self.out.constructors.push(summary);
        }
        self.fs = Some(Fs::new(
            owner.clone(),
            origin(e).get_usr().map_or(usr.0, |u| u.0),
        ));
        // a constructor's member initializers: `field(value)`
        self.member_initializers(&kids);
        for k in &kids {
            self.walk(*k);
        }
        if self.fs.as_ref().is_some_and(|fs| fs.has_loop)
            && let Some(period) = Self::timer_in(e)
        {
            self.out.timers.push((owner.clone(), period));
        }
        let fs = self.fs.take().expect("function state");
        let mut q = fs.q;
        if q != Queues::default() {
            dedup(&mut q.push);
            dedup(&mut q.pop);
            dedup(&mut q.notify);
            dedup(&mut q.wait);
            self.out.queues.push((owner, q));
        }
    }

    fn member_initializers(&mut self, kids: &[Entity]) {
        for (i, k) in kids.iter().enumerate() {
            if k.get_kind() == EntityKind::MemberRef
                && let Some(f) = k.get_reference()
                && f.get_kind() == EntityKind::FieldDecl
                && let Some(init) = kids.get(i + 1)
                && self.in_repo(&f)
                && f.get_type().is_some_and(carries)
            {
                let from = self.eval(*init);
                self.flow(format!("v:{}", usr_of(&f)), from, None, None);
            }
        }
    }

    pub(super) fn flow(
        &mut self,
        to: String,
        from: Vec<Val>,
        table: Option<String>,
        virt: Option<(String, usize)>,
    ) {
        let local = self.fs.as_ref().is_some_and(|fs| fs.locals.contains(&to));
        if local || !from.is_empty() || to.contains("|v:") {
            self.out.flows.push(Flow {
                local,
                field_default: false,
                to,
                from,
                table,
                virt,
            });
        }
    }

    pub(super) fn write_value(&mut self, to: String, from: Vec<Val>, rhs: Entity) {
        let rhs = strip(rhs);
        let field_default = rhs.get_kind() == EntityKind::ConditionalOperator
            && self.fs.as_ref().is_some_and(|fs| fs.locals.contains(&to))
            && matches!(rhs.get_children().as_slice(), [test, yes, _]
                if strip(*test).get_kind() == EntityKind::MemberRefExpr
                    && strip(*yes).get_kind() == EntityKind::MemberRefExpr && self.eval(*test) == self.eval(*yes));
        self.flow(to, from, None, None);
        if field_default {
            self.out.flows.last_mut().unwrap().field_default = true;
        }
    }

    /// A variable's initializer into its slot; arrays and aggregates by element and field.
    pub(super) fn var(&mut self, v: Entity, init: Option<Entity>) {
        let Some(t) = v.get_type() else { return };
        // most variables hold nothing callable: their slot is never named
        let key = LazyCell::new(|| format!("v:{}", usr_of(&v)));
        if let Some(fs) = self.fs.as_mut()
            && callable(t)
            && !matches!(
                v.get_storage_class(),
                Some(clang::StorageClass::Static | clang::StorageClass::Extern)
            )
        {
            fs.locals.insert(key.clone());
        }
        let kids = v.get_children();
        self.nttp(&kids);
        let init = init.or_else(|| kids.into_iter().rev().find(is_expr));
        let Some(init) = init else { return };
        let init = strip(init);
        self.record_alias(v, init);
        // locals that are an element of a container or point into a queue
        self.track_container_init(&key, init);
        let array = matches!(
            t.get_canonical_type().get_kind(),
            TypeKind::ConstantArray | TypeKind::IncompleteArray | TypeKind::VariableArray
        );
        let table = array.then(|| v.get_name()).flatten();
        if init.get_kind() == EntityKind::InitListExpr {
            self.init_list(&key, t, init, table.as_deref(), 0);
        } else if carries(t) {
            let mut from = self.eval(init);
            if from.is_empty() && fnish(t, 0) && is_null_literal(init) {
                from.push(Val::Null);
            }
            self.write_value(key.clone(), from, init);
        } else {
            self.track_iterator_init(&key, t, init);
        }
        // A smart pointer made fresh (`std::make_unique<R>()`) holds no unknown object.
        if init.get_kind() != EntityKind::InitListExpr
            && t.get_canonical_type().get_kind() == TypeKind::Record
            && self.fresh(init).is_none()
            && let Some(fs) = &self.fs
        {
            self.out
                .record_writes
                .push((fs.owner.clone(), key.clone(), None));
        }
        self.walk(init);
    }

    // `auto it = m.find(k)` on a container of functions: the iterator reads its slot
    fn track_iterator_init(&mut self, key: &impl Deref<Target = String>, t: Type, init: Entity) {
        if self.fs.is_some()
            && let Some(d) = record_of(t)
            && !self.in_repo(&d)
            && std_name(&d).is_some()
            && init.get_kind() == EntityKind::CallExpr
            && init
                .get_reference()
                .is_some_and(|m| m.get_kind() == EntityKind::Method && !self.in_repo(&m))
        {
            let from = self.eval(init);
            if !from.is_empty() {
                self.fs.as_mut().unwrap().iter_slots.insert(key.to_string());
                self.flow(key.to_string(), from, None, None);
            }
        }
    }

    fn track_container_init(&mut self, key: &impl Deref<Target = String>, init: Entity) {
        if self.fs.as_ref().is_some_and(|f| f.lambda == 0) {
            if let Some(x) = self.elem_container(init) {
                self.fs.as_mut().unwrap().elem_of.insert(key.to_string(), x);
            }
            if self.is_take(init) {
                self.fs.as_mut().unwrap().taken.insert(key.to_string());
            }
            // `&q[i]`, `q + i`
            let into = match init.get_kind() {
                EntityKind::UnaryOperator => init
                    .get_children()
                    .first()
                    .map(|c| strip(*c))
                    .filter(|sub| sub.get_kind() == EntityKind::ArraySubscriptExpr)
                    .and_then(|sub| sub.get_children().first().copied()),
                EntityKind::BinaryOperator if binop(&init).as_deref() == Some("+") => {
                    init.get_children().first().copied()
                }
                _ => None,
            };
            if let Some(base) = into
                && let Some(qt) = self.queue_of(base)
            {
                self.fs.as_mut().unwrap().ptr_of.insert(key.to_string(), qt);
            }
        }
    }

    /// A repository class template's arguments for its non-type parameters, as written
    /// (`ManagedPtr<W, Owner, &Owner::Release>`): a member function into `nttp_pmf:`, a function
    /// into `nttp_fn:`.
    pub(super) fn nttp(&mut self, kids: &[Entity]) {
        for name in kids
            .iter()
            .filter(|k| k.get_kind() == EntityKind::TemplateRef)
        {
            let Some(tpl) = name
                .get_reference()
                .map(|t| t.get_definition().unwrap_or(t))
            else {
                continue;
            };
            if tpl.get_kind() != EntityKind::ClassTemplate || !self.in_repo(&tpl) {
                continue;
            }
            let params: Vec<Entity> = tpl
                .get_children()
                .into_iter()
                .filter(|p| {
                    matches!(
                        p.get_kind(),
                        EntityKind::TemplateTypeParameter
                            | EntityKind::NonTypeTemplateParameter
                            | EntityKind::TemplateTemplateParameter
                    )
                })
                .collect();
            if !params
                .iter()
                .any(|p| p.get_kind() == EntityKind::NonTypeTemplateParameter)
            {
                continue;
            }
            let Some(spans) = template_args(name) else {
                continue;
            };
            let file = name
                .get_range()
                .map(|r| r.get_end().get_file_location().file);
            for k in kids.iter().copied().filter(is_expr) {
                let Some(r) = k.get_range() else { continue };
                let (a, b) = (
                    r.get_start().get_file_location(),
                    r.get_end().get_file_location(),
                );
                let Some(p) = spans
                    .iter()
                    .position(|&(s, e)| s <= a.offset && b.offset <= e)
                    .filter(|_| Some(a.file) == file)
                    .and_then(|i| params.get(i))
                    .filter(|p| p.get_kind() == EntityKind::NonTypeTemplateParameter)
                else {
                    continue;
                };
                let mut f = strip(k);
                if f.get_kind() == EntityKind::UnaryOperator
                    && let Some(x) = f.get_children().into_iter().find(is_expr)
                {
                    f = strip(x);
                }
                let Some(f) = f.get_reference().filter(|f| is_function(f.get_kind())) else {
                    continue;
                };
                let pmf = f.get_kind() == EntityKind::Method && !f.is_static_method();
                let slot = if pmf { "nttp_pmf" } else { "nttp_fn" };
                let dynamic = pmf && f.is_virtual_method();
                let Some(v) = self.fn_val(f, dynamic) else {
                    continue;
                };
                self.flow(format!("{slot}:{}", usr_of(p)), vec![v], None, None);
            }
        }
    }

    /// An initializer list into the slot `key` of type `t`: an array's elements into it, an
    /// aggregate's by field.
    pub(super) fn init_list(
        &mut self,
        key: &str,
        t: Type,
        list: Entity,
        table: Option<&str>,
        depth: u8,
    ) {
        if depth > 6 {
            return;
        }
        let c = t.get_canonical_type();
        if numbers(c) {
            return;
        }
        let kids: Vec<Entity> = list.get_children().into_iter().filter(is_expr).collect();
        match c.get_kind() {
            TypeKind::ConstantArray | TypeKind::IncompleteArray | TypeKind::VariableArray => {
                let Some(et) = c.get_element_type() else {
                    return;
                };
                for k in kids {
                    let k = strip(k);
                    if k.get_kind() == EntityKind::InitListExpr {
                        self.init_list(key, et, k, table, depth + 1);
                    } else if fnish(et, 0) {
                        let from = self.eval(k);
                        self.flow(key.to_string(), from, table.map(str::to_string), None);
                    }
                }
            }
            TypeKind::Record => {
                let Some(d) = c.get_declaration() else { return };
                if !self.in_repo(&d) {
                    // a standard container or wrapper: what it holds
                    self.init_callable(key, t, kids, table);
                    return;
                }
                let members = d.get_definition().unwrap_or(d).get_children();
                if members.iter().any(|x| {
                    x.get_kind() == EntityKind::Constructor
                        || x.get_template_kind() == Some(EntityKind::Constructor)
                }) {
                    // Brace-initializing a class with constructors (e.g. `Defer d{[&] { … }};`
                    // inside a function template) calls a constructor, not aggregate fields.
                    self.init_constructor(list, &members, kids);
                    return;
                }
                self.init_fields(key, members, kids, table, depth);
            }
            _ => self.init_callable(key, t, kids, table),
        }
    }

    fn init_callable(&mut self, key: &str, t: Type, kids: Vec<Entity>, table: Option<&str>) {
        if fnish(t, 0) {
            let mut from = Vec::new();
            for k in kids {
                from.extend(self.eval(k));
            }
            self.flow(key.to_string(), from, table.map(str::to_string), None);
        }
    }

    fn init_constructor<'tu>(
        &mut self,
        list: Entity<'tu>,
        members: &[Entity<'tu>],
        kids: Vec<Entity<'tu>>,
    ) {
        if let Some(ctor) = members.iter().copied().find(|x| {
            x.get_kind() == EntityKind::Constructor
                && !x.is_copy_constructor()
                && !x.is_move_constructor()
                && x.get_arguments().is_some_and(|p| p.len() == kids.len())
        }) {
            let call = NamedCall {
                c: list,
                r: ctor,
                o: origin(ctor),
                kind: EntityKind::Constructor,
                name: ctor.get_name().unwrap_or_default(),
                obj: None,
                args: kids,
                at: at_of(&list),
            };
            self.repo_call(&call, self.fs.as_ref().map(|f| f.owner.clone()));
        }
    }

    fn init_fields(
        &mut self,
        key: &str,
        members: Vec<Entity>,
        kids: Vec<Entity>,
        table: Option<&str>,
        depth: u8,
    ) {
        let fields: Vec<Entity> = members
            .into_iter()
            .filter(|f| f.get_kind() == EntityKind::FieldDecl)
            .collect();
        for (i, k) in kids.into_iter().enumerate() {
            // `.name = value` in C
            let toks = tokens(&k);
            let field = if toks.first().map(String::as_str) == Some(".") {
                toks.get(1)
                    .and_then(|n| fields.iter().find(|f| f.get_name().as_ref() == Some(n)))
            } else {
                fields.get(i)
            };
            let Some(f) = field.copied() else { continue };
            let Some(ft) = f.get_type() else { continue };
            let fkey = format!("v:{}", usr_of(&f));
            let k = strip(k);
            let k = if k.get_kind() == EntityKind::UnexposedExpr {
                // a designated initializer: its value is the last child
                k.get_children()
                    .into_iter()
                    .rev()
                    .find(is_expr)
                    .map_or(k, strip)
            } else {
                k
            };
            if k.get_kind() == EntityKind::InitListExpr {
                let nested = if ft.get_canonical_type().get_kind() == TypeKind::Record {
                    format!("{key}|{}", usr_of(&f))
                } else {
                    fkey
                };
                self.init_list(&nested, ft, k, table, depth + 1);
            } else if fnish(ft, 0) {
                let from = if is_null_literal(k) {
                    vec![Val::Null]
                } else {
                    self.eval(k)
                };
                if table.is_none() {
                    self.flow(format!("{key}|{fkey}"), from.clone(), None, None);
                }
                self.flow(fkey, from, table.map(str::to_string), None);
            }
        }
    }
}

/// A number, an enumerator, or an array of them at every level: what no element of a table of
/// functions or objects is.
fn numbers(t: Type) -> bool {
    let t = t.get_canonical_type();
    match t.get_kind() {
        TypeKind::ConstantArray | TypeKind::IncompleteArray | TypeKind::VariableArray => {
            t.get_element_type().is_some_and(numbers)
        }
        TypeKind::Float | TypeKind::Double | TypeKind::LongDouble | TypeKind::Enum => true,
        _ => t.is_integer(),
    }
}
