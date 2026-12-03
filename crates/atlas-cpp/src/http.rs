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
use std::path::PathBuf;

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

/// A class that derives from `crow::Blueprint` (C3-5).
fn blueprint_class(class: &Entity) -> bool {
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
fn blueprint_key(e: &Entity, var_only: bool) -> Option<String> {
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
    /// header-only libraries kept in the repository (`vendored.rs`): library code, not handlers
    libs: &'s [String],
    /// route tables read, with the verb they were read under
    seen_tables: HashSet<(String, Option<String>)>,
}

/// Reads one unit (its root entity). Cheap for units that use none of the frameworks: only
/// calls in repository functions are looked at.
pub fn collect(root: Entity, scope: &Scope) -> TuHttp {
    let children = root.get_children();
    let libs = crate::vendored::libraries_in(&children, scope);
    collect_children(&children, scope, &libs)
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
    fn file_of(&mut self, e: &Entity) -> Option<String> {
        let loc = e.get_location()?;
        if loc.is_in_system_header() {
            return None;
        }
        let path = loc.get_expansion_location().file?.get_path();
        if let Some(r) = self.files.get(&path) {
            return r.clone();
        }
        let r = self.scope.relative(&crate::paths::canonical(&path));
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
        is_function(r.get_kind())
            && !is_lambda_call(r)
            && self.file_of(&origin(*r)).is_some()
            && !crate::vendored::of(&origin(*r), self.libs)
    }

    fn decls(&mut self, children: &[Entity]) {
        for &e in children {
            match e.get_location() {
                Some(l) if l.is_in_system_header() => continue,
                None => continue,
                _ => {}
            }
            match e.get_kind() {
                EntityKind::Namespace if crate::vendored::of(&e, self.libs) => {}
                EntityKind::Namespace
                    if e.get_name().is_some_and(|n| self.libs.contains(&n))
                        && e.get_semantic_parent()
                            .is_some_and(|p| p.get_kind() == EntityKind::TranslationUnit) => {}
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

    /// A class made from `crow::Blueprint` (C3-5): `struct Users : crow::Blueprint { Users(); }`
    /// whose constructor gives the prefix (`: crow::Blueprint("user")`) and adds routes on `*this`.
    /// The blueprint is the class (its USR): every variable of it serves the same routes.
    fn blueprint_base(&mut self, c: &Entity, ctor: &Entity) {
        let Some(class) = ctor.get_semantic_parent().filter(|k| blueprint_class(k)) else {
            return;
        };
        let (Some(usr), Some(prefix)) = (
            class.get_usr(),
            c.get_arguments()
                .and_then(|a| a.into_iter().next())
                .and_then(|a| literal(&a)),
        ) else {
            return;
        };
        let b = Blueprint { usr: usr.0, prefix };
        if !self.out.blueprints.contains(&b) {
            self.out.blueprints.push(b);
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
            // only the framework calls below depend on the callee's class
            let framework = HTTPLIB_VERBS.contains(&name.as_str())
                || matches!(
                    name.as_str(),
                    "Blueprint"
                        | "set_error_handler"
                        | "set_mount_point"
                        | "operator()"
                        | "register_blueprint"
                        | "registerHandler"
                        | "registerMethod"
                        | "target"
                );
            let class = framework
                .then(|| class_of(&r))
                .flatten()
                .unwrap_or_default();
            match (class.as_str(), name.as_str()) {
                ("crow::Blueprint", "Blueprint") if f.get_kind() == EntityKind::Constructor => {
                    self.blueprint_base(&c, &f);
                }
                ("httplib::Server", n) if HTTPLIB_VERBS.contains(&n) => {
                    self.httplib_route(&c, &from, &verb_name(n));
                }
                ("httplib::Server", "set_error_handler") => {
                    // a repository function given by name as the fallback is a command (C3-5)
                    let handler = c
                        .get_arguments()
                        .and_then(|a| a.into_iter().next())
                        .and_then(|h| self.named_handler(&h));
                    self.route(
                        &c,
                        &from,
                        vec!["FALLBACK".into()],
                        String::new(),
                        handler,
                        None,
                    );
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
                (_, n) if n.starts_with("Request") && self.async_request(&c, &r, &from) => {}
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

    /// The handler of a fallback (C3-5): a repository function given by name. A lambda stays an
    /// inline report even when it calls one repository function, as before C3-5 (Rust leaves
    /// `fallback(handler)` a call edge; only a function nothing in the repository calls is made a
    /// command here).
    fn named_handler<'tu>(&mut self, e: &Entity<'tu>) -> Option<FnRef> {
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
            let handler = self.named_handler(h);
            self.route(
                &call,
                from,
                vec!["FALLBACK".into()],
                String::new(),
                handler,
                None,
            );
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
            // the prefix comes from the blueprint variable (or, C3-5, the blueprint class whose
            // constructor adds the route on `*this`); without one the route is not read
            let Some(usr) = receiver(&call).and_then(|r| blueprint_key(&r, true)) else {
                return;
            };
            Some(usr)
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
            .and_then(|a| blueprint_key(&a, false));
        let Some(child) = child else { return };
        let parent = if under_blueprint {
            let Some(p) = receiver(c).and_then(|r| blueprint_key(&r, false)) else {
                return;
            };
            Some(p)
        } else {
            None
        };
        let m = Mount { parent, child };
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

    /// `service->RequestX(&ctx, &req, &responder, cq, cq, tag)` of a generated async service
    /// (`WithAsyncMethod_X` in a class with `service_full_name()`, C3-5): the function that asks
    /// for the call is where it is served (a call object's `Proceed`), so it is the command's root.
    fn async_request(&mut self, c: &Entity, r: &Entity, from: &Option<FnRef>) -> bool {
        if r.get_kind() != EntityKind::Method {
            return false;
        }
        let Some(p) = r.get_semantic_parent().map(origin) else {
            return false;
        };
        let Some(method) = p
            .get_name()
            .and_then(|n| n.strip_prefix("WithAsyncMethod_").map(str::to_string))
        else {
            return false;
        };
        if r.get_name().as_deref() != Some(&format!("Request{method}")) {
            return false;
        }
        let Some(outer) = p.get_semantic_parent() else {
            return false;
        };
        let generated = outer.get_children().iter().any(|x| {
            x.get_kind() == EntityKind::Method
                && x.get_name().as_deref() == Some("service_full_name")
        });
        let (Some(service), Some(from), Some(reg)) = (outer.get_name(), from.clone(), self.loc(c))
        else {
            return false;
        };
        if !generated {
            return false;
        }
        let rpc = Rpc {
            method: from,
            service,
            name: method,
            reg,
        };
        if !self.out.rpcs.contains(&rpc) {
            self.out.rpcs.push(rpc);
        }
        true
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
    /// same `&&` chain or the `case verb::x:` of a `switch (req.method())` around it. C3-5: paths
    /// joined with `||`; the verb of an `if (req.method() == verb::x)` around; early returns
    /// (`if (req.method() != verb::x) return …;` gives the verb to the rest of the block,
    /// `if (req.target() != "/x") return …;` makes the rest of the block the route `/x`); route
    /// tables (`tables.rs`) looked up with the path (`kRoutes.find(std::string(req.target()))`) or
    /// walked by a loop that compares it with an element's string.
    fn beast(&mut self, e: Entity, from: &Option<FnRef>, case: Option<&str>) {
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
                    self.beast_if(&c, from, case_verb.as_deref());
                    let ch = c.get_children();
                    match (method_only(&c), ch.len()) {
                        (Some(v), 2 | 3) => {
                            self.beast_list(&ch[1..2], false, from, Some(&v));
                            self.beast_list(&ch[2..], false, from, case_verb.as_deref());
                        }
                        _ => self.beast(c, from, case_verb.as_deref()),
                    }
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
        if !compares {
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

    /// The one repository function some statements call, else none.
    fn calls_one_of<'tu>(&mut self, stmts: &[Entity<'tu>]) -> Option<FnRef> {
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
    /// targets that are test programs: their routes are not entry points. C2-2 decides them
    /// (`tests_api`: a test framework's cases or CTest's `add_test`, and not installed)
    pub test_targets: &'a HashSet<String>,
}

pub struct Found {
    pub commands: Vec<Command>,
    pub edges: Vec<Edge>,
    pub report: AdapterReport,
}

/// The function a reference means: by USR and definition file, then the unit's target.
struct Refs<'a> {
    ctx: &'a Context<'a>,
    by_usr: HashMap<&'a str, Vec<usize>>,
}

impl<'a> Refs<'a> {
    fn new(ctx: &'a Context<'a>) -> Self {
        let mut by_usr: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, f) in ctx.functions.iter().enumerate() {
            if let Some(s) = &f.symbol {
                by_usr.entry(s.as_str()).or_default().push(i);
            }
        }
        Self { ctx, by_usr }
    }

    /// The function `r` means in unit `unit`. A definition file with no graph function of that
    /// USR is code left out of the graph (test code, C2-2), not another program's function of
    /// the same USR (`main`).
    fn lookup(&self, r: &FnRef, unit: usize) -> Option<usize> {
        let ctx = self.ctx;
        let list = self.by_usr.get(r.usr.as_str())?;
        let mut c: Vec<usize> = list.clone();
        if let Some(file) = &r.file {
            c.retain(|&i| &ctx.functions[i].file == file);
            if c.is_empty() {
                return None;
            }
        }
        if c.len() > 1
            && let Some(t) = ctx.unit_targets.get(unit).cloned().flatten()
            && let Some(&i) = c.iter().find(|&&i| ctx.functions[i].krate == t)
        {
            return Some(i);
        }
        c.first().copied()
    }
}

/// Crow blueprints: variable → prefix, child → parent (None: an app).
struct Blueprints<'a> {
    prefix_of: HashMap<&'a str, &'a str>,
    parent_of: HashMap<&'a str, Option<&'a str>>,
}

impl<'a> Blueprints<'a> {
    fn gather(tus: &[&'a TuHttp]) -> Self {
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
        Self {
            prefix_of,
            parent_of,
        }
    }

    /// A blueprint's whole prefix, from the app down; None when no app serves it.
    fn full_prefix(&self, bp: &str) -> Option<String> {
        let mut parts: Vec<&str> = Vec::new();
        let mut cur = bp;
        for _ in 0..16 {
            parts.push(self.prefix_of.get(cur)?);
            match self.parent_of.get(cur)? {
                None => {
                    parts.reverse();
                    return Some(parts.iter().map(|p| format!("/{p}")).collect());
                }
                Some(p) => cur = p,
            }
        }
        None
    }
}

/// A command before its id is made unique.
struct Cmd {
    id: String,
    verb: String,
    label: String,
    group: &'static str,
    handler: usize,
    reg: String,
}

/// Routes: commands in unit order, each once (a header seen by several units); a route with no
/// handler function goes to the report. Returns (verb, path, handler) of the routes.
fn routes(
    tus: &[&TuHttp],
    refs: &Refs,
    cmds: &mut Vec<Cmd>,
    seen: &mut HashSet<(String, String, String)>,
    report: &mut AdapterReport,
) -> Vec<(String, String, usize)> {
    let ctx = refs.ctx;
    let bps = Blueprints::gather(tus);
    let mut route_list: Vec<(String, String, usize)> = Vec::new();
    for (unit, t) in tus.iter().enumerate() {
        for r in &t.routes {
            let reg = format!("{}:{}", r.reg.file, r.reg.line);
            let from = r.from.as_ref().and_then(|f| refs.lookup(f, unit));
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
                Some(bp) => match bps.full_prefix(bp) {
                    Some(p) => join_path(&p, &r.path),
                    // a blueprint no app serves
                    None => continue,
                },
                None => r.path.clone(),
            };
            let handler = r.handler.as_ref().and_then(|h| refs.lookup(h, unit));
            for verb in &r.verbs {
                if !seen.insert((verb.clone(), path.clone(), reg.clone())) {
                    continue;
                }
                let fixed = verb == "SERVICE";
                match handler.filter(|_| !fixed) {
                    // a fallback given a function: what answers any path no route takes
                    Some(h) if verb == "FALLBACK" => cmds.push(Cmd {
                        id: "FALLBACK *".into(),
                        verb: verb.clone(),
                        label: "*".into(),
                        group: "HTTP API",
                        handler: h,
                        reg: reg.clone(),
                    }),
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
    route_list
}

/// gRPC service methods: commands in unit order, each once. Returns (label, handler) of each.
fn rpcs(
    tus: &[&TuHttp],
    refs: &Refs,
    cmds: &mut Vec<Cmd>,
    seen: &mut HashSet<(String, String, String)>,
    report: &mut AdapterReport,
) -> Vec<(String, usize)> {
    let mut rpc_list: Vec<(String, usize)> = Vec::new();
    for (unit, t) in tus.iter().enumerate() {
        for r in &t.rpcs {
            let Some(h) = refs.lookup(&r.method, unit) else {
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
    rpc_list
}

/// Ids that collide get the target when the colliding ones are in different targets, else #2;
/// each collision goes to the report.
fn rename_collisions(cmds: &mut [Cmd], ctx: &Context, report: &mut AdapterReport) {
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
}

/// Client requests → net edges to the routes and gRPC methods they reach; a request that
/// reaches none of a known kind goes to the report.
fn net_edges(
    tus: &[&TuHttp],
    refs: &Refs,
    route_list: &[(String, String, usize)],
    rpc_list: &[(String, usize)],
    report: &mut AdapterReport,
) -> Vec<Edge> {
    let ctx = refs.ctx;
    let mut edges = Vec::new();
    let mut done: HashSet<(usize, usize)> = HashSet::new();
    for (unit, t) in tus.iter().enumerate() {
        for q in &t.requests {
            let Some(from) = refs.lookup(&q.from, unit) else {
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
                    ctx: None,
                });
            }
        }
    }
    edges
}

/// Commands, edges and the report from every unit's findings, in unit order (deterministic).
pub fn finish(tus: &[&TuHttp], ctx: &Context) -> Found {
    let mut report = AdapterReport::default();
    let refs = Refs::new(ctx);
    let mut cmds: Vec<Cmd> = Vec::new();
    let mut seen: HashSet<(String, String, String)> = HashSet::new();
    let route_list = routes(tus, &refs, &mut cmds, &mut seen, &mut report);
    report.routes = cmds.len();
    let rpc_list = rpcs(tus, &refs, &mut cmds, &mut seen, &mut report);
    rename_collisions(&mut cmds, ctx, &mut report);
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
    let edges = net_edges(tus, &refs, &route_list, &rpc_list, &mut report);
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
