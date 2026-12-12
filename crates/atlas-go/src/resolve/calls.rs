use super::{
    Env, Flow, Value,
    Value::*,
    types::{record, resolve_type_node, union},
};
use crate::{
    entries::join_route,
    parse::{text, unquote},
};
use atlas_model::schema::{Confidence, Edge, EdgeKind};
use tree_sitter::Node;

type Target = (String, EdgeKind, &'static str);

#[derive(Default)]
struct Callee {
    targets: Vec<Target>,
    method_name: String,
    recv_prefix: String,
}

impl Callee {
    fn add_functions(&mut self, value: &Value, kind: EdgeKind, via: &'static str) {
        for part in value.alternatives() {
            if let Func(id) = part.bare() {
                self.targets.push((id.clone(), kind, via));
            }
        }
    }

    fn add_interface_methods(&mut self, methods: impl Iterator<Item = String>) {
        self.targets
            .extend(methods.map(|m| (m, EdgeKind::Dyn, "go iface")));
    }
}

impl Flow<'_, '_> {
    pub(super) fn eval_call(
        &mut self,
        env: &Env,
        node: Node<'_>,
        call_kind: EdgeKind,
        call_via: &'static str,
    ) -> Value {
        let Some(callee) = node.child_by_field_name("function") else {
            return Unknown;
        };
        let arg_nodes: Vec<Node<'_>> = node
            .child_by_field_name("arguments")
            .map(|args| {
                let mut c = args.walk();
                args.named_children(&mut c).collect()
            })
            .unwrap_or_default();

        if callee.kind() == "identifier"
            && let Some(value) = self.eval_builtin(env, text(callee, &self.file.source), &arg_nodes)
        {
            return value;
        }

        let mut arg_values = self.eval_arguments(env, callee, &arg_nodes);
        // Handle `http.HandlerFunc(myHandler)` type conversion transparently (only on `net/http`).
        if callee.kind() == "selector_expression"
            && let Some(op) = callee.child_by_field_name("operand")
            && let Some(field) = callee.child_by_field_name("field")
            && text(field, &self.file.source) == "HandlerFunc"
            && arg_values.len() == 1
            && matches!(self.eval_expr(env, op).bare(), ExtPkg(p) if p == "net/http")
        {
            return arg_values.pop().unwrap();
        }

        let resolved = self.resolve_callee(env, callee);
        self.apply_targets(&resolved.targets, &arg_values, call_kind, call_via);
        if self.emit && !resolved.method_name.is_empty() {
            self.check_http_registration(node, &resolved, &arg_nodes, &arg_values);
        }

        union(
            resolved
                .targets
                .iter()
                .filter_map(|(id, _, _)| self.graph.returns.get(id).cloned()),
        )
    }

    fn check_http_registration(
        &mut self,
        node: Node<'_>,
        callee: &Callee,
        arg_nodes: &[Node<'_>],
        arg_values: &[Value],
    ) {
        let handlers: Vec<_> = arg_values
            .iter()
            .map(|val| match val.bare() {
                Func(id) => Some(id.clone()),
                Instance { typ, .. } => self.resolve_method(typ, "ServeHTTP"),
                _ => None,
            })
            .collect();
        self.graph.entries.check_http_call(
            self.file,
            node,
            &callee.method_name,
            &callee.recv_prefix,
            arg_nodes,
            &handlers,
        );
    }

    fn eval_builtin(&mut self, env: &Env, name: &str, arg_nodes: &[Node<'_>]) -> Option<Value> {
        match name {
            "new" | "make" => {
                if name == "make" {
                    for a in arg_nodes.iter().skip(1) {
                        self.eval_expr(env, *a);
                    }
                }
                Some(arg_nodes.first().map_or(Unknown, |t| {
                    resolve_type_node(self.graph, self.file_idx, self.file, *t)
                }))
            }
            "append" => {
                let mut vals: Vec<Value> =
                    arg_nodes.iter().map(|a| self.eval_expr(env, *a)).collect();
                let Some(first) = vals.first() else {
                    return Some(Unknown);
                };
                let mut elems = vec![self.unwrap_container_elem(first)];
                elems.extend(vals.drain(1..));
                Some(Seq(Box::new(union(elems))))
            }
            _ => None,
        }
    }

    fn eval_arguments(
        &mut self,
        env: &Env,
        callee: Node<'_>,
        arg_nodes: &[Node<'_>],
    ) -> Vec<Value> {
        // Check chi-style `r.Route("/api", func(r chi.Router) { ... })` route prefix propagation.
        let route_sub_prefix = if callee.kind() == "selector_expression"
            && let Some(field) = callee.child_by_field_name("field")
            && text(field, &self.file.source) == "Route"
            && arg_nodes.len() >= 2
            && let Some(sub) = unquote(arg_nodes[0], &self.file.source)
        {
            let base_p = callee
                .child_by_field_name("operand")
                .map(|op| self.receiver_prefix(op))
                .unwrap_or_default();
            Some(join_route(&base_p, &sub))
        } else {
            None
        };

        // Evaluate arguments (passing route prefix if `r.Route` wraps a func literal).
        let mut arg_values = Vec::with_capacity(arg_nodes.len());
        for (i, arg) in arg_nodes.iter().enumerate() {
            if i == 1 && arg.kind() == "func_literal" {
                arg_values.push(self.eval_func_literal(env, *arg, route_sub_prefix.clone()));
            } else {
                arg_values.push(self.eval_expr(env, *arg));
            }
        }
        arg_values
    }

    fn apply_targets(
        &mut self,
        targets: &[Target],
        arg_values: &[Value],
        call_kind: EdgeKind,
        call_via: &'static str,
    ) {
        // Record args in Pass 2a; emit edges in Pass 2b.
        for (to, edge_kind, via) in targets {
            let final_kind = if call_kind == EdgeKind::Spawn {
                EdgeKind::Spawn
            } else {
                *edge_kind
            };
            let final_via = if !call_via.is_empty() { call_via } else { *via };
            if self.emit {
                self.emit_edge(to, final_kind, final_via);
            } else {
                for (i, arg) in arg_values.iter().enumerate() {
                    record(&mut self.graph.args, (to.clone(), i), arg.clone());
                }
            }
        }
    }

    fn receiver_prefix(&self, node: Node<'_>) -> String {
        if node.kind() == "identifier" {
            self.prefixes
                .get(text(node, &self.file.source))
                .cloned()
                .unwrap_or_default()
        } else {
            String::new()
        }
    }

    fn resolve_callee(&mut self, env: &Env, callee: Node<'_>) -> Callee {
        let mut result = Callee::default();
        match callee.kind() {
            "selector_expression" => self.resolve_selector(env, callee, &mut result),
            "index_expression" => self.resolve_index(env, callee, &mut result),
            "type_instantiation_expression" => {
                if let Some(inner) = callee.child_by_field_name("type") {
                    return self.resolve_callee(env, inner);
                }
            }
            "func_literal" => {
                let val = self.eval_expr(env, callee);
                if let Func(id) = val.bare() {
                    result.targets.push((id.clone(), EdgeKind::Call, ""));
                }
            }
            _ => self.resolve_direct(env, callee, &mut result),
        }
        result
    }

    fn resolve_direct(&mut self, env: &Env, callee: Node<'_>, result: &mut Callee) {
        let val = self.eval_expr(env, callee);
        let is_var = matches!(val, Var(_))
            || (callee.kind() == "identifier" && env.contains_key(text(callee, &self.file.source)));

        if is_var {
            result.add_functions(&val, EdgeKind::Dyn, "go var");
        } else {
            result.add_functions(&val, EdgeKind::Call, "");
        }
    }

    fn resolve_selector(&mut self, env: &Env, callee: Node<'_>, result: &mut Callee) {
        let Some(op) = callee.child_by_field_name("operand") else {
            return;
        };
        let Some(field) = callee.child_by_field_name("field") else {
            return;
        };
        let fname = text(field, &self.file.source);
        result.method_name = fname.to_owned();
        result.recv_prefix = self.receiver_prefix(op);
        let base = self.eval_expr(env, op);

        for part in base.alternatives() {
            match part.bare() {
                Pkg(id) => self.resolve_package_call(id, fname, result),
                Instance { typ, .. } => self.resolve_instance_call(typ, fname, result),
                Iface(id) => result.add_interface_methods(self.interface_methods(id, fname)),
                _ => {}
            }
        }
    }

    fn resolve_package_call(&self, pkg_id: &str, fname: &str, result: &mut Callee) {
        let key = (pkg_id.to_owned(), fname.to_owned());
        if let Some(id) = self.graph.pkg_funcs.get(&key) {
            result.targets.push((id.clone(), EdgeKind::Call, ""));
        } else if let Some(value) = self.graph.pkg_vars.get(&key) {
            result.add_functions(value, EdgeKind::Dyn, "go var");
        }
    }

    fn resolve_instance_call(&self, typ: &str, fname: &str, result: &mut Callee) {
        if let Some(m) = self.resolve_method(typ, fname) {
            result.targets.push((m, EdgeKind::Call, ""));
            return;
        }
        let value = self.resolve_field(typ, fname);
        if value != Unknown {
            result.add_functions(&value, EdgeKind::Dyn, "go var");
        } else {
            result.add_interface_methods(self.embedded_methods(typ, fname));
        }
    }

    fn resolve_index(&mut self, env: &Env, callee: Node<'_>, result: &mut Callee) {
        let op = callee.child_by_field_name("operand");
        let base = op.map_or(Unknown, |n| self.eval_expr(env, n));
        result.add_functions(&base, EdgeKind::Call, "");
        if result.targets.is_empty() {
            let via = if base.alternatives().any(|v| matches!(v.bare(), Mapping(_))) {
                "go map"
            } else {
                "go slice"
            };
            let elem = self.unwrap_container_elem(&base);
            result.add_functions(&elem, EdgeKind::Dyn, via);
        }
    }

    pub(super) fn emit_edge(&mut self, to: &str, kind: EdgeKind, via: &'static str) {
        if self.emit && self.graph.functions.contains_key(to) {
            let (from, to) = (self.from.to_owned(), to.to_owned());
            let inferred = !via.is_empty() && via != "defer" && via != "goroutine";
            self.graph.edges.insert(
                (from.clone(), to.clone(), kind.as_str(), via),
                Edge {
                    from,
                    to,
                    kind,
                    cond: None,
                    via: (!via.is_empty()).then(|| via.into()),
                    conf: inferred.then_some(Confidence::Inferred),
                    ctx: None,
                    sites: None,
                    candidates: None,
                },
            );
        }
    }

    pub(super) fn group_prefix_call(&self, expr: Node<'_>) -> Option<String> {
        if expr.kind() != "call_expression" {
            return None;
        }
        let callee = expr.child_by_field_name("function")?;
        if callee.kind() != "selector_expression" {
            return None;
        }
        let field = callee.child_by_field_name("field")?;
        if !matches!(text(field, &self.file.source), "Group" | "PathPrefix") {
            return None;
        }
        let args = expr.child_by_field_name("arguments")?;
        let first = args.named_child(0)?;
        let sub = unquote(first, &self.file.source)?;
        let base = callee
            .child_by_field_name("operand")
            .map(|op| self.receiver_prefix(op))
            .unwrap_or_default();
        Some(join_route(&base, &sub))
    }
}
