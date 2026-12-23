use super::{
    Collect, Origin, Slot, THIS,
    collect::{Shape, children, named, unwrap_implicit, usr},
    facts::Flow,
};
use crate::indirect::{binop, call_parts, std_class, tokens};
use crate::parse::{Receiver, origin};
use clang::{
    Accessibility, Entity, EntityKind as E, EntityVisitResult as Visit, StorageClass, Type,
    TypeKind as T,
};

fn address_of(e: Entity) -> Option<Entity> {
    let e = match e.get_kind() {
        E::UnexposedExpr | E::ParenExpr => return address_of(children(e).next()?),
        E::UnaryOperator if tokens(&e).first().is_some_and(|t| t == "&") => e,
        _ => return None,
    };
    children(e).next()
}

impl<'tu> Collect<'_, 'tu> {
    pub(crate) fn variable(&mut self, var: Entity<'tu>, owner: Entity<'tu>) {
        if var.get_kind() == E::VarDecl
            && !crate::parse::is_function(owner.get_kind())
            && var.is_definition()
        {
            self.maker(var, "");
            var.visit_children(|e, _| {
                self.maker(e, "");
                if e.get_kind() == E::InitListExpr {
                    self.initialize(e, owner);
                }
                Visit::Recurse
            });
            self.initializers(var, false);
        }
        // No constructor shows a default member initializer; it counts at namespace scope.
        if var.get_kind() == E::FieldDecl {
            var.visit_children(|e, _| {
                self.maker(e, "");
                Visit::Recurse
            });
        }
        self.declare(var, children(var).last(), owner);
    }

    // Functions a namespace-scope initializer calls: a lambda's body only where it is called
    // (`[] { Register(); }()`).
    fn initializers(&mut self, e: Entity<'tu>, invoked: bool) {
        for c in e.get_children() {
            match c.get_kind() {
                E::LambdaExpr if !invoked => {}
                E::CallExpr => {
                    let r = c.get_reference();
                    let lambda = r.is_some_and(|r| {
                        r.get_name().as_deref() == Some("operator()")
                            && r.get_semantic_parent().is_some_and(|p| p.is_anonymous())
                    });
                    if !lambda
                        && let Some(u) = r
                            .filter(|r| crate::parse::is_function(r.get_kind()))
                            .and_then(|r| usr(origin(r)))
                    {
                        self.facts.init_calls.insert(u);
                    }
                    self.initializers(c, lambda);
                }
                E::UnexposedExpr | E::ParenExpr => self.initializers(c, invoked),
                _ => self.initializers(c, false),
            }
        }
    }

    /// `__attribute__((constructor))` runs a function before `main`.
    pub(crate) fn constructor(&mut self, f: Entity<'tu>) {
        if f.get_children().iter().any(|a| {
            a.get_kind() == E::UnexposedAttr
                && tokens(a).first().is_some_and(|t| t == "constructor")
        }) && let Some(u) = usr(origin(f))
        {
            self.facts.init_calls.insert(u);
        }
    }

    // `Holder{new A, …}`: an aggregate's bases, then its fields, in order.
    fn initialize(&mut self, list: Entity<'tu>, owner: Entity<'tu>) {
        let class = list
            .get_type()
            .filter(|t| std_class(*t).is_none())
            .and_then(|t| t.get_canonical_type().get_declaration());
        if let Some(class) = class {
            self.members(class, &children(list).collect::<Vec<_>>(), owner);
        }
    }

    fn members(&mut self, class: Entity<'tu>, values: &[Entity<'tu>], owner: Entity<'tu>) {
        let members = class.get_definition().unwrap_or(class).get_children();
        let members = members
            .into_iter()
            .filter(|m| matches!(m.get_kind(), E::BaseSpecifier | E::FieldDecl));
        for (m, &value) in members.zip(values) {
            if let Some(to @ Slot::Field(_)) = Self::slot(m)
                && m.get_type()
                    .and_then(|t| self.typed(t))
                    .is_some_and(|(s, _)| s != Shape::Value)
            {
                self.flow(to, value, owner);
            }
        }
    }

    // `var` initialized with `init`. Typing `var` also relates a held instantiation
    // (`Tagged<int> tagged;`) to its template's bases.
    fn declare(&mut self, var: Entity<'tu>, init: Option<Entity<'tu>>, owner: Entity<'tu>) {
        if let Some((shape, _)) = var.get_type().and_then(|t| self.typed(t))
            && shape != Shape::Value
            && let Some(to) = Self::slot(var)
        {
            if var.get_storage_class() == Some(StorageClass::Static)
                && let Slot::Local(u) = &to
            {
                self.facts.static_locals.insert(u.clone());
            }
            if let Some(init) = init {
                let reference = var.get_type().is_some_and(|t| {
                    let t = t.get_canonical_type();
                    t.get_kind() == T::LValueReference
                        && t.get_pointee_type()
                            .is_some_and(|p| !p.is_const_qualified())
                });
                // `Base*& r = p` and `Base** pp = &p` write `p` through `r` and `*pp`.
                let target = if reference {
                    Some(init)
                } else {
                    address_of(init)
                };
                if let Some(target) = target {
                    self.alias(to.clone(), target, owner);
                }
                self.flow(to, init, owner);
            }
        }
    }

    // What is written through `alias` reaches the slot `target` names.
    fn alias(&mut self, alias: Slot, target: Entity<'tu>, owner: Entity<'tu>) {
        if let Some(slot) = self.write_slot(target, owner) {
            self.facts.flows.push(Flow(slot, Origin::Slot(alias)));
        }
    }

    fn store(&mut self, target: Entity<'tu>, value: Entity<'tu>, owner: Entity<'tu>) {
        if let Some(to) = self.write_slot(target, owner) {
            self.flow(to, value, owner);
        }
    }

    fn flow(&mut self, to: Slot, from: Entity<'tu>, owner: Entity<'tu>) {
        let from = self.expr(from, owner);
        self.facts.flows.push(Flow(to, from));
    }

    fn expr(&mut self, e: Entity<'tu>, owner: Entity<'tu>) -> Origin {
        let inner = |this: &mut Self| {
            children(e)
                .next()
                .map_or(Origin::Top, |c| this.expr(c, owner))
        };
        match e.get_kind() {
            E::UnexposedExpr
            | E::ParenExpr
            | E::StaticCastExpr
            | E::ConstCastExpr
            | E::ArraySubscriptExpr => inner(self),
            E::UnaryOperator if tokens(&e).first().is_some_and(|s| s == "&" || s == "*") => {
                inner(self)
            }
            E::NullPtrLiteralExpr => Origin::Empty,
            // The elements: `std::vector<Base*>{new A, new B}`, `Base* p{q}`.
            E::InitListExpr => {
                // every element is read, also after one that may hold anything: reading a call
                // or a cast records facts of its own
                let elements: Vec<_> = children(e).map(|c| self.expr(c, owner)).collect();
                Origin::any(elements)
            }
            E::ConditionalOperator => self.conditional_value(e, owner),
            E::DynamicCastExpr => match e.get_type().and_then(|t| self.typed(t)) {
                Some((_, class)) => Origin::Cast(Box::new(inner(self)), class),
                None => Origin::Top,
            },
            E::ThisExpr => Self::this(owner).map_or(Origin::Top, Origin::Slot),
            E::DeclRefExpr | E::MemberRefExpr => {
                e.get_reference().map_or(Origin::Top, |d| self.declared(d))
            }
            E::NewExpr => self.new_value(e),
            // libclang exposes CXXConstructExpr (including direct initialization) as CallExpr.
            E::CallExpr => self.call_value(e, owner),
            _ => Origin::Top,
        }
    }

    fn conditional_value(&mut self, e: Entity<'tu>, owner: Entity<'tu>) -> Origin {
        match children(e).collect::<Vec<_>>().as_slice() {
            &[_, a, b] => Origin::any([self.expr(a, owner), self.expr(b, owner)]),
            _ => Origin::Top,
        }
    }

    fn new_value(&mut self, e: Entity<'tu>) -> Origin {
        match e.get_type().and_then(|t| self.typed(t)) {
            Some((Shape::Handle, class)) => Origin::Concrete(class),
            Some((Shape::Elements, _)) => Origin::Empty,
            // `new Iter<Mode>` in a template: the class template its instantiations share.
            None => e
                .get_type()
                .and_then(|t| t.get_pointee_type()?.get_declaration())
                .filter(|d| d.get_kind() == E::ClassTemplate)
                .and_then(|d| self.class(d))
                .map_or(Origin::Top, Origin::Concrete),
            _ => Origin::Top,
        }
    }

    // What a declaration holds: its own class, or what its slot receives (anything for a public
    // field code outside may write).
    fn declared(&mut self, d: Entity<'tu>) -> Origin {
        match d.get_type().and_then(|t| self.typed(t)) {
            Some((Shape::Value, class)) => Origin::Concrete(class),
            Some(_)
                if d.get_kind() == E::FieldDecl
                    && self.public_api(d)
                    && d.get_accessibility() != Some(Accessibility::Private) =>
            {
                Origin::Top
            }
            Some(_) => Self::slot(d).map_or(Origin::Top, Origin::Slot),
            None => Origin::Top,
        }
    }

    /// The receiver a variable, formal or field (`std::unique_ptr<Base> p`) destroys at its end.
    pub(crate) fn held(&mut self, d: Entity<'tu>) -> Option<Receiver> {
        let (_, class) = d.get_type().and_then(|t| self.typed(t))?;
        Some(Receiver {
            origin: self.declared(d),
            recv_class: Some(class),
        })
    }

    fn call_value(&mut self, e: Entity<'tu>, owner: Entity<'tu>) -> Origin {
        let Some(r) = e.get_reference() else {
            return Origin::Top;
        };
        let Some(ty) = e.get_type() else {
            return Origin::Top;
        };
        if let Some(name) = self.names.std_name(r).map(str::to_owned) {
            return self.std_value(e, owner, r, ty, &name);
        }
        if let Some((Shape::Value, class)) = r.get_result_type().and_then(|t| self.typed(t)) {
            return Origin::Concrete(class);
        }
        let Some(usr) = usr(origin(r)) else {
            return Origin::Top;
        };
        // The call's own type bounds a summary shared by instantiations (`Make<Leaf>()`).
        let class = self.typed(ty).map(|(_, c)| c);
        Origin::Ret {
            usr,
            dynamic: e.is_dynamic_call() && r.is_virtual_method(),
            class: class.filter(|c| self.closed.contains(c)),
        }
    }

    fn std_value(
        &mut self,
        e: Entity<'tu>,
        owner: Entity<'tu>,
        r: Entity<'tu>,
        ty: Type<'tu>,
        name: &str,
    ) -> Origin {
        let (obj, mut args) = call_parts(&e);
        // A defaulted argument is not written at the call: `vector`'s allocator.
        args.retain(|a| a.get_range().is_some());
        match name {
            "make_unique" | "make_shared" | "allocate_shared" => self
                .typed(ty)
                .map_or(Origin::Top, |(_, class)| Origin::Concrete(class)),
            "move"
            | "forward"
            | "exchange"
            | "static_pointer_cast"
            | "const_pointer_cast"
            | "reinterpret_pointer_cast" => args
                .first()
                .map_or(Origin::Top, |&arg| self.expr(arg, owner)),
            "dynamic_pointer_cast" => match (args.first(), self.typed(ty)) {
                (Some(&arg), Some((_, class))) => {
                    Origin::Cast(Box::new(self.expr(arg, owner)), class)
                }
                _ => Origin::Top,
            },
            "operator[]" | "operator*" | "operator->" | "get" | "data" | "lock" | "release" => {
                obj.map_or(Origin::Top, |obj| self.expr(obj, owner))
            }
            _ if r.get_kind() == E::Constructor && self.typed(ty).is_some() => {
                match args.as_slice() {
                    [] => Origin::Empty,
                    [arg] => self.expr(*arg, owner),
                    _ => Origin::Top,
                }
            }
            _ => Origin::Top,
        }
    }

    pub(crate) fn receiver(
        &mut self,
        c: Entity<'tu>,
        method: Entity<'tu>,
        owner: Entity<'tu>,
    ) -> Option<Receiver> {
        self.class(method.get_semantic_parent()?)?;
        let obj = if c.get_kind() == E::DeleteExpr {
            children(c).next()
        } else {
            call_parts(&c).0
        };
        let (origin, recv_class) = if let Some(obj) = obj.map(unwrap_implicit) {
            (
                self.expr(obj, owner),
                obj.get_type().and_then(|t| self.typed(t)).map(|(_, c)| c),
            )
        } else {
            (
                Origin::Slot(Self::this(owner)?),
                self.class(owner.get_semantic_parent()?),
            )
        };
        Some(Receiver { origin, recv_class })
    }

    /// A declaration without a body (`virtual void f(Dep*) = 0;`): what callers outside may pass.
    pub(crate) fn declaration(&mut self, f: Entity<'tu>) {
        if let Some(u) = usr(origin(f)) {
            self.open(f, &u);
        }
    }

    fn open(&mut self, f: Entity<'tu>, u: &str) {
        if !(self.called_outside(f)
            || (f.get_kind() == E::FunctionDecl && f.get_mangled_name() == f.get_name()))
        {
            return;
        }
        for (i, p) in f
            .get_arguments()
            .unwrap_or_default()
            .into_iter()
            .enumerate()
        {
            if p.get_type()
                .and_then(|t| self.typed(t))
                .is_some_and(|(s, _)| s != Shape::Value)
            {
                self.facts
                    .flows
                    .push(Flow(Slot::Param(u.to_owned(), i), Origin::OpenEntry));
            }
        }
        // Code outside derives only from an exported class: `this` in a virtual method of
        // another is an object of it or of a repository subclass (`Origins::value`).
        if !f.is_virtual_method() || f.get_semantic_parent().is_some_and(|c| self.exported(c)) {
            self.facts
                .flows
                .push(Flow(Slot::Param(u.to_owned(), THIS), Origin::OpenEntry));
        }
    }

    // `Handle* out`: the callee may store a handle through it.
    fn written(&mut self, t: Type<'tu>) -> bool {
        t.get_kind() == T::Pointer
            && t.get_pointee_type()
                .and_then(|p| self.typed(p))
                .is_some_and(|(s, _)| s == Shape::Handle)
    }

    pub(crate) fn function(&mut self, f: Entity<'tu>) {
        let Some(u) = usr(origin(f)) else { return };
        self.open(f, &u);
        let params = f.get_arguments().unwrap_or_default();
        for (i, p) in params.into_iter().enumerate() {
            // A formal the body never names: the call stores nothing through it.
            if p.get_type()
                .is_some_and(|t| self.written(t.get_canonical_type()))
                && !named(f, p)
            {
                self.facts
                    .flows
                    .push(Flow(Slot::Written(u.clone(), i), Origin::Empty));
            }
        }
        let ret = f
            .get_result_type()
            .and_then(|t| self.typed(t))
            .is_some_and(|(s, _)| s != Shape::Value);
        let kids = f.get_children();
        for pair in kids.windows(2) {
            if pair[0].get_kind() == E::MemberRef
                && let Some(field) = pair[0].get_reference()
                && let Some(to @ Slot::Field(_)) = Self::slot(field)
                && field
                    .get_type()
                    .and_then(|t| self.typed(t))
                    .is_some_and(|(s, _)| s != Shape::Value)
                && pair[1].is_expression()
            {
                self.flow(to, pair[1], f);
            }
        }
        self.body(f, f, ret.then_some(u.as_str()));
    }

    fn body(&mut self, root: Entity<'tu>, f: Entity<'tu>, return_usr: Option<&str>) {
        let owner = usr(origin(f)).unwrap_or_default();
        root.visit_children(|e, parent| {
            self.maker(e, &owner);
            match e.get_kind() {
                // `for (Base* q : xs)` holds xs's elements, not its hidden iterator's.
                E::VarDecl if parent.get_kind() == E::ForRangeStmt => {
                    self.declare(e, children(parent).next(), f);
                }
                E::VarDecl => self.variable(e, f),
                E::InitListExpr => self.initialize(e, f),
                E::ReturnStmt
                    if let Some(u) = return_usr
                        && let Some(value) = children(e).next() =>
                {
                    self.flow(Slot::Return(u.to_owned()), value, f);
                }
                E::LambdaExpr => {
                    self.body(e, f, None);
                    return Visit::Continue;
                }
                E::BinaryOperator if let [lhs, rhs] = e.get_children().as_slice() => {
                    if let Some(to) = self.write_slot(*lhs, f)
                        && binop(&e).as_deref() == Some("=")
                    {
                        if let Slot::Local(_) = to
                            && let Some(target) = address_of(*rhs)
                        {
                            self.alias(to.clone(), target, f);
                        }
                        self.flow(to, *rhs, f);
                    }
                }
                E::CallExpr => self.call(e, f),
                E::ClassDecl | E::StructDecl => {
                    self.record(e);
                    return Visit::Continue;
                }
                _ => {}
            }
            Visit::Recurse
        });
    }

    fn writable(&mut self, e: Entity<'tu>, owner: Entity<'tu>) -> Option<Slot> {
        match self.expr(e, owner) {
            Origin::Slot(to) => Some(to),
            _ => None,
        }
    }

    // A write through a formal changes its pointee, independently of the incoming handle.
    fn write_slot(&mut self, e: Entity<'tu>, owner: Entity<'tu>) -> Option<Slot> {
        if matches!(e.get_kind(), E::ParenExpr | E::UnexposedExpr) {
            return self.write_slot(children(e).next()?, owner);
        }
        let slot = self.writable(e, owner)?;
        if let Slot::Param(u, i) = &slot
            && e.get_kind() == E::UnaryOperator
            && tokens(&e).first().is_some_and(|t| t == "*")
        {
            return Some(Slot::Written(u.clone(), *i));
        }
        Some(slot)
    }

    fn bind(&mut self, owner: Entity, slot: Slot, from: Origin) {
        let flow = Flow(slot, from);
        if let Some(caller) = usr(origin(owner)) {
            self.facts.bindings.entry(caller).or_default().push(flow);
        } else {
            self.facts.flows.push(flow);
        }
    }

    fn call(&mut self, c: Entity<'tu>, owner: Entity<'tu>) {
        let Some(r) = c.get_reference() else { return };
        let (obj, mut args) = call_parts(&c);
        if let Some(name) = self.names.std_name(r).map(str::to_owned) {
            // A defaulted argument is not written at the call: `p.reset()` stores null.
            args.retain(|a| a.get_range().is_some());
            match (obj, name.as_str(), args.as_slice()) {
                (None, "swap", &[a, b]) => {
                    self.store(a, b, owner);
                    self.store(b, a, owner);
                }
                (None, "exchange", &[target, value]) => self.store(target, value, owner),
                (None, "make_unique" | "make_shared", args)
                | (None, "allocate_shared", [_, args @ ..]) => self.construct(c, args, owner),
                _ => {}
            }

            self.std_write(obj, owner, r, &name, &args);
            return;
        }
        let Some(u) = usr(origin(r)) else { return };
        if r.get_kind() == E::Method
            && !r.is_static_method()
            && !r.is_virtual_method()
            && let Some(class) = r.get_semantic_parent()
            && self.class(class).is_some()
        {
            let from = obj.map_or_else(
                || Self::this(owner).map_or(Origin::Top, Origin::Slot),
                |obj| self.expr(obj, owner),
            );
            self.bind(owner, Slot::Param(u.clone(), THIS), from);
        }
        let dynamic = c.is_dynamic_call() && r.is_virtual_method();
        self.pass(r, &u, dynamic, &args, owner);
    }

    fn std_write(
        &mut self,
        obj: Option<Entity<'tu>>,
        owner: Entity<'tu>,
        r: Entity<'tu>,
        name: &str,
        args: &[Entity<'tu>],
    ) {
        if let Some(obj) = obj.map(unwrap_implicit)
            && let Some((shape, _)) = obj.get_type().and_then(|t| self.typed(t))
            && let Some(to) = self.write_slot(obj, owner)
        {
            // `out->reset(x)` writes the handle `out` points to, as `*out = x` does.
            let (shape, to) = match (shape, to) {
                (Shape::Elements, Slot::Param(u, i)) => (Shape::Handle, Slot::Written(u, i)),
                (Shape::Elements, to) => (Shape::Handle, to),
                pair => pair,
            };
            match (shape, name) {
                // `reset(ptr, deleter)` stores its first argument.
                (Shape::Handle, "reset") if let [value, ..] = args => {
                    self.flow(to, *value, owner);
                }
                (Shape::Vector, "push_back" | "emplace_back") | (Shape::Handle, "operator=")
                    if let [value] = args =>
                {
                    self.flow(to, *value, owner);
                }
                // Each side receives the other's handle.
                (Shape::Handle | Shape::Vector, "swap") if let [other] = args => {
                    self.alias(to.clone(), *other, owner);
                    self.flow(to, *other, owner);
                }
                (
                    Shape::Vector,
                    "operator[]" | "at" | "data" | "size" | "empty" | "reserve" | "clear",
                )
                | (Shape::Handle, "reset" | "release") => {}
                _ if !r.is_const_method() => self.facts.flows.push(Flow(to, Origin::Top)),
                _ => {}
            }
        }
    }

    // `std::make_unique<T>(args…)` passes its arguments to each constructor of `T` that takes
    // as many, or in order to the bases and fields of an aggregate.
    fn construct(&mut self, c: Entity<'tu>, args: &[Entity<'tu>], owner: Entity<'tu>) {
        let class = c
            .get_type()
            .and_then(|t| t.get_template_argument_types()?.into_iter().next()?)
            .and_then(|t| t.get_canonical_type().get_declaration());
        let Some(class) = class.map(|c| c.get_definition().unwrap_or(c)) else {
            return;
        };
        let members = class.get_children();
        let mut ctors = members
            .iter()
            .filter(|m| m.get_kind() == E::Constructor)
            .peekable();
        if ctors.peek().is_none()
            && !members
                .iter()
                .any(|m| m.get_kind() == E::FunctionTemplate && m.get_name() == class.get_name())
        {
            return self.members(class, args, owner);
        }
        for &ctor in ctors {
            let params = ctor.get_arguments().unwrap_or_default();
            let required = params
                .iter()
                .take_while(|p| !p.get_children().iter().any(|d| d.is_expression()))
                .count();
            if args.len() >= required
                && (args.len() <= params.len() || ctor.is_variadic())
                && let Some(u) = usr(origin(ctor))
            {
                self.pass(ctor, &u, false, args, owner);
            }
        }
    }

    // A call of `r` (`u`) binds its arguments to the parameters, and what the callee may store
    // through them reaches the arguments.
    fn pass(
        &mut self,
        r: Entity<'tu>,
        u: &str,
        dynamic: bool,
        args: &[Entity<'tu>],
        owner: Entity<'tu>,
    ) {
        let params = r.get_arguments().unwrap_or_default();
        for (i, (p, &arg)) in params.into_iter().zip(args).enumerate() {
            let Some(t) = p.get_type().map(|t| t.get_canonical_type()) else {
                continue;
            };
            let Some((shape, _)) = self.typed(t) else {
                continue;
            };
            if shape == Shape::Value {
                continue;
            }
            let to = Slot::Param(u.to_owned(), i);
            // Mutable pointer slots and container elements may also be written by the callee.
            if t.get_pointee_type().is_some_and(|p| {
                !p.is_const_qualified()
                    && (matches!(shape, Shape::Vector | Shape::Elements)
                        || (t.get_kind() != T::Pointer
                            && self.typed(p).is_some_and(|(s, _)| s == Shape::Handle)))
            }) && let Some(actual) = self.writable(arg, owner)
            {
                let written = self.written(t);
                let (usr, index) = (u.to_owned(), i);
                let source = if written {
                    Origin::Written {
                        usr,
                        index,
                        dynamic,
                    }
                } else {
                    Origin::Out {
                        usr,
                        index,
                        dynamic,
                    }
                };
                let actual = match actual {
                    Slot::Param(caller, j)
                        if written
                            && arg.get_type().is_some_and(|a| a.get_canonical_type() == t)
                            && !tokens(&arg).first().is_some_and(|t| t == "&") =>
                    {
                        Slot::Written(caller, j)
                    }
                    slot => slot,
                };
                self.facts.flows.push(Flow(actual, source));
            }
            let from = self.expr(arg, owner);
            self.bind(owner, to, from);
        }
    }
}
