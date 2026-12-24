use crate::{
    CtypesCall, ExternalPyCall, PyExport, entries,
    parse::{Import, Module, literal, path},
};
use atlas_model::schema::{Command, Confidence, Edge, EdgeKind, Function, Test};
use ruff_python_ast::{
    self as ast, Expr, Stmt,
    visitor::{self, Visitor},
};
use std::collections::{BTreeMap, HashMap, HashSet};

mod annotations;
mod calls;
mod definitions;
mod inference;
mod statements;
mod values;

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
    Mapping(Box<Value>, Box<Value>),
    Getattr(String),
    Foreign(String, String),
    Native,
    CSymbol(String),
    Var(Box<Value>),
    Dict(BTreeMap<String, Value>),
}

impl Value {
    fn union(values: impl IntoIterator<Item = Self>) -> Self {
        let mut members = values.into_iter().flat_map(|value| match value {
            Self::Unknown => Vec::new(),
            Self::Union(values) => values,
            value => vec![value],
        });
        let Some(first) = members.next() else {
            return Self::Unknown;
        };
        let Some(second) = members.next() else {
            return first;
        };
        let mut unique = Vec::new();
        for member in [first, second]
            .into_iter()
            .chain(members)
            .map(Self::polymorphic)
        {
            if !unique.contains(&member) {
                unique.push(member);
            }
        }
        if unique.len() == 1 {
            unique.pop().unwrap()
        } else {
            Self::Union(unique)
        }
    }

    fn alternatives(&self) -> &[Self] {
        match self.bare() {
            Self::Union(values) => values,
            value => std::slice::from_ref(value),
        }
    }

    fn polymorphic(self) -> Self {
        match self {
            Self::Instance { class, .. } => Self::Instance {
                class,
                exact: false,
            },
            Self::Seq(value) => Self::Seq(Box::new(value.polymorphic())),
            Self::Tuple(values) => Self::Tuple(values.into_iter().map(Self::polymorphic).collect()),
            Self::Mapping(key, value) => {
                Self::Mapping(Box::new(key.polymorphic()), Box::new(value.polymorphic()))
            }
            value => value,
        }
    }

    fn merge(&mut self, value: Self) {
        if *self != value {
            *self = Self::union([std::mem::take(self), value]);
        }
    }

    fn element(&self) -> Self {
        match self.bare() {
            Self::Seq(value) | Self::Mapping(value, _) => *value.clone(),
            Self::Tuple(values) => Self::union(values.iter().cloned()),
            Self::Union(values) => Self::union(values.iter().map(Self::element)),
            _ => Self::Unknown,
        }
    }

    pub(crate) fn bare(&self) -> &Self {
        match self {
            Self::Var(value) => value,
            _ => self,
        }
    }
}

type Vars = HashMap<String, Value>;
type Defs<'a, T> = BTreeMap<String, (&'a Module, &'a T)>;

#[derive(Default)]
struct Index<'a> {
    classes: Defs<'a, ast::StmtClassDef>,
    defs: Defs<'a, ast::StmtFunctionDef>,
    modules: HashSet<&'a str>,
    imports: HashMap<&'a str, Vec<Import>>,
    exports: HashMap<&'a str, Vec<&'a str>>,
    globals: HashMap<&'a str, Vars>,
    mros: BTreeMap<String, Vec<String>>,
}

#[derive(Default)]
struct Inference {
    args: HashMap<String, Vars>,
    returns: Vars,
    closures: HashMap<String, Vars>,
}

#[derive(Default)]
pub(crate) struct Graph {
    pub functions: BTreeMap<String, Function>,
    pub edges: BTreeMap<(String, String, &'static str), Edge>,
    pub commands: Vec<Command>,
    pub tests: Vec<Test>,
    pub export: PyExport,
    fields: HashMap<String, Vars>,
}

impl Graph {
    fn define(&mut self, function: Function) {
        self.functions.insert(function.id.clone(), function);
    }

    fn edge(&mut self, from: &str, to: &str, kind: EdgeKind, via: Option<&str>) {
        let edge = Edge {
            from: from.into(),
            to: to.into(),
            kind,
            via: via.map(str::to_owned),
            conf: (via.is_some() && via != Some("decorator")).then_some(Confidence::Inferred),
            cond: None,
            ctx: None,
            sites: None,
            candidates: None,
        };
        let slot = self.edges.entry((from.into(), to.into(), kind.as_str()));
        if edge.conf.is_none() {
            slot.insert_entry(edge);
        } else {
            slot.or_insert(edge);
        }
    }
}

pub(crate) fn extract(modules: &[Module]) -> Graph {
    let mut index = definitions::build(modules);

    let mut graph = Graph::default();
    let mut inference = Inference::default();
    inference::walk(&mut index, modules, &mut graph, &mut inference, true);
    // Keep type facts from the first walk. All exported edges come from the second.
    let mut graph = Graph {
        fields: graph.fields,
        ..Graph::default()
    };
    for (id, (module, class)) in &index.classes {
        let (_, qual) = id.split_once("::").expect("qualified Python class");
        graph.define(module.function(
            qual,
            class.range.start().into(),
            class.range.end().into(),
            &class.body,
        ));
    }
    for (id, (module, def)) in &index.defs {
        let (_, qual) = id.split_once("::").expect("qualified Python definition");
        graph.define(module.function(
            qual,
            def.range.start().into(),
            def.range.end().into(),
            &def.body,
        ));
        let functions = &mut graph.export.functions;
        functions.insert(id.clone(), id.clone());
        functions.insert(format!("{}.{qual}", module.key), id.clone());
        if def.name.as_str().starts_with("test_") && !qual.contains('.') {
            graph
                .tests
                .push(entries::pytest(id, module.package(), def.name.as_str()));
        }
    }
    inference::walk(&mut index, modules, &mut graph, &mut inference, false);
    graph
}

fn initializer(name: &str) -> bool {
    matches!(name, "__init__" | "__post_init__")
}

fn decorated_as(def: &ast::StmtFunctionDef, names: &[&str]) -> bool {
    def.decorator_list
        .iter()
        .any(|dec| path(&dec.expression).is_some_and(|name| names.contains(&name.as_str())))
}

pub(crate) struct Flow<'a, 'g> {
    index: &'g Index<'a>,
    pub(crate) graph: &'g mut Graph,
    inference: &'g mut Inference,
    collect: bool,
    pub(crate) module: &'a Module,
    pub(crate) from: &'g str,
    vars: Vars,
    class: Option<&'g str>,
    receiver: Option<&'a str>,
    pub(crate) executed: bool,
}
