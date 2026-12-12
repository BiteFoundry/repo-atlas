use super::{
    Graph, TypeDeclKind, Value,
    Value::*,
    interfaces::{MethodSet, method_shape},
    types::{resolve_result_node, resolve_type_node},
};
use crate::parse::{GoFile, text};
use tree_sitter::Node;

pub(super) fn resolve_decls(graph: &mut Graph, file_idx: usize, file: &GoFile) {
    let root = file.tree.root_node();
    let mut cursor = root.walk();
    for child in root.named_children(&mut cursor) {
        match child.kind() {
            "type_declaration" => {
                let mut c = child.walk();
                for spec in child.named_children(&mut c) {
                    resolve_type_spec(graph, file_idx, file, spec);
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

fn resolve_type_spec(graph: &mut Graph, file_idx: usize, file: &GoFile, spec: Node<'_>) {
    if !matches!(spec.kind(), "type_spec" | "type_alias") {
        return;
    }
    let Some(name_node) = spec.child_by_field_name("name") else {
        return;
    };
    let Some(ty_node) = spec.child_by_field_name("type") else {
        return;
    };
    let name = text(name_node, &file.source);
    let type_id = format!("{}::{name}", file.pkg_id);
    match ty_node.kind() {
        "struct_type" => resolve_fields(graph, file_idx, file, &type_id, ty_node),
        "interface_type" => resolve_interface(graph, file_idx, file, type_id, ty_node),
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

fn resolve_fields(
    graph: &mut Graph,
    file_idx: usize,
    file: &GoFile,
    type_id: &str,
    ty_node: Node<'_>,
) {
    let Some(list) = find_child_kind(ty_node, "field_declaration_list") else {
        return;
    };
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
            bind_embedded_field(graph, type_id, resolved);
        } else {
            for fname in names {
                if resolved != Unknown {
                    graph
                        .fields
                        .insert((type_id.to_owned(), fname), resolved.clone());
                }
            }
        }
    }
}

fn bind_embedded_field(graph: &mut Graph, type_id: &str, resolved: Value) {
    if let Instance { typ, .. } | Iface(typ) = &resolved {
        graph
            .embeds
            .entry(type_id.to_owned())
            .or_default()
            .push(typ.clone());
        // Also bind field by embedded type's short name (e.g. `s.Base`).
        if let Some(short) = typ.rsplit("::").next() {
            graph
                .fields
                .insert((type_id.to_owned(), short.to_owned()), resolved);
        }
    }
}

fn resolve_interface(
    graph: &mut Graph,
    file_idx: usize,
    file: &GoFile,
    type_id: String,
    ty_node: Node<'_>,
) {
    let mut methods = MethodSet::new();
    let mut ic = ty_node.walk();
    for elem in ty_node.named_children(&mut ic) {
        match elem.kind() {
            "method_elem" => {
                if let Some(mn) = elem.child_by_field_name("name") {
                    methods.insert(text(mn, &file.source).to_owned(), method_shape(elem));
                }
            }
            "type_elem" => {
                let mut tc = elem.walk();
                for t in elem.named_children(&mut tc) {
                    if let Iface(emb) = resolve_type_node(graph, file_idx, file, t) {
                        graph.embeds.entry(type_id.clone()).or_default().push(emb);
                    }
                }
            }
            _ => {}
        }
    }
    graph.iface_methods.insert(type_id, methods);
}

fn find_child_kind<'a>(node: Node<'a>, kind: &str) -> Option<Node<'a>> {
    let mut c = node.walk();
    node.named_children(&mut c).find(|n| n.kind() == kind)
}
