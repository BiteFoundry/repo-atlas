mod calls;
mod closures;
mod control;
mod decls;
mod imports;
mod index;
mod interfaces;
mod statements;
mod types;
mod values;

use crate::{
    entries::Entries,
    parse::{GoFile, Project, text},
};
use atlas_model::schema::{Edge, Function};
use std::collections::{BTreeMap, HashMap, HashSet};
use tree_sitter::Node;

use decls::resolve_decls;
use imports::FileImports;
use index::index_file;
use interfaces::{MethodSet, MethodShape, compute_interface_impls};
pub(crate) use types::Value;
use types::{TypeDeclKind, Value::*, resolve_type_node};

type Env = BTreeMap<String, Value>;

#[derive(Default)]
pub(crate) struct Graph {
    pub functions: BTreeMap<String, Function>,
    pub edges: BTreeMap<(String, String, &'static str, &'static str), Edge>,
    pub entries: Entries,
    file_imports: Vec<FileImports>,
    /// `(pkg_id, fn_name)` -> `fn_id`
    pkg_funcs: HashMap<(String, String), String>,
    /// `(pkg_id, type_name)` -> `(type_id, kind)`
    pkg_types: HashMap<(String, String), (String, TypeDeclKind)>,
    /// `(pkg_id, var_name)` -> Value
    pkg_vars: HashMap<(String, String), Value>,
    /// `(file_idx, start_byte)` -> `fn_id`
    defs: HashMap<(usize, usize), String>,
    /// Receiver and method name to function ID and signature shape.
    methods: HashMap<(String, String), (String, Option<MethodShape>)>,
    /// `(type_id, field_name)` -> Value
    fields: HashMap<(String, String), Value>,
    /// `type_id` -> embedded `type_id`s (struct or interface)
    embeds: HashMap<String, Vec<String>>,
    /// `named_type_id` -> underlying Value (for `type Chain []Handler`, `type Alias = ...`)
    underlying: HashMap<String, Value>,
    /// `iface_id` -> required method names
    iface_methods: HashMap<String, MethodSet>,
    /// `iface_id` -> implementing concrete `type_id`s
    iface_impls: HashMap<String, Vec<String>>,
    /// `fn_id` -> return Value
    returns: HashMap<String, Value>,
    /// `(fn_id, param_idx)` -> pooled caller argument Value
    args: HashMap<(String, usize), Value>,
    /// `fn_id` -> whether explicit return type annotation resolved to non-Unknown
    explicit_returns: HashSet<String>,
    /// `fn_id` -> concrete `Instance` return(s) collected in Pass 2a to narrow `Iface` returns
    body_returns: HashMap<String, Value>,
    body_returns_unknown: HashSet<String>,
}

pub(crate) fn extract(project: &Project) -> Graph {
    let mut graph = Graph {
        file_imports: (0..project.files.len())
            .map(|_| FileImports::default())
            .collect(),
        ..Graph::default()
    };

    // Pass 1a: collect imports, type names, functions, methods, and nested closures.
    for (file_idx, file) in project.files.iter().enumerate() {
        index_file(&mut graph, project, file_idx, file);
    }

    // Pass 1b: resolve struct fields, embeddings, interface methods, underlying types, and signatures.
    for (file_idx, file) in project.files.iter().enumerate() {
        resolve_decls(&mut graph, file_idx, file);
    }

    // Pass 1c: compute structural interface satisfaction (workspace interfaces + http.Handler).
    compute_interface_impls(&mut graph);

    // Pass 2a (flow propagation) & Pass 2b (edge & entry emission).
    for emit in [false, true] {
        if !emit {
            for (file_idx, file) in project.files.iter().enumerate() {
                eval_pkg_vars(&mut graph, file_idx, file);
            }
        }
        for (file_idx, file) in project.files.iter().enumerate() {
            analyze_file(&mut graph, file_idx, file, emit);
        }
        if !emit {
            for (fn_id, narrowed) in std::mem::take(&mut graph.body_returns) {
                if !graph.body_returns_unknown.contains(&fn_id) && narrowed != Unknown {
                    graph.returns.insert(fn_id, narrowed);
                }
            }
        }
    }

    graph
}

