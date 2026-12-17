use super::{Graph, TypeDeclKind};
use std::collections::{HashMap, HashSet, VecDeque};
use tree_sitter::Node;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct MethodShape {
    params: usize,
    variadic: bool,
    results: usize,
}

pub(super) fn method_shape(method: Node<'_>) -> Option<MethodShape> {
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

pub(super) type MethodSet = HashMap<String, Option<MethodShape>>;

pub(super) fn compute_interface_impls(graph: &mut Graph) {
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

    expand_interfaces(graph);
    let type_method_sets = concrete_method_sets(graph);

    // Match non-empty interfaces against concrete types in deterministic order.
    let mut sorted_concrete: Vec<_> = type_method_sets.into_iter().collect();
    sorted_concrete.sort_by(|a, b| a.0.cmp(&b.0));
    // Method name -> the types that have it, in `sorted_concrete` order.
    let mut by_method: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, (_, has)) in sorted_concrete.iter().enumerate() {
        for name in has.keys() {
            by_method.entry(name).or_default().push(i);
        }
    }
    for (iface_id, req) in &graph.iface_methods {
        // Only types with the interface's rarest method can match; an empty interface has none
        // and matches nothing here.
        let Some(candidates) = req
            .keys()
            .map(|name| by_method.get(name.as_str()).map_or(&[][..], Vec::as_slice))
            .min_by_key(|types| types.len())
        else {
            continue;
        };
        let impls: Vec<String> = candidates
            .iter()
            .map(|&i| &sorted_concrete[i])
            .filter(|(_, has)| {
                req.iter().all(|(name, want)| {
                    has.get(name)
                        .is_some_and(|got| want.zip(*got).is_none_or(|(a, b)| a == b))
                })
            })
            .map(|(typ, _)| typ.clone())
            .collect();
        if !impls.is_empty() {
            graph.iface_impls.insert(iface_id.clone(), impls);
        }
    }
}

// Expand embedded interfaces into each interface's required method set.
fn expand_interfaces(graph: &mut Graph) {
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
}

// Collect every concrete workspace type and its promoted method set.
fn concrete_method_sets(graph: &Graph) -> HashMap<String, MethodSet> {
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
        let set = promoted_methods(graph, typ, &own_methods);
        if !set.is_empty() {
            type_method_sets.insert(typ.clone(), set);
        }
    }
    type_method_sets
}

fn promoted_methods(
    graph: &Graph,
    typ: &str,
    own_methods: &HashMap<&str, Vec<(&String, Option<MethodShape>)>>,
) -> MethodSet {
    let mut set = MethodSet::new();
    let mut queue = VecDeque::from([typ]);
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
    set
}
