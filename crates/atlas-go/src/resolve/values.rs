use super::{
    Env, Flow, Value,
    Value::*,
    types::{lookup_type, lookup_type_in_pkg, record, resolve_type_node, union},
};
use crate::parse::{text, unquote};
use atlas_model::schema::EdgeKind;
use std::collections::{HashSet, VecDeque};
use tree_sitter::Node;

impl Flow<'_, '_> {
    pub(super) fn resolve_method(&self, typ: &str, name: &str) -> Option<String> {
        let mut queue = VecDeque::from([typ]);
        let mut seen = HashSet::new();
        while let Some(cur) = queue.pop_front() {
            if !seen.insert(cur) {
                continue;
            }
            if let Some((m, _)) = self.graph.methods.get(&(cur.to_owned(), name.to_owned())) {
                return Some(m.clone());
            }
            if let Some(embs) = self.graph.embeds.get(cur) {
                for e in embs {
                    if !self.graph.iface_methods.contains_key(e) {
                        queue.push_back(e.as_str());
                    }
                }
            }
        }
        None
    }

    pub(super) fn resolve_field(&self, typ: &str, name: &str) -> Value {
        let mut queue = VecDeque::from([typ]);
        let mut seen = HashSet::new();
        while let Some(cur) = queue.pop_front() {
            if !seen.insert(cur) {
                continue;
            }
            if let Some(v) = self.graph.fields.get(&(cur.to_owned(), name.to_owned())) {
                return v.clone();
            }
            if let Some(embs) = self.graph.embeds.get(cur) {
                for e in embs {
                    queue.push_back(e.as_str());
                }
            }
        }
        Unknown
    }

    fn lookup_ident(&self, env: &Env, name: &str) -> Value {
        if let Some(v) = env.get(name) {
            return v.clone();
        }
        if let Some(v) = self.graph.file_imports[self.file_idx].aliases.get(name) {
            return v.clone();
        }
        let key = (self.file.pkg_id.clone(), name.to_owned());
        if let Some(fn_id) = self.graph.pkg_funcs.get(&key) {
            return Func(fn_id.clone());
        }
        if let Some(v) = self.graph.pkg_vars.get(&key) {
            return v.clone();
        }
        let ty = lookup_type(self.graph, self.file_idx, &self.file.pkg_id, name);
        if ty != Unknown {
            return ty;
        }
        for dot_pkg in &self.graph.file_imports[self.file_idx].dots {
            let dkey = (dot_pkg.clone(), name.to_owned());
            if let Some(fn_id) = self.graph.pkg_funcs.get(&dkey) {
                return Func(fn_id.clone());
            }
            if let Some(v) = self.graph.pkg_vars.get(&dkey) {
                return v.clone();
            }
        }
        Unknown
    }

    fn selector_value(&self, base: &Value, field: &str) -> Value {
        union(
            base.alternatives()
                .map(|part| self.select_member(part.bare(), field)),
        )
    }

    fn select_member(&self, part: &Value, field: &str) -> Value {
        match part {
            Pkg(pkg_id) => {
                let key = (pkg_id.clone(), field.to_owned());
                if let Some(fn_id) = self.graph.pkg_funcs.get(&key) {
                    Func(fn_id.clone())
                } else if let Some(v) = self.graph.pkg_vars.get(&key) {
                    v.clone()
                } else {
                    lookup_type_in_pkg(self.graph, pkg_id, field)
                }
            }
            Instance { typ, .. } => {
                if let Some(m) = self.resolve_method(typ, field) {
                    return Func(m);
                }
                let value = self.resolve_field(typ, field);
                if value != Unknown {
                    return value;
                }
                union(self.embedded_methods(typ, field).map(Func))
            }
            Iface(id) => union(self.interface_methods(id, field).map(Func)),
            _ => Unknown,
        }
    }

