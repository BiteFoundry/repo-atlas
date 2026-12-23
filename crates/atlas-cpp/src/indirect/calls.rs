use super::*;

/// A call to a named function, taken apart once for the steps of `Collect::call`.
pub(super) struct NamedCall<'tu> {
    pub(super) c: Entity<'tu>,
    /// the called function, and the declaration it comes from (a template's)
    pub(super) r: Entity<'tu>,
    pub(super) o: Entity<'tu>,
    pub(super) kind: EntityKind,
    pub(super) name: String,
    pub(super) obj: Option<Entity<'tu>>,
    pub(super) args: Vec<Entity<'tu>>,
    pub(super) at: At,
}

impl Collect<'_> {
    /// A call: its flows wherever it is; its sites, queue uses and call facts in a function.
    pub(super) fn call(&mut self, c: Entity) {
        let at = at_of(&c);
        let r = c.get_reference();
        if let Some(first) = Self::expression_callee(c, r) {
            if let Some(owner) = self.owner() {
                self.site(owner, at, SiteKind::Dyn, first, false, &c);
            }
            return;
        }
        let (obj, args) = call_parts(&c);
        let Some(r) = r else {
            if let Some(owner) = self.owner() {
                self.dependent_call(c, owner, at);
            }
            return;
        };
        let kind = r.get_kind();
        let name = r.get_name().unwrap_or_default();
        // a call through a function pointer variable, field or parameter
        if (matches!(
            kind,
            EntityKind::VarDecl | EntityKind::ParmDecl | EntityKind::FieldDecl
        ) && r.get_type().is_some_and(callable)
            || kind == EntityKind::NonTypeTemplateParameter)
            && called_with_parens(&c)
        {
            let callee = c.get_children().into_iter().next();
            if let (Some(callee), Some(owner)) = (callee, self.owner()) {
                self.site(owner, at, SiteKind::Dyn, callee, false, &c);
            }
            return;
        }
        if !is_function(kind) {
            return;
        }
        let owner = self.owner();
        let o = origin(r);
        let inside = self.in_repo(&o);
        self.mutable_arguments(r, &name, owner.as_ref(), &args, o);
        // a standard function object called: `f(x)`, `later()`
        if !inside && name == "operator()" && kind == EntityKind::Method {
            if let (Some(obj), Some(owner)) = (obj, owner)
                && strip(obj)
                    .get_type()
                    .and_then(std_class)
                    .is_some_and(|class| FN_OBJECTS.contains(&class.as_str()))
            {
                self.site(owner, at, SiteKind::Dyn, obj, true, &c);
            }
            return;
        }
        let k = NamedCall {
            c,
            r,
            o,
            kind,
            name,
            obj,
            args,
            at,
        };
        self.named_call(k, owner, inside);
    }

    /// The function being read.
    fn owner(&self) -> Option<Owner> {
        self.fs.as_ref().map(|f| f.owner.clone())
    }

    // a value a call returns, a subscript reads or a choice gives, called: `get_fn()(x)`,
    // `v[i]()`, `(ok ? f : g)()`, `(obj.fp)()`; the inner call is a call of its own
    fn expression_callee<'tu>(c: Entity<'tu>, r: Option<Entity<'tu>>) -> Option<Entity<'tu>> {
        let first = c.get_children().into_iter().next();
        if let Some(first) = first
            && let callee = strip(first)
            && match callee.get_kind() {
                EntityKind::CallExpr | EntityKind::ConditionalOperator => true,
                EntityKind::MemberRefExpr => callee
                    .get_reference()
                    .is_some_and(|f| f.get_kind() == EntityKind::FieldDecl),
                _ => false,
            }
            && [first, callee]
                .iter()
                .any(|x| x.get_type().is_some_and(callable))
            && r.is_none_or(|r| {
                r.get_kind() != EntityKind::Constructor
                    && r.get_name().as_deref() != Some("operator()")
            })
            && called_with_parens(&c)
        {
            Some(first)
        } else {
            None
        }
    }

    fn mutable_arguments(
        &mut self,
        r: Entity,
        name: &str,
        owner: Option<&Owner>,
        args: &[Entity],
        o: Entity,
    ) {
        let kind = r.get_kind();
        // `free(p)` releases the object; it does not change what its fields hold
        if kind == EntityKind::FunctionDecl
            && name != "free"
            && let Some(owner) = owner
            && r.get_definition().is_none()
        {
            for (arg, param) in args.iter().zip(r.get_arguments().unwrap_or_default()) {
                if param
                    .get_type()
                    .and_then(|t| t.get_canonical_type().get_pointee_type())
                    .is_some_and(|t| !t.is_const_qualified())
                    && let Some(object) = self.object(*arg)
                {
                    self.out
                        .record_writes
                        .push((owner.clone(), object, Some(usr_of(&o))));
                }
            }
        }
    }

    fn named_call(&mut self, k: NamedCall, owner: Option<Owner>, inside: bool) {
        let (r, c) = (k.r, k.c);
        if let Some(ref owner) = owner
            && let Some(index) = thread_entry_arg(&k.name)
            && let Some(arg) = k.args.get(index)
            && k.kind == EntityKind::FunctionDecl
            && (!inside || k.o.get_definition().is_none())
        {
            if self.fs.as_ref().is_some_and(|fs| fs.lambda == 0) {
                self.out.launchers.insert(owner.usr.clone());
            }
            // the payload is the worker's argument
            let payload = k.args.get(index + 1..index + 2).unwrap_or_default();
            self.spawn(owner.clone(), *arg, payload, SiteKind::Spawn, &c, None);
            return;
        }
        if inside {
            if k.kind == EntityKind::Constructor
                && !r.is_move_constructor()
                && !r.is_copy_constructor()
            {
                self.possible_spawn(owner.as_ref(), &k.args, &c, k.o);
            }
            self.repo_call(&k, owner);
        } else {
            self.outside_call(&k, owner);
        }
    }

    pub(super) fn possible_spawn(
        &mut self,
        owner: Option<&Owner>,
        args: &[Entity],
        c: &Entity,
        ctor: Entity,
    ) {
        if let (Some(owner), Some(&arg)) = (owner, args.first())
            && (strip(arg).get_kind() == EntityKind::LambdaExpr
                || arg.get_type().is_some_and(|t| fnish(t, 0)))
        {
            self.spawn(
                owner.clone(),
                arg,
                &[],
                SiteKind::Spawn,
                c,
                Some(usr_of(&ctor)),
            );
        }
    }

    /// A call to a repository function: its arguments flow into the parameters; in a function,
    /// a call fact.
    pub(super) fn repo_call(&mut self, k: &NamedCall, owner: Option<Owner>) {
        let (c, r) = (&k.c, &k.r);
        if k.kind == EntityKind::Method
            && k.name == "operator()"
            && r.get_semantic_parent()
                .is_some_and(|p| p.get_name().is_none())
        {
            return;
        }
        let usr = k.o.get_usr().map(|u| u.0).unwrap_or_default();
        let dynamic = c.is_dynamic_call();
        let mut actuals = Vec::new();
        for (i, a) in k.args.iter().enumerate() {
            let mut from = self.eval(*a);
            if from.is_empty() && a.get_type().is_some_and(|t| fnish(t, 0)) && is_null_literal(*a) {
                from.push(Val::Null);
            }
            let object = self.object(*a);
            if object.is_some() || !from.is_empty() {
                actuals.push((i, object, from.clone()));
            }
            // a parameter slot is never local nor a field, so `flow` keeps only a value
            if !from.is_empty() {
                self.flow(
                    format!("p:{usr}#{i}"),
                    from,
                    None,
                    dynamic.then(|| (usr.clone(), i)),
                );
            }
        }
        let Some(owner) = owner else {
            self.out.open_functions.insert(usr);
            return;
        };
        let fwd = self.all_params(&k.args);
        let objp = k.obj.and_then(|x| self.place(x)).map(|p| p.0);
        let obj_t = k.obj.and_then(|x| x.get_type()).and_then(object_arg);
        let owner = self.intern_owner(owner);
        self.out.calls.push(CallFact {
            owner,
            usr,
            dynamic,
            fwd,
            actuals,
            in_lambda: self.fs.as_ref().is_some_and(|fs| fs.lambda > 0),
            obj: objp,
            obj_t,
        });
    }

    /// A call clang cannot name: through `(*fp)`, `(obj.*pm)`, `table[i]`, or a dependent call.
    fn dependent_call(&mut self, c: Entity, owner: Owner, at: At) {
        let kids = c.get_children();
        let Some(first) = kids.first().copied() else {
            return;
        };
        let callee = strip(first);
        let indirect = called_with_parens(&c)
            && match callee.get_kind() {
                EntityKind::ArraySubscriptExpr => true,
                EntityKind::UnaryOperator => {
                    tokens(&callee).first().map(String::as_str) == Some("*")
                }
                EntityKind::BinaryOperator => {
                    matches!(binop(&callee).as_deref(), Some(".*" | "->*"))
                }
                // `((fn_t)payload)(…)`: a `void *` slot cast to a function pointer
                EntityKind::DeclRefExpr | EntityKind::MemberRefExpr => {
                    callee.get_reference().is_some_and(|r| {
                        let t = r.get_type();
                        matches!(r.get_kind(), EntityKind::VarDecl | EntityKind::ParmDecl)
                            && t.is_some_and(callable)
                            || t.is_some_and(is_void_ptr)
                    })
                }
                _ => false,
            };
        if indirect {
            self.site(owner, at, SiteKind::Dyn, first, false, &c);
            return;
        }
        // a dependent member call in a template: `items_.push_back(x)`, `cv_.wait(lock)`
        if let Some((name, obj, args)) = dependent_member(&c) {
            let ot = obj.get_type();
            let oclass = ot.and_then(std_class).or_else(|| {
                ot.map(|t| t.get_display_name()).and_then(|d| {
                    d.strip_prefix("std::")
                        .map(|s| s.split('<').next().unwrap_or("").to_string())
                })
            });
            if matches!(
                oclass.as_deref(),
                Some("condition_variable" | "condition_variable_any")
            ) {
                self.cv_op(&name, obj);
            } else if oclass.as_deref().is_some_and(|n| CONTAINERS.contains(&n)) {
                self.container_op(Some(owner), &name, obj, &args, &c);
            }
        }
    }

    fn site(
        &mut self,
        owner: Owner,
        at: At,
        kind: SiteKind,
        callee: Entity,
        callback: bool,
        c: &Entity,
    ) {
        let from = self.eval(callee);
        let elem = self.elem_container(callee);
        let name = self.name_of(callee);
        let callback = callback
            || strip(callee)
                .get_type()
                .and_then(std_class)
                .is_some_and(|n| FN_OBJECTS.contains(&n.as_str()));
        // A function object can be a lambda or a bind, whose parameters are not these positions.
        let mut args = Vec::new();
        let actuals = c.get_arguments().filter(|_| !callback).unwrap_or_default();
        for (i, a) in actuals.into_iter().enumerate() {
            let vals = self.eval(a);
            if !vals.is_empty() {
                args.push((i, vals));
            }
        }
        let owner = self.intern_owner(owner);
        self.out.sites.push(Site {
            owner,
            at,
            kind,
            from,
            in_lambda: self.fs.as_ref().is_some_and(|fs| fs.lambda > 0),
            moved: Vec::new(),
            constructor: None,
            lambda: false,
            inline_timer: false,
            elem,
            name,
            callback,
            args,
            what: written(c),
        });
    }

    /// A thread start of `arg`, which the thread calls with `args`.
    pub(super) fn spawn(
        &mut self,
        owner: Owner,
        arg: Entity,
        args: &[Entity],
        kind: SiteKind,
        c: &Entity,
        constructor: Option<String>,
    ) {
        let at = at_of(c);
        let a = strip(arg);
        if a.get_kind() == EntityKind::LambdaExpr {
            let (moved, loops) = lambda_body(a);
            let inline_timer = Self::first_timer(loops).is_some();
            let owner = self.intern_owner(owner);
            self.out.sites.push(Site {
                owner,
                at,
                kind,
                from: Vec::new(),
                in_lambda: false,
                moved,
                constructor,
                lambda: true,
                inline_timer,
                elem: None,
                name: None,
                callback: false,
                args: Vec::new(),
                what: written(c),
            });
            return;
        }
        let from = self.eval(a);
        // A method's arguments come after its object; a `std::jthread` passes a worker that takes
        // one its stop token first. A function object's parameters are not these positions.
        let method = a
            .get_type()
            .is_some_and(|t| t.get_canonical_type().get_kind() == TypeKind::MemberPointer);
        let entry = match a.get_kind() {
            EntityKind::UnaryOperator => a.get_children().into_iter().find(is_expr).map(strip),
            _ => Some(a),
        };
        let token = c.get_type().and_then(std_class).as_deref() == Some("jthread")
            && entry
                .and_then(|e| e.get_reference()?.get_arguments()?.first()?.get_type())
                .and_then(std_class)
                .as_deref()
                == Some("stop_token");
        let mut passed = Vec::new();
        if !fn_object(a) {
            for (i, x) in args.iter().skip(usize::from(method)).enumerate() {
                let vals = self.eval(*x);
                if !vals.is_empty() {
                    passed.push((i + usize::from(token), vals));
                }
            }
        }
        let owner = self.intern_owner(owner);
        self.out.sites.push(Site {
            owner,
            at,
            kind,
            from,
            in_lambda: self.fs.as_ref().is_some_and(|fs| fs.lambda > 0),
            moved: Vec::new(),
            constructor,
            lambda: false,
            inline_timer: false,
            elem: None,
            name: None,
            callback: false,
            args: passed,
            what: written(c),
        });
    }

    /// The period of a loop in `e`'s own body that waits on a sleep (not inside a lambda, not a
    /// backing-off sleep, not a loop that also waits on a condition variable): `Some(None)` when
    /// the period is not a literal.
    pub(super) fn timer_in(e: Entity) -> Option<Option<u64>> {
        let mut loops = Vec::new();
        e.visit_children(|x, _| match x.get_kind() {
            EntityKind::LambdaExpr => EntityVisitResult::Continue,
            EntityKind::ForStmt | EntityKind::WhileStmt | EntityKind::DoStmt => {
                loops.push(x);
                EntityVisitResult::Recurse
            }
            _ => EntityVisitResult::Recurse,
        });
        Self::first_timer(loops)
    }

    /// The period of the first of `loops` in the source that waits on a sleep ([`Self::timer_in`]).
    fn first_timer(mut loops: Vec<Entity>) -> Option<Option<u64>> {
        loops.sort_by_key(at_of);
        loops.into_iter().find_map(Self::loop_period)
    }

    fn loop_period(l: Entity) -> Option<Option<u64>> {
        let mut sleep: Option<Entity> = None;
        let mut waits = false;
        l.visit_children(|x, _| {
            if x.get_kind() == EntityKind::LambdaExpr {
                return EntityVisitResult::Continue;
            }
            if x.get_kind() == EntityKind::CallExpr {
                let r = x.get_reference();
                let name = r.and_then(|r| r.get_name()).unwrap_or_default();
                if sleep.is_none() && r.is_some_and(|r| is_sleep(r, &name)) {
                    sleep = Some(x);
                }
                if matches!(
                    name.as_str(),
                    "wait"
                        | "wait_for"
                        | "wait_until"
                        | "pthread_cond_wait"
                        | "pthread_cond_timedwait"
                ) {
                    waits = true;
                }
                if r.is_none()
                    && dependent_member(&x).is_some_and(|(n, _, _)| n.starts_with("wait"))
                {
                    waits = true;
                }
            }
            EntityVisitResult::Recurse
        });
        let s = sleep?;
        if waits {
            return None;
        }
        let args = s.get_arguments().unwrap_or_default();
        let arg_toks = args.first().map(tokens).unwrap_or_default();
        // a sleep whose duration the loop assigns again backs off: `sleep_for(d)`,
        // `sleep_for(milliseconds(delay))`
        let var = match arg_toks.as_slice() {
            [v] => Some(v),
            [.., open, v, close] if open == "(" && close == ")" => Some(v),
            _ => None,
        };
        if let Some(v) = var
            && v.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
        {
            let lt = tokens(&l);
            let backoff = lt.windows(2).any(|w| {
                &w[0] == v && matches!(w[1].as_str(), "=" | "+=" | "-=" | "*=" | "/=" | "<<=")
            });
            if backoff {
                return None;
            }
        }
        let name = s
            .get_reference()
            .and_then(|r| r.get_name())
            .unwrap_or_default();
        Some(period_ms(&name, &arg_toks))
    }
}

