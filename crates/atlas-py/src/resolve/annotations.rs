use super::*;

impl Index<'_> {
    fn generic_annotation(
        &self,
        module: &Module,
        sub: &ast::ExprSubscript,
        class: Option<&str>,
    ) -> Value {
        let resolve = |expr| self.annotation(module, expr, class);
        let name = path(&sub.value).unwrap_or_default();
        let args = match sub.slice.as_ref() {
            Expr::Tuple(tuple) => tuple.elts.as_slice(),
            arg => std::slice::from_ref(arg),
        };
        match (name.rsplit('.').next().unwrap_or_default(), args) {
            ("Optional", [arg]) => resolve(arg),
            ("Union", args) => Value::union(args.iter().map(resolve)),
            ("list" | "List" | "Sequence" | "Iterable" | "set" | "Set" | "Iterator", [arg]) => {
                Value::Seq(Box::new(resolve(arg)))
            }
            ("dict" | "Dict" | "Mapping", [key, value]) => {
                Value::Mapping(Box::new(resolve(key)), Box::new(resolve(value)))
            }
            ("tuple" | "Tuple", [arg, Expr::EllipsisLiteral(_)]) => {
                Value::Seq(Box::new(resolve(arg)))
            }
            ("tuple" | "Tuple", args) => Value::Tuple(args.iter().map(resolve).collect()),
            ("type" | "Type", [arg]) => self.named_type(module, arg),
            ("Callable", _) => Value::Unknown,
            _ => self.instance(&self.named_type(module, &sub.value), false),
        }
    }

    pub(super) fn annotation(&self, module: &Module, expr: &Expr, class: Option<&str>) -> Value {
        let resolve = |expr| self.annotation(module, expr, class);
        match expr {
            Expr::BinOp(bin) if bin.op == ast::Operator::BitOr => {
                return Value::union([resolve(&bin.left), resolve(&bin.right)]);
            }
            Expr::Subscript(sub) => return self.generic_annotation(module, sub, class),
            _ => {}
        }
        if let Some(parsed) =
            literal(expr).and_then(|text| ruff_python_parser::parse_expression(text).ok())
            && !matches!(parsed.syntax().body.as_ref(), Expr::StringLiteral(_))
        {
            return self.annotation(module, &parsed.syntax().body, class);
        }
        if path(expr)
            .as_deref()
            .is_some_and(|name| name == "Self" || name.ends_with(".Self"))
        {
            return class.map_or(Value::Unknown, |class| Value::Instance {
                class: class.into(),
                exact: false,
            });
        }
        self.instance(&self.named_type(module, expr), false)
    }

    pub(super) fn instance(&self, value: &Value, exact: bool) -> Value {
        match value.bare() {
            Value::Known(class) if self.classes.contains_key(class) => Value::Instance {
                class: class.clone(),
                exact,
            },
            Value::External(module, loader)
                if module == "ctypes" && matches!(loader.as_str(), "CDLL" | "WinDLL" | "PyDLL") =>
            {
                Value::Native
            }
            Value::External(module, class) => Value::Foreign(module.clone(), class.clone()),
            _ => Value::Unknown,
        }
    }

    pub(super) fn named_type(&self, module: &Module, expr: &Expr) -> Value {
        if let Expr::Subscript(sub) = expr {
            return self.named_type(module, &sub.value);
        }
        let Some(name) = path(expr).or_else(|| literal(expr).map(str::to_owned)) else {
            return Value::Unknown;
        };
        let mut parts = name.split('.');
        let root = self.global(&module.name, parts.next().unwrap_or_default());
        parts.fold(root, |value, attr| {
            self.attribute(&value, attr, &HashMap::new())
        })
    }
}
