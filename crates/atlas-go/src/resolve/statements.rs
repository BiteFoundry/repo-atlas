use super::{
    Env, Flow, Value,
    Value::*,
    types::{record, resolve_type_node, union},
};
use crate::parse::text;
use atlas_model::schema::EdgeKind;
use tree_sitter::Node;

impl Flow<'_, '_> {
    pub(super) fn visit_stmt(&mut self, node: Node<'_>, env: &mut Env) {
        match node.kind() {
            "block" | "statement_list" => self.visit_block(node, env),
            "var_declaration" => self.visit_var_decl(node, env, false),
            "short_var_declaration" | "assignment_statement" => self.visit_assignment(node, env),
            "go_statement" => self.visit_invocation(node, env, EdgeKind::Spawn, "goroutine"),
            "defer_statement" => self.visit_invocation(node, env, EdgeKind::Call, "defer"),
            "return_statement" => self.visit_return(node, env),
            "receive_statement" => self.visit_receive(node, env),
            "labeled_statement" => self.visit_label(node, env),
            _ => self.visit_control(node, env),
        }
    }

    fn visit_block(&mut self, node: Node<'_>, env: &Env) {
        let mut scope = env.clone();
        let mut c = node.walk();
        for ch in node.named_children(&mut c) {
            self.visit_stmt(ch, &mut scope);
        }
    }

    fn visit_label(&mut self, node: Node<'_>, env: &mut Env) {
        let mut c = node.walk();
        for ch in node.named_children(&mut c) {
            if !matches!(ch.kind(), "label_name" | "comment") {
                self.visit_stmt(ch, env);
            }
        }
    }

    fn visit_invocation(&mut self, node: Node<'_>, env: &Env, kind: EdgeKind, via: &'static str) {
        if let Some(expr) = node.named_child(0) {
            if expr.kind() == "call_expression" {
                self.eval_call(env, expr, kind, via);
            } else {
                self.eval_expr(env, expr);
            }
        }
    }

    fn visit_receive(&mut self, node: Node<'_>, env: &mut Env) {
        if let Some(right) = node.child_by_field_name("right") {
            let v = self.eval_expr(env, right);
            if let Some(left) = node.child_by_field_name("left")
                && let Some(first) = left.named_child(0)
                && first.kind() == "identifier"
            {
                let name = text(first, &self.file.source);
                if name != "_" && v != Unknown {
                    env.insert(name.to_owned(), v);
                }
            }
        }
    }

    fn visit_return(&mut self, node: Node<'_>, env: &Env) {
        let vals: Vec<Value> = node
            .named_child(0)
            .map(|list| {
                let mut c = list.walk();
                list.named_children(&mut c)
                    .map(|e| self.eval_expr(env, e))
                    .collect()
            })
            .unwrap_or_default();
        if self.emit {
            return;
        }
        if !self.graph.explicit_returns.contains(self.from) {
            let ret = match vals.len() {
                0 => Unknown,
                1 => vals.into_iter().next().unwrap().strip_param(),
                _ => Tuple(vals.into_iter().map(Value::strip_param).collect()),
            };
            record(&mut self.graph.returns, self.from.to_owned(), ret);
        } else if matches!(
            self.graph.returns.get(self.from).map(Value::bare),
            Some(Iface(_))
        ) {
            self.narrow_return(vals);
        }
    }

    fn narrow_return(&mut self, vals: Vec<Value>) {
        let narrowed = (vals.len() == 1)
            .then(|| vals.into_iter().next().unwrap().strip_param())
            .filter(|v| {
                *v != Unknown
                    && v.alternatives()
                        .all(|p| matches!(p.bare(), Instance { .. }))
            });
        if let Some(v) = narrowed {
            record(&mut self.graph.body_returns, self.from.to_owned(), v);
        } else {
            self.graph.body_returns_unknown.insert(self.from.to_owned());
        }
    }

