use super::reader::{binary_op, class_of, literal, named_var, receiver, verbs_in};
use super::{FnRef, Loc, Reader, Route};
use clang::{Entity, EntityKind, EntityVisitResult};

impl Reader<'_> {
    /// A hand-written Beast router: `if` conditions that compare `req.target()` (or a local
    /// variable made from it) with a literal path, the verb from `req.method() == verb::x` in the
    /// same `&&` chain or the `case verb::x:` of a `switch (req.method())` around it. C3-5: paths
    /// joined with `||`; the verb of an `if (req.method() == verb::x)` around; early returns
    /// (`if (req.method() != verb::x) return …;` gives the verb to the rest of the block,
    /// `if (req.target() != "/x") return …;` makes the rest of the block the route `/x`); route
    /// tables (`tables.rs`) looked up with the path (`kRoutes.find(std::string(req.target()))`) or
    /// walked by a loop that compares it with an element's string.
    pub(super) fn beast(&mut self, e: Entity, from: &Option<FnRef>, case: Option<&str>) {
        let block = e.get_kind() == EntityKind::CompoundStmt;
        self.beast_list(&e.get_children(), block, from, case);
    }

    fn beast_list(
        &mut self,
        kids: &[Entity],
        block: bool,
        from: &Option<FnRef>,
        case: Option<&str>,
    ) {
        let mut case_verb: Option<String> = case.map(str::to_string);
        for (i, &c) in kids.iter().enumerate() {
            match c.get_kind() {
                EntityKind::LambdaExpr => {}
                EntityKind::SwitchStmt => self.beast_switch(c, from, case_verb.as_deref()),
                EntityKind::IfStmt => {
                    if block && let Some(g) = beast_guard(&c) {
                        match g {
                            Guard::Verb(v) => case_verb = Some(v),
                            Guard::Path(path, at) => {
                                let handler = self.calls_one_of(&kids[i + 1..]);
                                let verb = case_verb.clone().unwrap_or_else(|| "ANY".into());
                                self.route(&at, from, vec![verb], path, handler, None);
                            }
                        }
                        continue;
                    }
                    self.beast_branch(c, from, case_verb.as_deref());
                }
                EntityKind::CaseStmt | EntityKind::DefaultStmt => {
                    case_verb = None;
                    self.beast(c, from, None);
                }
                EntityKind::ForRangeStmt | EntityKind::ForStmt => {
                    self.beast_table_loop(&c, from, case_verb.as_deref());
                    self.beast(c, from, case_verb.as_deref());
                }
                EntityKind::CompoundStmt
                | EntityKind::WhileStmt
                | EntityKind::DoStmt
                | EntityKind::TryStmt => self.beast(c, from, case_verb.as_deref()),
                _ => {
                    self.beast_lookup(&c, from, case_verb.as_deref());
                    self.beast(c, from, case_verb.as_deref());
                }
            }
        }
    }

    fn beast_switch(&mut self, c: Entity, from: &Option<FnRef>, verb: Option<&str>) {
        let on_method = c
            .get_children()
            .first()
            .is_some_and(|cond| has_beast_call(cond, "method"));
        if on_method {
            for b in c.get_children().into_iter().skip(1) {
                self.beast_cases(b, from);
            }
        } else {
            self.beast(c, from, verb);
        }
    }

    fn beast_branch(&mut self, c: Entity, from: &Option<FnRef>, verb: Option<&str>) {
        self.beast_if(&c, from, verb);
        let ch = c.get_children();
        match (method_only(&c), ch.len()) {
            (Some(v), 2 | 3) => {
                self.beast_list(&ch[1..2], false, from, Some(&v));
                self.beast_list(&ch[2..], false, from, verb);
            }
            _ => self.beast(c, from, verb),
        }
    }

    /// Routes of a table (`tables.rs`): one per element whose name is a path.
    fn table_routes(&mut self, var: Entity, from: &Option<FnRef>, verb: Option<&str>) {
        let Some(usr) = var.get_usr() else { return };
        if !self.seen_tables.insert((usr.0, verb.map(str::to_string))) {
            return;
        }
        let Some(t) = crate::tables::table_of(var, &mut |x| self.file_of(x)) else {
            return;
        };
        let verb = verb.unwrap_or("ANY").to_string();
        for e in &t.entries {
            if !e.name.starts_with('/') {
                continue;
            }
            self.out.routes.push(Route {
                verbs: vec![verb.clone()],
                path: e.name.clone(),
                handler: Some(FnRef {
                    usr: e.func.clone(),
                    file: None,
                }),
                reg: Loc {
                    file: e.file.clone().unwrap_or_else(|| t.file.clone()),
                    line: e.at.line,
                },
                from: from.clone(),
                blueprint: None,
            });
        }
    }

    /// `t.find(path)`, `t.at(path)`, `t.count(path)`, `t.contains(path)` with the request's path,
    /// `t` a table variable, in the statement `s` (not in lambdas).
    fn beast_lookup<'tu>(&mut self, s: &Entity<'tu>, from: &Option<FnRef>, verb: Option<&str>) {
        let mut found: Vec<Entity<'tu>> = Vec::new();
        let mut look = |c: Entity<'tu>| {
            if c.get_kind() != EntityKind::CallExpr {
                return;
            }
            let Some(r) = c.get_reference() else { return };
            if !matches!(
                r.get_name().as_deref(),
                Some("find" | "at" | "count" | "contains")
            ) {
                return;
            }
            let Some(arg) = c.get_arguments().and_then(|a| a.into_iter().next()) else {
                return;
            };
            if !is_target(&arg) {
                return;
            }
            if let Some(obj) = receiver(&c).and_then(|o| named_var(&o))
                && obj.get_kind() == EntityKind::VarDecl
            {
                found.push(obj);
            }
        };
        look(*s);
        s.visit_children(|c, _| {
            if c.get_kind() == EntityKind::LambdaExpr {
                return EntityVisitResult::Continue;
            }
            look(c);
            EntityVisitResult::Recurse
        });
        for v in found {
            self.table_routes(v, from, verb);
        }
    }

    /// A loop over a table whose body compares the request's path with an element's string
    /// (`for (const Route &r : kRoutes) if (req.target() == r.path) return r.run(req);`).
    fn beast_table_loop<'tu>(&mut self, l: &Entity<'tu>, from: &Option<FnRef>, verb: Option<&str>) {
        let ch = l.get_children();
        let Some((body, head)) = ch.split_last() else {
            return;
        };
        if !compares_table_path(body) {
            return;
        }
        let mut tables: Vec<Entity<'tu>> = Vec::new();
        for h in head {
            let mut look = |c: Entity<'tu>| {
                if c.get_kind() == EntityKind::DeclRefExpr
                    && let Some(v) = c.get_reference()
                    && v.get_kind() == EntityKind::VarDecl
                    && !tables.contains(&v)
                {
                    tables.push(v);
                }
            };
            look(*h);
            h.visit_children(|c, _| {
                look(c);
                EntityVisitResult::Recurse
            });
        }
        for v in tables {
            self.table_routes(v, from, verb);
        }
    }

    /// The body of a `switch (req.method())`: each `case verb::x:` gives the statements after it
    /// (up to the next label) that verb.
    fn beast_cases(&mut self, body: Entity, from: &Option<FnRef>) {
        let mut verb: Option<String> = None;
        let stmts = if body.get_kind() == EntityKind::CompoundStmt {
            body.get_children()
        } else {
            vec![body]
        };
        for s in stmts {
            let mut s = s;
            // `case a: case b: stmt` nests labels; the innermost statement is what runs
            loop {
                match s.get_kind() {
                    EntityKind::CaseStmt => {
                        let ch = s.get_children();
                        verb = ch.first().and_then(|v| verbs_in(v).into_iter().next());
                        match ch.get(1) {
                            Some(next) => s = *next,
                            None => break,
                        }
                    }
                    EntityKind::DefaultStmt => {
                        verb = None;
                        match s.get_children().into_iter().next() {
                            Some(next) => s = next,
                            None => break,
                        }
                    }
                    _ => break,
                }
            }
            if matches!(s.get_kind(), EntityKind::CaseStmt | EntityKind::DefaultStmt) {
                continue;
            }
            if s.get_kind() == EntityKind::IfStmt {
                self.beast_if(&s, from, verb.as_deref());
            }
            self.beast(s, from, verb.as_deref());
        }
    }

    fn beast_if(&mut self, s: &Entity, from: &Option<FnRef>, case: Option<&str>) {
        let ch = s.get_children();
        let (Some(cond), Some(then)) = (ch.first(), ch.get(1)) else {
            return;
        };
        // `a || b`: each side a route of the same body (C3-5)
        let mut alts = Vec::new();
        or_terms(cond, &mut alts);
        for alt in alts {
            self.beast_alt(&alt, then, from, case);
        }
    }

    fn beast_alt(
        &mut self,
        cond: &Entity,
        then: &Entity,
        from: &Option<FnRef>,
        case: Option<&str>,
    ) {
        let mut terms = Vec::new();
        and_terms(cond, &mut terms);
        let mut path: Option<(String, Entity)> = None;
        let mut verb: Option<String> = None;
        for t in &terms {
            let Some((a, b)) = equality(t) else { continue };
            for (x, y) in [(a, b), (b, a)] {
                if is_target(&x)
                    && let Some(p) = literal(&y)
                    && p.starts_with('/')
                {
                    path = Some((p, *t));
                }
                if has_beast_call(&x, "method")
                    && let Some(v) = verbs_in(&y).into_iter().next()
                {
                    verb = Some(v);
                }
            }
        }
        let Some((path, at)) = path else { return };
        let verb = verb
            .or_else(|| case.map(str::to_string))
            .unwrap_or_else(|| "ANY".into());
        let handler = self.calls_one(then);
        self.route(&at, from, vec![verb], path, handler, None);
    }
}