    pub(super) fn interface_methods<'a>(
        &'a self,
        id: &str,
        field: &'a str,
    ) -> impl Iterator<Item = String> + 'a {
        self.graph
            .iface_impls
            .get(id)
            .into_iter()
            .flatten()
            .filter_map(move |typ| self.resolve_method(typ, field))
    }

    pub(super) fn embedded_methods<'a>(
        &'a self,
        typ: &str,
        field: &'a str,
    ) -> impl Iterator<Item = String> + 'a {
        self.graph
            .embeds
            .get(typ)
            .into_iter()
            .flatten()
            .flat_map(move |id| self.interface_methods(id, field))
    }

    pub(super) fn unwrap_container_elem(&self, value: &Value) -> Value {
        union(value.alternatives().map(|part| match part.bare() {
            Seq(v) | Mapping(v) | Chan(v) => (**v).clone(),
            Instance { typ, .. } => {
                if let Some(under) = self.graph.underlying.get(typ) {
                    self.unwrap_container_elem(under)
                } else {
                    Unknown
                }
            }
            _ => Unknown,
        }))
    }

    pub(super) fn eval_expr(&mut self, env: &Env, node: Node<'_>) -> Value {
        match node.kind() {
            "identifier" => self.lookup_ident(env, text(node, &self.file.source)),
            "parenthesized_expression" => node
                .named_child(0)
                .map_or(Unknown, |n| self.eval_expr(env, n)),
            "unary_expression" => self.eval_unary(env, node),
            "selector_expression" => self.eval_selector(env, node),
            "type_instantiation_expression" => node
                .child_by_field_name("type")
                .map_or(Unknown, |n| self.eval_expr(env, n)),
            "index_expression" => self.eval_index(env, node),
            "slice_expression" => node
                .child_by_field_name("operand")
                .map_or(Unknown, |n| self.eval_expr(env, n)),
            "type_assertion_expression" => {
                let ty = node.child_by_field_name("type").map_or(Unknown, |t| {
                    resolve_type_node(self.graph, self.file_idx, self.file, t)
                });
                Tuple(vec![ty, Unknown])
            }
            "type_conversion_expression" => self.eval_conversion(env, node),
            "composite_literal" => self.eval_composite_literal(env, node),
            "func_literal" => self.eval_func_literal(env, node, None),
            "call_expression" => self.eval_call(env, node, EdgeKind::Call, ""),
            _ => {
                self.eval_children(env, node);
                Unknown
            }
        }
    }

    // Visit nested expressions (binary, etc.) so calls inside them are never missed.
    pub(super) fn eval_children(&mut self, env: &Env, node: Node<'_>) {
        for child in node.named_children(&mut node.walk()) {
            self.eval_expr(env, child);
        }
    }

    fn eval_unary(&mut self, env: &Env, node: Node<'_>) -> Value {
        let op = node
            .child_by_field_name("operator")
            .map_or("", |n| text(n, &self.file.source));
        let inner = node
            .child_by_field_name("operand")
            .map_or(Unknown, |n| self.eval_expr(env, n));
        if op == "<-" {
            self.unwrap_container_elem(&inner)
        } else {
            inner
        }
    }

    fn eval_selector(&mut self, env: &Env, node: Node<'_>) -> Value {
        let Some(op) = node.child_by_field_name("operand") else {
            return Unknown;
        };
        let Some(field) = node.child_by_field_name("field") else {
            return Unknown;
        };
        let base = self.eval_expr(env, op);
        self.selector_value(&base, text(field, &self.file.source))
    }

    fn eval_index(&mut self, env: &Env, node: Node<'_>) -> Value {
        let Some(op) = node.child_by_field_name("operand") else {
            return Unknown;
        };
        let base = self.eval_expr(env, op);
        if matches!(base.bare(), Func(_)) {
            base
        } else {
            self.unwrap_container_elem(&base)
        }
    }

    fn eval_conversion(&mut self, env: &Env, node: Node<'_>) -> Value {
        let arg = node
            .child_by_field_name("operand")
            .map_or(Unknown, |n| self.eval_expr(env, n));
        if let Some(ty) = node.child_by_field_name("type")
            && ty.kind() == "generic_type"
            && let Some(inner) = ty.child_by_field_name("type")
        {
            let base = self.generic_base(env, inner);
            for part in base.alternatives() {
                if let Func(id) = part.bare() {
                    if self.emit {
                        self.emit_edge(id, EdgeKind::Call, "");
                    } else {
                        record(&mut self.graph.args, (id.clone(), 0), arg.clone());
                    }
                    return self.graph.returns.get(id).cloned().unwrap_or(Unknown);
                }
            }
        }
        Unknown
    }

    fn generic_base(&self, env: &Env, inner: Node<'_>) -> Value {
        match inner.kind() {
            "type_identifier" => self.lookup_ident(env, text(inner, &self.file.source)),
            "qualified_type" => {
                let pkg = inner.child_by_field_name("package").map_or(Unknown, |n| {
                    self.lookup_ident(env, text(n, &self.file.source))
                });
                let name = inner
                    .child_by_field_name("name")
                    .map_or("", |n| text(n, &self.file.source));
                self.selector_value(&pkg, name)
            }
            _ => Unknown,
        }
    }

    fn eval_composite_literal(&mut self, env: &Env, node: Node<'_>) -> Value {
        let Some(ty_node) = node.child_by_field_name("type") else {
            return Unknown;
        };
        let ty_text = text(ty_node, &self.file.source);
        let ty_val = resolve_type_node(self.graph, self.file_idx, self.file, ty_node);
        let mut elem_vals = Vec::new();
        let mut cobra_use: Option<String> = None;
        let mut cobra_run: Option<String> = None;

        if let Some(body) = node.child_by_field_name("body") {
            let mut c = body.walk();
            for item in body.named_children(&mut c) {
                let Some((key, vn)) = literal_element(item, &self.file.source) else {
                    continue;
                };
                let val = self.eval_expr(env, vn);
                if let Some(k) = key {
                    self.record_field(&ty_val, k, &val);
                    match k {
                        "Use" => cobra_use = unquote(vn, &self.file.source),
                        "Run" | "RunE" => {
                            if let Func(fid) = val.bare() {
                                cobra_run = Some(fid.clone());
                            }
                        }
                        _ => {}
                    }
                }
                if val != Unknown {
                    elem_vals.push(val);
                }
            }
        }

        if self.emit && cobra_run.is_some() {
            self.graph.entries.check_cobra_command(
                self.file,
                node,
                ty_text,
                cobra_use.as_deref(),
                cobra_run.as_deref(),
            );
        }

        infer_container(ty_val, elem_vals)
    }

    fn record_field(&mut self, ty_val: &Value, k: &str, val: &Value) {
        if !self.emit
            && *val != Unknown
            && let Instance { typ, .. } = ty_val.bare()
        {
            record(
                &mut self.graph.fields,
                (typ.clone(), k.to_owned()),
                val.clone(),
            );
        }
    }
}

fn literal_element<'tree, 'src>(
    item: Node<'tree>,
    src: &'src str,
) -> Option<(Option<&'src str>, Node<'tree>)> {
    match item.kind() {
        "keyed_element" => {
            let key = item
                .child_by_field_name("key")
                .and_then(|n| n.named_child(0))
                .map(|n| text(n, src));
            let val = item.child_by_field_name("value")?.named_child(0)?;
            Some((key, val))
        }
        "literal_element" => Some((None, item.named_child(0)?)),
        _ => None,
    }
}

fn infer_container(ty_val: Value, elem_vals: Vec<Value>) -> Value {
    match ty_val {
        Seq(inner) if *inner == Unknown && !elem_vals.is_empty() => Seq(Box::new(union(elem_vals))),
        Mapping(inner) if *inner == Unknown && !elem_vals.is_empty() => {
            Mapping(Box::new(union(elem_vals)))
        }
        other => other,
    }
}
