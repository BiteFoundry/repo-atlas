use super::Graph;
use crate::parse::{GoFile, text};
use std::collections::HashMap;
use tree_sitter::Node;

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

    pub(super) fn strip_param(self) -> Self {
        match self {
            Param(_) => Unknown,
            Var(v) => v.strip_wrapped(Var),
            Seq(v) => v.strip_wrapped(Seq),
            Mapping(v) => v.strip_wrapped(Mapping),
            Chan(v) => v.strip_wrapped(Chan),
            Tuple(vs) => Tuple(vs.into_iter().map(Value::strip_param).collect()),
            Union(vs) => union(vs.into_iter().map(Value::strip_param)),
            other => other,
        }
    }

    fn strip_wrapped(self, wrap: fn(Box<Value>) -> Value) -> Self {
        match self.strip_param() {
            Unknown => Unknown,
            other => wrap(Box::new(other)),
        }
    }

    pub(super) fn alternatives(&self) -> impl Iterator<Item = &Self> {
        match self.bare() {
            Union(vs) => vs.as_slice(),
            v => std::slice::from_ref(v),
        }
        .iter()
    }
}

pub(super) fn union(values: impl IntoIterator<Item = Value>) -> Value {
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
pub(super) enum TypeDeclKind {
    Struct,
    Interface,
    Named,
}

pub(super) fn resolve_result_node(
    graph: &Graph,
    file_idx: usize,
    file: &GoFile,
    node: Node<'_>,
) -> Value {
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

pub(super) fn resolve_type_node(
    graph: &Graph,
    file_idx: usize,
    file: &GoFile,
    node: Node<'_>,
) -> Value {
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

pub(super) fn lookup_type_in_pkg(graph: &Graph, pkg_id: &str, name: &str) -> Value {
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

pub(super) fn lookup_type(graph: &Graph, file_idx: usize, pkg_id: &str, name: &str) -> Value {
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

pub(super) fn record<K: std::hash::Hash + Eq>(map: &mut HashMap<K, Value>, key: K, value: Value) {
    if value != Unknown {
        let entry = map.entry(key).or_default();
        *entry = union([std::mem::take(entry), value]);
    }
}
