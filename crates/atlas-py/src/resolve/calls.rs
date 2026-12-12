use super::*;

impl Flow<'_, '_> {
    fn emit_constructor(&mut self, id: &str, kind: EdgeKind, via: Option<&str>) {
        for method in ["__new__", "__init__"] {
            if let Some(target) = self.index.method(self.index.lineage(id), method) {
                self.graph.edge(self.from, &target, kind, via);
            }
        }
    }

    pub(crate) fn emit(&mut self, value: &Value, offset: usize, kind: EdgeKind, via: Option<&str>) {
        let line = self.module.line(offset);
        let mut foreign = |module: &str, attr: &str, class: Option<&str>| {
            if module != "builtins" {
                self.graph.export.external_calls.push(ExternalPyCall {
                    from_id: self.from.into(),
                    module: module.into(),
                    attr: attr.into(),
                    class_name: class.map(str::to_owned),
                    file: self.module.file.clone(),
                    line,
                });
            }
        };
        let (kind, via) = if via.is_none() && matches!(value, Value::Var(_)) {
            (EdgeKind::Dyn, Some("py var"))
        } else {
            (kind, via)
        };
        match value.bare() {
            Value::Known(id) if self.index.classes.contains_key(id) => {
                self.emit_constructor(id, kind, via);
            }
            Value::Instance { class, exact } => {
                if let Some(target) = self.index.method(self.index.lineage(class), "__call__") {
                    self.graph.edge(self.from, &target, kind, via);
                }
                self.overrides(class, *exact, "__call__");
            }
            Value::Union(values) => {
                for value in values {
                    self.emit(value, offset, kind, via);
                }
            }
            Value::Known(id) => self.graph.edge(self.from, id, kind, via),
            Value::External(module, attr) => foreign(module, attr, None),
            Value::Foreign(module, path) => {
                if let Some((class, attr)) = path.split_once('.') {
                    foreign(module, attr, Some(class));
                }
            }
            Value::CSymbol(symbol) => self.graph.export.ctypes_calls.push(CtypesCall {
                from_id: self.from.into(),
                symbol: symbol.clone(),
                file: self.module.file.clone(),
                line,
            }),
            _ => {}
        }
    }

    pub(super) fn call(&mut self, call: &ast::ExprCall) {
        let offset = call.range_start.into();
        if let Expr::Subscript(sub) = call.func.as_ref()
            && let Value::Dict(entries) = self.value(&sub.value)
        {
            let key = literal(&sub.slice);
            for (name, target) in entries {
                if key.is_none_or(|key| key == name) {
                    self.emit(&target, offset, EdgeKind::Dyn, Some("py dict"));
                }
            }
        } else {
            let target = self.value(&call.func);
            self.emit(&target, offset, EdgeKind::Call, None);
            if self.collect {
                let args = call
                    .arguments
                    .args
                    .iter()
                    .map(|arg| self.value(arg))
                    .collect::<Vec<_>>();
                let bound = matches!(call.func.as_ref(), Expr::Attribute(attr)
                    if matches!(self.value(&attr.value).bare(), Value::Instance { .. } | Value::Union(_))
                        || matches!(attr.value.as_ref(), Expr::Call(call) if path(&call.func).as_deref() == Some("super")));
                self.collect_args(target.bare(), &args, bound);
            }
        }
        if let Expr::Attribute(attr) = call.func.as_ref() {
            let receiver = self.value(&attr.value);
            for value in receiver.alternatives() {
                if let Value::Instance { class, exact } = value {
                    self.overrides(class, *exact, attr.attr.as_str());
                }
            }
        }
    }

    fn overrides(&mut self, class: &str, exact: bool, name: &str) {
        if exact {
            return;
        }
        let base = self.index.method(self.index.lineage(class), name);
        for mro in self
            .index
            .mros
            .values()
            .filter(|mro| mro.iter().skip(1).any(|id| id == class))
        {
            if let Some(target) = self.index.method(mro, name)
                && Some(&target) != base.as_ref()
            {
                self.graph
                    .edge(self.from, &target, EdgeKind::Dyn, Some("py dyn"));
            }
        }
    }

    fn collect_args(&mut self, target: &Value, args: &[Value], bound: bool) {
        match target {
            Value::Known(id) if self.index.classes.contains_key(id) => {
                for name in ["__new__", "__init__"] {
                    if let Some(method) = self.index.method(self.index.lineage(id), name) {
                        self.collect_args(&Value::Known(method), args, true);
                    }
                }
            }
            Value::Known(id) => self.collect_params(id, args, bound),
            Value::Instance { class, .. } => {
                if let Some(method) = self.index.method(self.index.lineage(class), "__call__") {
                    self.collect_args(&Value::Known(method), args, true);
                }
            }
            Value::Union(values) => {
                for value in values {
                    self.collect_args(value.bare(), args, bound);
                }
            }
            _ => {}
        }
    }

    fn collect_params(&mut self, id: &str, args: &[Value], bound: bool) {
        if let Some((_, def)) = self.index.defs.get(id) {
            let skip = decorated_as(def, &["classmethod"])
                || (bound && !decorated_as(def, &["staticmethod"]));
            let params = def
                .parameters
                .posonlyargs
                .iter()
                .chain(&def.parameters.args)
                .skip(usize::from(skip));
            let values = self.inference.args.entry(id.into()).or_default();
            for (param, arg) in params.zip(args) {
                if param.parameter.annotation.is_none() && *arg != Value::Unknown {
                    values
                        .entry(param.parameter.name.to_string())
                        .or_default()
                        .merge(arg.bare().clone());
                }
            }
        }
    }
}
