use super::{FnRef, Loc, Reader, TuHttp};
use crate::parse::{Scope, is_function, origin};
use clang::{Entity, EntityKind, EntityVisitResult};
use std::collections::{HashMap, HashSet};

// ---- reading a unit

pub(super) const HTTPLIB_VERBS: [&str; 6] = ["Get", "Post", "Put", "Patch", "Delete", "Options"];

/// The named namespaces and classes around `e` and its own name: `httplib::Server`.
pub(super) fn qualified(e: &Entity) -> String {
    let mut parts = vec![e.get_name().unwrap_or_default()];
    let mut p = e.get_semantic_parent();
    while let Some(x) = p {
        match x.get_kind() {
            EntityKind::TranslationUnit => break,
            EntityKind::Namespace
            | EntityKind::ClassDecl
            | EntityKind::StructDecl
            | EntityKind::ClassTemplate
            | EntityKind::ClassTemplatePartialSpecialization => {
                if let Some(n) = x.get_name() {
                    parts.push(n);
                }
            }
            _ => {}
        }
        p = x.get_semantic_parent();
    }
    parts.reverse();
    parts.join("::")
}

/// The class a method belongs to, from its template: `crow::Crow` for `Crow<>::route`.
pub(super) fn class_of(method: &Entity) -> Option<String> {
    origin(*method)
        .get_semantic_parent()
        .map(|p| qualified(&origin(p)))
}

/// A lambda's call operator (its class has no name).
fn is_lambda_call(r: &Entity) -> bool {
    r.get_kind() == EntityKind::Method
        && r.get_name().as_deref() == Some("operator()")
        && r.get_semantic_parent()
            .is_some_and(|p| p.get_name().is_none())
}

/// The text of a string literal as its spelling writes it: `"/a"`, `R"(/a/(\d+))"`, `u8"…"`.
pub fn literal_text(spelling: &str) -> Option<String> {
    let s = spelling.trim_start_matches(['u', 'U', 'L', '8']);
    if let Some(raw) = s.strip_prefix('R') {
        let body = raw.strip_prefix('"')?;
        let open = body.find('(')?;
        let delim = &body[..open];
        let close = format!("){delim}\"");
        let inner = body[open + 1..].strip_suffix(close.as_str())?;
        return Some(inner.to_string());
    }
    let inner = s.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::new();
    let mut it = inner.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next()? {
            'n' => out.push('\n'),
            't' => out.push('\t'),
            'r' => out.push('\r'),
            '0' => out.push('\0'),
            o => out.push(o),
        }
    }
    Some(out)
}

/// The string an expression is when it is a literal, through implicit conversions and the
/// constructor that makes a `std::string` or `string_view` of it, or a constant's
/// (`constexpr const char* kPath = "/v1/orders";`). `None` for anything computed (`base + "/x"`).
pub(super) fn literal(e: &Entity) -> Option<String> {
    let mut e = *e;
    for _ in 0..12 {
        match e.get_kind() {
            EntityKind::StringLiteral => return literal_text(&e.get_display_name()?),
            // libclang evaluates the variable, not the reference to it
            EntityKind::DeclRefExpr => {
                let v = e.get_reference()?;
                if v.get_kind() != EntityKind::VarDecl || !v.get_type()?.is_const_qualified() {
                    return None;
                }
                return match v.evaluate()? {
                    clang::EvaluationResult::String(s) => Some(s.to_string_lossy().into_owned()),
                    _ => None,
                };
            }
            EntityKind::UnexposedExpr | EntityKind::ParenExpr => {
                let ch = e.get_children();
                if ch.len() != 1 {
                    return None;
                }
                e = ch[0];
            }
            EntityKind::CallExpr
                if e.get_reference()
                    .is_some_and(|r| r.get_kind() == EntityKind::Constructor) =>
            {
                e = *e
                    .get_arguments()
                    .and_then(|a| a.into_iter().next())
                    .or_else(|| e.get_children().into_iter().next())
                    .as_ref()?;
            }
            _ => return None,
        }
    }
    None
}

/// `get`, `Post`, `delete_` → `GET`, `POST`, `DELETE`.
pub(super) fn verb_name(n: &str) -> String {
    n.trim_end_matches('_').to_uppercase()
}

