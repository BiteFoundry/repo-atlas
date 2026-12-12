use super::{Graph, Value, Value::*};
use crate::parse::{GoFile, Project, text, unquote};
use std::collections::HashMap;
use tree_sitter::Node;

#[derive(Default)]
pub(super) struct FileImports {
    pub(super) aliases: HashMap<String, Value>,
    pub(super) dots: Vec<String>,
}

pub(super) fn collect_imports(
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
