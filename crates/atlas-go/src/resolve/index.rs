use super::{
    Graph, TypeDeclKind,
    closures::{index_closures, index_pkg_var_closures},
    imports::collect_imports,
    interfaces::method_shape,
};
use crate::parse::{GoFile, Project, text};
use tree_sitter::Node;

pub(super) fn index_file(graph: &mut Graph, project: &Project, file_idx: usize, file: &GoFile) {
    let root = file.tree.root_node();
    let mut init_count = 0usize;
    let mut cursor = root.walk();
    for child in root.named_children(&mut cursor) {
        match child.kind() {
            "import_declaration" => collect_imports(graph, project, file_idx, file, child),
            "type_declaration" => index_types(graph, file, child),
            "function_declaration" => index_function(graph, file_idx, file, child, &mut init_count),
            "method_declaration" => index_method(graph, file_idx, file, child),
            "var_declaration" | "const_declaration" => {
                // Index top-level package var func literals (e.g. `var handler = func() {}`).
                index_pkg_var_closures(graph, file_idx, file, child);
            }
            _ => {}
        }
    }
}

fn index_types(graph: &mut Graph, file: &GoFile, child: Node<'_>) {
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

fn index_function(
    graph: &mut Graph,
    file_idx: usize,
    file: &GoFile,
    child: Node<'_>,
    init_count: &mut usize,
) {
    let Some(name_node) = child.child_by_field_name("name") else {
        return;
    };
    let name = text(name_node, &file.source);
    let id = if name == "init" {
        *init_count += 1;
        if *init_count == 1 {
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
        && (name.starts_with("Test") || name.starts_with("Benchmark") || name.starts_with("Fuzz"))
    {
        graph.entries.add_test(file, child, name, &id);
    }
    if let Some(body) = child.child_by_field_name("body") {
        index_closures(graph, file_idx, file, body, &id);
    }
}

fn index_method(graph: &mut Graph, file_idx: usize, file: &GoFile, child: Node<'_>) {
    let Some(name_node) = child.child_by_field_name("name") else {
        return;
    };
    let Some(recv_type) = receiver_type_name(child, &file.source) else {
        return;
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