/// The calls of a spawned lambda (to move off its function's calls), and its loops outside the
/// lambdas in it (what [`Collect::timer_in`] looks for).
fn lambda_body(a: Entity) -> (Vec<Call>, Vec<Entity>) {
    let (mut moved, mut loops, mut nested) = (Vec::new(), Vec::new(), FxHashSet::default());
    a.visit_children(|x, parent| {
        let kind = x.get_kind();
        if kind == EntityKind::LambdaExpr || !nested.is_empty() && nested.contains(&parent) {
            nested.insert(x);
        } else if matches!(
            kind,
            EntityKind::ForStmt | EntityKind::WhileStmt | EntityKind::DoStmt
        ) {
            loops.push(x);
        }
        if kind == EntityKind::CallExpr {
            moved.push(Call {
                usr: String::new(),
                dynamic: false,
                inferred: false,
                at: at_of(&x),
                recv_slot: None,
                pending: Vec::new(),
                macro_name: None,
                loop_depth: 0,
                cond: Vec::new(),
                external: false,
                generated: false,
            });
        }
        EntityVisitResult::Recurse
    });
    (moved, loops)
}

fn is_sleep(r: Entity, name: &str) -> bool {
    match name {
        "sleep_for" | "sleep_until" => r
            .get_semantic_parent()
            .and_then(|p| p.get_name())
            .is_some_and(|n| n == "this_thread"),
        "sleep" | "usleep" | "nanosleep" => {
            std_name(&r).is_none() && r.get_location().is_some_and(|l| l.is_in_system_header())
        }
        _ => false,
    }
}

