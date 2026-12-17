use super::*;

impl Graph {
    pub(super) fn walk(&mut self, calls: &[Call<'_>], scope: Scope<'_>, vars: &mut Vars) {
        let definitions = scope.from.is_empty();
        for call in calls {
            let w = &call.words;
            for word in w {
                self.walk(&word.subs, scope, vars);
            }
            let name = arg(w, 0).map(normalized).unwrap_or_default();
            let namespace = name == "namespace" && arg(w, 1) == Some("eval");
            let class = name == "oo::class" && arg(w, 1) == Some("create");
            if namespace || class {
                self.walk_scope(w, scope, vars, namespace);
                continue;
            }
            if let Some((symbol, body)) = procedure(name, w, scope) {
                self.walk_procedure(call, scope, name == "proc", symbol, body);
                continue;
            }
            if definitions && name == "namespace" && !scope.local {
                self.namespace(scope.ns, w);
            }

            self.update_vars(name, w, scope, vars);
            if !definitions {
                self.record_invocation(name, w, scope, vars, call.code.at.line);
            }
            self.walk_bodies(name, w, scope, vars);
        }
    }

    fn walk_scope(&mut self, w: &[Word<'_>], scope: Scope<'_>, vars: &Vars, namespace: bool) {
        let definitions = scope.from.is_empty();
        let class = !namespace;
        let symbol = arg(w, 2).or_else(|| {
            match self
                .var(scope, vars, w.get(2)?.var?)
                .filter(|_| namespace)?
            {
                Value::Prefix((ns, None), _) => Some(ns.as_str()),
                _ => None,
            }
        });
        if let Some(symbol) = symbol {
            let symbol = qualified(scope.ns, symbol);
            if class && definitions {
                self.classes.insert(symbol.clone());
            }
            let nested = Scope {
                ns: if namespace { &symbol } else { scope.ns },
                class: class.then_some(symbol.as_str()),
                local: false,
                ..scope
            };
            if let Some(body) = w.get(3) {
                if let Some(body) = literal_body(body) {
                    self.walk(&body.script(), nested, &mut Vars::new());
                } else if namespace && definitions && body.quoted {
                    for call in body.text.script() {
                        if arg(&call.words, 0).map(normalized) == Some("namespace") {
                            self.namespace(&symbol, &call.words);
                        }
                    }
                }
            }
        }
    }

    fn walk_procedure(
        &mut self,
        call: &Call<'_>,
        scope: Scope<'_>,
        proc: bool,
        symbol: &str,
        body: Text<'_>,
    ) {
        let ns = if proc {
            scope.ns
        } else {
            scope.class.unwrap_or_default()
        };
        let name = qualified(ns, symbol);
        let mut nested = Scope {
            ns: if proc { split_name(&name).0 } else { scope.ns },
            class: scope.class.filter(|_| !proc),
            local: true,
            ..scope
        };
        let id;
        if scope.from.is_empty() {
            id = self.define(&name, scope.file, call.code, call.comment);
            self.export.procs.insert(name.clone(), id);
        } else if let Some(target) = self.export.procs.get(&name) {
            id = target.clone();
            nested.from = &id;
        }
        self.walk(&body.script(), nested, &mut Vars::new());
    }

    fn update_vars(&mut self, name: &str, w: &[Word<'_>], scope: Scope<'_>, vars: &mut Vars) {
        let definitions = scope.from.is_empty();
        match (name, &w[1..]) {
            ("set", [key, word]) if let Some(var) = key.literal() => {
                let value = self.value(scope, vars, word);
                self.assign_var(scope, vars, var, value, definitions);
            }
            ("unset", args) => {
                for var in args.iter().filter_map(Word::literal) {
                    self.assign_var(scope, vars, var, None, definitions);
                }
            }
            ("global", args) if scope.local && !definitions => {
                for var in args.iter().filter_map(Word::literal) {
                    self.seed_var("", vars, var);
                }
            }
            ("variable", args) => {
                for pair in args.chunks(2) {
                    let Some(var) = arg(pair, 0) else { continue };
                    if let Some(word) = pair.get(1) {
                        let key = if scope.local { split_name(var).1 } else { var };
                        let value = self.value(scope, vars, word);
                        self.assign_var(scope, vars, key, value, definitions);
                    } else if scope.local && !definitions {
                        self.seed_var(scope.ns, vars, var);
                    }
                }
            }
            _ => {}
        }
    }

    fn record_invocation(
        &mut self,
        name: &str,
        w: &[Word<'_>],
        scope: Scope<'_>,
        vars: &Vars,
        line: u32,
    ) {
        let i = eval_index(name, w);
        let kind = scope.kind.unwrap_or(EdgeKind::Call);
        let dynamic = w
            .get(i)
            .and_then(|word| self.var(scope, vars, word.var?)?.target(arg(w, i + 1)));
        if let Some((target, ns)) = dynamic {
            let scope = Scope {
                ns: ns.as_deref().unwrap_or(scope.ns),
                ..scope
            };
            self.record(scope, target, line, scope.kind.unwrap_or(EdgeKind::Dyn));
        } else if let ("my", Some(class), Some(method)) = (name, scope.class, arg(w, 1)) {
            self.record(scope, (format!("::{class}::{method}"), None), line, kind);
        } else if let Some(target) = invocation(w) {
            self.record(scope, target, line, kind);
        }
        if name == "source"
            && let Some(to) = self.source(scope.file, &w[w.len() - 1])
        {
            self.edge(scope.from, &to, kind);
        }
        if name == "after" && w.len() >= 3 && !matches!(arg(w, 1), Some("cancel" | "info")) {
            self.after(scope, &w[2], vars);
        }
        if let Some(site) = registration(name, w) {
            self.ui(scope, site, vars);
        }
    }

    fn walk_bodies(&mut self, name: &str, w: &[Word<'_>], scope: Scope<'_>, vars: &mut Vars) {
        let mut subs = Vec::new();
        let scripts = bodies(name, w, &mut subs);
        self.walk(&subs, scope, vars);
        for body in scripts {
            let mut local = vars.clone();
            self.walk(&body.script(), scope, &mut local);
            vars.retain(|name, value| local.get(name) == Some(value));
        }
    }

    fn value(&self, scope: Scope<'_>, vars: &Vars, word: &Word<'_>) -> Option<Value> {
        if let Some(name) = word.var {
            return self.var(scope, vars, name).cloned();
        }
        let ns = scope.ns;
        if let Some(w) = substituted_words(word)
            && let Some(head) = arg(w, 0)
        {
            if normalized(head) == "namespace" && arg(w, 1) == Some("current") {
                return Some(Value::Prefix((format!("::{ns}"), None), None));
            }
            if arg(w, 1) == Some("new")
                && let Some(class) = self.class(ns, head)
            {
                return Some(Value::Object(class.clone()));
            }
        }
        prefix(word, ns)
    }

    pub(super) fn class(&self, ns: &str, name: &str) -> Option<&String> {
        self.classes
            .get(&qualified(ns, name))
            .or_else(|| self.classes.get(normalized(name)))
    }

    fn var<'s>(&'s self, scope: Scope<'_>, vars: &'s Vars, name: &str) -> Option<&'s Value> {
        vars.get(name).or_else(|| {
            let base = name.split('(').next().unwrap_or(name);
            if !scope.local || base.contains("::") {
                self.ns_vars.get(&qualified(scope.ns, name))
            } else {
                None
            }
        })
    }

    pub(super) fn callback_target(
        &self,
        scope: Scope<'_>,
        vars: &Vars,
        word: &Word<'_>,
    ) -> Option<(Invocation, Option<String>)> {
        if let Some(name) = word.var {
            self.var(scope, vars, name)?.target(None)
        } else if word.bracket {
            prefix(word, scope.ns)?.target(None)
        } else {
            None
        }
    }

    fn seed_var(&self, ns: &str, vars: &mut Vars, name: &str) {
        let key = qualified(ns, name);
        let (_, local) = split_name(name);
        // The variable and its array elements `key(..)`, which sort from `key(` up to `key)`.
        let elements = self.ns_vars.range(format!("{key}(")..format!("{key})"));
        for (var, value) in self.ns_vars.get_key_value(&key).into_iter().chain(elements) {
            let suffix = &var[key.len()..];
            vars.insert(format!("{local}{suffix}"), value.clone());
        }
    }

    fn assign_var(
        &mut self,
        scope: Scope<'_>,
        vars: &mut Vars,
        var: &str,
        value: Option<Value>,
        definitions: bool,
    ) {
        if definitions && !scope.local {
            let full = qualified(scope.ns, var);
            self.ns_vars.remove(&full);
            if let Some(value) = &value {
                self.ns_vars.insert(full, value.clone());
            }
        }
        vars.remove(var);
        if let Some(value) = value {
            vars.insert(var.into(), value);
        }
    }
}

fn procedure<'a, 's>(
    name: &str,
    w: &'s [Word<'a>],
    scope: Scope<'_>,
) -> Option<(&'s str, Text<'a>)> {
    let (symbol, body) = match (name, scope.class, scope.local) {
        ("proc", _, _) | ("method", Some(_), false) => (arg(w, 1)?, 3),
        ("constructor", Some(_), false) => ("constructor", 2),
        ("destructor", Some(_), false) => ("destructor", 1),
        _ => return None,
    };

    Some((symbol, literal_body(w.get(body)?)?))
}
