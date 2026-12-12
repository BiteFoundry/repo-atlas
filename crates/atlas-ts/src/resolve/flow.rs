use super::*;

impl Flow<'_, '_> {
    pub(super) fn visit(&mut self, node: &Node, env: &mut Env) {
        if routine(node)
            && let Some(id) = self.definition(node).map(str::to_owned)
        {
            return self.visit_routine(node, env, id);
        }
        match kind(node) {
            "Program" | "BlockStatement" => {
                for child in items(&node["body"]) {
                    self.visit(child, env);
                }
            }
            "VariableDeclarator" => self.variable(node, env),
            "ClassDeclaration" | "ClassExpression" => self.class_body(node, env),
            "IfStatement" => self.if_statement(node, env),
            "ForOfStatement" => self.for_of(node, env),
            _ => self.visit_expression(node, env),
        }
    }

    fn visit_expression(&mut self, node: &Node, env: &mut Env) {
        match kind(node) {
            "CallExpression" | "NewExpression" => self.call(node, env),
            "MemberExpression" if self.emit => self.getter(node, env),
            "JSXOpeningElement" => self.jsx(node, env),
            "AssignmentExpression" => self.assign(env, &node["left"], &node["right"]),
            "ReturnStatement" if !self.emit => {
                let value = self.value(env, &node["argument"]).strip_param();
                record(&mut self.graph.returns, self.from.into(), value);
            }
            "ExportDefaultDeclaration" if !routine(&node["declaration"]) => {
                let value = self.value(env, &node["declaration"]);
                env.insert("default".into(), value);
            }
            _ => {}
        }
        for child in children(node) {
            self.visit(child, env);
        }
    }

    fn visit_routine(&mut self, node: &Node, env: &Env, id: String) {
        let mut scope = env.clone();
        scope.extend(
            self.graph
                .scopes
                .get(&id)
                .into_iter()
                .flatten()
                .map(|(k, v)| (k.clone(), v.clone())),
        );
        for (i, p) in items(&node["params"]).enumerate() {
            let left = if kind(p) == "AssignmentPattern" {
                &p["left"]
            } else {
                p
            };
            let mut ty = self.ty(env, &left["typeAnnotation"]);
            if ty == Unknown && kind(p) == "AssignmentPattern" {
                ty = self.value(env, &p["right"]);
            }
            let arg = self
                .graph
                .args
                .get(&(id.clone(), i))
                .cloned()
                .unwrap_or_default();
            let value = if ty != Unknown {
                ty
            } else if arg == Unknown {
                Unknown
            } else if matches!(arg.bare(), Known(_)) {
                Var(Box::new(Param(Box::new(arg))))
            } else {
                Param(Box::new(arg))
            };
            self.bind(&mut scope, p, value);
        }
        let class = self
            .graph
            .owners
            .get(&id)
            .cloned()
            .unwrap_or_else(|| self.class.into());
        let ty = self.ty(env, &node["returnType"]);
        let mut flow = Flow {
            graph: self.graph,
            from: &id,
            class: &class,
            ..*self
        };
        let body = &node["body"];
        flow.visit(body, &mut scope);
        if !self.emit && node["expression"] == true {
            let result = self.value(&scope, body).strip_param();
            record(&mut self.graph.returns, id.clone(), result);
        }
        if !self.emit && ty != Unknown {
            self.graph.returns.insert(id, ty);
        }
    }

    fn variable(&mut self, node: &Node, env: &mut Env) {
        let init = &node["init"];
        let pattern = &node["id"];
        self.visit(init, env);
        let mut value = self.value(env, init);
        if value == Unknown {
            value = self.ty(env, &pattern["typeAnnotation"]);
        }
        if matches!(value.bare(), Known(id) if self.graph.functions.contains_key(id))
            && !routine(init)
        {
            value = Var(Box::new(value));
        }
        if kind(pattern) == "ArrayPattern" && kind(init) == "ArrayExpression" {
            for (i, part) in items(&pattern["elements"]).enumerate() {
                self.bind(env, part, self.value(env, &init["elements"][i]));
            }
        } else {
            self.bind(env, pattern, value);
        }
        self.module_node();
    }

