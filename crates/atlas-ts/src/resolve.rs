use crate::{
    ast::{COMPUTED, EXPRESSION, GET, INSTANCEOF, SET, STATIC},
    entries::Entries,
    parse::{Module, Node, Project, children, items, kind, name, start},
};
use atlas_model::schema::{Confidence, Edge, EdgeKind, Function};
use std::collections::{BTreeMap, HashMap, HashSet};

mod flow;
mod index;
mod links;
mod targets;
mod values;

use links::lineage;
use values::{record, union};

type Env = BTreeMap<String, Value>;

#[derive(Clone, Default, PartialEq)]
pub(crate) enum Value {
    #[default]
    Unknown,
    Known(String),
    Module(String),
    External(String, String),
    Instance {
        class: String,
        exact: bool,
    },
    Union(Vec<Value>),
    Seq(Box<Value>),
    Tuple(Vec<Value>),
    Mapping(Box<Value>),
    Obj(Env),
    Var(Box<Value>),
    Param(Box<Value>),
}

use Value::*;

enum Link {
    Local(String),
    Remote(Value, String),
}

#[derive(Default)]
struct Unit {
    imports: HashMap<String, Link>,
    exports: HashMap<String, Link>,
    stars: Vec<Value>,
    globals: Env,
}

#[derive(Default)]
pub(crate) struct Graph<'a> {
    pub functions: BTreeMap<String, Function>,
    pub edges: BTreeMap<(String, String, &'static str, &'static str), Edge>,
    pub entries: Entries,
    units: HashMap<String, Unit>,
    defs: HashMap<(&'a str, usize), String>,
    scopes: HashMap<String, Env>,
    classes: BTreeMap<String, (&'a Module, &'a Node)>,
    owners: HashMap<String, String>,
    methods: HashMap<(String, String, bool), String>,
    getters: HashSet<String>,
    bases: HashMap<String, Vec<String>>,
    derived: HashMap<String, Vec<String>>,
    fields: HashMap<(String, String), Value>,
    returns: HashMap<String, Value>,
    args: HashMap<(String, usize), Value>,
}

fn module_id(module: &Module) -> String {
    format!("{}::<module>", module.id)
}

fn routine(node: &Node) -> bool {
    matches!(
        kind(node),
        "ArrowFunctionExpression" | "FunctionDeclaration" | "FunctionExpression"
    ) && !node["body"].is_null()
}

fn source(project: &Project, file: &str, node: &Node) -> Value {
    let spec = name(node);
    project
        .resolve(file, spec)
        .map_or_else(|| External(spec.into(), String::new()), Module)
}

pub(crate) fn extract(project: &Project) -> Graph<'_> {
    let mut graph = Graph::default();
    index::build(project, &mut graph);
    for (id, (module, node)) in &graph.classes {
        let heritage = std::iter::once(&node["superClass"])
            .chain(items(&node["implements"]))
            .chain(items(&node["extends"]));
        let bases = heritage
            .filter_map(|n| {
                let n = n.get("expression").unwrap_or(n);
                graph.class_ref(&module.id, n)
            })
            .collect::<Vec<_>>();
        for base in &bases {
            graph
                .derived
                .entry(base.clone())
                .or_default()
                .push(id.clone());
        }
        graph.bases.insert(id.clone(), bases);
    }
    for emit in [false, true] {
        for module in &project.modules {
            let from = module_id(module);
            let mut env = graph.units[&module.id].globals.clone();
            Flow {
                graph: &mut graph,
                project,
                module,
                emit,
                from: &from,
                class: "",
            }
            .visit(&module.ast, &mut env);
            if !emit {
                graph.units.get_mut(&module.id).unwrap().globals = env;
            }
        }
    }
    graph
}

struct Flow<'g, 'a> {
    graph: &'g mut Graph<'a>,
    project: &'a Project,
    module: &'a Module,
    emit: bool,
    from: &'g str,
    class: &'g str,
}

pub(crate) fn member(node: &Node) -> &str {
    let property = &node["property"];
    if node.has(COMPUTED) && kind(property) != "Literal" {
        ""
    } else {
        name(property)
    }
}
