use super::*;

pub(super) fn walk<'a>(
    index: &mut Index<'a>,
    modules: &'a [Module],
    graph: &mut Graph,
    inference: &mut Inference,
    collect: bool,
) {
    for module in modules {
        let id = module.id("<module>");
        let mut flow = Flow::new(index, graph, inference, collect, module, &id);
        flow.visit_body(&module.ast.body);
        let executed = flow.executed;
        index.globals.insert(&module.name, flow.vars);
        // The first walk's functions are thrown away (`resolve::extract`), so only the second defines.
        if !collect && executed {
            graph.define(module.function("<module>", 0, module.source.len(), &module.ast.body));
        }
    }
    for (id, (module, class)) in &index.classes {
        let mut flow = Flow::new(index, graph, inference, collect, module, id);
        flow.visit_body(&class.body);
    }
    for constructors in [true, false] {
        for (id, (module, def)) in &index.defs {
            let method = !id.contains(".<locals>.")
                && id
                    .rsplit_once('.')
                    .is_some_and(|(class, _)| index.classes.contains_key(class));
            if (method && initializer(def.name.as_str())) == constructors {
                Flow::new(index, graph, inference, collect, module, id).function(def);
            }
        }
    }
}

impl<'a, 'g> Flow<'a, 'g> {
    fn new(
        index: &'g Index<'a>,
        graph: &'g mut Graph,
        inference: &'g mut Inference,
        collect: bool,
        module: &'a Module,
        from: &'g str,
    ) -> Self {
        Self {
            index,
            graph,
            inference,
            collect,
            module,
            from,
            vars: Vars::new(),
            class: None,
            receiver: None,
            executed: false,
        }
    }

    fn enclosing_class<'id>(&self, id: &'id str) -> Option<&'id str> {
        let outer = id.split(".<locals>.").next().unwrap_or(id);
        outer
            .rsplit_once('.')
            .map(|(class, _)| class)
            .filter(|class| self.index.classes.contains_key(*class))
    }

    fn function(&mut self, def: &'a ast::StmtFunctionDef) {
        self.class = self.enclosing_class(self.from);
        let outer = self.from.split(".<locals>.").next().unwrap_or(self.from);
        if let Some(class) = self.class
            && let Some((_, method)) = self.index.defs.get(outer)
            && !decorated_as(method, &["staticmethod"])
            && let Some(first) = method
                .parameters
                .posonlyargs
                .first()
                .or_else(|| method.parameters.args.first())
        {
            let name = first.parameter.name.as_str();
            self.receiver = Some(name);
            if outer == self.from {
                let value = if decorated_as(method, &["classmethod"]) {
                    Value::Known(class.into())
                } else {
                    Value::Instance {
                        class: class.into(),
                        exact: false,
                    }
                };
                self.vars.insert(name.into(), value);
            }
        }
        if let Some(vars) = self.inference.closures.get(self.from) {
            self.vars.clone_from(vars);
        }
        for param in def.parameters.iter() {
            let param = param.as_parameter();
            if outer == self.from && Some(param.name.as_str()) == self.receiver {
                continue;
            }
            let value = param.annotation.as_deref().map_or_else(
                || {
                    self.inference
                        .args
                        .get(self.from)
                        .and_then(|args| args.get(param.name.as_str()))
                        .cloned()
                        .unwrap_or_default()
                },
                |expr| self.index.annotation(self.module, expr, self.class),
            );
            self.vars.insert(param.name.to_string(), value);
        }
        self.visit_body(&def.body);
    }

    pub(super) fn returns(&self, id: &str) -> Value {
        let inferred = self.inference.returns.get(id).cloned().unwrap_or_default();
        if let Some((module, def)) = self.index.defs.get(id)
            && let Some(expr) = &def.returns
        {
            let value = self
                .index
                .annotation(module, expr, self.enclosing_class(id));
            if value != Value::Unknown {
                return if inferred != Value::Unknown {
                    Value::union([value, inferred])
                } else {
                    value
                };
            }
        }
        inferred
    }
}
