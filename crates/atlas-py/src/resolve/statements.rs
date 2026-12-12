use super::*;

impl<'a> Flow<'a, '_> {
    fn definition_id(&self, name: &ast::Identifier) -> String {
        if self.index.defs.contains_key(self.from) {
            format!("{}.<locals>.{name}", self.from)
        } else if self.index.classes.contains_key(self.from) {
            format!("{}.{name}", self.from)
        } else {
            self.module.id(name)
        }
    }

    fn assign(&mut self, target: &Expr, value: Value) {
        match target {
            Expr::Name(name) => {
                if self.index.classes.contains_key(self.from) && !matches!(value, Value::Unknown) {
                    self.graph
                        .fields
                        .entry(self.from.into())
                        .or_default()
                        .insert(name.id.to_string(), value.clone());
                }
                let value = match &value {
                    Value::Known(id) if self.index.defs.contains_key(id) => {
                        Value::Var(Box::new(value))
                    }
                    Value::External(..) => Value::Var(Box::new(value)),
                    _ => value,
                };
                self.vars.insert(name.id.to_string(), value);
            }
            Expr::Attribute(attr) if value != Value::Unknown => {
                if let (Some(class), Some(receiver)) = (self.class, self.receiver)
                    && matches!(attr.value.as_ref(), Expr::Name(name) if name.id.as_str() == receiver)
                {
                    let field = self
                        .graph
                        .fields
                        .entry(class.into())
                        .or_default()
                        .entry(attr.attr.to_string());
                    if self
                        .from
                        .rsplit_once('.')
                        .is_some_and(|(_, name)| initializer(name))
                    {
                        field.insert_entry(value);
                    } else {
                        field.or_insert(value);
                    }
                }
            }
            Expr::Tuple(tuple) => self.unpack(&tuple.elts, value),
            Expr::List(list) => self.unpack(&list.elts, value),
            _ => {}
        }
    }

    fn unpack(&mut self, targets: &[Expr], value: Value) {
        if let Value::Tuple(values) = value {
            for (target, value) in targets.iter().zip(values) {
                self.assign(target, value);
            }
        } else if let Value::Seq(elem) = value {
            for target in targets {
                self.assign(target, (*elem).clone());
            }
        }
    }

    fn narrow_type(&self, expr: &Expr) -> Value {
        if let Expr::Tuple(tuple) = expr {
            Value::union(tuple.elts.iter().map(|expr| self.narrow_type(expr)))
        } else {
            self.index.instance(&self.value(expr), false)
        }
    }

    fn scoped_binding(&mut self, name: &str, value: Value, body: &'a [Stmt]) {
        let old = self.vars.insert(name.into(), value);
        self.visit_body(body);
        self.vars.remove(name);
        self.vars.extend(old.map(|old| (name.into(), old)));
    }

    fn read_attribute(&mut self, value: &Value, load: bool) {
        for value in value.alternatives() {
            match value {
                Value::Known(id) if self.is_property(id) => {
                    self.graph.edge(self.from, id, EdgeKind::Call, None)
                }
                Value::Getattr(id) if load => {
                    self.executed = true;
                    self.graph
                        .edge(self.from, id, EdgeKind::Dyn, Some("py getattr"));
                }
                _ => {}
            }
        }
    }

    fn function_def(&mut self, def: &'a ast::StmtFunctionDef) {
        entries::decorated(self, def);
        self.visit_parameters(&def.parameters);
        for decorator in &def.decorator_list {
            if let expr @ Expr::Call(_) = &decorator.expression {
                self.emit(
                    &self.value(expr),
                    decorator.range.start().into(),
                    EdgeKind::Call,
                    Some("decorator"),
                );
            }
        }
        if self.index.defs.contains_key(self.from) {
            let id = self.definition_id(&def.name);
            self.vars
                .insert(def.name.to_string(), Value::Known(id.clone()));
            self.inference.closures.insert(id, self.vars.clone());
        }
    }

    fn collect_return(&mut self, stmt_return: &'a ast::StmtReturn) {
        if let Some(expr) = &stmt_return.value {
            let value = self.value(expr).polymorphic();
            let local_fn = matches!(value.bare(), Value::Known(id) if id.contains(".<locals>."));
            if local_fn
                || self.index.defs.get(self.from).is_some_and(|(module, def)| {
                    def.returns.as_deref().is_none_or(|ret| {
                        self.index.annotation(module, ret, self.class) == Value::Unknown
                    })
                })
            {
                self.inference
                    .returns
                    .entry(self.from.into())
                    .or_default()
                    .merge(value);
            }
        }
    }

    fn class_def(&mut self, class: &'a ast::StmtClassDef) {
        self.executed = true;
        let id = self.definition_id(&class.name);
        if self.index.classes.contains_key(&id) {
            self.graph.edge(self.from, &id, EdgeKind::Call, None);
        }
        if let Some(args) = &class.arguments {
            self.visit_arguments(args);
        }
    }

    fn imports(&mut self, stmt: &'a Stmt) {
        for import in self.module.imports(stmt) {
            let wildcard = import.name == "*";
            for import in self.index.expand(import) {
                let mut value = match &import.attr {
                    Some(attr) => self.index.global_member(&import.module, attr),
                    None => Value::Module(import.module),
                };
                if let Value::Getattr(id) = &value {
                    self.read_attribute(&value, true);
                    value = self.returns(id);
                } else if wildcard && value == Value::Unknown {
                    continue;
                }
                self.vars.insert(import.name, value);
            }
        }
    }

    fn assignment(&mut self, assign: &'a ast::StmtAssign) {
        self.visit_expr(&assign.value);
        let value = self.value(&assign.value);
        for target in &assign.targets {
            self.visit_expr(target);
            self.assign(target, value.clone());
        }
    }

    fn annotated_assignment(&mut self, assign: &'a ast::StmtAnnAssign) {
        let annotation = || {
            self.index.annotation(
                self.module,
                &assign.annotation,
                self.class.or_else(|| {
                    self.index
                        .classes
                        .contains_key(self.from)
                        .then_some(self.from)
                }),
            )
        };
        let value = assign.value.as_deref().map(|expr| self.value(expr));
        let value = value
            .filter(|value| {
                !matches!(value, Value::Unknown)
                    && !matches!(value, Value::Dict(entries) if entries.is_empty())
            })
            .unwrap_or_else(annotation);
        self.assign(&assign.target, value);
    }

    fn with_block(&mut self, stmt_with: &'a ast::StmtWith) {
        for item in &stmt_with.items {
            self.visit_expr(&item.context_expr);
            let val = self.value(&item.context_expr);
            let mut bound = val.clone();
            if let Value::Instance { class, .. } = &val {
                let mro = self.index.lineage(class);
                if let Some(enter) = self.index.method(mro, "__enter__") {
                    self.graph.edge(self.from, &enter, EdgeKind::Call, None);
                    let ret = self.returns(&enter);
                    if ret != Value::Unknown {
                        bound = ret;
                    }
                }
                if let Some(exit) = self.index.method(mro, "__exit__") {
                    self.graph.edge(self.from, &exit, EdgeKind::Call, None);
                }
            }
            if let Some(opt) = &item.optional_vars {
                self.assign(opt, bound);
            }
        }
        self.visit_body(&stmt_with.body);
    }

    fn for_loop(&mut self, stmt_for: &'a ast::StmtFor) {
        self.visit_expr(&stmt_for.iter);
        let elem = self.value(&stmt_for.iter).element();
        if !matches!(elem, Value::Unknown) {
            self.assign(&stmt_for.target, elem);
        }
        self.visit_body(&stmt_for.body);
        self.visit_body(&stmt_for.orelse);
    }

    fn if_block(&mut self, stmt_if: &'a ast::StmtIf) {
        if self.from.ends_with("::<module>") && entries::is_main(&stmt_if.test) {
            self.executed = true;
            entries::main_command(self, stmt_if);
        }
        self.visit_expr(&stmt_if.test);
        if let Expr::Call(call) = stmt_if.test.as_ref()
            && path(&call.func).as_deref() == Some("isinstance")
            && let [Expr::Name(name), types] = call.arguments.args.as_ref()
        {
            let original = self.value(&call.arguments.args[0]);
            let value = if matches!(original, Value::Instance { exact: true, .. }) {
                original
            } else {
                self.narrow_type(types)
            };
            self.scoped_binding(name.id.as_str(), value, &stmt_if.body);
        } else {
            self.visit_body(&stmt_if.body);
        }
        for clause in &stmt_if.elif_else_clauses {
            self.visit_elif_else_clause(clause);
        }
    }
}

