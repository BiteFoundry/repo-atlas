use super::{
    Env, Flow, Graph, Value,
    Value::{Func, Unknown},
    bind_params,
    types::resolve_result_node,
};
use crate::parse::{GoFile, text};
use tree_sitter::Node;

pub(super) fn index_pkg_var_closures(
    graph: &mut Graph,
    file_idx: usize,
    file: &GoFile,
    decl: Node<'_>,
) {
    let mut stack = vec![decl];
    while let Some(cur) = stack.pop() {
        if cur.kind() == "var_spec" {
            index_var_spec(graph, file_idx, file, cur);
        } else {
            let mut c = cur.walk();
            for ch in cur.named_children(&mut c) {
                stack.push(ch);
            }
        }
    }
}

fn index_var_spec(graph: &mut Graph, file_idx: usize, file: &GoFile, cur: Node<'_>) {
    let mut names = Vec::new();
    let mut c = cur.walk();
    for ch in cur.children_by_field_name("name", &mut c) {
        names.push(text(ch, &file.source));
    }
    if let Some(val_list) = cur.child_by_field_name("value") {
        let mut vc = val_list.walk();
        for (i, expr) in val_list.named_children(&mut vc).enumerate() {
            if expr.kind() == "func_literal" {
                index_pkg_literal(
                    graph,
                    file_idx,
                    file,
                    expr,
                    names.get(i).copied().unwrap_or(""),
                );
            } else {
                let parent = format!("{}::<init>", file.pkg_id);
                index_closures(graph, file_idx, file, expr, &parent);
            }
        }
    }
}

fn index_pkg_literal(
    graph: &mut Graph,
    file_idx: usize,
    file: &GoFile,
    expr: Node<'_>,
    local: &str,
) {
    let id = if !local.is_empty() {
        format!("{}::{local}", file.pkg_id)
    } else {
        format!("{}::<func:{}>", file.pkg_id, expr.start_byte())
    };
    let func = file.function(&id, if local.is_empty() { "<func>" } else { local }, expr);
    graph.functions.insert(id.clone(), func);
    graph.defs.insert((file_idx, expr.start_byte()), id.clone());
    if !local.is_empty() {
        graph
            .pkg_funcs
            .insert((file.pkg_id.clone(), local.to_owned()), id.clone());
    }
    if let Some(body) = expr.child_by_field_name("body") {
        index_closures(graph, file_idx, file, body, &id);
    }
}

pub(super) fn index_closures(
    graph: &mut Graph,
    file_idx: usize,
    file: &GoFile,
    node: Node<'_>,
    parent: &str,
) {
    let mut stack = vec![(node, parent.to_owned())];
    while let Some((cur, cur_parent)) = stack.pop() {
        if cur.kind() == "func_literal" {
            let hint = assigned_name(cur, &file.source);
            let (id, name) = if let Some(h) = hint {
                let candidate = format!("{cur_parent}.<locals>.{h}");
                if graph.functions.contains_key(&candidate) {
                    (
                        format!("{cur_parent}.<func:{}>", cur.start_byte()),
                        h.to_owned(),
                    )
                } else {
                    (candidate, h.to_owned())
                }
            } else {
                (
                    format!("{cur_parent}.<func:{}>", cur.start_byte()),
                    format!("<func:{}>", cur.start_byte()),
                )
            };
            let func = file.function(&id, &name, cur);
            graph.functions.insert(id.clone(), func);
            graph.defs.insert((file_idx, cur.start_byte()), id.clone());
            if let Some(body) = cur.child_by_field_name("body") {
                stack.push((body, id));
            }
            continue;
        }
        let mut c = cur.walk();
        let children: Vec<_> = cur.named_children(&mut c).collect();
        for ch in children.into_iter().rev() {
            stack.push((ch, cur_parent.clone()));
        }
    }
}

fn assigned_name<'a>(lit: Node<'_>, src: &'a str) -> Option<&'a str> {
    let list = lit.parent()?;
    if list.kind() != "expression_list" {
        return None;
    }
    let idx = named_child_index(list, lit)?;
    let stmt = list.parent()?;
    match stmt.kind() {
        "short_var_declaration" | "assignment_statement" => {
            let left = stmt.child_by_field_name("left")?;
            let target = left.named_child(idx as u32)?;
            (target.kind() == "identifier").then(|| text(target, src))
        }
        "var_spec" => {
            let mut c = stmt.walk();
            let target = stmt.children_by_field_name("name", &mut c).nth(idx)?;
            Some(text(target, src))
        }
        _ => None,
    }
}

fn named_child_index(parent: Node<'_>, child: Node<'_>) -> Option<usize> {
    let mut c = parent.walk();
    parent
        .named_children(&mut c)
        .position(|n| n.id() == child.id())
}

impl Flow<'_, '_> {
    pub(super) fn eval_func_literal(
        &mut self,
        env: &Env,
        node: Node<'_>,
        route_prefix: Option<String>,
    ) -> Value {
        let Some(id) = self
            .graph
            .defs
            .get(&(self.file_idx, node.start_byte()))
            .cloned()
        else {
            return Unknown;
        };
        self.visit_func_literal(env, node, &id, route_prefix);
        Func(id)
    }

    fn visit_func_literal(
        &mut self,
        outer_env: &Env,
        lit: Node<'_>,
        fn_id: &str,
        route_prefix: Option<String>,
    ) {
        let mut scope = outer_env.clone();
        let mut prefixes = self.prefixes.clone();
        if let Some(params) = lit.child_by_field_name("parameters") {
            bind_params(
                self.graph,
                self.file_idx,
                self.file,
                params,
                &mut scope,
                Some(fn_id),
            );
            if let Some(pfx) = route_prefix {
                // Bind first parameter name of `r.Route("/api", func(r chi.Router) { ... })` to prefix.
                let mut c = params.walk();
                if let Some(first_param) = params
                    .named_children(&mut c)
                    .find(|n| n.kind() == "parameter_declaration")
                    && let Some(name_node) = first_param.child_by_field_name("name")
                {
                    prefixes.insert(text(name_node, &self.file.source).to_owned(), pfx);
                }
            }
        }
        if let Some(res) = lit.child_by_field_name("result") {
            if res.kind() == "parameter_list" {
                bind_params(self.graph, self.file_idx, self.file, res, &mut scope, None);
            }
            if !self.emit {
                let ret = resolve_result_node(self.graph, self.file_idx, self.file, res);
                if ret != Unknown {
                    self.graph.returns.insert(fn_id.to_owned(), ret);
                    self.graph.explicit_returns.insert(fn_id.to_owned());
                }
            }
        }
        let mut inner = Flow {
            graph: self.graph,
            file_idx: self.file_idx,
            file: self.file,
            emit: self.emit,
            from: fn_id,
            prefixes,
        };
        if let Some(body) = lit.child_by_field_name("body") {
            inner.visit_stmt(body, &mut scope);
        }
    }
}