/// HTTP method enumerators named in `e`: values of an enum called `HTTPMethod` (Crow),
/// `HttpMethod` (Drogon) or `verb` (Beast), and Crow's `"POST"_method` literals.
pub(super) fn verbs_in(e: &Entity) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let push = |v: String, out: &mut Vec<String>| {
        if !out.contains(&v) {
            out.push(v);
        }
    };
    let check = |c: Entity, out: &mut Vec<String>| {
        if c.get_kind() == EntityKind::DeclRefExpr
            && let Some(r) = c.get_reference()
            && r.get_kind() == EntityKind::EnumConstantDecl
            && r.get_semantic_parent()
                .and_then(|p| p.get_name())
                .is_some_and(|n| ["HTTPMethod", "HttpMethod", "verb"].contains(&n.as_str()))
        {
            push(verb_name(&r.get_name().unwrap_or_default()), out);
        }
        if c.get_kind() == EntityKind::CallExpr
            && c.get_reference()
                .and_then(|r| r.get_name())
                .is_some_and(|n| n.starts_with("operator\"\"") && n.ends_with("_method"))
            && let Some(s) = c
                .get_arguments()
                .and_then(|a| a.into_iter().next())
                .and_then(|a| literal(&a))
        {
            push(verb_name(&s), out);
        }
    };
    check(*e, &mut out);
    e.visit_children(|c, _| {
        check(c, &mut out);
        EntityVisitResult::Recurse
    });
    out
}

/// The variable an expression names (`app`, `bp`), through implicit conversions.
pub(super) fn named_var<'tu>(e: &Entity<'tu>) -> Option<Entity<'tu>> {
    let mut found = None;
    let look = |c: &Entity<'tu>| {
        (c.get_kind() == EntityKind::DeclRefExpr)
            .then(|| c.get_reference())
            .flatten()
            .filter(|r| matches!(r.get_kind(), EntityKind::VarDecl | EntityKind::ParmDecl))
    };
    if let Some(v) = look(e) {
        return Some(v);
    }
    e.visit_children(|c, _| match look(&c) {
        Some(v) => {
            found = Some(v);
            EntityVisitResult::Break
        }
        None => EntityVisitResult::Recurse,
    });
    found
}

/// A class that derives from `crow::Blueprint` (C3-5).
pub(super) fn blueprint_class(class: &Entity) -> bool {
    matches!(
        class.get_kind(),
        EntityKind::StructDecl | EntityKind::ClassDecl
    ) && class.get_children().iter().any(|b| {
        b.get_kind() == EntityKind::BaseSpecifier
            && b.get_type()
                .and_then(|t| t.get_declaration())
                .is_some_and(|d| qualified(&origin(d)) == "crow::Blueprint")
    })
}

/// What a blueprint expression stands for: its variable's USR, or (C3-5) the USR of the class
/// derived from `crow::Blueprint` it is (`*this` in its constructor, a variable of that class).
pub(super) fn blueprint_key(e: &Entity, var_only: bool) -> Option<String> {
    let mut this = None;
    let look = |c: &Entity| c.get_kind() == EntityKind::ThisExpr;
    if look(e) {
        this = Some(*e);
    }
    if this.is_none() {
        e.visit_children(|c, _| {
            if look(&c) {
                this = Some(c);
                return EntityVisitResult::Break;
            }
            EntityVisitResult::Recurse
        });
    }
    if let Some(t) = this {
        let class = t
            .get_type()
            .and_then(|t| t.get_pointee_type())
            .and_then(|t| t.get_declaration())?;
        return blueprint_class(&class)
            .then(|| class.get_usr().map(|u| u.0))
            .flatten();
    }
    let v = named_var(e).filter(|v| !var_only || v.get_kind() == EntityKind::VarDecl)?;
    if let Some(class) = v
        .get_type()
        .and_then(|t| t.get_declaration())
        .filter(blueprint_class)
    {
        return class.get_usr().map(|u| u.0);
    }
    v.get_usr().map(|u| u.0)
}

/// The object a member call is made on: the expression under its `MemberRefExpr`.
pub(super) fn receiver<'tu>(call: &Entity<'tu>) -> Option<Entity<'tu>> {
    let m = call
        .get_children()
        .into_iter()
        .find(|c| c.get_kind() == EntityKind::MemberRefExpr)?;
    m.get_children().into_iter().next()
}

/// The first token after `lhs` in the binary operator `e`: `==`, `&&`, `||`.
pub(super) fn binary_op(e: &Entity) -> Option<String> {
    let all = e.get_range()?.tokenize();
    let lhs = e.get_children().into_iter().next()?;
    let n = lhs.get_range()?.tokenize().len();
    all.get(n).map(|t| t.get_spelling())
}

pub(crate) fn collect_children(children: &[Entity], scope: &Scope, libs: &[String]) -> TuHttp {
    let mut r = Reader {
        scope,
        files: HashMap::new(),
        out: TuHttp::default(),
        libs,
        seen_tables: HashSet::new(),
    };
    r.decls(children);
    r.out
}

