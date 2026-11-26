//! HTTP and gRPC entry points (PLAN-cpp C2-4, docs/result-cpp2/C2-4-design.md): routes of
//! cpp-httplib, Crow, Drogon and hand-written Boost.Beast routers, and the methods of gRPC C++
//! generated services the repository overrides. They become commands the way the Rust extractor's
//! axum, actix-web and tonic adapters make them (`HTTP API` and `gRPC` groups); client requests
//! (`httplib::Client`, generated gRPC stubs) become `net` edges to the handler they reach.
//!
//! The work is in two steps because units are parsed in worker processes: [`collect`] reads one
//! translation unit's AST into [`TuHttp`] (functions named by USR), and [`finish`] turns all units'
//! findings into commands and edges once the functions have ids.
//!
//! Frameworks are told by the qualified name of the declaration a call names (`httplib::Server`,
//! `crow::Crow`, `drogon::HttpAppFramework`, `boost::beast::http`), not by where the header is.
use crate::parse::Scope;
use atlas_model::schema::{Command, Confidence, Edge, EdgeKind, Function};
use clang::{Entity, EntityKind, EntityVisitResult};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// A function as one unit sees it: its USR and, when the unit has its definition, the file of it.
/// A USR alone does not tell two programs' `main` apart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FnRef {
    pub usr: String,
    pub file: Option<String>,
}

/// `file:line`, the file relative to the repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Loc {
    pub file: String,
    pub line: u32,
}

/// One registered route.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Route {
    /// `GET`, `POST`, … one command each; `ANY` when nothing limits it; `FALLBACK` and `SERVICE`
    /// are reported, never commands
    pub verbs: Vec<String>,
    /// as written; for a Crow blueprint, the rule under the blueprint's prefix
    pub path: String,
    /// `None`: no repository function handles it (code written in place, a library service)
    pub handler: Option<FnRef>,
    pub reg: Loc,
    /// the function that registers it, to leave out the routes test programs build
    pub from: Option<FnRef>,
    /// a Crow blueprint (its variable's USR) the path is relative to
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blueprint: Option<String>,
}

/// A Crow blueprint variable and the prefix its constructor gets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Blueprint {
    pub usr: String,
    pub prefix: String,
}

/// `register_blueprint`: the child blueprint under an app (`parent: None`) or a blueprint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mount {
    pub parent: Option<String>,
    pub child: String,
}

/// A method of a gRPC generated service that a repository class overrides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rpc {
    pub method: FnRef,
    /// the generated class's name (`Inventory`) and the method's (`GetStock`)
    pub service: String,
    pub name: String,
    pub reg: Loc,
}

/// A client request in a repository function.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub from: FnRef,
    /// `GET` … for HTTP, `gRPC` for a stub call
    pub verb: String,
    /// the URL path, or `Service.Method`
    pub target: String,
    pub at: Loc,
}

/// What one translation unit shows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TuHttp {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routes: Vec<Route>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blueprints: Vec<Blueprint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mounts: Vec<Mount>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rpcs: Vec<Rpc>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requests: Vec<Request>,
}

impl TuHttp {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

/// The report's `adapters` part, with the Rust extractor's keys (`crates/atlas-extract`'s
/// `AdapterReport`) for what C/C++ has.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdapterReport {
    pub routes: usize,
    /// gRPC service methods
    pub rpcs: usize,
    /// HTTP requests whose path matched no route, gRPC calls that matched no service method
    pub unmatched_requests: Vec<String>,
    /// routes handled by code written in place rather than a function: `VERB path file:line`
    pub inline_handlers: Vec<String>,
    /// commands that got the same id: the id and where each is registered. All are kept
    /// (`GET /x (target)`, `GET /x #2`)
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub command_collisions: Vec<String>,
}

// ---- reading a unit

const HTTPLIB_VERBS: [&str; 6] = ["Get", "Post", "Put", "Patch", "Delete", "Options"];

/// The template an entity comes from (a member of `Crow<>` → the member of `Crow`).
fn origin(mut e: Entity) -> Entity {
    for _ in 0..8 {
        match e.get_template() {
            Some(t) if t != e => e = t,
            _ => break,
        }
    }
    e
}