fn compares_table_path(body: &Entity) -> bool {
    let mut compares = false;
    body.visit_children(|c, _| {
        if let Some((a, b)) = equality(&c) {
            let field = |x: &Entity| {
                let mut x = *x;
                for _ in 0..8 {
                    match x.get_kind() {
                        EntityKind::UnexposedExpr
                        | EntityKind::ParenExpr
                        | EntityKind::CallExpr
                            if x.get_children().len() == 1 =>
                        {
                            x = x.get_children()[0]
                        }
                        _ => break,
                    }
                }
                x.get_kind() == EntityKind::MemberRefExpr
            };
            if (is_target(&a) && field(&b)) || (is_target(&b) && field(&a)) {
                compares = true;
                return EntityVisitResult::Break;
            }
        }
        EntityVisitResult::Recurse
    });
    compares
}

/// Whether `e` calls `name` of a Beast message (`req.method()`, `req.target()`).
fn has_beast_call(e: &Entity, name: &str) -> bool {
    let is = |c: &Entity| {
        c.get_kind() == EntityKind::CallExpr
            && c.get_reference().is_some_and(|r| {
                r.get_name().as_deref() == Some(name)
                    && class_of(&r).is_some_and(|k| k.starts_with("boost::beast::http::"))
            })
    };
    if is(e) {
        return true;
    }
    let mut found = false;
    e.visit_children(|c, _| {
        if is(&c) {
            found = true;
            return EntityVisitResult::Break;
        }
        EntityVisitResult::Recurse
    });
    found
}