fn eval_pkg_vars(graph: &mut Graph, file_idx: usize, file: &GoFile) {
    let root = file.tree.root_node();
    let from = format!("{}::<init>", file.pkg_id);
    let mut flow = Flow {
        graph,
        file_idx,
        file,
        emit: false,
        from: &from,
        prefixes: HashMap::new(),
    };
    let mut env = Env::new();
    let mut cursor = root.walk();
    for child in root.named_children(&mut cursor) {
        if child.kind() == "var_declaration" {
            flow.visit_var_decl(child, &mut env, true);
        }
    }
}

fn analyze_file(graph: &mut Graph, file_idx: usize, file: &GoFile, emit: bool) {
    let root = file.tree.root_node();
    let mut cursor = root.walk();
    for child in root.named_children(&mut cursor) {
        match child.kind() {
            "function_declaration" | "method_declaration" => {
                let Some(id) = graph.defs.get(&(file_idx, child.start_byte())).cloned() else {
                    continue;
                };
                let mut scope = Env::new();
                if child.kind() == "method_declaration"
                    && let Some(recv) = child.child_by_field_name("receiver")
                {
                    bind_params(graph, file_idx, file, recv, &mut scope, None);
                }
                if let Some(params) = child.child_by_field_name("parameters") {
                    bind_params(graph, file_idx, file, params, &mut scope, Some(&id));
                }
                if let Some(res) = child.child_by_field_name("result")
                    && res.kind() == "parameter_list"
                {
                    bind_params(graph, file_idx, file, res, &mut scope, None);
                }
                let mut flow = Flow {
                    graph,
                    file_idx,
                    file,
                    emit,
                    from: &id,
                    prefixes: HashMap::new(),
                };
                if let Some(body) = child.child_by_field_name("body") {
                    flow.visit_stmt(body, &mut scope);
                }
            }
            "var_declaration" if emit => {
                // Capture Cobra commands or func literals defined in package-level vars.
                let from = format!("{}::<init>", file.pkg_id);
                let mut env = Env::new();
                let mut flow = Flow {
                    graph,
                    file_idx,
                    file,
                    emit: true,
                    from: &from,
                    prefixes: HashMap::new(),
                };
                flow.visit_var_decl(child, &mut env, false);
            }
            _ => {}
        }
    }
}

fn bind_params(
    graph: &Graph,
    file_idx: usize,
    file: &GoFile,
    param_list: Node<'_>,
    scope: &mut Env,
    fn_id: Option<&str>,
) {
    let mut idx = 0usize;
    let mut c = param_list.walk();
    for param in param_list.named_children(&mut c) {
        if !matches!(
            param.kind(),
            "parameter_declaration" | "variadic_parameter_declaration"
        ) {
            continue;
        }
        let mut ty = param
            .child_by_field_name("type")
            .map_or(Unknown, |t| resolve_type_node(graph, file_idx, file, t));
        if param.kind() == "variadic_parameter_declaration" && ty != Unknown {
            ty = Seq(Box::new(ty));
        }
        let mut nc = param.walk();
        let names: Vec<_> = param
            .children_by_field_name("name", &mut nc)
            .map(|n| text(n, &file.source))
            .collect();
        if names.is_empty() {
            idx += 1;
            continue;
        }
        for name in names {
            let val = if ty != Unknown {
                ty.clone()
            } else if let Some(fid) = fn_id
                && let Some(arg) = graph.args.get(&(fid.to_owned(), idx))
            {
                if matches!(arg.bare(), Func(_)) {
                    Var(Box::new(Param(Box::new(arg.clone()))))
                } else {
                    Param(Box::new(arg.clone()))
                }
            } else {
                Unknown
            };
            if name != "_" && val != Unknown {
                scope.insert(name.to_owned(), val);
            }
            idx += 1;
        }
    }
}

struct Flow<'g, 'a> {
    graph: &'g mut Graph,
    file_idx: usize,
    file: &'a GoFile,
    emit: bool,
    from: &'g str,
    prefixes: HashMap<String, String>,
}