/// The named namespaces and classes around `e` and its own name: `httplib::Server`.
fn qualified(e: &Entity) -> String {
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
fn class_of(method: &Entity) -> Option<String> {
    origin(*method)
        .get_semantic_parent()
        .map(|p| qualified(&origin(p)))
}

fn is_function(k: EntityKind) -> bool {
    matches!(
        k,
        EntityKind::FunctionDecl
            | EntityKind::Method
            | EntityKind::Constructor
            | EntityKind::Destructor
            | EntityKind::ConversionFunction
            | EntityKind::FunctionTemplate
    )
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
/// constructor that makes a `std::string` or `string_view` of it. `None` for anything computed
/// (`base + "/x"`).
fn literal(e: &Entity) -> Option<String> {
    let mut e = *e;
    for _ in 0..12 {
        match e.get_kind() {
            EntityKind::StringLiteral => return literal_text(&e.get_display_name()?),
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
fn verb_name(n: &str) -> String {
    n.trim_end_matches('_').to_uppercase()
}

/// HTTP method enumerators named in `e`: values of an enum called `HTTPMethod` (Crow),
/// `HttpMethod` (Drogon) or `verb` (Beast), and Crow's `"POST"_method` literals.
fn verbs_in(e: &Entity) -> Vec<String> {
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
fn named_var<'tu>(e: &Entity<'tu>) -> Option<Entity<'tu>> {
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

/// The object a member call is made on: the expression under its `MemberRefExpr`.
fn receiver<'tu>(call: &Entity<'tu>) -> Option<Entity<'tu>> {
    let m = call
        .get_children()
        .into_iter()
        .find(|c| c.get_kind() == EntityKind::MemberRefExpr)?;
    m.get_children().into_iter().next()
}

/// The first token after `lhs` in the binary operator `e`: `==`, `&&`, `||`.
fn binary_op(e: &Entity) -> Option<String> {
    let all = e.get_range()?.tokenize();
    let lhs = e.get_children().into_iter().next()?;
    let n = lhs.get_range()?.tokenize().len();
    all.get(n).map(|t| t.get_spelling())
}

struct Reader<'s> {
    scope: &'s Scope,
    files: HashMap<PathBuf, Option<String>>,
    out: TuHttp,
}

fn canonical(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// Reads one unit (its root entity). Cheap for units that use none of the frameworks: only
/// calls in repository functions are looked at.
pub fn collect(root: Entity, scope: &Scope) -> TuHttp {
    let mut r = Reader {
        scope,
        files: HashMap::new(),
        out: TuHttp::default(),
    };
    r.decls(root);
    r.out
}

impl Reader<'_> {
    /// The repository-relative file an entity is written in (where a macro is used, for code a
    /// macro expands to); `None` outside the repository, in system headers and excluded paths.
    fn file_of(&mut self, e: &Entity) -> Option<String> {
        let loc = e.get_location()?;
        if loc.is_in_system_header() {
            return None;
        }
        let path = loc.get_expansion_location().file?.get_path();
        if let Some(r) = self.files.get(&path) {
            return r.clone();
        }
        let r = self.scope.relative(&canonical(&path));
        self.files.insert(path, r.clone());
        r
    }

    fn loc(&mut self, e: &Entity) -> Option<Loc> {
        let file = self.file_of(e)?;
        let line = e.get_location()?.get_expansion_location().line;
        Some(Loc { file, line })
    }

    /// A function as a reference: its USR and the file of its definition when this unit has it.
    fn fn_ref(&mut self, f: &Entity) -> Option<FnRef> {
        let f = origin(*f);
        let usr = f.get_usr()?.0;
        let file = f.get_definition().and_then(|d| self.file_of(&d));
        Some(FnRef { usr, file })
    }

    /// A function declared in a repository file (whether or not this unit has its body).
    fn repo_function(&mut self, r: &Entity) -> bool {
        is_function(r.get_kind()) && !is_lambda_call(r) && self.file_of(&origin(*r)).is_some()
    }

    fn decls(&mut self, parent: Entity) {
        for e in parent.get_children() {
            match e.get_location() {
                Some(l) if l.is_in_system_header() => continue,
                None => continue,
                _ => {}
            }
            match e.get_kind() {
                EntityKind::Namespace | EntityKind::LinkageSpec | EntityKind::UnexposedDecl => {
                    self.decls(e)
                }
                EntityKind::ClassDecl
                | EntityKind::StructDecl
                | EntityKind::ClassTemplate
                | EntityKind::ClassTemplatePartialSpecialization => {
                    if self.file_of(&e).is_some() {
                        self.class(e);
                        self.decls(e);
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

    /// A Crow blueprint: a variable of type `crow::Blueprint` made from a literal prefix.
    fn var(&mut self, v: Entity) {
        let Some(t) = v.get_type().and_then(|t| t.get_declaration()) else {
            return;
        };
        if qualified(&origin(t)) != "crow::Blueprint" {
            return;
        }
        let Some(usr) = v.get_usr() else { return };
        let mut prefix = None;
        v.visit_children(|c, _| {
            if c.get_kind() == EntityKind::CallExpr
                && c.get_reference()
                    .is_some_and(|r| r.get_kind() == EntityKind::Constructor)
            {
                prefix = c
                    .get_arguments()
                    .and_then(|a| a.into_iter().next())
                    .and_then(|a| literal(&a));
                return EntityVisitResult::Break;
            }
            EntityVisitResult::Recurse
        });
        if let Some(prefix) = prefix {
            self.out.blueprints.push(Blueprint { usr: usr.0, prefix });
        }
    }

    /// Methods of a class that override a method of a gRPC generated service class (a class with
    /// a static `service_full_name()`): its sync `Service` or a `WithCallbackMethod_X` template.
    /// Overrides of the client's `StubInterface` (test doubles) are not service methods.
    fn class(&mut self, c: Entity) {
        for m in c.get_children() {
            if m.get_kind() == EntityKind::Method {
                self.rpc(m);
            }
        }
    }

    fn rpc(&mut self, m: Entity) {
        if m.get_kind() != EntityKind::Method {
            return;
        }
        // an out-of-class definition is read where the class declares it
        if m.get_semantic_parent() != m.get_lexical_parent() {
            return;
        }
        let Some(over) = m.get_overridden_methods() else {
            return;
        };
        let service = over.iter().find_map(|o| {
            let p = origin(origin(*o).get_semantic_parent()?);
            let name = p.get_name()?;
            if name.contains("Stub") {
                return None;
            }
            let outer = p.get_semantic_parent()?;
            let generated = outer.get_children().iter().any(|x| {
                x.get_kind() == EntityKind::Method
                    && x.get_name().as_deref() == Some("service_full_name")
            });
            generated.then(|| outer.get_name()).flatten()
        });
        let Some(service) = service else { return };
        let def = m.get_definition().unwrap_or(m);
        let (Some(reg), Some(method)) = (self.loc(&def), self.fn_ref(&m)) else {
            return;
        };
        let name = m.get_name().unwrap_or_default();
        let rpc = Rpc {
            method,
            service,
            name,
            reg,
        };
        if !self.out.rpcs.contains(&rpc) {
            self.out.rpcs.push(rpc);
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
            let class = class_of(&r).unwrap_or_default();
            match (class.as_str(), name.as_str()) {
                ("httplib::Server", n) if HTTPLIB_VERBS.contains(&n) => {
                    self.httplib_route(&c, &from, &verb_name(n));
                }
                ("httplib::Server", "set_error_handler") => {
                    self.inline(&c, &from, "FALLBACK", String::new());
                }
                ("httplib::Server", "set_mount_point") => {
                    if let Some(p) = first_literal(&c) {
                        self.inline(&c, &from, "SERVICE", p);
                    }
                }
                ("httplib::Client" | "httplib::ClientImpl" | "httplib::SSLClient", n)
                    if HTTPLIB_VERBS.contains(&n) =>
                {
                    if let (Some(p), Some(from), Some(at)) =
                        (first_literal(&c), from.clone(), self.loc(&c))
                        && let Some(path) = url_path(&p)
                    {
                        self.out.requests.push(Request {
                            from,
                            verb: verb_name(n),
                            target: path,
                            at,
                        });
                    }
                }
                (k, "operator()") if k.starts_with("crow::") => self.crow_route(&c, &from),
                ("crow::Crow" | "crow::Blueprint", "register_blueprint") => {
                    self.crow_mount(&c, class == "crow::Blueprint");
                }
                ("drogon::HttpAppFramework", "registerHandler") => {
                    self.drogon_handler(&c, &from);
                }
                ("drogon::HttpController", "registerMethod") => {
                    self.drogon_method(&c, &f, &from);
                }
                (k, "target") if k.starts_with("boost::beast::http::") => beast = true,
                _ => self.stub_call(&c, &r, &from),
            }
        }
        if beast {
            self.beast(f, &from, None);
        }
    }

    /// The function a handler expression comes to (design note 2.1): a function named in it, a
    /// lambda that calls one repository function, a local variable holding such a lambda.
    fn handler<'tu>(&mut self, e: &Entity<'tu>) -> Option<FnRef> {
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

    fn route(
        &mut self,
        at: &Entity,
        from: &Option<FnRef>,
        verbs: Vec<String>,
        path: String,
        handler: Option<FnRef>,
        blueprint: Option<String>,
    ) {
        let Some(reg) = self.loc(at) else { return };
        self.out.routes.push(Route {
            verbs,
            path,
            handler,
            reg,
            from: from.clone(),
            blueprint,
        });
    }

    fn inline(&mut self, at: &Entity, from: &Option<FnRef>, verb: &str, path: String) {
        self.route(at, from, vec![verb.into()], path, None, None);
    }

    /// `svr.Get("/x", handler)`.
    fn httplib_route(&mut self, c: &Entity, from: &Option<FnRef>, verb: &str) {
        let args = c.get_arguments().unwrap_or_default();
        let (Some(p), Some(h)) = (args.first(), args.last()) else {
            return;
        };
        let Some(path) = literal(p) else { return };
        let handler = self.handler(h);
        self.route(c, from, vec![verb.into()], path, handler, None);
    }

    /// `CROW_ROUTE(app, "/x").methods(…)(handler)`: the call operator of a crow rule, the rule
    /// call and `methods` in the expression it is called on.
    fn crow_route<'tu>(&mut self, c: &Entity<'tu>, from: &Option<FnRef>) {
        let ch = c.get_children();
        let (Some(object), Some(h)) = (ch.first(), ch.last()) else {
            return;
        };
        let mut rule: Option<(Entity<'tu>, String)> = None;
        let mut verbs: Vec<String> = Vec::new();
        let mut check = |x: Entity<'tu>, verbs: &mut Vec<String>| {
            if x.get_kind() != EntityKind::CallExpr {
                return;
            }
            let Some(r) = x.get_reference() else { return };
            if !class_of(&r).is_some_and(|k| k.starts_with("crow::")) {
                return;
            }
            match r.get_name().as_deref() {
                Some("methods") => {
                    for a in x.get_arguments().unwrap_or_default() {
                        for v in verbs_in(&a) {
                            if !verbs.contains(&v) {
                                verbs.push(v);
                            }
                        }
                    }
                }
                Some(n @ ("route" | "route_dynamic" | "new_rule_tagged" | "catchall_route")) => {
                    rule = Some((x, n.to_string()));
                }
                _ => {}
            }
        };
        check(*object, &mut verbs);
        object.visit_children(|x, _| {
            check(x, &mut verbs);
            EntityVisitResult::Recurse
        });
        let Some((call, kind)) = rule else { return };
        if kind == "catchall_route" {
            self.inline(&call, from, "FALLBACK", String::new());
            return;
        }
        let Some(path) = call
            .get_arguments()
            .and_then(|a| a.into_iter().next())
            .and_then(|a| literal(&a))
        else {
            return;
        };
        let blueprint = if kind == "new_rule_tagged" {
            // the prefix comes from the blueprint variable; without one the route is not read
            let Some(usr) = receiver(&call)
                .and_then(|r| named_var(&r))
                .filter(|v| v.get_kind() == EntityKind::VarDecl)
                .and_then(|v| v.get_usr())
            else {
                return;
            };
            Some(usr.0)
        } else {
            None
        };
        if verbs.is_empty() {
            verbs.push("GET".into());
        }
        let handler = self.handler(h);
        self.route(&call, from, verbs, path, handler, blueprint);
    }

    /// `app.register_blueprint(bp)`, `parent.register_blueprint(child)`.
    fn crow_mount(&mut self, c: &Entity, under_blueprint: bool) {
        let child = c
            .get_arguments()
            .and_then(|a| a.into_iter().next())
            .and_then(|a| named_var(&a))
            .and_then(|v| v.get_usr());
        let Some(child) = child else { return };
        let parent = if under_blueprint {
            let Some(p) = receiver(c)
                .and_then(|r| named_var(&r))
                .and_then(|v| v.get_usr())
            else {
                return;
            };
            Some(p.0)
        } else {
            None
        };
        let m = Mount {
            parent,
            child: child.0,
        };
        if !self.out.mounts.contains(&m) {
            self.out.mounts.push(m);
        }
    }

    /// `app().registerHandler("/x", handler, {Get, "Filter"})`.
    fn drogon_handler(&mut self, c: &Entity, from: &Option<FnRef>) {
        let args = c.get_arguments().unwrap_or_default();
        let (Some(p), Some(h)) = (args.first(), args.get(1)) else {
            return;
        };
        let Some(path) = literal(p) else { return };
        let mut verbs = args.get(2).map(verbs_in).unwrap_or_default();
        if verbs.is_empty() {
            verbs.push("ANY".into());
        }
        let handler = self.handler(h);
        self.route(c, from, verbs, strip_query(&path), handler, None);
    }

    /// `registerMethod(&C::m, "/x", {Get}, classNameInPath, "C::m")`, what `ADD_METHOD_TO` and
    /// `METHOD_ADD` expand to in a controller's `initPathRouting`.
    fn drogon_method(&mut self, c: &Entity, f: &Entity, from: &Option<FnRef>) {
        let args = c.get_arguments().unwrap_or_default();
        let (Some(h), Some(p)) = (args.first(), args.get(1)) else {
            return;
        };
        let Some(mut path) = literal(p) else { return };
        // `true` in METHOD_ADD (the tokens are the macro's, so the value is what tells)
        let with_class = args.get(3).is_some_and(|b| {
            matches!(
                b.evaluate(),
                Some(clang::EvaluationResult::SignedInteger(1))
                    | Some(clang::EvaluationResult::UnsignedInteger(1))
            )
        });
        if with_class {
            let class = f
                .get_semantic_parent()
                .map(|p| qualified(&p))
                .unwrap_or_default();
            path = format!("/{}{path}", class.replace("::", "/"));
        }
        let mut verbs = args.get(2).map(verbs_in).unwrap_or_default();
        if verbs.is_empty() {
            verbs.push("ANY".into());
        }
        let handler = self.handler(h);
        self.route(c, from, verbs, strip_query(&path), handler, None);
    }

    /// A call of a generated gRPC client's method (`StubInterface`, `Stub` in a class with
    /// `service_full_name()`): a request to `Service.Method`.
    fn stub_call(&mut self, c: &Entity, r: &Entity, from: &Option<FnRef>) {
        if r.get_kind() != EntityKind::Method {
            return;
        }
        let Some(p) = r.get_semantic_parent() else {
            return;
        };
        if !p
            .get_name()
            .is_some_and(|n| n == "StubInterface" || n == "Stub")
        {
            return;
        }
        let Some(outer) = p.get_semantic_parent() else {
            return;
        };
        let generated = outer.get_children().iter().any(|x| {
            x.get_kind() == EntityKind::Method
                && x.get_name().as_deref() == Some("service_full_name")
        });
        if !generated {
            return;
        }
        let (Some(service), Some(name)) = (outer.get_name(), r.get_name()) else {
            return;
        };
        let name = name
            .strip_prefix("PrepareAsync")
            .or_else(|| name.strip_prefix("Async"))
            .unwrap_or(&name)
            .to_string();
        if let (Some(from), Some(at)) = (from.clone(), self.loc(c)) {
            self.out.requests.push(Request {
                from,
                verb: "gRPC".into(),
                target: format!("{service}.{name}"),
                at,
            });
        }
    }

    /// A hand-written Beast router: `if` conditions that compare `req.target()` (or a local
    /// variable made from it) with a literal path, the verb from `req.method() == verb::x` in the
    /// same `&&` chain or the `case verb::x:` of a `switch (req.method())` around it.
    fn beast(&mut self, e: Entity, from: &Option<FnRef>, case: Option<&str>) {
        let mut case_verb: Option<String> = case.map(str::to_string);
        for c in e.get_children() {
            match c.get_kind() {
                EntityKind::LambdaExpr => {}
                EntityKind::SwitchStmt => {
                    let on_method = c
                        .get_children()
                        .first()
                        .is_some_and(|cond| has_beast_call(cond, "method"));
                    if on_method {
                        for b in c.get_children().into_iter().skip(1) {
                            self.beast_cases(b, from);
                        }
                    } else {
                        self.beast(c, from, case_verb.as_deref());
                    }
                }
                EntityKind::IfStmt => {
                    self.beast_if(&c, from, case_verb.as_deref());
                    self.beast(c, from, case_verb.as_deref());
                }
                EntityKind::CaseStmt | EntityKind::DefaultStmt => {
                    case_verb = None;
                    self.beast(c, from, None);
                }
                _ => self.beast(c, from, case_verb.as_deref()),
            }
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

    /// The one repository function a statement calls, else none.
    fn calls_one<'tu>(&mut self, s: &Entity<'tu>) -> Option<FnRef> {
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
fn first_literal(c: &Entity) -> Option<String> {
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

/// Drogon's query placeholders (`/login?user={name}`) are not part of the path.
fn strip_query(p: &str) -> String {
    p.split('?').next().unwrap_or(p).to_string()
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

/// The path of a URL as written in code (Rust's `url_path`): `/v1/x`, `http://h/v1/x` → `/v1/x`.
fn url_path(s: &str) -> Option<String> {
    let rest = if let Some(i) = s.find("://") {
        let after = &s[i + 3..];
        &after[after.find('/')?..]
    } else if s.starts_with('/') {
        s
    } else {
        return None;
    };
    let end = rest.find(['?', '#']).unwrap_or(rest.len());
    let p = &rest[..end];
    (p.len() > 1 && !p.contains(char::is_whitespace)).then(|| p.to_string())
}

/// Whether a route's path takes a request's path: parameter segments (`{id}`, `:id`, `<int>`, a
/// regular-expression group `(\d+)`) take any one segment.
pub fn route_matches(route: &str, url: &str) -> bool {
    let r: Vec<&str> = route.trim_end_matches('/').split('/').collect();
    let u: Vec<&str> = url.trim_end_matches('/').split('/').collect();
    r.len() == u.len()
        && r.iter().zip(&u).all(|(a, b)| {
            a == b
                || a.starts_with(['{', ':', '*', '<'])
                || (a.starts_with('(') && a.ends_with(')'))
        })
}

fn join_path(prefix: &str, path: &str) -> String {
    if prefix.is_empty() {
        return path.to_string();
    }
    if path == "/" || path.is_empty() {
        return prefix.to_string();
    }
    format!("{}{}", prefix.trim_end_matches('/'), path)
}

// ---- after all units

/// What [`finish`] needs of the functions and targets.
pub struct Context<'a> {
    pub functions: &'a [Function],
    /// each unit's target name, in the units' order
    pub unit_targets: &'a [Option<String>],
    /// targets that are test programs (CMake `add_test`): their routes are not entry points.
    /// C2-2 (tests) may replace how this is found; [`ctest_targets`] reads it now
    pub test_targets: &'a HashSet<String>,
}

pub struct Found {
    pub commands: Vec<Command>,
    pub edges: Vec<Edge>,
    pub report: AdapterReport,
}

/// The executables CTest runs (`add_test`), by target name, from `CTestTestfile.cmake` files
/// under a CMake build folder.
pub fn ctest_targets(build: Option<&Path>) -> HashSet<String> {
    let mut out = HashSet::new();
    let Some(build) = build else { return out };
    let mut stack = vec![build.to_path_buf()];
    let mut seen = 0;
    while let Some(d) = stack.pop() {
        seen += 1;
        if seen > 2000 {
            break;
        }
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                let name = e.file_name();
                if !name.to_string_lossy().starts_with('.')
                    && !name.to_string_lossy().ends_with(".dir")
                {
                    stack.push(p);
                }
                continue;
            }
            if e.file_name() != "CTestTestfile.cmake" {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&p) else {
                continue;
            };
            for line in text.lines().filter(|l| l.starts_with("add_test(")) {
                // add_test([=[name]=] "/build/shop_route_test" …)
                if let Some(q) = line.split('"').nth(1) {
                    let exe = Path::new(q)
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned());
                    out.extend(exe);
                }
            }
        }
    }
    out
}

/// Commands, edges and the report from every unit's findings, in unit order (deterministic).
pub fn finish(tus: &[&TuHttp], ctx: &Context) -> Found {
    let mut report = AdapterReport::default();
    let mut by_usr: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, f) in ctx.functions.iter().enumerate() {
        if let Some(s) = &f.symbol {
            by_usr.entry(s.as_str()).or_default().push(i);
        }
    }
    // the function a reference means: by USR and definition file, then the unit's target
    let lookup = |r: &FnRef, unit: usize| -> Option<usize> {
        let list = by_usr.get(r.usr.as_str())?;
        let mut c: Vec<usize> = list.clone();
        if let Some(file) = &r.file {
            let same: Vec<usize> = c
                .iter()
                .copied()
                .filter(|&i| &ctx.functions[i].file == file)
                .collect();
            if !same.is_empty() {
                c = same;
            }
        }
        if c.len() > 1
            && let Some(t) = ctx.unit_targets.get(unit).cloned().flatten()
            && let Some(&i) = c.iter().find(|&&i| ctx.functions[i].krate == t)
        {
            return Some(i);
        }
        c.first().copied()
    };
    // Crow blueprints: variable → prefix, child → parent (None: an app)
    let mut prefix_of: HashMap<&str, &str> = HashMap::new();
    let mut parent_of: HashMap<&str, Option<&str>> = HashMap::new();
    for t in tus {
        for b in &t.blueprints {
            prefix_of.entry(b.usr.as_str()).or_insert(b.prefix.as_str());
        }
        for m in &t.mounts {
            parent_of
                .entry(m.child.as_str())
                .or_insert(m.parent.as_deref());
        }
    }
    let full_prefix = |bp: &str| -> Option<String> {
        let mut parts: Vec<&str> = Vec::new();
        let mut cur = bp;
        for _ in 0..16 {
            parts.push(prefix_of.get(cur)?);
            match parent_of.get(cur)? {
                None => {
                    parts.reverse();
                    return Some(parts.iter().map(|p| format!("/{p}")).collect());
                }
                Some(p) => cur = p,
            }
        }
        None
    };

    // routes: (verb, label, handler, reg) in unit order, each once (a header seen by several units)
    struct Cmd {
        id: String,
        verb: String,
        label: String,
        group: &'static str,
        handler: usize,
        reg: String,
    }
    let mut cmds: Vec<Cmd> = Vec::new();
    let mut seen: HashSet<(String, String, String)> = HashSet::new();
    let mut route_list: Vec<(String, String, usize)> = Vec::new();
    for (unit, t) in tus.iter().enumerate() {
        for r in &t.routes {
            let reg = format!("{}:{}", r.reg.file, r.reg.line);
            let from = r.from.as_ref().and_then(|f| lookup(f, unit));
            let in_test = from.is_some_and(|i| ctx.test_targets.contains(&ctx.functions[i].krate))
                || (from.is_none()
                    && ctx
                        .unit_targets
                        .get(unit)
                        .cloned()
                        .flatten()
                        .is_some_and(|t| ctx.test_targets.contains(&t)));
            if in_test {
                continue;
            }
            let path = match &r.blueprint {
                Some(bp) => match full_prefix(bp) {
                    Some(p) => join_path(&p, &r.path),
                    // a blueprint no app serves
                    None => continue,
                },
                None => r.path.clone(),
            };
            let handler = r.handler.as_ref().and_then(|h| lookup(h, unit));
            for verb in &r.verbs {
                if !seen.insert((verb.clone(), path.clone(), reg.clone())) {
                    continue;
                }
                let fixed = verb == "FALLBACK" || verb == "SERVICE";
                match handler.filter(|_| !fixed) {
                    Some(h) => {
                        cmds.push(Cmd {
                            id: format!("{verb} {path}"),
                            verb: verb.clone(),
                            label: path.clone(),
                            group: "HTTP API",
                            handler: h,
                            reg: reg.clone(),
                        });
                        route_list.push((verb.clone(), path.clone(), h));
                    }
                    None => {
                        let words: Vec<&str> = [verb.as_str(), path.as_str(), reg.as_str()]
                            .into_iter()
                            .filter(|w| !w.is_empty())
                            .collect();
                        report.inline_handlers.push(words.join(" "));
                    }
                }
            }
        }
    }
    report.routes = cmds.len();
    // gRPC service methods
    let mut rpc_list: Vec<(String, usize)> = Vec::new();
    for (unit, t) in tus.iter().enumerate() {
        for r in &t.rpcs {
            let Some(h) = lookup(&r.method, unit) else {
                continue;
            };
            let label = format!("{}.{}", r.service, r.name);
            let reg = format!("{}:{}", r.reg.file, r.reg.line);
            if !seen.insert(("gRPC".into(), label.clone(), reg.clone())) {
                continue;
            }
            cmds.push(Cmd {
                id: format!("gRPC {label}"),
                verb: "gRPC".into(),
                label: label.clone(),
                group: "gRPC",
                handler: h,
                reg,
            });
            rpc_list.push((label, h));
            report.rpcs += 1;
        }
    }
    // ids that collide: the target when the colliding ones are in different targets, else #2
    let mut groups: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, c) in cmds.iter().enumerate() {
        groups.entry(c.id.clone()).or_default().push(i);
    }
    let mut keys: Vec<&String> = groups.keys().collect();
    keys.sort();
    let mut renamed: Vec<(usize, String)> = Vec::new();
    for k in keys {
        let list = &groups[k];
        if list.len() < 2 {
            continue;
        }
        let regs: Vec<&str> = list.iter().map(|&i| cmds[i].reg.as_str()).collect();
        report
            .command_collisions
            .push(format!("{k} {}", regs.join(" ")));
        let target = |i: usize| ctx.functions[cmds[i].handler].krate.clone();
        let mut targets: Vec<String> = list.iter().map(|&i| target(i)).collect();
        targets.sort();
        targets.dedup();
        let mut count: HashMap<String, usize> = HashMap::new();
        for &i in list {
            let base = if targets.len() > 1 {
                format!("{k} ({})", target(i))
            } else {
                k.clone()
            };
            let n = count.entry(base.clone()).or_default();
            *n += 1;
            let id = if *n > 1 { format!("{base} #{n}") } else { base };
            renamed.push((i, id));
        }
    }
    for (i, id) in renamed {
        cmds[i].id = id;
    }
    let commands = cmds
        .iter()
        .map(|c| {
            let f = &ctx.functions[c.handler];
            Command {
                id: c.id.clone(),
                group: c.group.into(),
                verb: c.verb.clone(),
                label: c.label.clone(),
                root: f.id.clone(),
                desc: f.summary.clone(),
                reg: Some(c.reg.clone()),
            }
        })
        .collect();

    // client requests → net edges
    let mut edges = Vec::new();
    let mut done: HashSet<(usize, usize)> = HashSet::new();
    for (unit, t) in tus.iter().enumerate() {
        for q in &t.requests {
            let Some(from) = lookup(&q.from, unit) else {
                continue;
            };
            let hits: Vec<(String, usize)> = if q.verb == "gRPC" {
                rpc_list
                    .iter()
                    .filter(|(l, _)| *l == q.target)
                    .map(|(l, h)| (format!("gRPC {l} ⇢"), *h))
                    .collect()
            } else {
                route_list
                    .iter()
                    .filter(|(v, l, _)| (*v == q.verb || v == "ANY") && route_matches(l, &q.target))
                    .map(|(v, l, h)| (format!("{v} {l} ⇢"), *h))
                    .collect()
            };
            if hits.is_empty() {
                let known = q.verb != "gRPC"
                    || rpc_list
                        .iter()
                        .any(|(l, _)| l.split('.').next() == q.target.split('.').next());
                if known {
                    report.unmatched_requests.push(format!(
                        "{} {} ({}:{})",
                        q.verb, q.target, q.at.file, q.at.line
                    ));
                }
                continue;
            }
            for (via, h) in hits {
                if h == from || !done.insert((from, h)) {
                    continue;
                }
                edges.push(Edge {
                    from: ctx.functions[from].id.clone(),
                    to: ctx.functions[h].id.clone(),
                    kind: EdgeKind::Net,
                    cond: None,
                    via: Some(via),
                    conf: Some(Confidence::Inferred),
                });
            }
        }
    }
    Found {
        commands,
        edges,
        report,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literals_are_read_as_written() {
        assert_eq!(literal_text("\"/a\"").as_deref(), Some("/a"));
        assert_eq!(literal_text(r#""a\"b""#).as_deref(), Some("a\"b"));
        assert_eq!(
            literal_text(r#"R"(/api/(\d+))""#).as_deref(),
            Some(r"/api/(\d+)")
        );
        assert_eq!(literal_text(r#"R"x(a)"b)x""#).as_deref(), Some(r#"a)"b"#));
        assert_eq!(literal_text("u8\"/x\"").as_deref(), Some("/x"));
        assert_eq!(literal_text("42"), None);
    }

    #[test]
    fn paths_and_matching() {
        assert_eq!(url_path("http://h:1/api/x?y=1").as_deref(), Some("/api/x"));
        assert_eq!(url_path("/api").as_deref(), Some("/api"));
        assert_eq!(url_path("api"), None);
        assert!(route_matches("/api/orders/:id", "/api/orders/7"));
        assert!(route_matches("/orders/<int>", "/orders/7"));
        assert!(route_matches(r"/orders/(\d+)", "/orders/7"));
        assert!(route_matches("/orders/{id}", "/orders/7"));
        assert!(!route_matches("/orders", "/orders/7"));
        assert_eq!(
            join_path("/admin/reports", "/stock"),
            "/admin/reports/stock"
        );
        assert_eq!(strip_query("/login?user={u}"), "/login");
        assert_eq!(verb_name("delete_"), "DELETE");
        assert_eq!(verb_name("Post"), "POST");
    }
}