/// `req.target()`, or a local variable whose initializer is it.
fn is_target(e: &Entity) -> bool {
    let mut x = *e;
    // through implicit conversions and the copy a `string_view` comparison makes
    for _ in 0..8 {
        let ch = x.get_children();
        let copy = x.get_kind() == EntityKind::CallExpr
            && x.get_reference()
                .is_some_and(|r| r.get_kind() == EntityKind::Constructor);
        if (x.get_kind() == EntityKind::UnexposedExpr || copy) && ch.len() == 1 {
            x = ch[0];
        } else if x.get_kind() == EntityKind::FunctionalCastExpr
            && let Some(&l) = ch.last()
        {
            // `std::string(req.target())` (C3-5)
            x = l;
        } else if copy && let Some(&a) = x.get_arguments().and_then(|a| a.first().copied()).as_ref()
        {
            // a `std::string` made from the path and an allocator
            x = a;
        } else {
            break;
        }
    }
    if x.get_kind() == EntityKind::CallExpr {
        return x.get_reference().is_some_and(|r| {
            r.get_name().as_deref() == Some("target")
                && class_of(&r).is_some_and(|k| k.starts_with("boost::beast::http::"))
        });
    }
    if x.get_kind() == EntityKind::DeclRefExpr
        && let Some(v) = x.get_reference()
        && v.get_kind() == EntityKind::VarDecl
    {
        return has_beast_call(&v, "target");
    }
    false
}

/// The operands of `&&` chains in a condition.
fn and_terms<'tu>(e: &Entity<'tu>, out: &mut Vec<Entity<'tu>>) {
    let mut x = *e;
    while matches!(
        x.get_kind(),
        EntityKind::UnexposedExpr | EntityKind::ParenExpr
    ) && x.get_children().len() == 1
    {
        x = x.get_children()[0];
    }
    if x.get_kind() == EntityKind::BinaryOperator && binary_op(&x).as_deref() == Some("&&") {
        for c in x.get_children() {
            and_terms(&c, out);
        }
        return;
    }
    out.push(x);
}