impl Reader<'_> {
    /// The repository-relative file an entity is written in (where a macro is used, for code a
    /// macro expands to); `None` outside the repository, in system headers and excluded paths.
    pub(super) fn file_of(&mut self, e: &Entity) -> Option<String> {
        let loc = e.get_location()?;
        if loc.is_in_system_header() {
            return None;
        }
        let path = loc.get_expansion_location().file?.get_path();
        if let Some(r) = self.files.get(&path) {
            return r.clone();
        }
        let r = self.scope.relative(&path);
        self.files.insert(path, r.clone());
        r
    }

    pub(super) fn loc(&mut self, e: &Entity) -> Option<Loc> {
        let file = self.file_of(e)?;
        let line = e.get_location()?.get_expansion_location().line;
        Some(Loc { file, line })
    }

    /// A function as a reference: its USR and the file of its definition when this unit has it.
    pub(super) fn fn_ref(&mut self, f: &Entity) -> Option<FnRef> {
        let f = origin(*f);
        let usr = f.get_usr()?.0;
        let file = f.get_definition().and_then(|d| self.file_of(&d));
        Some(FnRef { usr, file })
    }

    /// A function declared in a repository file (whether or not this unit has its body).
    fn repo_function(&mut self, r: &Entity) -> bool {
        is_function(r.get_kind())
            && !is_lambda_call(r)
            && self.file_of(&origin(*r)).is_some()
            && !crate::vendored::of(&origin(*r), self.libs)
    }

    fn framework_namespace(&self, e: Entity) -> bool {
        crate::vendored::of(&e, self.libs)
            || (e.get_name().is_some_and(|n| self.libs.contains(&n))
                && e.get_semantic_parent()
                    .is_some_and(|p| p.get_kind() == EntityKind::TranslationUnit))
    }

    fn decls(&mut self, children: &[Entity]) {
        for &e in children {
            if e.get_location().is_none_or(|l| l.is_in_system_header()) {
                continue;
            }
            match e.get_kind() {
                EntityKind::Namespace if self.framework_namespace(e) => {}
                EntityKind::Namespace | EntityKind::LinkageSpec | EntityKind::UnexposedDecl => {
                    self.decls(&e.get_children())
                }
                EntityKind::ClassDecl
                | EntityKind::StructDecl
                | EntityKind::ClassTemplate
                | EntityKind::ClassTemplatePartialSpecialization => {
                    if self.file_of(&e).is_some() {
                        self.class(e);
                        self.decls(&e.get_children());
                    }
                }
                EntityKind::VarDecl => {
                    if self.file_of(&e).is_some() {
                        self.var(e);
                    }
                }
                k if is_function(k) && e.is_definition() && self.file_of(&e).is_some() => {
                    self.rpc(e);
                    self.body(e);
                }
                _ => {}
            }
        }
    }

    /// The calls in a repository function's body.
    fn body(&mut self, f: Entity) {
        let from = self.fn_ref(&f);
        let mut calls: Vec<Entity> = Vec::new();
        let mut vars: Vec<Entity> = Vec::new();
        let mut beast = false;
        f.visit_children(|c, _| {
            match c.get_kind() {
                EntityKind::CallExpr => calls.push(c),
                EntityKind::VarDecl => vars.push(c),
                _ => {}
            }
            EntityVisitResult::Recurse
        });
        for v in vars {
            self.var(v);
        }
        for c in calls {
            let Some(r) = c.get_reference() else { continue };
            if !is_function(r.get_kind()) {
                continue;
            }
            let name = r.get_name().unwrap_or_default();
            beast |= self.framework_call(c, r, f, &from, &name);
        }
        if beast {
            self.beast(f, &from, None);
        }
    }

    /// The function a handler expression comes to (design note 2.1): a function named in it, a
    /// lambda that calls one repository function, a local variable holding such a lambda.
    pub(super) fn handler<'tu>(&mut self, e: &Entity<'tu>) -> Option<FnRef> {
        if let Some(l) = first_kind(e, EntityKind::LambdaExpr) {
            return self.lambda(&l);
        }
        let mut named = None;
        let mut var = None;
        let mut look = |c: Entity<'tu>, s: &mut Self| {
            if c.get_kind() != EntityKind::DeclRefExpr {
                return true;
            }
            let Some(r) = c.get_reference() else {
                return true;
            };
            if s.repo_function(&r) {
                named = Some(r);
                return false;
            }
            if r.get_kind() == EntityKind::VarDecl && var.is_none() {
                var = Some(r);
            }
            true
        };
        let mut all = vec![*e];
        e.visit_children(|c, _| {
            all.push(c);
            EntityVisitResult::Recurse
        });
        for c in all {
            if !look(c, self) {
                break;
            }
        }
        if let Some(f) = named {
            return self.fn_ref(&f);
        }
        // `const auto h = [](…) {…}; svr.Get("/x", h);`
        let l = var.and_then(|v| first_kind(&v, EntityKind::LambdaExpr))?;
        self.lambda(&l)
    }

    /// The handler of a fallback (C3-5): a repository function given by name. A lambda stays an
    /// inline report even when it calls one repository function, as before C3-5 (Rust leaves
    /// `fallback(handler)` a call edge; only a function nothing in the repository calls is made a
    /// command here).
    pub(super) fn named_handler<'tu>(&mut self, e: &Entity<'tu>) -> Option<FnRef> {
        if first_kind(e, EntityKind::LambdaExpr).is_some() {
            return None;
        }
        let mut named = None;
        let mut look = |c: &Entity<'tu>| {
            if c.get_kind() == EntityKind::DeclRefExpr
                && let Some(r) = c.get_reference()
                && named.is_none()
            {
                named = Some(r);
            }
        };
        look(e);
        e.visit_children(|c, _| {
            look(&c);
            EntityVisitResult::Recurse
        });
        let r = named?;
        self.repo_function(&r).then(|| self.fn_ref(&r)).flatten()
    }

    /// A lambda's handler: the one repository function it calls, else none (inline).
    fn lambda(&mut self, l: &Entity) -> Option<FnRef> {
        let mut called: Vec<Entity> = Vec::new();
        l.visit_children(|c, _| {
            if c.get_kind() == EntityKind::CallExpr
                && let Some(r) = c.get_reference()
            {
                called.push(r);
            }
            EntityVisitResult::Recurse
        });
        let mut found: Vec<FnRef> = Vec::new();
        for r in called {
            if !self.repo_function(&r) {
                continue;
            }
            if let Some(f) = self.fn_ref(&r)
                && !found.iter().any(|x| x.usr == f.usr)
            {
                found.push(f);
            }
        }
        (found.len() == 1).then(|| found.remove(0))
    }

    /// The one repository function some statements call, else none.
    pub(super) fn calls_one_of<'tu>(&mut self, stmts: &[Entity<'tu>]) -> Option<FnRef> {
        let mut found: Vec<FnRef> = Vec::new();
        for s in stmts {
            let mut called: Vec<Entity<'tu>> = Vec::new();
            let mut look = |c: Entity<'tu>| {
                if c.get_kind() == EntityKind::CallExpr
                    && let Some(r) = c.get_reference()
                {
                    called.push(r);
                }
            };
            look(*s);
            s.visit_children(|c, _| {
                look(c);
                EntityVisitResult::Recurse
            });
            for r in called {
                if !self.repo_function(&r) || r.get_kind() == EntityKind::Constructor {
                    continue;
                }
                if let Some(f) = self.fn_ref(&r)
                    && !found.iter().any(|x| x.usr == f.usr)
                {
                    found.push(f);
                }
            }
        }
        (found.len() == 1).then(|| found.remove(0))
    }

    /// The one repository function a statement calls, else none.
    pub(super) fn calls_one<'tu>(&mut self, s: &Entity<'tu>) -> Option<FnRef> {
        let mut called: Vec<Entity<'tu>> = Vec::new();
        let mut look = |c: Entity<'tu>| {
            if c.get_kind() == EntityKind::CallExpr
                && let Some(r) = c.get_reference()
            {
                called.push(r);
            }
        };
        look(*s);
        s.visit_children(|c, _| {
            look(c);
            EntityVisitResult::Recurse
        });
        let mut found: Vec<FnRef> = Vec::new();
        for r in called {
            if !self.repo_function(&r) || r.get_kind() == EntityKind::Constructor {
                continue;
            }
            if let Some(f) = self.fn_ref(&r)
                && !found.iter().any(|x| x.usr == f.usr)
            {
                found.push(f);
            }
        }
        (found.len() == 1).then(|| found.remove(0))
    }
}

/// The first argument of a call as a literal.
pub(super) fn first_literal(c: &Entity) -> Option<String> {
    c.get_arguments()
        .and_then(|a| a.into_iter().next())
        .and_then(|a| literal(&a))
}

fn first_kind<'tu>(e: &Entity<'tu>, kind: EntityKind) -> Option<Entity<'tu>> {
    if e.get_kind() == kind {
        return Some(*e);
    }
    let mut found = None;
    e.visit_children(|c, _| {
        if c.get_kind() == kind {
            found = Some(c);
            return EntityVisitResult::Break;
        }
        EntityVisitResult::Recurse
    });
    found
}
