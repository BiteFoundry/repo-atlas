use super::*;

impl Flow<'_, '_> {
    pub(super) fn targets(
        &self,
        env: &Env,
        callee: &Node,
        construct: bool,
    ) -> Vec<(String, &'static str)> {
        let key = member(callee);
        let receiver = self.value(env, &callee["object"]);
        let value = if callee["object"].is_null() {
            self.value(env, callee)
        } else {
            self.graph.property(&receiver, key)
        };
        if construct || kind(callee) == "Super" {
            return value
                .alternatives()
                .filter_map(|v| match v.bare() {
                    Known(class) | Instance { class, .. } => {
                        self.graph.method(class, "constructor", false)
                    }
                    _ => None,
                })
                .map(|id| (id, ""))
                .collect();
        }

        let via = match (kind(callee), callee["computed"] == true, value.bare()) {
            ("MemberExpression", true, _) if !matches!(receiver.bare(), Module(_)) => "ts dict",
            ("CallExpression", _, _) if member(&callee["callee"]) == "get" => "ts dict",
            _ if matches!(value, Var(_)) => "ts var",
            _ => "",
        };
        let mut targets = Vec::new();
        for part in value.alternatives() {
            if let Known(id) = part.bare() {
                targets.push((id.clone(), via));
            }
            if let Module(module) = part.bare()
                && let Known(id) = self
                    .graph
                    .lookup(module, "default", true, &mut HashSet::new())
            {
                targets.push((id, via));
            }
        }

        self.add_overrides(&mut targets, &receiver, key);
        targets
    }

    fn add_overrides(
        &self,
        targets: &mut Vec<(String, &'static str)>,
        receiver: &Value,
        key: &str,
    ) {
        for part in receiver.alternatives() {
            if let Instance {
                class,
                exact: false,
            } = part.bare()
            {
                let children = lineage(&self.graph.derived, class);
                for method in children
                    .into_iter()
                    .skip(1)
                    .filter_map(|c| self.graph.method(c, key, false))
                {
                    if !targets.iter().any(|(id, _)| id == &method) {
                        targets.push((method, "ts dyn"));
                    }
                }
            }
        }
    }

    pub(super) fn edge(&mut self, to: &str, kind: EdgeKind, via: &'static str) {
        if self.emit && self.graph.functions.contains_key(to) {
            let (from, to) = (self.from.to_owned(), to.to_owned());
            self.graph.edges.insert(
                (from.clone(), to.clone(), kind.as_str(), via),
                Edge {
                    from,
                    to,
                    kind,
                    cond: None,
                    via: (!via.is_empty()).then(|| via.into()),
                    conf: (!via.is_empty()).then_some(Confidence::Inferred),
                    ctx: None,
                    sites: None,
                    candidates: None,
                },
            );
        }
    }

    pub(super) fn callback(&mut self, value: &Value, kind: EdgeKind, via: &'static str) {
        for part in value.alternatives() {
            if let Known(id) = part.bare() {
                self.edge(id, kind, via);
            }
        }
    }

    pub(super) fn call(&mut self, node: &Node, env: &Env) {
        self.module_node();
        let callee = &node["callee"];
        let targets = self.targets(env, callee, kind(node) == "NewExpression");
        let args: Vec<_> = items(&node["arguments"])
            .map(|arg| self.value(env, arg))
            .collect();
        for (to, via) in targets {
            if self.emit {
                self.edge(
                    &to,
                    if via.is_empty() {
                        EdgeKind::Call
                    } else {
                        EdgeKind::Dyn
                    },
                    via,
                );
            } else {
                for (i, arg) in args.iter().enumerate() {
                    record(&mut self.graph.args, (to.clone(), i), arg.clone());
                }
            }
        }
        if self.emit && kind(node) == "CallExpression" {
            let method = member(callee);
            let key = name(callee);
            if let Some(arg) = args.first() {
                if matches!(key, "setTimeout" | "setInterval") {
                    self.callback(arg, EdgeKind::Spawn, "ts spawn");
                }
                if matches!(
                    method,
                    "map" | "filter" | "forEach" | "reduce" | "sort" | "then" | "catch" | "finally"
                ) {
                    self.callback(arg, EdgeKind::Call, "ts callback");
                }
            }
            let value = self.value(env, callee);
            self.graph
                .entries
                .call(self.module, self.from, node, &value, &args);
        }
    }
}