/// The period of `sleep_for(d)`, `sleep(n)`, `usleep(n)` in milliseconds, when written with
/// literals.
pub(super) fn period_ms(func: &str, toks: &[String]) -> Option<u64> {
    let int = |s: &str| {
        s.trim_end_matches(['u', 'U', 'l', 'L'])
            .replace('\'', "")
            .parse::<u64>()
            .ok()
    };
    match func {
        "sleep" => toks
            .first()
            .and_then(|t| int(t))
            .filter(|_| toks.len() == 1)
            .map(|s| s * 1000),
        "usleep" => toks
            .first()
            .and_then(|t| int(t))
            .filter(|us| toks.len() == 1 && us.is_multiple_of(1000))
            .map(|us| us / 1000),
        "sleep_for" => {
            let unit = |u: &str, n: u64| -> Option<u64> {
                match u {
                    "hours" | "h" => Some(n * 3_600_000),
                    "minutes" | "min" => Some(n * 60_000),
                    "seconds" | "s" => Some(n * 1000),
                    "milliseconds" | "ms" => Some(n),
                    "microseconds" | "us" => n.is_multiple_of(1000).then_some(n / 1000),
                    "nanoseconds" | "ns" => n.is_multiple_of(1_000_000).then_some(n / 1_000_000),
                    _ => None,
                }
            };
            // `std::chrono::milliseconds(100)`
            if toks.len() >= 4 && toks[toks.len() - 3] == "(" && toks[toks.len() - 1] == ")" {
                let n = int(&toks[toks.len() - 2])?;
                return unit(&toks[toks.len() - 4], n);
            }
            // `100ms`
            if toks.len() == 1 {
                let t = &toks[0];
                let i = t.find(|c: char| !c.is_ascii_digit() && c != '\'')?;
                let n = int(&t[..i])?;
                return unit(&t[i..], n);
            }
            None
        }
        _ => None,
    }
}

