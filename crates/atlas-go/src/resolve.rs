use crate::{
    entries::{Entries, join_route},
    parse::{GoFile, Project, text, unquote},
};
use atlas_model::schema::{Confidence, Edge, EdgeKind, Function};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use tree_sitter::Node;

type Env = BTreeMap<String, Value>;

#[derive(Clone, Default, PartialEq)]
pub(crate) enum Value {
    #[default]
    Unknown,
    Func(String),
    Pkg(String),
    ExtPkg(String),
    Instance {
        typ: String,
        exact: bool,
    },
    Iface(String),
    Tuple(Vec<Value>),
    Seq(Box<Value>),
    Mapping(Box<Value>),
    Chan(Box<Value>),
    Union(Vec<Value>),
    Var(Box<Value>),
    Param(Box<Value>),
}

use Value::*;

impl Value {
    pub fn bare(&self) -> &Self {
        match self {
            Var(v) | Param(v) => v.bare(),
            v => v,
        }
    }

    fn strip_param(self) -> Self {
        match self {
            Param(_) => Unknown,
            Var(v) => match v.strip_param() {
                Unknown => Unknown,
                other => Var(Box::new(other)),
            },
            Tuple(vs) => Tuple(vs.into_iter().map(Value::strip_param).collect()),
            Union(vs) => union(vs.into_iter().map(Value::strip_param)),
            Seq(v) => match v.strip_param() {
                Unknown => Unknown,
                other => Seq(Box::new(other)),
            },
            Mapping(v) => match v.strip_param() {
                Unknown => Unknown,
                other => Mapping(Box::new(other)),
            },
            Chan(v) => match v.strip_param() {
                Unknown => Unknown,
                other => Chan(Box::new(other)),
            },
            other => other,
        }
    }

    fn alternatives(&self) -> impl Iterator<Item = &Self> {
        match self.bare() {
            Union(vs) => vs.as_slice(),
            v => std::slice::from_ref(v),
        }
        .iter()
    }
}