impl<'a> Visitor<'a> for Flow<'a, '_> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        match stmt {
            Stmt::FunctionDef(def) => self.function_def(def),
            Stmt::Return(stmt_return) if self.collect => {
                self.collect_return(stmt_return);
                visitor::walk_stmt(self, stmt);
            }
            Stmt::ClassDef(class) => self.class_def(class),
            Stmt::Import(_) | Stmt::ImportFrom(_) => self.imports(stmt),
            Stmt::Assign(assign) => self.assignment(assign),
            Stmt::AnnAssign(assign) => {
                visitor::walk_stmt(self, stmt);
                self.annotated_assignment(assign)
            }
            Stmt::With(stmt_with) => self.with_block(stmt_with),
            Stmt::For(stmt_for) => self.for_loop(stmt_for),
            Stmt::If(stmt_if) => self.if_block(stmt_if),
            _ => visitor::walk_stmt(self, stmt),
        }
    }

    fn visit_except_handler(&mut self, handler: &'a ast::ExceptHandler) {
        let ast::ExceptHandler::ExceptHandler(handler) = handler;
        if let Some(expr) = &handler.type_ {
            self.visit_expr(expr);
            if let Some(name) = &handler.name {
                self.scoped_binding(name.as_str(), self.narrow_type(expr), &handler.body);
                return;
            }
        }
        self.visit_body(&handler.body);
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        if let Expr::Attribute(attr) = expr
            && matches!(attr.ctx, ast::ExprContext::Load | ast::ExprContext::Store)
        {
            self.read_attribute(
                &self.attribute(attr),
                matches!(attr.ctx, ast::ExprContext::Load),
            );
        }
        if let Expr::Call(call) = expr {
            self.executed = true;
            self.call(call);
            let coroutine = entries::on_call(self, call);
            if let Some(coroutine) = coroutine {
                self.visit_expr(&call.func);
                visitor::walk_expr(self, coroutine);
                for keyword in &call.arguments.keywords {
                    self.visit_keyword(keyword);
                }
                return;
            }
        }
        visitor::walk_expr(self, expr);
    }
}
