use super::*;

impl Flow<'_, '_> {
    pub(super) fn attribute(&self, expr: &ast::ExprAttribute) -> Value {
        if let Expr::Call(call) = expr.value.as_ref()
            && path(&call.func).as_deref() == Some("super")
            && let Some(class) = self.class
        {
            return self
                .index
                .method(&self.index.lineage(class)[1..], expr.attr.as_str())
                .map(Value::Known)
                .unwrap_or_default();
        }
        self.index.attribute(
            &self.value(&expr.value),
            expr.attr.as_str(),
            &self.graph.fields,
        )
    }

    fn property_result(&self, value: Value) -> Value {
        match value {
            Value::Known(id) if self.is_property(&id) => self.returns(&id),
            Value::Getattr(id) => self.returns(&id),
            Value::Union(values) => {
                Value::union(values.into_iter().map(|value| self.property_result(value)))
            }
            value => value,
        }
    }

    pub(super) fn is_property(&self, id: &str) -> bool {
        self.index.defs.get(id).is_some_and(|(_, def)| {
            decorated_as(
                def,
                &["property", "cached_property", "functools.cached_property"],
            ) || def
                .decorator_list
                .iter()
                .any(|dec| path(&dec.expression).is_some_and(|name| name.ends_with(".setter")))
        })
    }

    fn call_result(&self, value: &Value) -> Value {
        match value.bare() {
            Value::Known(id) if self.index.defs.contains_key(id) => self.returns(id),
            Value::Instance { class, .. } => self
                .index
                .method(self.index.lineage(class), "__call__")
                .map_or(Value::Unknown, |id| self.returns(&id)),
            Value::Union(values) => {
                Value::union(values.iter().map(|value| self.call_result(value)))
            }
            value => self.index.instance(value, true),
        }
    }

    pub(crate) fn value(&self, expr: &Expr) -> Value {
        match expr {
            Expr::Name(name) => self
                .vars
                .get(name.id.as_str())
                .cloned()
                .unwrap_or_else(|| self.index.global(&self.module.name, name.id.as_str())),
            Expr::Attribute(attr) => self.property_result(self.attribute(attr)),
            Expr::Call(call) => self.call_value(call),
            Expr::Subscript(sub) => match self.value(&sub.value) {
                Value::Mapping(_, value) => *value,
                Value::Dict(values) => literal(&sub.slice)
                    .and_then(|key| values.get(key).cloned())
                    .unwrap_or_default(),
                value => value.element(),
            },
            Expr::Tuple(tuple) => {
                Value::Tuple(tuple.elts.iter().map(|expr| self.value(expr)).collect())
            }
            Expr::List(list) => self.sequence(&list.elts),
            Expr::Set(set) => self.sequence(&set.elts),
            Expr::Dict(dict) => Value::Dict(
                dict.items
                    .iter()
                    .filter_map(|item| {
                        Some((literal(item.key.as_ref()?)?.into(), self.value(&item.value)))
                    })
                    .collect(),
            ),
            _ => Value::Unknown,
        }
    }

    fn sequence(&self, items: &[Expr]) -> Value {
        let elem = Value::union(items.iter().map(|expr| self.value(expr)));
        if elem == Value::Unknown {
            Value::Unknown
        } else {
            Value::Seq(Box::new(elem))
        }
    }

    fn call_value(&self, call: &ast::ExprCall) -> Value {
        if let Some(name) = path(&call.func) {
            let short = name.rsplit('.').next().unwrap_or(&name);
            match (short, call.arguments.args.as_ref()) {
                ("enumerate", [arg, ..]) => {
                    return Value::Seq(Box::new(Value::Tuple(vec![
                        Value::Unknown,
                        self.value(arg).element(),
                    ])));
                }
                ("cast", [_, val]) => return self.value(val),
                ("type", [arg]) => {
                    return Value::union(self.value(arg).alternatives().iter().filter_map(
                        |v| match v {
                            Value::Instance { class, .. } => Some(Value::Known(class.clone())),
                            _ => None,
                        },
                    ));
                }
                _ => {}
            }
        }
        if let Expr::Attribute(attr) = call.func.as_ref()
            && let Value::Mapping(key, value) = self.value(&attr.value)
        {
            return match attr.attr.as_str() {
                "items" => Value::Seq(Box::new(Value::Tuple(vec![*key, *value]))),
                "values" => Value::Seq(value),
                "keys" => Value::Seq(key),
                "get" | "pop" => *value,
                _ => Value::Unknown,
            };
        }
        self.call_result(&self.value(&call.func))
    }
}