fn union(values: impl IntoIterator<Item = Value>) -> Value {
    let mut result = Vec::new();
    for value in values {
        let is_param = matches!(value, Param(_))
            || matches!(&value, Var(inner) if matches!(inner.as_ref(), Param(_)));
        for part in value.alternatives() {
            if *part.bare() != Unknown {
                let item = if is_param && !matches!(part, Param(_)) {
                    Param(Box::new(part.clone()))
                } else {
                    part.clone()
                };
                if !result.contains(&item) {
                    result.push(item);
                }
            }
        }
    }
    match result.len() {
        0 => Unknown,
        1 => result.pop().unwrap(),
        _ => Union(result),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TypeDeclKind {
    Struct,
    Interface,
    Named,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct MethodShape {
    params: usize,
    variadic: bool,
    results: usize,
}

fn method_shape(method: Node<'_>) -> Option<MethodShape> {
    fn count(list: Node<'_>) -> Option<(usize, bool)> {
        if list.has_error() {
            return None;
        }
        let mut count = 0;
        let mut variadic = false;
        for param in list
            .named_children(&mut list.walk())
            .filter(|n| !n.is_extra())
        {
            variadic |= param.kind() == "variadic_parameter_declaration";
            count += param
                .children_by_field_name("name", &mut param.walk())
                .count()
                .max(1);
        }
        Some((count, variadic))
    }
    let (params, variadic) = count(method.child_by_field_name("parameters")?)?;
    let results = match method.child_by_field_name("result") {
        Some(n) if n.kind() == "parameter_list" => count(n)?.0,
        Some(n) if n.has_error() || n.is_missing() => return None,
        Some(_) => 1,
        None => 0,
    };
    Some(MethodShape {
        params,
        variadic,
        results,
    })
}

type MethodSet = HashMap<String, Option<MethodShape>>;

#[derive(Default)]
struct FileImports {
    aliases: HashMap<String, Value>,
    dots: Vec<String>,
}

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

fn index_file(graph: &mut Graph, project: &Project, file_idx: usize, file: &GoFile) {
    let root = file.tree.root_node();
    let mut init_count = 0usize;
    let mut cursor = root.walk();
    for child in root.named_children(&mut cursor) {
        match child.kind() {
            "import_declaration" => collect_imports(graph, project, file_idx, file, child),
            "type_declaration" => {
                let mut c = child.walk();
                for spec in child.named_children(&mut c) {
                    if matches!(spec.kind(), "type_spec" | "type_alias")
                        && let Some(name_node) = spec.child_by_field_name("name")
                    {
                        let name = text(name_node, &file.source);
                        let type_id = format!("{}::{name}", file.pkg_id);
                        let decl_kind = match spec.child_by_field_name("type").map(|n| n.kind()) {
                            Some("struct_type") => TypeDeclKind::Struct,
                            Some("interface_type") => TypeDeclKind::Interface,
                            _ => TypeDeclKind::Named,
                        };
                        graph
                            .pkg_types
                            .insert((file.pkg_id.clone(), name.to_owned()), (type_id, decl_kind));
                    }
                }
            }
            "function_declaration" => {
                let Some(name_node) = child.child_by_field_name("name") else {
                    continue;
                };
                let name = text(name_node, &file.source);
                let id = if name == "init" {
                    init_count += 1;
                    if init_count == 1 {
                        format!("{}::{}.init", file.pkg_id, file.stem)
                    } else {
                        format!("{}::{}.init#{init_count}", file.pkg_id, file.stem)
                    }
                } else {
                    format!("{}::{name}", file.pkg_id)
                };
                let func = file.function(&id, name, child);
                graph.functions.insert(id.clone(), func);
                graph
                    .defs
                    .insert((file_idx, child.start_byte()), id.clone());
                if name != "init" {
                    graph
                        .pkg_funcs
                        .insert((file.pkg_id.clone(), name.to_owned()), id.clone());
                }
                if file.pkg_name == "main" && name == "main" {
                    graph
                        .entries
                        .add_command(file, child, ("CLI", "MAIN", &file.pkg_id), &id);
                }
                if file.is_test
                    && (name.starts_with("Test")
                        || name.starts_with("Benchmark")
                        || name.starts_with("Fuzz"))
                {
                    graph.entries.add_test(file, child, name, &id);
                }
                if let Some(body) = child.child_by_field_name("body") {
                    index_closures(graph, file_idx, file, body, &id);
                }
            }
            "method_declaration" => {
                let Some(name_node) = child.child_by_field_name("name") else {
                    continue;
                };
                let Some(recv_type) = receiver_type_name(child, &file.source) else {
                    continue;
                };
                let name = text(name_node, &file.source);
                let type_id = format!("{}::{recv_type}", file.pkg_id);
                let id = format!("{type_id}.{name}");
                let display_name = format!("{recv_type}.{name}");
                let func = file.function(&id, &display_name, child);
                graph.functions.insert(id.clone(), func);
                graph
                    .defs
                    .insert((file_idx, child.start_byte()), id.clone());
                graph.methods.insert(
                    (type_id, name.to_owned()),
                    (id.clone(), method_shape(child)),
                );
                if let Some(body) = child.child_by_field_name("body") {
                    index_closures(graph, file_idx, file, body, &id);
                }
            }
            "var_declaration" | "const_declaration" => {
                // Index top-level package var func literals (e.g. `var handler = func() {}`).
                index_pkg_var_closures(graph, file_idx, file, child);
            }
            _ => {}
        }
    }
}

fn collect_imports(
    graph: &mut Graph,
    project: &Project,
    file_idx: usize,
    file: &GoFile,
    node: Node<'_>,
) {
    let mut stack = vec![node];
    while let Some(cur) = stack.pop() {
        if cur.kind() == "import_spec" {
            let Some(path_node) = cur.child_by_field_name("path") else {
                continue;
            };
            let Some(import_path) = unquote(path_node, &file.source) else {
                continue;
            };
            let resolved = project.resolve_import(&import_path);
            let name_node = cur.child_by_field_name("name");
            match name_node.map(|n| n.kind()) {
                Some("blank_identifier") => continue,
                Some("dot") => {
                    if let Some(pkg_id) = resolved {
                        graph.file_imports[file_idx].dots.push(pkg_id);
                    }
                }
                _ => {
                    let alias = name_node
                        .map(|n| text(n, &file.source).to_owned())
                        .unwrap_or_else(|| {
                            project.default_import_alias(&import_path, resolved.as_deref())
                        });
                    let val = resolved.map_or_else(|| ExtPkg(import_path), Pkg);
                    graph.file_imports[file_idx].aliases.insert(alias, val);
                }
            }
        } else {
            let mut c = cur.walk();
            for ch in cur.named_children(&mut c) {
                stack.push(ch);
            }
        }
    }
}

fn index_pkg_var_closures(graph: &mut Graph, file_idx: usize, file: &GoFile, decl: Node<'_>) {
    let mut stack = vec![decl];
    while let Some(cur) = stack.pop() {
        if cur.kind() == "var_spec" {
            let mut names = Vec::new();
            let mut c = cur.walk();
            for ch in cur.children_by_field_name("name", &mut c) {
                names.push(text(ch, &file.source));
            }
            if let Some(val_list) = cur.child_by_field_name("value") {
                let mut vc = val_list.walk();
                for (i, expr) in val_list.named_children(&mut vc).enumerate() {
                    if expr.kind() == "func_literal" {
                        let local = names.get(i).copied().unwrap_or("");
                        let id = if !local.is_empty() {
                            format!("{}::{local}", file.pkg_id)
                        } else {
                            format!("{}::<func:{}>", file.pkg_id, expr.start_byte())
                        };
                        let func = file.function(
                            &id,
                            if local.is_empty() { "<func>" } else { local },
                            expr,
                        );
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
                    } else {
                        let parent = format!("{}::<init>", file.pkg_id);
                        index_closures(graph, file_idx, file, expr, &parent);
                    }
                }
            }
        } else {
            let mut c = cur.walk();
            for ch in cur.named_children(&mut c) {
                stack.push(ch);
            }
        }
    }
}

fn index_closures(graph: &mut Graph, file_idx: usize, file: &GoFile, node: Node<'_>, parent: &str) {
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

fn receiver_type_name<'a>(method: Node<'_>, src: &'a str) -> Option<&'a str> {
    let recv = method.child_by_field_name("receiver")?;
    let mut c = recv.walk();
    let param = recv
        .named_children(&mut c)
        .find(|n| n.kind() == "parameter_declaration")?;
    let ty = param.child_by_field_name("type")?;
    unwrap_type_ident(ty, src)
}

fn unwrap_type_ident<'a>(mut node: Node<'_>, src: &'a str) -> Option<&'a str> {
    loop {
        match node.kind() {
            "pointer_type" => node = node.named_child(0)?,
            "generic_type" => node = node.child_by_field_name("type")?,
            "type_identifier" | "identifier" => return Some(text(node, src)),
            "qualified_type" => return Some(text(node.child_by_field_name("name")?, src)),
            _ => return None,
        }
    }
}

fn resolve_decls(graph: &mut Graph, file_idx: usize, file: &GoFile) {
    let root = file.tree.root_node();
    let mut cursor = root.walk();
    for child in root.named_children(&mut cursor) {
        match child.kind() {
            "type_declaration" => {
                let mut c = child.walk();
                for spec in child.named_children(&mut c) {
                    if !matches!(spec.kind(), "type_spec" | "type_alias") {
                        continue;
                    }
                    let Some(name_node) = spec.child_by_field_name("name") else {
                        continue;
                    };
                    let Some(ty_node) = spec.child_by_field_name("type") else {
                        continue;
                    };
                    let name = text(name_node, &file.source);
                    let type_id = format!("{}::{name}", file.pkg_id);
                    match ty_node.kind() {
                        "struct_type" => {
                            if let Some(list) = find_child_kind(ty_node, "field_declaration_list") {
                                let mut fc = list.walk();
                                for field in list.named_children(&mut fc) {
                                    if field.kind() != "field_declaration" {
                                        continue;
                                    }
                                    let Some(ft) = field.child_by_field_name("type") else {
                                        continue;
                                    };
                                    let resolved = resolve_type_node(graph, file_idx, file, ft);
                                    let mut nc = field.walk();
                                    let names: Vec<_> = field
                                        .children_by_field_name("name", &mut nc)
                                        .map(|n| text(n, &file.source).to_owned())
                                        .collect();
                                    if names.is_empty() {
                                        // Embedded struct or interface!
                                        match &resolved {
                                            Instance { typ, .. } | Iface(typ) => {
                                                graph
                                                    .embeds
                                                    .entry(type_id.clone())
                                                    .or_default()
                                                    .push(typ.clone());
                                                // Also bind field by embedded type's short name (e.g. `s.Base`).
                                                if let Some(short) = typ.rsplit("::").next() {
                                                    graph.fields.insert(
                                                        (type_id.clone(), short.to_owned()),
                                                        resolved.clone(),
                                                    );
                                                }
                                            }
                                            _ => {}
                                        }
                                    } else {
                                        for fname in names {
                                            if resolved != Unknown {
                                                graph.fields.insert(
                                                    (type_id.clone(), fname),
                                                    resolved.clone(),
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        "interface_type" => {
                            let mut methods = MethodSet::new();
                            let mut ic = ty_node.walk();
                            for elem in ty_node.named_children(&mut ic) {
                                match elem.kind() {
                                    "method_elem" => {
                                        if let Some(mn) = elem.child_by_field_name("name") {
                                            methods.insert(
                                                text(mn, &file.source).to_owned(),
                                                method_shape(elem),
                                            );
                                        }
                                    }
                                    "type_elem" => {
                                        let mut tc = elem.walk();
                                        for t in elem.named_children(&mut tc) {
                                            if let Iface(emb) =
                                                resolve_type_node(graph, file_idx, file, t)
                                            {
                                                graph
                                                    .embeds
                                                    .entry(type_id.clone())
                                                    .or_default()
                                                    .push(emb);
                                            }
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            graph.iface_methods.insert(type_id, methods);
                        }
                        _ => {
                            let resolved = resolve_type_node(graph, file_idx, file, ty_node);
                            if resolved != Unknown {
                                if let Iface(ref target) = resolved
                                    && spec.kind() == "type_alias"
                                {
                                    graph.pkg_types.insert(
                                        (file.pkg_id.clone(), name.to_owned()),
                                        (target.clone(), TypeDeclKind::Interface),
                                    );
                                }
                                graph.underlying.insert(type_id, resolved);
                            }
                        }
                    }
                }
            }
            "function_declaration" | "method_declaration" => {
                if let Some(id) = graph.defs.get(&(file_idx, child.start_byte())).cloned()
                    && let Some(res_node) = child.child_by_field_name("result")
                {
                    let ret = resolve_result_node(graph, file_idx, file, res_node);
                    if ret != Unknown {
                        graph.returns.insert(id.clone(), ret);
                        graph.explicit_returns.insert(id);
                    }
                }
            }
            _ => {}
        }
    }
}

fn resolve_result_node(graph: &Graph, file_idx: usize, file: &GoFile, node: Node<'_>) -> Value {
    if node.kind() != "parameter_list" {
        return resolve_type_node(graph, file_idx, file, node);
    }
    let mut items = Vec::new();
    let mut c = node.walk();
    for param in node.named_children(&mut c) {
        if !matches!(
            param.kind(),
            "parameter_declaration" | "variadic_parameter_declaration"
        ) {
            continue;
        }
        let ty = param
            .child_by_field_name("type")
            .map_or(Unknown, |t| resolve_type_node(graph, file_idx, file, t));
        let mut nc = param.walk();
        let name_count = param.children_by_field_name("name", &mut nc).count();
        for _ in 0..name_count.max(1) {
            items.push(ty.clone());
        }
    }
    match items.len() {
        0 => Unknown,
        1 => items.pop().unwrap(),
        _ => Tuple(items),
    }
}

fn resolve_type_node(graph: &Graph, file_idx: usize, file: &GoFile, node: Node<'_>) -> Value {
    match node.kind() {
        "pointer_type" => node
            .named_child(0)
            .map_or(Unknown, |n| resolve_type_node(graph, file_idx, file, n)),
        "parenthesized_type" => node
            .named_child(0)
            .map_or(Unknown, |n| resolve_type_node(graph, file_idx, file, n)),
        "generic_type" => node
            .child_by_field_name("type")
            .map_or(Unknown, |n| resolve_type_node(graph, file_idx, file, n)),
        "slice_type" | "array_type" => {
            let elem = node
                .child_by_field_name("element")
                .map_or(Unknown, |n| resolve_type_node(graph, file_idx, file, n));
            Seq(Box::new(elem))
        }
        "map_type" => {
            let val = node
                .child_by_field_name("value")
                .map_or(Unknown, |n| resolve_type_node(graph, file_idx, file, n));
            Mapping(Box::new(val))
        }
        "channel_type" => {
            let val = node
                .child_by_field_name("value")
                .map_or(Unknown, |n| resolve_type_node(graph, file_idx, file, n));
            Chan(Box::new(val))
        }
        "type_identifier" => {
            let name = text(node, &file.source);
            lookup_type(graph, file_idx, &file.pkg_id, name)
        }
        "qualified_type" => {
            let Some(pkg_node) = node.child_by_field_name("package") else {
                return Unknown;
            };
            let Some(name_node) = node.child_by_field_name("name") else {
                return Unknown;
            };
            let pkg_alias = text(pkg_node, &file.source);
            let name = text(name_node, &file.source);
            match graph.file_imports[file_idx].aliases.get(pkg_alias) {
                Some(Pkg(target_pkg)) => lookup_type_in_pkg(graph, target_pkg, name),
                Some(ExtPkg(ext)) if ext == "net/http" && name == "Handler" => {
                    Iface("net/http::Handler".into())
                }
                _ => Unknown,
            }
        }
        _ => Unknown,
    }
}

fn lookup_type_in_pkg(graph: &Graph, pkg_id: &str, name: &str) -> Value {
    let Some((id, kind)) = graph.pkg_types.get(&(pkg_id.to_owned(), name.to_owned())) else {
        return Unknown;
    };
    match kind {
        TypeDeclKind::Interface => Iface(id.clone()),
        TypeDeclKind::Struct | TypeDeclKind::Named => Instance {
            typ: id.clone(),
            exact: true,
        },
    }
}

fn lookup_type(graph: &Graph, file_idx: usize, pkg_id: &str, name: &str) -> Value {
    let local = lookup_type_in_pkg(graph, pkg_id, name);
    if local != Unknown {
        return local;
    }
    for dot_pkg in &graph.file_imports[file_idx].dots {
        let found = lookup_type_in_pkg(graph, dot_pkg, name);
        if found != Unknown {
            return found;
        }
    }
    Unknown
}

fn compute_interface_impls(graph: &mut Graph) {
    // Add stdlib net/http.Handler so workspace ServeHTTP structs resolve cleanly.
    graph.iface_methods.insert(
        "net/http::Handler".into(),
        MethodSet::from([(
            "ServeHTTP".into(),
            Some(MethodShape {
                params: 2,
                variadic: false,
                results: 0,
            }),
        )]),
    );

    // 1. Expand embedded interfaces into each interface's required method set.
    let iface_ids: Vec<String> = graph.iface_methods.keys().cloned().collect();
    for id in &iface_ids {
        let mut all = MethodSet::new();
        let mut queue = VecDeque::from([id.as_str()]);
        let mut seen = HashSet::new();
        while let Some(cur) = queue.pop_front() {
            if !seen.insert(cur) {
                continue;
            }
            if let Some(ms) = graph.iface_methods.get(cur) {
                all.extend(ms.iter().map(|(name, shape)| (name.clone(), *shape)));
            }
            if let Some(embs) = graph.embeds.get(cur) {
                for e in embs {
                    queue.push_back(e.as_str());
                }
            }
        }
        graph.iface_methods.insert(id.clone(), all);
    }

    // 2. Collect every concrete workspace type and its promoted method set.
    let mut concrete_types: HashSet<String> = HashSet::new();
    for (id, kind) in graph.pkg_types.values() {
        if *kind != TypeDeclKind::Interface {
            concrete_types.insert(id.clone());
        }
    }
    for (typ, _) in graph.methods.keys() {
        concrete_types.insert(typ.clone());
    }

    let mut type_method_sets: HashMap<String, MethodSet> = HashMap::new();
    let mut own_methods: HashMap<&str, Vec<_>> = HashMap::new();
    for ((typ, mname), (_, shape)) in &graph.methods {
        own_methods
            .entry(typ.as_str())
            .or_default()
            .push((mname, *shape));
    }

    for typ in &concrete_types {
        let mut set = MethodSet::new();
        let mut queue = VecDeque::from([typ.as_str()]);
        let mut seen = HashSet::new();
        while let Some(cur) = queue.pop_front() {
            if !seen.insert(cur) {
                continue;
            }
            if let Some(ms) = own_methods.get(cur) {
                for &(name, shape) in ms {
                    set.entry(name.clone()).or_insert(shape);
                }
            }
            if let Some(embs) = graph.embeds.get(cur) {
                for e in embs {
                    if !graph.iface_methods.contains_key(e) {
                        queue.push_back(e.as_str());
                    }
                }
            }
        }
        if !set.is_empty() {
            type_method_sets.insert(typ.clone(), set);
        }
    }

    // 3. Match non-empty interfaces against concrete types.
    let mut sorted_concrete: Vec<_> = type_method_sets.keys().cloned().collect();
    sorted_concrete.sort();
    for (iface_id, req) in &graph.iface_methods {
        if req.is_empty() {
            continue;
        }
        // Skip trivial 1-method stdlib-like Error()/String() interfaces if defined locally? No:
        // only skip empty interfaces and builtin `error` (already Unknown). Keep workspace interfaces.
        let mut impls = Vec::new();
        for typ in &sorted_concrete {
            let has = &type_method_sets[typ];
            if req.iter().all(|(name, want)| {
                has.get(name)
                    .is_some_and(|got| want.zip(*got).is_none_or(|(a, b)| a == b))
            }) {
                impls.push(typ.clone());
            }
        }
        if !impls.is_empty() {
            graph.iface_impls.insert(iface_id.clone(), impls);
        }
    }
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

impl Flow<'_, '_> {
    fn resolve_method(&self, typ: &str, name: &str) -> Option<String> {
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

    fn resolve_field(&self, typ: &str, name: &str) -> Value {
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
        union(base.alternatives().map(|part| match part.bare() {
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
                    Func(m)
                } else {
                    let f = self.resolve_field(typ, field);
                    if f != Unknown {
                        f
                    } else if let Some(embs) = self.graph.embeds.get(typ) {
                        // Embedded interface method lookup on a struct.
                        let mut targets = Vec::new();
                        for e in embs {
                            if let Some(impls) = self.graph.iface_impls.get(e) {
                                for imp in impls {
                                    if let Some(m) = self.resolve_method(imp, field) {
                                        targets.push(Func(m));
                                    }
                                }
                            }
                        }
                        union(targets)
                    } else {
                        Unknown
                    }
                }
            }
            Iface(iface_id) => {
                if let Some(impls) = self.graph.iface_impls.get(iface_id) {
                    union(
                        impls
                            .iter()
                            .filter_map(|t| self.resolve_method(t, field).map(Func)),
                    )
                } else {
                    Unknown
                }
            }
            _ => Unknown,
        }))
    }

    fn unwrap_container_elem(&self, value: &Value) -> Value {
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

    fn eval_expr(&mut self, env: &Env, node: Node<'_>) -> Value {
        match node.kind() {
            "identifier" => self.lookup_ident(env, text(node, &self.file.source)),
            "parenthesized_expression" => node
                .named_child(0)
                .map_or(Unknown, |n| self.eval_expr(env, n)),
            "unary_expression" => {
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
            "selector_expression" => {
                let Some(op) = node.child_by_field_name("operand") else {
                    return Unknown;
                };
                let Some(field) = node.child_by_field_name("field") else {
                    return Unknown;
                };
                let base = self.eval_expr(env, op);
                self.selector_value(&base, text(field, &self.file.source))
            }
            "type_instantiation_expression" => node
                .child_by_field_name("type")
                .map_or(Unknown, |n| self.eval_expr(env, n)),
            "index_expression" => {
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
            "slice_expression" => node
                .child_by_field_name("operand")
                .map_or(Unknown, |n| self.eval_expr(env, n)),
            "type_assertion_expression" => {
                let ty = node.child_by_field_name("type").map_or(Unknown, |t| {
                    resolve_type_node(self.graph, self.file_idx, self.file, t)
                });
                Tuple(vec![ty, Unknown])
            }
            "type_conversion_expression" => {
                let arg = node
                    .child_by_field_name("operand")
                    .map_or(Unknown, |n| self.eval_expr(env, n));
                if let Some(ty) = node.child_by_field_name("type")
                    && ty.kind() == "generic_type"
                    && let Some(inner) = ty.child_by_field_name("type")
                {
                    let base = match inner.kind() {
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
                    };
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
            "composite_literal" => self.eval_composite_literal(env, node),
            "func_literal" => {
                let id = self
                    .graph
                    .defs
                    .get(&(self.file_idx, node.start_byte()))
                    .cloned();
                if let Some(ref fid) = id {
                    self.visit_func_literal(env, node, fid, None);
                }
                id.map_or(Unknown, Func)
            }
            "call_expression" => self.eval_call(env, node, EdgeKind::Call, ""),
            _ => {
                // Visit nested expressions (binary, etc.) so calls inside them are never missed.
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    self.eval_expr(env, ch);
                }
                Unknown
            }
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
                if item.kind() == "keyed_element" {
                    let key_node = item
                        .child_by_field_name("key")
                        .and_then(|n| n.named_child(0));
                    let val_node = item
                        .child_by_field_name("value")
                        .and_then(|n| n.named_child(0));
                    if let Some(vn) = val_node {
                        let val = self.eval_expr(env, vn);
                        if let Some(kn) = key_node {
                            let k = text(kn, &self.file.source);
                            if !self.emit
                                && val != Unknown
                                && let Instance { typ, .. } = ty_val.bare()
                            {
                                record(
                                    &mut self.graph.fields,
                                    (typ.clone(), k.to_owned()),
                                    val.clone(),
                                );
                            }
                            if k == "Use" {
                                cobra_use = unquote(vn, &self.file.source);
                            }
                            if matches!(k, "Run" | "RunE")
                                && let Func(fid) = val.bare()
                            {
                                cobra_run = Some(fid.clone());
                            }
                        }
                        if val != Unknown {
                            elem_vals.push(val);
                        }
                    }
                } else if item.kind() == "literal_element"
                    && let Some(vn) = item.named_child(0)
                {
                    let val = self.eval_expr(env, vn);
                    if val != Unknown {
                        elem_vals.push(val);
                    }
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

        match ty_val {
            Seq(inner) if *inner == Unknown && !elem_vals.is_empty() => {
                Seq(Box::new(union(elem_vals)))
            }
            Mapping(inner) if *inner == Unknown && !elem_vals.is_empty() => {
                Mapping(Box::new(union(elem_vals)))
            }
            other => other,
        }
    }

    fn eval_call(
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

        // Builtins: new(T), make(T, ...), append(s, x...).
        if callee.kind() == "identifier" {
            match text(callee, &self.file.source) {
                "new" => {
                    return arg_nodes.first().map_or(Unknown, |t| {
                        resolve_type_node(self.graph, self.file_idx, self.file, *t)
                    });
                }
                "make" => {
                    for a in arg_nodes.iter().skip(1) {
                        self.eval_expr(env, *a);
                    }
                    return arg_nodes.first().map_or(Unknown, |t| {
                        resolve_type_node(self.graph, self.file_idx, self.file, *t)
                    });
                }
                "append" => {
                    let mut vals: Vec<Value> =
                        arg_nodes.iter().map(|a| self.eval_expr(env, *a)).collect();
                    if let Some(first) = vals.first().cloned() {
                        let mut elems = vec![self.unwrap_container_elem(&first)];
                        elems.extend(vals.drain(1..));
                        return Seq(Box::new(union(elems)));
                    }
                    return Unknown;
                }
                _ => {}
            }
        }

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
            if i == 1
                && arg.kind() == "func_literal"
                && let Some(ref pfx) = route_sub_prefix
                && let Some(fid) = self
                    .graph
                    .defs
                    .get(&(self.file_idx, arg.start_byte()))
                    .cloned()
            {
                self.visit_func_literal(env, *arg, &fid, Some(pfx.clone()));
                arg_values.push(Func(fid));
            } else {
                arg_values.push(self.eval_expr(env, *arg));
            }
        }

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

        // Evaluate callee targets and classify indirect via tag.
        let (targets, method_name, recv_prefix) = self.resolve_callee(env, callee);

        // Record args in Pass 2a; emit edges in Pass 2b.
        for (to, edge_kind, via) in &targets {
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

        // Check HTTP route registrations in Pass 2b.
        if self.emit && !method_name.is_empty() {
            let handlers: Vec<Option<String>> = arg_values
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
                &method_name,
                &recv_prefix,
                &arg_nodes,
                &handlers,
            );
        }

        // Return value of the call.
        union(
            targets
                .iter()
                .filter_map(|(id, _, _)| self.graph.returns.get(id).cloned()),
        )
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

    fn resolve_callee(
        &mut self,
        env: &Env,
        callee: Node<'_>,
    ) -> (Vec<(String, EdgeKind, &'static str)>, String, String) {
        let mut targets = Vec::new();
        let mut method_name = String::new();
        let mut recv_prefix = String::new();

        match callee.kind() {
            "selector_expression" => {
                let Some(op) = callee.child_by_field_name("operand") else {
                    return (targets, method_name, recv_prefix);
                };
                let Some(field) = callee.child_by_field_name("field") else {
                    return (targets, method_name, recv_prefix);
                };
                let fname = text(field, &self.file.source);
                method_name = fname.to_owned();
                recv_prefix = self.receiver_prefix(op);
                let base = self.eval_expr(env, op);

                for part in base.alternatives() {
                    match part.bare() {
                        Pkg(pkg_id) => {
                            if let Some(fn_id) = self
                                .graph
                                .pkg_funcs
                                .get(&(pkg_id.clone(), fname.to_owned()))
                            {
                                targets.push((fn_id.clone(), EdgeKind::Call, ""));
                            } else if let Some(v) =
                                self.graph.pkg_vars.get(&(pkg_id.clone(), fname.to_owned()))
                            {
                                for f in v.alternatives() {
                                    if let Func(id) = f.bare() {
                                        targets.push((id.clone(), EdgeKind::Dyn, "go var"));
                                    }
                                }
                            }
                        }
                        Instance { typ, .. } => {
                            if let Some(m) = self.resolve_method(typ, fname) {
                                targets.push((m, EdgeKind::Call, ""));
                            } else {
                                let fv = self.resolve_field(typ, fname);
                                if fv != Unknown {
                                    for f in fv.alternatives() {
                                        if let Func(id) = f.bare() {
                                            targets.push((id.clone(), EdgeKind::Dyn, "go var"));
                                        }
                                    }
                                } else if let Some(embs) = self.graph.embeds.get(typ) {
                                    for e in embs {
                                        if let Some(impls) = self.graph.iface_impls.get(e) {
                                            for imp in impls {
                                                if let Some(m) = self.resolve_method(imp, fname) {
                                                    targets.push((m, EdgeKind::Dyn, "go iface"));
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        Iface(iface_id) => {
                            if let Some(impls) = self.graph.iface_impls.get(iface_id) {
                                for imp in impls {
                                    if let Some(m) = self.resolve_method(imp, fname) {
                                        targets.push((m, EdgeKind::Dyn, "go iface"));
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            "index_expression" => {
                let op = callee.child_by_field_name("operand");
                let base = op.map_or(Unknown, |n| self.eval_expr(env, n));
                let mut generic_hit = false;
                for part in base.alternatives() {
                    if let Func(id) = part.bare() {
                        targets.push((id.clone(), EdgeKind::Call, ""));
                        generic_hit = true;
                    }
                }
                if !generic_hit {
                    let via = if base.alternatives().any(|v| matches!(v.bare(), Mapping(_))) {
                        "go map"
                    } else {
                        "go slice"
                    };
                    let elem = self.unwrap_container_elem(&base);
                    for part in elem.alternatives() {
                        if let Func(id) = part.bare() {
                            targets.push((id.clone(), EdgeKind::Dyn, via));
                        }
                    }
                }
            }
            "type_instantiation_expression" => {
                if let Some(inner) = callee.child_by_field_name("type") {
                    return self.resolve_callee(env, inner);
                }
            }
            "func_literal" => {
                let val = self.eval_expr(env, callee);
                if let Func(id) = val.bare() {
                    targets.push((id.clone(), EdgeKind::Call, ""));
                }
            }
            _ => {
                let val = self.eval_expr(env, callee);
                let is_var = matches!(val, Var(_))
                    || (callee.kind() == "identifier"
                        && env.contains_key(text(callee, &self.file.source)));
                for part in val.alternatives() {
                    if let Func(id) = part.bare() {
                        if is_var {
                            targets.push((id.clone(), EdgeKind::Dyn, "go var"));
                        } else {
                            targets.push((id.clone(), EdgeKind::Call, ""));
                        }
                    }
                }
            }
        }
        (targets, method_name, recv_prefix)
    }

    fn emit_edge(&mut self, to: &str, kind: EdgeKind, via: &'static str) {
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

    fn visit_var_decl(&mut self, node: Node<'_>, env: &mut Env, is_pkg: bool) {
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
                let rhs: Vec<Node<'_>> = cur
                    .child_by_field_name("value")
                    .map(|list| {
                        let mut vc = list.walk();
                        list.named_children(&mut vc).collect()
                    })
                    .unwrap_or_default();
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
                    if matches!(v.bare(), Func(_))
                        && rhs.get(i).is_none_or(|n| n.kind() != "func_literal")
                    {
                        v = Var(Box::new(v));
                    }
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

    fn visit_stmt(&mut self, node: Node<'_>, env: &mut Env) {
        match node.kind() {
            "block" | "statement_list" => {
                let mut scope = env.clone();
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    self.visit_stmt(ch, &mut scope);
                }
            }
            "var_declaration" => self.visit_var_decl(node, env, false),
            "short_var_declaration" | "assignment_statement" => {
                let lhs: Vec<Node<'_>> = node
                    .child_by_field_name("left")
                    .map(|l| {
                        let mut c = l.walk();
                        l.named_children(&mut c).collect()
                    })
                    .unwrap_or_default();
                let rhs: Vec<Node<'_>> = node
                    .child_by_field_name("right")
                    .map(|r| {
                        let mut c = r.walk();
                        r.named_children(&mut c).collect()
                    })
                    .unwrap_or_default();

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
                    let mut v = unpacked.get(i).cloned().unwrap_or(Unknown);
                    if matches!(v.bare(), Func(_))
                        && rhs.get(i).is_none_or(|n| n.kind() != "func_literal")
                    {
                        v = Var(Box::new(v));
                    }
                    match target.kind() {
                        "identifier" => {
                            let name = text(target, &self.file.source);
                            if name != "_" && v != Unknown {
                                env.insert(name.to_owned(), v);
                            }
                        }
                        "selector_expression" => {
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
                        _ => {
                            self.eval_expr(env, target);
                        }
                    }
                }
            }
            "go_statement" => {
                if let Some(expr) = node.named_child(0) {
                    if expr.kind() == "call_expression" {
                        self.eval_call(env, expr, EdgeKind::Spawn, "goroutine");
                    } else {
                        self.eval_expr(env, expr);
                    }
                }
            }
            "defer_statement" => {
                if let Some(expr) = node.named_child(0) {
                    if expr.kind() == "call_expression" {
                        self.eval_call(env, expr, EdgeKind::Call, "defer");
                    } else {
                        self.eval_expr(env, expr);
                    }
                }
            }
            "return_statement" => {
                let vals: Vec<Value> = node
                    .named_child(0)
                    .map(|list| {
                        let mut c = list.walk();
                        list.named_children(&mut c)
                            .map(|e| self.eval_expr(env, e))
                            .collect()
                    })
                    .unwrap_or_default();
                if !self.emit {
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
                }
            }
            "if_statement" => {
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
            "for_statement" => {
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
                        "range_clause" => {
                            if let Some(right) = ch.child_by_field_name("right") {
                                let seq = self.eval_expr(&scope, right);
                                let elem = self.unwrap_container_elem(&seq);
                                if let Some(left) = ch.child_by_field_name("left") {
                                    let mut lc = left.walk();
                                    let vars: Vec<_> = left.named_children(&mut lc).collect();
                                    if vars.len() >= 2 && vars[1].kind() == "identifier" {
                                        let vname = text(vars[1], &self.file.source);
                                        if vname != "_" && elem != Unknown {
                                            scope.insert(vname.to_owned(), elem);
                                        }
                                    } else if vars.len() == 1
                                        && vars[0].kind() == "identifier"
                                        && matches!(seq.bare(), Chan(_))
                                    {
                                        let vname = text(vars[0], &self.file.source);
                                        if vname != "_" && elem != Unknown {
                                            scope.insert(vname.to_owned(), elem);
                                        }
                                    }
                                }
                            }
                        }
                        "block" => self.visit_stmt(ch, &mut scope),
                        _ => {
                            self.eval_expr(&scope, ch);
                        }
                    }
                }
            }
            "type_switch_statement" => {
                let mut scope = env.clone();
                if let Some(init) = node.child_by_field_name("initializer") {
                    self.visit_stmt(init, &mut scope);
                }
                if let Some(val) = node.child_by_field_name("value") {
                    self.eval_expr(&scope, val);
                }
                let alias = node
                    .child_by_field_name("alias")
                    .and_then(|a| a.named_child(0))
                    .map(|n| text(n, &self.file.source).to_owned());
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    match ch.kind() {
                        "type_case" => {
                            let mut case_env = scope.clone();
                            if let Some(ref var_name) = alias {
                                let mut tc = ch.walk();
                                let types: Vec<_> = ch
                                    .children_by_field_name("type", &mut tc)
                                    .filter(|n| n.is_named())
                                    .collect();
                                if types.len() == 1 {
                                    let resolved = resolve_type_node(
                                        self.graph,
                                        self.file_idx,
                                        self.file,
                                        types[0],
                                    );
                                    if resolved != Unknown {
                                        case_env.insert(var_name.clone(), resolved);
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
            "expression_switch_statement" | "select_statement" => {
                let mut scope = env.clone();
                if let Some(init) = node.child_by_field_name("initializer") {
                    self.visit_stmt(init, &mut scope);
                }
                if let Some(val) = node.child_by_field_name("value") {
                    self.eval_expr(&scope, val);
                }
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
            "labeled_statement" => {
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    if !matches!(ch.kind(), "label_name" | "comment") {
                        self.visit_stmt(ch, env);
                    }
                }
            }
            "expression_statement" | "send_statement" | "inc_statement" | "dec_statement" => {
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    self.eval_expr(env, ch);
                }
            }
            "receive_statement" => {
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
            _ => {
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    self.eval_expr(env, ch);
                }
            }
        }
    }

    fn group_prefix_call(&self, expr: Node<'_>) -> Option<String> {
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

fn find_child_kind<'a>(node: Node<'a>, kind: &str) -> Option<Node<'a>> {
    let mut c = node.walk();
    node.named_children(&mut c).find(|n| n.kind() == kind)
}

fn record<K: std::hash::Hash + Eq>(map: &mut HashMap<K, Value>, key: K, value: Value) {
    if value != Unknown {
        let entry = map.entry(key).or_default();
        *entry = union([std::mem::take(entry), value]);
    }
}
