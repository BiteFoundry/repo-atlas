use super::{Env, Flow, Value::*, types::resolve_type_node};
use crate::parse::text;
use tree_sitter::Node;

impl Flow<'_, '_> {
    pub(super) fn visit_control(&mut self, node: Node<'_>, env: &Env) {
        match node.kind() {
            "if_statement" => self.visit_if(node, env),
            "for_statement" => self.visit_for(node, env),
            "type_switch_statement" => self.visit_type_switch(node, env),
            "expression_switch_statement" | "select_statement" => self.visit_switch(node, env),
            _ => self.eval_children(env, node),
        }
    }

    fn visit_if(&mut self, node: Node<'_>, env: &Env) {
        let mut scope = env.clone();
        if let Some(init) = node.child_by_field_name("initializer") {
            self.visit_stmt(init, &mut scope);
        }
        if let Some(cond) = node.child_by_field_name("condition") {
            self.eval_expr(&scope, cond);
        }
        if let Some(cons) = node.child_by_field_name("consequence") {
            self.visit_stmt(cons, &mut scope.clone());
        }
        if let Some(alt) = node.child_by_field_name("alternative") {
            self.visit_stmt(alt, &mut scope);
        }
    }

    fn visit_for(&mut self, node: Node<'_>, env: &Env) {
        let mut scope = env.clone();
        let mut c = node.walk();
        for ch in node.named_children(&mut c) {
            match ch.kind() {
                "for_clause" => {
                    if let Some(init) = ch.child_by_field_name("initializer") {
                        self.visit_stmt(init, &mut scope);
                    }
                    if let Some(cond) = ch.child_by_field_name("condition") {
                        self.eval_expr(&scope, cond);
                    }
                    if let Some(upd) = ch.child_by_field_name("update") {
                        self.visit_stmt(upd, &mut scope);
                    }
                }
                "range_clause" => self.visit_range(ch, &mut scope),
                "block" => self.visit_stmt(ch, &mut scope),
                _ => {
                    self.eval_expr(&scope, ch);
                }
            }
        }
    }

    fn visit_range(&mut self, node: Node<'_>, scope: &mut Env) {
        let Some(right) = node.child_by_field_name("right") else {
            return;
        };
        let seq = self.eval_expr(scope, right);
        let elem = self.unwrap_container_elem(&seq);
        let Some(left) = node.child_by_field_name("left") else {
            return;
        };
        let target = match left.named_child_count() {
            1 if matches!(seq.bare(), Chan(_)) => left.named_child(0),
            _ => left.named_child(1),
        };
        if let Some(var) = target
            && var.kind() == "identifier"
        {
            let name = text(var, &self.file.source);
            if name != "_" && elem != Unknown {
                scope.insert(name.to_owned(), elem);
            }
        }
    }

    fn switch_scope(&mut self, node: Node<'_>, env: &Env) -> Env {
        let mut scope = env.clone();
        if let Some(init) = node.child_by_field_name("initializer") {
            self.visit_stmt(init, &mut scope);
        }
        if let Some(val) = node.child_by_field_name("value") {
            self.eval_expr(&scope, val);
        }
        scope
    }

    fn visit_type_switch(&mut self, node: Node<'_>, env: &Env) {
        let scope = self.switch_scope(node, env);
        let alias = node
            .child_by_field_name("alias")
            .and_then(|a| a.named_child(0))
            .map(|n| text(n, &self.file.source).to_owned());
        let mut c = node.walk();
        for ch in node.named_children(&mut c) {
            match ch.kind() {
                "type_case" => self.visit_type_case(ch, &scope, alias.as_deref()),
                "default_case" => {
                    let mut sc = ch.walk();
                    for st in ch.named_children(&mut sc) {
                        if st.kind() == "statement_list" {
                            self.visit_stmt(st, &mut scope.clone());
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn visit_type_case(&mut self, ch: Node<'_>, scope: &Env, alias: Option<&str>) {
        let mut case_env = scope.clone();
        if let Some(var_name) = alias {
            let mut tc = ch.walk();
            let types: Vec<_> = ch
                .children_by_field_name("type", &mut tc)
                .filter(|n| n.is_named())
                .collect();
            if types.len() == 1 {
                let resolved = resolve_type_node(self.graph, self.file_idx, self.file, types[0]);
                if resolved != Unknown {
                    case_env.insert(var_name.to_owned(), resolved);
                }
            }
        }
        let mut sc = ch.walk();
        for st in ch.named_children(&mut sc) {
            if st.kind() == "statement_list" {
                self.visit_stmt(st, &mut case_env);
            }
        }
    }

    fn visit_switch(&mut self, node: Node<'_>, env: &Env) {
        let scope = self.switch_scope(node, env);
        let mut c = node.walk();
        for ch in node.named_children(&mut c) {
            if matches!(
                ch.kind(),
                "expression_case" | "default_case" | "communication_case"
            ) {
                let mut case_env = scope.clone();
                let mut sc = ch.walk();
                for sub in ch.named_children(&mut sc) {
                    if matches!(
                        sub.kind(),
                        "statement_list"
                            | "receive_statement"
                            | "send_statement"
                            | "short_var_declaration"
                    ) {
                        self.visit_stmt(sub, &mut case_env);
                    } else {
                        self.eval_expr(&case_env, sub);
                    }
                }
            }
        }
    }
}