    fn class_body(&mut self, node: &Node, env: &mut Env) {
        if let Some(class) = self.definition(node).map(str::to_owned) {
            for member in items(&node["body"]["body"]) {
                let value = &member["value"];
                if kind(member) != "PropertyDefinition"
                    || routine(value)
                    || member["static"] == true
                {
                    self.visit(member, env);
                } else if !self.emit {
                    let key = name(&member["key"]).into();
                    let ty = self.value(env, value);
                    let ty = if ty == Unknown {
                        self.ty(env, &member["typeAnnotation"])
                    } else {
                        ty
                    };
                    record(&mut self.graph.fields, (class.clone(), key), ty);
                }
            }
        }
    }

    fn if_statement(&mut self, node: &Node, env: &mut Env) {
        let test = &node["test"];
        self.visit(test, env);
        let mut yes = env.clone();
        if test["operator"] == "instanceof"
            && kind(&test["left"]) == "Identifier"
            && let Known(class) = self.value(env, &test["right"])
        {
            yes.insert(
                name(&test["left"]).into(),
                Instance {
                    class,
                    exact: false,
                },
            );
        }
        self.visit(&node["consequent"], &mut yes);
        self.visit(&node["alternate"], &mut env.clone());
    }

    fn for_of(&mut self, node: &Node, env: &mut Env) {
        self.visit(&node["right"], env);
        let pattern = &node["left"]["declarations"][0]["id"];
        let item = self.graph.property(&self.value(env, &node["right"]), "");
        let mut scope = env.clone();
        self.bind(&mut scope, pattern, item);
        self.visit(&node["body"], &mut scope);
    }

    fn getter(&mut self, node: &Node, env: &Env) {
        let val = self
            .graph
            .property(&self.value(env, &node["object"]), member(node));
        for part in val.alternatives() {
            if let Known(id) = part.bare()
                && self.graph.getters.contains(id)
            {
                self.edge(id, EdgeKind::Call, "");
            }
        }
    }

    fn jsx(&mut self, node: &Node, env: &Env) {
        self.module_node();
        let tag = &node["name"];
        if [name(tag), member(tag)]
            .iter()
            .any(|tag| tag.starts_with(char::is_uppercase))
        {
            self.callback(&self.value(env, tag), EdgeKind::Call, "");
        }
        for prop in items(&node["attributes"]) {
            self.callback(
                &self.value(env, &prop["value"]["expression"]),
                EdgeKind::Call,
                "ts callback",
            );
        }
    }

    fn bind(&self, env: &mut Env, pattern: &Node, value: Value) {
        match kind(pattern) {
            "Identifier" => {
                env.insert(name(pattern).into(), value);
            }
            "ObjectPattern" => {
                for p in items(&pattern["properties"]) {
                    self.bind(
                        env,
                        &p["value"],
                        self.graph.property(&value, name(&p["key"])),
                    );
                }
            }
            "ArrayPattern" => {
                for (i, p) in items(&pattern["elements"]).enumerate() {
                    let elem = union(value.alternatives().map(|v| match v.bare() {
                        Tuple(items) => items.get(i).cloned().unwrap_or(Unknown),
                        other => self.graph.property(other, ""),
                    }));
                    self.bind(env, p, elem);
                }
            }
            "AssignmentPattern" => self.bind(env, &pattern["left"], value),
            _ => {}
        }
    }

    fn assign(&mut self, env: &mut Env, left: &Node, right: &Node) {
        let value = self.value(env, right);
        let key = member(left);
        match (
            kind(left),
            kind(&left["object"]),
            name(&left["object"]),
            key,
        ) {
            ("Identifier", _, _, _) => self.bind(env, left, Var(Box::new(value))),
            ("MemberExpression", "ThisExpression", _, _) if !self.emit => {
                record(
                    &mut self.graph.fields,
                    (self.class.into(), key.into()),
                    value,
                );
            }
            ("MemberExpression", _, "module", "exports") => {
                env.insert("exports".into(), value);
            }
            ("MemberExpression", _, "exports", _) => {
                let exports = env
                    .entry("exports".into())
                    .or_insert_with(|| Obj(Env::new()));
                if let Obj(exports) = exports {
                    exports.insert(key.into(), value);
                }
            }
            _ => {}
        }
    }

    pub(super) fn module_node(&mut self) {
        if self.from.ends_with("::<module>") {
            self.graph
                .functions
                .entry(self.from.into())
                .or_insert_with(|| self.module.function(self.from, &self.module.ast, 0));
        }
    }
}
