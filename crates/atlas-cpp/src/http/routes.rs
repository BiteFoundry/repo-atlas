use super::reader::{
    HTTPLIB_VERBS, blueprint_class, blueprint_key, class_of, first_literal, literal, qualified,
    receiver, verb_name, verbs_in,
};
use super::{Blueprint, FnRef, Mount, Reader, Request, Route};
use crate::parse::origin;
use clang::{Entity, EntityKind, EntityVisitResult};

impl Reader<'_> {
    /// Record a framework call and report whether the body needs a Beast router scan.
    pub(super) fn framework_call(
        &mut self,
        c: Entity,
        r: Entity,
        f: Entity,
        from: &Option<FnRef>,
        name: &str,
    ) -> bool {
        // only the framework calls below depend on the callee's class
        let framework = HTTPLIB_VERBS.contains(&name)
            || matches!(
                name,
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
        match (class.as_str(), name) {
            ("crow::Blueprint", "Blueprint") if f.get_kind() == EntityKind::Constructor => {
                self.blueprint_base(&c, &f);
            }
            ("httplib::Server", n) => self.server_call(&c, &r, from, n),
            ("httplib::Client" | "httplib::ClientImpl" | "httplib::SSLClient", n)
                if HTTPLIB_VERBS.contains(&n) =>
            {
                self.client_request(&c, from, n);
            }
            (k, "operator()") if k.starts_with("crow::") => self.crow_route(&c, from),
            ("crow::Crow" | "crow::Blueprint", "register_blueprint") => {
                self.crow_mount(&c, class == "crow::Blueprint");
            }
            ("drogon::HttpAppFramework", "registerHandler") => {
                self.drogon_handler(&c, from);
            }
            ("drogon::HttpController", "registerMethod") => {
                self.drogon_method(&c, &f, from);
            }
            (k, "target") if k.starts_with("boost::beast::http::") => return true,
            _ => self.rpc_call(&c, &r, from, name),
        }
        false
    }

    fn server_call(&mut self, c: &Entity, r: &Entity, from: &Option<FnRef>, name: &str) {
        match name {
            n if HTTPLIB_VERBS.contains(&n) => self.httplib_route(c, from, &verb_name(n)),
            "set_error_handler" => self.error_handler(c, from),
            "set_mount_point" => {
                if let Some(p) = first_literal(c) {
                    self.inline(c, from, "SERVICE", p);
                }
            }
            _ => self.rpc_call(c, r, from, name),
        }
    }

    fn error_handler(&mut self, c: &Entity, from: &Option<FnRef>) {
        // a repository function given by name as the fallback is a command (C3-5)
        let handler = c
            .get_arguments()
            .and_then(|a| a.into_iter().next())
            .and_then(|h| self.named_handler(&h));
        self.route(
            c,
            from,
            vec!["FALLBACK".into()],
            String::new(),
            handler,
            None,
        );
    }

    fn client_request(&mut self, c: &Entity, from: &Option<FnRef>, n: &str) {
        if let (Some(p), Some(from), Some(at)) = (first_literal(c), from.clone(), self.loc(c))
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

    /// A Crow blueprint: a variable of type `crow::Blueprint` made from a literal prefix.
    pub(super) fn var(&mut self, v: Entity) {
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

    pub(super) fn route(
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
        let mut verbs = Vec::new();
        let Some((call, kind)) = crow_rule(*object, &mut verbs) else {
            return;
        };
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
}

fn crow_rule<'tu>(object: Entity<'tu>, verbs: &mut Vec<String>) -> Option<(Entity<'tu>, String)> {
    let mut rule: Option<(Entity<'tu>, String)> = None;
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
    check(object, verbs);
    object.visit_children(|x, _| {
        check(x, verbs);
        EntityVisitResult::Recurse
    });
    rule
}

/// Drogon's query placeholders (`/login?user={name}`) are not part of the path.
pub(super) fn strip_query(p: &str) -> String {
    p.split('?').next().unwrap_or(p).to_string()
}

/// The path of a URL as written in code (Rust's `url_path`): `/v1/x`, `http://h/v1/x` → `/v1/x`.
pub(super) fn url_path(s: &str) -> Option<String> {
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