/// Like the Rust extractor's timer labels.
pub(super) fn period_label(ms: u64) -> String {
    if !ms.is_multiple_of(1_000) {
        return format!("{ms}ms");
    }
    let s = ms / 1_000;
    for (unit, name) in [(86_400, "일"), (3_600, "시간"), (60, "분")] {
        if s >= unit && s.is_multiple_of(unit) {
            return format!("{}{name}", s / unit);
        }
    }
    format!("{s}초")
}

#[cfg(test)]
mod tests {
    use crate::indirect::tests::resolved_graph;

    const SRC: &str = "#include <chrono>
#include <thread>
void tick();
void nested() {
  std::thread t([] {
    auto later = [] { while (true) { std::this_thread::sleep_for(std::chrono::milliseconds(10)); } };
    later();
  });
  t.join();
}
void direct() {
  std::thread t([] { while (true) { tick(); std::this_thread::sleep_for(std::chrono::milliseconds(10)); } });
  t.join();
}
void first() {
  auto f = [] { while (true) { std::this_thread::sleep_for(std::chrono::milliseconds(5)); } };
  f();
  for (int i = 0; i < 3; ++i) { std::this_thread::sleep_for(std::chrono::milliseconds(30)); }
  while (true) { std::this_thread::sleep_for(std::chrono::milliseconds(20)); }
}
";

    #[test]
    fn a_timer_is_a_loop_of_the_function_itself_first_in_the_source() {
        let (tu, _) = resolved_graph("timer-in", SRC);
        let usr = |name: &str| format!("c:@F@{name}#");
        let spawned = |name: &str| {
            let s = tu
                .indirect
                .sites
                .iter()
                .find(|s| s.lambda && tu.indirect.owner(s.owner).usr == usr(name));
            s.expect("spawned lambda").inline_timer
        };
        // a sleeping loop in a lambda the thread's lambda makes is not the thread's own
        assert!(!spawned("nested"));
        assert!(spawned("direct"));
        let timers: Vec<_> = (tu.indirect.timers.iter())
            .map(|(o, p)| (o.usr.as_str(), *p))
            .collect();
        assert_eq!(timers, [(usr("first").as_str(), Some(30))]);
    }
}
