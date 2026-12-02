use crate::{
    GoExport,
    parse::{GoFile, text, unquote},
};
use atlas_model::schema::{Command, Test};
use std::collections::HashSet;
use tree_sitter::Node;

#[derive(Default)]
pub(crate) struct Entries {
    pub commands: Vec<Command>,
    pub tests: Vec<Test>,
    pub export: GoExport,
    seen_cmds: HashSet<String>,
}

impl Entries {
    pub fn add_command(
        &mut self,
        file: &GoFile,
        node: Node<'_>,
        (group, verb, label): (&str, &str, &str),
        root: &str,
    ) {
        let label = if label.trim().is_empty() { verb } else { label };
        let offset = node.start_byte();
        let id = format!("go:{}:{offset}:{verb}:{label}", file.file);
        if !self.seen_cmds.insert(id.clone()) {
            return;
        }
        let line = node.start_position().row + 1;
        self.commands.push(Command {
            id,
            group: group.into(),
            verb: verb.into(),
            label: label.into(),
            root: root.into(),
            desc: None,
            reg: Some(format!("{}:{line}", file.file)),
        });
    }

    pub fn add_test(&mut self, file: &GoFile, node: Node<'_>, name: &str, fn_id: &str) {
        let offset = node.start_byte();
        self.tests.push(Test {
            id: Some(format!("go:{}:{offset}:test", file.file)),
            name: name.to_owned(),
            kind: Some("test".into()),
            krate: Some(file.pkg_id.clone()),
            framework: Some("go-test".into()),
            entry: Some(vec![fn_id.to_owned()]),
            deps: None,
            entry_ctx: None,
            unresolved: None,
            input_files: None,
            since: None,
        });
    }

    /// Inspect a Go call expression for HTTP route registrations (`net/http`, `gin`, `echo`,
    /// `fiber`, `chi`, `gorilla/mux`).
    pub fn check_http_call(
        &mut self,
        file: &GoFile,
        call: Node<'_>,
        method_name: &str,
        prefix: &str,
        arg_nodes: &[Node<'_>],
        handlers: &[Option<String>],
    ) {
        // 1. HandleFunc(pattern, fn) / Handle(pattern, handler)
        if matches!(method_name, "HandleFunc" | "Handle") {
            // Two forms:
            //   mux.HandleFunc("/users", fn) or mux.HandleFunc("GET /users/{id}", fn)
            //   gin: r.Handle("GET", "/users", fn)
            if arg_nodes.len() >= 3
                && let Some(m) = unquote(arg_nodes[0], &file.source)
                && is_http_verb(&m)
                && let Some(raw_path) = unquote(arg_nodes[1], &file.source)
                && let Some(root) = last_handler(&handlers[2..])
            {
                let full = join_route(prefix, &raw_path);
                self.add_command(
                    file,
                    call,
                    ("HTTP API", &m.to_ascii_uppercase(), &full),
                    root,
                );
                return;
            }
            if arg_nodes.len() >= 2
                && let Some(raw_pat) = unquote(arg_nodes[0], &file.source)
                && let Some(root) = last_handler(&handlers[1..])
            {
                let (verb, path) = split_go122_pattern(&raw_pat);
                let full = join_route(prefix, path);
                let verb = gorilla_methods_override(call, &file.source).unwrap_or(verb);
                self.add_command(file, call, ("HTTP API", &verb, &full), root);
                return;
            }
            return;
        }

        // 2. Method-named route helpers: GET/POST/PUT/DELETE/PATCH/HEAD/OPTIONS/ANY/Get/Post/...
        let upper = method_name.to_ascii_uppercase();
        if (is_http_verb(&upper) || upper == "ANY")
            && matches!(
                method_name,
                "GET"
                    | "POST"
                    | "PUT"
                    | "DELETE"
                    | "PATCH"
                    | "HEAD"
                    | "OPTIONS"
                    | "ANY"
                    | "Get"
                    | "Post"
                    | "Put"
                    | "Delete"
                    | "Patch"
                    | "Head"
                    | "Options"
                    | "Any"
            )
            && arg_nodes.len() >= 2
            && let Some(raw_path) = unquote(arg_nodes[0], &file.source)
            && (raw_path.starts_with('/') || !prefix.is_empty())
            && let Some(root) = last_handler(&handlers[1..])
        {
            let full = join_route(prefix, &raw_path);
            self.add_command(file, call, ("HTTP API", &upper, &full), root);
        }
    }

    /// Detect `&cobra.Command{Use: "...", Run: fn, RunE: fn}` composite literals.
    pub fn check_cobra_command(
        &mut self,
        file: &GoFile,
        lit: Node<'_>,
        type_name: &str,
        use_label: Option<&str>,
        run_root: Option<&str>,
    ) {
        if (type_name == "cobra.Command"
            || type_name.ends_with("::Command")
            || type_name == "Command")
            && let Some(root) = run_root
        {
            let label = use_label
                .and_then(|s| s.split_whitespace().next())
                .unwrap_or("cmd");
            self.add_command(file, lit, ("CLI", "CMD", label), root);
        }
    }
}

fn last_handler(handlers: &[Option<String>]) -> Option<&str> {
    handlers.iter().rev().find_map(Option::as_deref)
}

fn is_http_verb(s: &str) -> bool {
    matches!(
        s.to_ascii_uppercase().as_str(),
        "GET" | "POST" | "PUT" | "DELETE" | "PATCH" | "HEAD" | "OPTIONS" | "CONNECT" | "TRACE"
    )
}

fn split_go122_pattern(pattern: &str) -> (String, &str) {
    if let Some((first, rest)) = pattern.split_once(' ')
        && is_http_verb(first)
    {
        return (first.to_ascii_uppercase(), rest.trim());
    }
    ("ANY".into(), pattern)
}

/// Detect Gorilla Mux `.Methods("GET")` immediately chained on a `HandleFunc(...)` call.
fn gorilla_methods_override(call: Node<'_>, src: &str) -> Option<String> {
    let sel = call.parent()?;
    if sel.kind() != "selector_expression" {
        return None;
    }
    let field = sel.child_by_field_name("field")?;
    if text(field, src) != "Methods" {
        return None;
    }
    let outer = sel.parent()?;
    if outer.kind() != "call_expression" {
        return None;
    }
    let args = outer.child_by_field_name("arguments")?;
    let mut cursor = args.walk();
    for ch in args.named_children(&mut cursor) {
        if let Some(m) = unquote(ch, src)
            && is_http_verb(&m)
        {
            return Some(m.to_ascii_uppercase());
        }
    }
    None
}

pub(crate) fn join_route(prefix: &str, path: &str) -> String {
    let p = prefix.trim_end_matches('/');
    if p.is_empty() {
        return path.to_owned();
    }
    if path.is_empty() || path == "/" {
        return p.to_owned();
    }
    if path.starts_with('/') {
        format!("{p}{path}")
    } else {
        format!("{p}/{path}")
    }
}