    pub(super) fn visit_var_decl(&mut self, node: Node<'_>, env: &mut Env, is_pkg: bool) {
        let mut stack = vec![node];
        while let Some(cur) = stack.pop() {
            if cur.kind() == "var_spec" {
                let mut names = Vec::new();
                let mut c = cur.walk();
                for n in cur.children_by_field_name("name", &mut c) {
                    names.push(text(n, &self.file.source).to_owned());
                }
                let ann_ty = cur.child_by_field_name("type").map_or(Unknown, |t| {
                    resolve_type_node(self.graph, self.file_idx, self.file, t)
                });
                let rhs = expression_list(cur, "value");
                let rhs_vals: Vec<Value> = rhs.iter().map(|e| self.eval_expr(env, *e)).collect();
                let unpacked = unpack_rhs(&rhs_vals, names.len());
                for (i, name) in names.into_iter().enumerate() {
                    if name == "_" {
                        continue;
                    }
                    let mut v = unpacked.get(i).cloned().unwrap_or(Unknown);
                    if v == Unknown {
                        v = ann_ty.clone();
                    }
                    let v = binding_value(v, rhs.get(i));
                    if v != Unknown {
                        if is_pkg {
                            self.graph
                                .pkg_vars
                                .insert((self.file.pkg_id.clone(), name), v);
                        } else {
                            env.insert(name, v);
                        }
                    }
                }
            } else {
                let mut c = cur.walk();
                let kids: Vec<_> = cur.named_children(&mut c).collect();
                for k in kids.into_iter().rev() {
                    stack.push(k);
                }
            }
        }
    }

    fn visit_assignment(&mut self, node: Node<'_>, env: &mut Env) {
        let lhs = expression_list(node, "left");
        let rhs = expression_list(node, "right");

        // Detect `v1 := r.Group("/v1")` route group prefix assignment.
        if lhs.len() == 1
            && rhs.len() == 1
            && lhs[0].kind() == "identifier"
            && let Some(pfx) = self.group_prefix_call(rhs[0])
        {
            self.prefixes
                .insert(text(lhs[0], &self.file.source).to_owned(), pfx);
        }

        let rhs_vals: Vec<Value> = rhs.iter().map(|e| self.eval_expr(env, *e)).collect();
        let unpacked = unpack_rhs(&rhs_vals, lhs.len());
        for (i, target) in lhs.into_iter().enumerate() {
            let value = unpacked.get(i).cloned().unwrap_or(Unknown);
            let v = binding_value(value, rhs.get(i));
            match target.kind() {
                "identifier" => {
                    let name = text(target, &self.file.source);
                    if name != "_" && v != Unknown {
                        env.insert(name.to_owned(), v);
                    }
                }
                "selector_expression" => self.assign_field(env, target, v),
                _ => {
                    self.eval_expr(env, target);
                }
            }
        }
    }

    fn assign_field(&mut self, env: &Env, target: Node<'_>, v: Value) {
        if !self.emit
            && v != Unknown
            && let Some(op) = target.child_by_field_name("operand")
            && let Some(field) = target.child_by_field_name("field")
        {
            let base = self.eval_expr(env, op);
            let fname = text(field, &self.file.source);
            for part in base.alternatives() {
                if let Instance { typ, .. } = part.bare() {
                    record(
                        &mut self.graph.fields,
                        (typ.clone(), fname.to_owned()),
                        v.clone(),
                    );
                }
            }
        }
    }
}

fn expression_list<'a>(node: Node<'a>, field: &str) -> Vec<Node<'a>> {
    node.child_by_field_name(field)
        .map(|list| list.named_children(&mut list.walk()).collect())
        .unwrap_or_default()
}

fn binding_value(v: Value, rhs: Option<&Node<'_>>) -> Value {
    if matches!(v.bare(), Func(_)) && rhs.is_none_or(|n| n.kind() != "func_literal") {
        Var(Box::new(v))
    } else {
        v
    }
}

fn unpack_rhs(rhs: &[Value], lhs_len: usize) -> Vec<Value> {
    if rhs.len() == 1 && lhs_len > 1 {
        let mut out = Vec::with_capacity(lhs_len);
        for i in 0..lhs_len {
            let item = union(rhs[0].alternatives().map(|v| match v.bare() {
                Tuple(items) => items.get(i).cloned().unwrap_or(Unknown),
                other if i == 0 => other.clone(),
                _ => Unknown,
            }));
            out.push(item);
        }
        out
    } else {
        rhs.to_vec()
    }
}