/// The alternatives of `||` chains in a condition.
fn or_terms<'tu>(e: &Entity<'tu>, out: &mut Vec<Entity<'tu>>) {
    let mut x = *e;
    while matches!(
        x.get_kind(),
        EntityKind::UnexposedExpr | EntityKind::ParenExpr
    ) && x.get_children().len() == 1
    {
        x = x.get_children()[0];
    }
    if x.get_kind() == EntityKind::BinaryOperator && binary_op(&x).as_deref() == Some("||") {
        for c in x.get_children() {
            or_terms(&c, out);
        }
        return;
    }
    out.push(x);
}

/// What an early return checks (C3-5).
enum Guard<'tu> {
    /// `if (req.method() != verb::x) return …;`
    Verb(String),
    /// `if (req.target() != "/x") return …;` and the comparison
    Path(String, Entity<'tu>),
}

/// An `if` without `else` that returns when the method or the path is not one value.
fn beast_guard<'tu>(s: &Entity<'tu>) -> Option<Guard<'tu>> {
    let ch = s.get_children();
    if ch.len() != 2 {
        return None;
    }
    let then = ch[1];
    let returns = match then.get_kind() {
        EntityKind::ReturnStmt => true,
        EntityKind::CompoundStmt => then
            .get_children()
            .last()
            .is_some_and(|l| l.get_kind() == EntityKind::ReturnStmt),
        _ => false,
    };
    if !returns {
        return None;
    }
    let mut c = ch[0];
    while matches!(
        c.get_kind(),
        EntityKind::UnexposedExpr | EntityKind::ParenExpr
    ) && c.get_children().len() == 1
    {
        c = c.get_children()[0];
    }
    let (a, b) = inequality(&c)?;
    for (x, y) in [(a, b), (b, a)] {
        if has_beast_call(&x, "method")
            && let Some(v) = verbs_in(&y).into_iter().next()
        {
            return Some(Guard::Verb(v));
        }
        if is_target(&x)
            && let Some(p) = literal(&y)
            && p.starts_with('/')
        {
            return Some(Guard::Path(p, c));
        }
    }
    None
}

/// The verb of an `if` whose condition is only `req.method() == verb::x`.
fn method_only(s: &Entity) -> Option<String> {
    let mut c = *s.get_children().first()?;
    while matches!(
        c.get_kind(),
        EntityKind::UnexposedExpr | EntityKind::ParenExpr
    ) && c.get_children().len() == 1
    {
        c = c.get_children()[0];
    }
    let (a, b) = equality(&c)?;
    [(a, b), (b, a)]
        .into_iter()
        .find(|(x, _)| has_beast_call(x, "method"))
        .and_then(|(_, y)| verbs_in(&y).into_iter().next())
}

/// The two sides of `a != b`, built in or an `operator!=` call.
fn inequality<'tu>(e: &Entity<'tu>) -> Option<(Entity<'tu>, Entity<'tu>)> {
    match e.get_kind() {
        EntityKind::BinaryOperator if binary_op(e).as_deref() == Some("!=") => {
            let ch = e.get_children();
            Some((*ch.first()?, *ch.get(1)?))
        }
        EntityKind::CallExpr
            if e.get_reference()
                .and_then(|r| r.get_name())
                .is_some_and(|n| n == "operator!=") =>
        {
            let args = e.get_arguments()?;
            if args.len() == 2 {
                return Some((args[0], args[1]));
            }
            let ch = e.get_children();
            Some((*ch.first()?, *ch.last()?))
        }
        _ => None,
    }
}

/// The two sides of `a == b`, built in or an `operator==` call.
fn equality<'tu>(e: &Entity<'tu>) -> Option<(Entity<'tu>, Entity<'tu>)> {
    match e.get_kind() {
        EntityKind::BinaryOperator if binary_op(e).as_deref() == Some("==") => {
            let ch = e.get_children();
            Some((*ch.first()?, *ch.get(1)?))
        }
        EntityKind::CallExpr
            if e.get_reference()
                .and_then(|r| r.get_name())
                .is_some_and(|n| n == "operator==") =>
        {
            let args = e.get_arguments()?;
            if args.len() == 2 {
                return Some((args[0], args[1]));
            }
            // a member operator: the object is the first child
            let ch = e.get_children();
            Some((*ch.first()?, *ch.last()?))
        }
        _ => None,
    }
}
