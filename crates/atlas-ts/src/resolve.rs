use crate::{
    entries::Entries,
    parse::{Module, Node, Project, children, items, kind, name, start},
};
use atlas_model::schema::{Confidence, Edge, EdgeKind, Function};
use std::collections::{BTreeMap, HashMap, HashSet};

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

impl Value {
    pub fn bare(&self) -> &Self {
        match self {
            Var(value) | Param(value) => value.bare(),
            value => value,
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
            Obj(props) => Obj(props
                .into_iter()
                .map(|(k, v)| (k, v.strip_param()))
                .collect()),
            other => other,
        }
    }

    fn alternatives(&self) -> impl Iterator<Item = &Self> {
        match self.bare() {
            Union(values) => values.as_slice(),
            value => std::slice::from_ref(value),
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
fn qualify(parent: &str, local: &str) -> String {
    parent.strip_suffix("<module>").map_or_else(
        || format!("{parent}.<locals>.{local}"),
        |prefix| format!("{prefix}{local}"),
    )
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
    for module in &project.modules {
        let from = module_id(module);
        graph.units.entry(module.id.clone()).or_default();
        Index {
            graph: &mut graph,
            module,
            project,
        }
        .visit(&module.ast, &from, "", "", 0);
    }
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

struct Index<'g, 'a> {
    graph: &'g mut Graph<'a>,
    module: &'a Module,
    project: &'a Project,
}

impl<'a> Index<'_, 'a> {
    fn visit(&mut self, n: &'a Node, parent: &str, hint: &str, owner: &str, doc: usize) {
        let unit = self.graph.units.get_mut(&self.module.id).unwrap();
        let src = &n["source"];
        let remote =
            |key: &str| Link::Remote(source(self.project, &self.module.file, src), key.into());
        let local = |key: &str| Link::Local(key.into());
        let decl = &n["declaration"];
        let declared = name(&n["id"]);
        let key = if hint.is_empty() { declared } else { hint };
        match kind(n) {
            "ImportDeclaration" => {
                for spec in items(&n["specifiers"]) {
                    let key = match kind(spec) {
                        "ImportDefaultSpecifier" => "default",
                        _ => name(&spec["imported"]),
                    };
                    unit.imports
                        .insert(name(&spec["local"]).into(), remote(key));
                }
            }
            "ExportAllDeclaration" if n["exported"].is_null() => {
                unit.stars
                    .push(source(self.project, &self.module.file, src));
            }
            "ExportAllDeclaration" => {
                unit.exports.insert(name(&n["exported"]).into(), remote(""));
            }
            "ExportDefaultDeclaration" => {
                let key = if kind(decl) == "Identifier" {
                    name(decl)
                } else {
                    "default"
                };
                unit.exports.insert("default".into(), local(key));
                self.visit(decl, parent, "default", owner, start(n));
            }
            "ExportNamedDeclaration" => {
                for d in std::iter::once(decl).chain(items(&decl["declarations"])) {
                    let key = name(&d["id"]);
                    if !key.is_empty() {
                        unit.exports.insert(key.into(), local(key));
                    }
                }
                for spec in items(&n["specifiers"]) {
                    let key = name(&spec["local"]);
                    let link = if src.is_null() {
                        local(key)
                    } else {
                        remote(key)
                    };
                    unit.exports.insert(name(&spec["exported"]).into(), link);
                }
                self.visit(decl, parent, "", owner, start(n));
            }
            "VariableDeclarator" => self.visit(&n["init"], parent, declared, "", doc),
            "ClassDeclaration" | "ClassExpression" | "TSInterfaceDeclaration" => {
                let id = self.define(n, parent, key, declared);
                self.graph.classes.insert(id.clone(), (self.module, n));
                for child in items(&n["body"]["body"]) {
                    self.visit(child, parent, "", &id, start(child));
                }
            }
            "ObjectExpression" if !hint.is_empty() => {
                for p in items(&n["properties"]) {
                    let key = format!("{hint}.{}", name(&p["key"]));
                    self.visit(&p["value"], parent, &key, "", start(p));
                }
            }
            "MethodDefinition" | "PropertyDefinition" if routine(&n["value"]) => {
                let mut key = name(&n["key"]).to_owned();
                if n["kind"] == "set" {
                    key.push_str(".set");
                }
                let id = format!("{owner}.{key}");
                if n["kind"] == "get" {
                    self.graph.getters.insert(id.clone());
                }
                self.graph
                    .methods
                    .insert((owner.into(), key, n["static"] == true), id.clone());
                self.graph.owners.insert(id.clone(), owner.into());
                self.function(&n["value"], &id, start(n), n);
            }
            _ if routine(n) => {
                let anonymous = format!("<callback:{}>", start(n));
                let key = if key.is_empty() { &anonymous } else { key };
                let id = self.define(n, parent, key, declared);
                self.function(n, &id, doc, n);
            }
            _ => {
                let doc = if kind(n) == "VariableDeclaration" && doc == 0 {
                    start(n)
                } else {
                    doc
                };
                for child in children(n) {
                    self.visit(child, parent, "", owner, doc);
                }
            }
        }
    }

    fn define(&mut self, n: &Node, parent: &str, key: &str, declared: &str) -> String {
        let id = qualify(parent, key);
        self.graph
            .defs
            .insert((&self.module.file, start(n)), id.clone());
        let scope = self.graph.scopes.entry(parent.into()).or_default();
        scope.insert(key.into(), Known(id.clone()));
        if !declared.is_empty() && n["type"] != "FunctionExpression" {
            scope.insert(declared.into(), Known(id.clone()));
        }
        id
    }

    fn function(&mut self, n: &'a Node, id: &str, doc: usize, span: &Node) {
        let function = self.module.function(id, span, doc);
        self.graph.functions.insert(id.into(), function);
        self.graph
            .defs
            .insert((&self.module.file, start(n)), id.into());
        self.visit(&n["body"], id, "", "", 0);
    }
}

impl Graph<'_> {
    fn local(&self, module: &str, key: &str) -> Value {
        self.lookup(module, key, false, &mut HashSet::new())
    }
    fn lookup(
        &self,
        module: &str,
        key: &str,
        exported: bool,
        seen: &mut HashSet<(String, String, bool)>,
    ) -> Value {
        if !seen.insert((module.into(), key.into(), exported)) {
            return Unknown;
        }
        let unit = &self.units[module];
        let link = if exported {
            unit.exports.get(key)
        } else {
            unit.imports.get(key)
        };
        match link {
            Some(Link::Local(name)) => self.lookup(module, name, false, seen),
            Some(Link::Remote(src, name)) => self.remote(src, name, seen),
            None if exported => {
                let exports = unit.globals.get("exports").unwrap_or(&Unknown);
                let cjs = match exports.bare() {
                    Module(_) => self.remote(exports, key, seen),
                    _ => self.property(exports, key),
                };
                if cjs != Unknown {
                    return cjs;
                }
                if key == "default" {
                    return exports.clone();
                }
                unit.stars
                    .iter()
                    .map(|src| self.remote(src, key, seen))
                    .find(|v| *v != Unknown)
                    .unwrap_or_default()
            }
            None => unit
                .globals
                .get(key)
                .or_else(|| self.scopes.get(&format!("{module}::<module>"))?.get(key))
                .cloned()
                .unwrap_or_default(),
        }
    }

    fn remote(&self, src: &Value, key: &str, seen: &mut HashSet<(String, String, bool)>) -> Value {
        if key.is_empty() {
            return src.clone();
        }
        match src {
            Module(module) => self.lookup(module, key, true, seen),
            External(module, _) => External(module.clone(), key.into()),
            _ => Unknown,
        }
    }

    fn class_ref(&self, module: &str, node: &Node) -> Option<String> {
        let value = if node.get("property").is_some() || node.get("right").is_some() {
            let base = node.get("object").unwrap_or(&node["left"]);
            self.property(
                &self.local(module, name(base)),
                name(node.get("property").unwrap_or(&node["right"])),
            )
        } else {
            self.local(module, name(node))
        };
        match value {
            Known(id) => Some(id),
            _ => None,
        }
    }

    fn method(&self, class: &str, key: &str, static_: bool) -> Option<String> {
        lineage(&self.bases, class)
            .into_iter()
            .find_map(|c| self.methods.get(&(c.into(), key.into(), static_)).cloned())
    }

    fn property(&self, value: &Value, key: &str) -> Value {
        match value.bare() {
            Module(_) | External(_, _) => self.remote(value.bare(), key, &mut HashSet::new()),
            Known(class) => self.method(class, key, true).map_or(Unknown, Known),
            Instance { class, .. } => {
                let field = lineage(&self.bases, class)
                    .into_iter()
                    .find_map(|c| self.fields.get(&(c.into(), key.into())).cloned());
                field
                    .or_else(|| self.method(class, key, false).map(Known))
                    .unwrap_or_default()
            }
            Obj(props) if key.is_empty() => union(props.values().cloned()),
            Obj(props) => props.get(key).cloned().unwrap_or_default(),
            Seq(value) | Mapping(value) => *value.clone(),
            Tuple(values) if key.is_empty() => union(values.iter().cloned()),
            Tuple(values) => key
                .parse::<usize>()
                .ok()
                .and_then(|i| values.get(i))
                .cloned()
                .unwrap_or_default(),
            Union(values) => union(values.iter().map(|v| self.property(v, key))),
            _ => Unknown,
        }
    }
}

struct Flow<'g, 'a> {
    graph: &'g mut Graph<'a>,
    project: &'a Project,
    module: &'a Module,
    emit: bool,
    from: &'g str,
    class: &'g str,
}

impl Flow<'_, '_> {
    fn get(&self, env: &Env, key: &str) -> Value {
        if let Some(v) = env.get(key) {
            return v.clone();
        }
        self.graph.local(&self.module.id, key)
    }

    fn ty(&self, env: &Env, node: &Node) -> Value {
        let ty = |n: &Node| self.ty(env, n);
        match kind(node) {
            "TSTypeAnnotation" => ty(&node["typeAnnotation"]),
            "TSArrayType" => Seq(Box::new(ty(&node["elementType"]))),
            "TSUnionType" => union(items(&node["types"]).map(ty)),
            "TSTypeReference" => {
                let reference = &node["typeName"];
                let params = &node["typeArguments"]["params"];
                match name(reference) {
                    "Array" | "ReadonlyArray" | "Set" => Seq(Box::new(ty(&params[0]))),
                    "Map" | "Record" => Mapping(Box::new(ty(&params[1]))),
                    "Promise" | "Partial" | "Required" | "Readonly" | "Pick" | "Omit" => {
                        ty(&params[0])
                    }
                    _ => match self.value(env, reference).bare() {
                        Known(id) => Instance {
                            class: id.clone(),
                            exact: false,
                        },
                        _ => Unknown,
                    },
                }
            }
            _ => Unknown,
        }
    }

    fn value(&self, env: &Env, node: &Node) -> Value {
        let value = |n: &Node| self.value(env, n);
        let property = |n: &Node, key: &str| self.graph.property(&value(n), key);
        match kind(node) {
            "Identifier" | "JSXIdentifier" => self.get(env, name(node)),
            "ThisExpression" => Instance {
                class: self.class.into(),
                exact: false,
            },
            "Super" => self
                .graph
                .bases
                .get(self.class)
                .and_then(|b| b.first())
                .map_or(Unknown, |class| Instance {
                    class: class.clone(),
                    exact: true,
                }),
            "MemberExpression" | "JSXMemberExpression" => {
                let val = property(&node["object"], member(node));
                if let Known(id) = val.bare()
                    && self.graph.getters.contains(id)
                {
                    self.graph.returns.get(id).cloned().unwrap_or(Unknown)
                } else {
                    val
                }
            }
            "TSQualifiedName" => property(&node["left"], name(&node["right"])),
            "JSXElement" => value(&node["openingElement"]["name"]),
            "AwaitExpression" => value(&node["argument"]),
            "TSAsExpression" | "TSSatisfiesExpression" | "TSTypeAssertion" => {
                let initial = value(&node["expression"]);
                if initial == Unknown {
                    self.ty(env, &node["typeAnnotation"])
                } else {
                    initial
                }
            }
            "ChainExpression" | "TSNonNullExpression" | "ParenthesizedExpression" => {
                value(&node["expression"])
            }
            "ConditionalExpression" => {
                union([value(&node["consequent"]), value(&node["alternate"])])
            }
            "LogicalExpression" => union([value(&node["left"]), value(&node["right"])]),
            "ArrayExpression" => {
                let elems: Vec<_> = items(&node["elements"]).map(value).collect();
                if matches!(elems.len(), 2..=4) {
                    Tuple(elems)
                } else {
                    Seq(Box::new(union(elems)))
                }
            }
            "ObjectExpression" => Obj(items(&node["properties"])
                .map(|p| (name(&p["key"]).into(), value(&p["value"])))
                .collect()),
            "NewExpression" => match value(&node["callee"]).bare() {
                Known(class) => Instance {
                    class: class.clone(),
                    exact: true,
                },
                _ => {
                    let params = &node["typeArguments"]["params"];
                    match name(&node["callee"]) {
                        "Map" => {
                            let entries = &node["arguments"][0]["elements"];
                            let inferred =
                                union(items(entries).map(|entry| value(&entry["elements"][1])));
                            Mapping(Box::new(if inferred == Unknown {
                                self.ty(env, &params[1])
                            } else {
                                inferred
                            }))
                        }
                        "Set" => Seq(Box::new(self.ty(env, &params[0]))),
                        _ => Unknown,
                    }
                }
            },
            "CallExpression" => {
                let callee = &node["callee"];
                let receiver = value(&callee["object"]);
                if name(callee) == "require" && kind(&node["arguments"][0]) == "Literal" {
                    source(self.project, &self.module.file, &node["arguments"][0])
                } else if member(callee) == "get"
                    && let Mapping(v) = receiver.bare()
                {
                    *v.clone()
                } else {
                    union(
                        self.targets(env, callee, false)
                            .iter()
                            .filter_map(|(id, _)| self.graph.returns.get(id).cloned()),
                    )
                }
            }
            _ if routine(node) || kind(node) == "ClassExpression" => {
                self.definition(node).map_or(Unknown, |id| Known(id.into()))
            }
            _ => Unknown,
        }
    }

    fn definition(&self, node: &Node) -> Option<&str> {
        self.graph
            .defs
            .get(&(&self.module.file, start(node)))
            .map(String::as_str)
    }

    fn targets(&self, env: &Env, callee: &Node, construct: bool) -> Vec<(String, &'static str)> {
        let key = member(callee);
        let receiver = self.value(env, &callee["object"]);
        let value = if callee["object"].is_null() {
            self.value(env, callee)
        } else {
            self.graph.property(&receiver, key)
        };
        if construct || kind(callee) == "Super" {
            return value
                .alternatives()
                .filter_map(|v| match v.bare() {
                    Known(class) | Instance { class, .. } => {
                        self.graph.method(class, "constructor", false)
                    }
                    _ => None,
                })
                .map(|id| (id, ""))
                .collect();
        }

        let via = match (kind(callee), callee["computed"] == true, value.bare()) {
            ("MemberExpression", true, _) if !matches!(receiver.bare(), Module(_)) => "ts dict",
            ("CallExpression", _, _) if member(&callee["callee"]) == "get" => "ts dict",
            _ if matches!(value, Var(_)) => "ts var",
            _ => "",
        };
        let mut targets = Vec::new();
        for part in value.alternatives() {
            if let Known(id) = part.bare() {
                targets.push((id.clone(), via));
            }
            if let Module(module) = part.bare()
                && let Known(id) = self
                    .graph
                    .lookup(module, "default", true, &mut HashSet::new())
            {
                targets.push((id, via));
            }
        }
        for part in receiver.alternatives() {
            if let Instance {
                class,
                exact: false,
            } = part.bare()
            {
                let children = lineage(&self.graph.derived, class);
                for method in children
                    .into_iter()
                    .skip(1)
                    .filter_map(|c| self.graph.method(c, key, false))
                {
                    if !targets.iter().any(|(id, _)| id == &method) {
                        targets.push((method, "ts dyn"));
                    }
                }
            }
        }
        targets
    }

    fn edge(&mut self, to: &str, kind: EdgeKind, via: &'static str) {
        if self.emit && self.graph.functions.contains_key(to) {
            let (from, to) = (self.from.to_owned(), to.to_owned());
            self.graph.edges.insert(
                (from.clone(), to.clone(), kind.as_str(), via),
                Edge {
                    from,
                    to,
                    kind,
                    cond: None,
                    via: (!via.is_empty()).then(|| via.into()),
                    conf: (!via.is_empty()).then_some(Confidence::Inferred),
                    ctx: None,
                    sites: None,
                    candidates: None,
                },
            );
        }
    }

    fn callback(&mut self, value: &Value, kind: EdgeKind, via: &'static str) {
        for part in value.alternatives() {
            if let Known(id) = part.bare() {
                self.edge(id, kind, via);
            }
        }
    }

    fn visit(&mut self, node: &Node, env: &mut Env) {
        if routine(node)
            && let Some(id) = self.definition(node).map(str::to_owned)
        {
            let mut scope = env.clone();
            scope.extend(
                self.graph
                    .scopes
                    .get(&id)
                    .into_iter()
                    .flatten()
                    .map(|(k, v)| (k.clone(), v.clone())),
            );
            for (i, p) in items(&node["params"]).enumerate() {
                let left = if kind(p) == "AssignmentPattern" {
                    &p["left"]
                } else {
                    p
                };
                let mut ty = self.ty(env, &left["typeAnnotation"]);
                if ty == Unknown && kind(p) == "AssignmentPattern" {
                    ty = self.value(env, &p["right"]);
                }
                let arg = self
                    .graph
                    .args
                    .get(&(id.clone(), i))
                    .cloned()
                    .unwrap_or_default();
                let value = if ty != Unknown {
                    ty
                } else if arg == Unknown {
                    Unknown
                } else if matches!(arg.bare(), Known(_)) {
                    Var(Box::new(Param(Box::new(arg))))
                } else {
                    Param(Box::new(arg))
                };
                self.bind(&mut scope, p, value);
            }
            let class = self
                .graph
                .owners
                .get(&id)
                .cloned()
                .unwrap_or_else(|| self.class.into());
            let ty = self.ty(env, &node["returnType"]);
            let mut flow = Flow {
                graph: self.graph,
                from: &id,
                class: &class,
                ..*self
            };
            let body = &node["body"];
            flow.visit(body, &mut scope);
            if !self.emit && node["expression"] == true {
                let result = self.value(&scope, body).strip_param();
                record(&mut self.graph.returns, id.clone(), result);
            }
            if !self.emit && ty != Unknown {
                self.graph.returns.insert(id, ty);
            }
            return;
        }
        match kind(node) {
            "Program" | "BlockStatement" => {
                for child in items(&node["body"]) {
                    self.visit(child, env);
                }
                return;
            }
            "VariableDeclarator" => {
                let init = &node["init"];
                let pattern = &node["id"];
                self.visit(init, env);
                let mut value = self.value(env, init);
                if value == Unknown {
                    value = self.ty(env, &pattern["typeAnnotation"]);
                }
                if matches!(value.bare(), Known(id) if self.graph.functions.contains_key(id))
                    && !routine(init)
                {
                    value = Var(Box::new(value));
                }
                if kind(pattern) == "ArrayPattern" && kind(init) == "ArrayExpression" {
                    for (i, part) in items(&pattern["elements"]).enumerate() {
                        self.bind(env, part, self.value(env, &init["elements"][i]));
                    }
                } else {
                    self.bind(env, pattern, value);
                }
                self.module_node();
                return;
            }
            "CallExpression" | "NewExpression" => self.call(node, env),
            "MemberExpression" if self.emit => {
                let val = self
                    .graph
                    .property(&self.value(env, &node["object"]), member(node));
                for part in val.alternatives() {
                    if let Known(id) = part.bare()
                        && self.graph.getters.contains(id)
                    {
                        self.edge(id, EdgeKind::Call, "");
                    }
                }
            }
            "ClassDeclaration" | "ClassExpression" => {
                if let Some(class) = self.definition(node).map(str::to_owned) {
                    for member in items(&node["body"]["body"]) {
                        let value = &member["value"];
                        if kind(member) != "PropertyDefinition"
                            || routine(value)
                            || member["static"] == true
                        {
                            self.visit(member, env);
                        } else if !self.emit {
                            let key = name(&member["key"]).into();
                            let ty = self.value(env, value);
                            let ty = if ty == Unknown {
                                self.ty(env, &member["typeAnnotation"])
                            } else {
                                ty
                            };
                            record(&mut self.graph.fields, (class.clone(), key), ty);
                        }
                    }
                }
                return;
            }
            "JSXOpeningElement" => {
                self.module_node();
                let tag = &node["name"];
                if [name(tag), member(tag)]
                    .iter()
                    .any(|tag| tag.starts_with(char::is_uppercase))
                {
                    self.callback(&self.value(env, tag), EdgeKind::Call, "");
                }
                for prop in items(&node["attributes"]) {
                    self.callback(
                        &self.value(env, &prop["value"]["expression"]),
                        EdgeKind::Call,
                        "ts callback",
                    );
                }
            }
            "IfStatement" => {
                let test = &node["test"];
                self.visit(test, env);
                let mut yes = env.clone();
                if test["operator"] == "instanceof"
                    && kind(&test["left"]) == "Identifier"
                    && let Known(class) = self.value(env, &test["right"])
                {
                    yes.insert(
                        name(&test["left"]).into(),
                        Instance {
                            class,
                            exact: false,
                        },
                    );
                }
                self.visit(&node["consequent"], &mut yes);
                self.visit(&node["alternate"], &mut env.clone());
                return;
            }
            "ForOfStatement" => {
                self.visit(&node["right"], env);
                let pattern = &node["left"]["declarations"][0]["id"];
                let item = self.graph.property(&self.value(env, &node["right"]), "");
                let mut scope = env.clone();
                self.bind(&mut scope, pattern, item);
                self.visit(&node["body"], &mut scope);
                return;
            }
            "AssignmentExpression" => self.assign(env, &node["left"], &node["right"]),
            "ReturnStatement" if !self.emit => {
                let value = self.value(env, &node["argument"]).strip_param();
                record(&mut self.graph.returns, self.from.into(), value);
            }
            "ExportDefaultDeclaration" if !routine(&node["declaration"]) => {
                let value = self.value(env, &node["declaration"]);
                env.insert("default".into(), value);
            }
            _ => {}
        }
        for child in children(node) {
            self.visit(child, env);
        }
    }

    fn bind(&self, env: &mut Env, pattern: &Node, value: Value) {
        match kind(pattern) {
            "Identifier" => {
                env.insert(name(pattern).into(), value);
            }
            "ObjectPattern" => {
                for p in items(&pattern["properties"]) {
                    self.bind(
                        env,
                        &p["value"],
                        self.graph.property(&value, name(&p["key"])),
                    );
                }
            }
            "ArrayPattern" => {
                for (i, p) in items(&pattern["elements"]).enumerate() {
                    let elem = union(value.alternatives().map(|v| match v.bare() {
                        Tuple(items) => items.get(i).cloned().unwrap_or(Unknown),
                        other => self.graph.property(other, ""),
                    }));
                    self.bind(env, p, elem);
                }
            }
            "AssignmentPattern" => self.bind(env, &pattern["left"], value),
            _ => {}
        }
    }

    fn assign(&mut self, env: &mut Env, left: &Node, right: &Node) {
        let value = self.value(env, right);
        let key = member(left);
        match (
            kind(left),
            kind(&left["object"]),
            name(&left["object"]),
            key,
        ) {
            ("Identifier", _, _, _) => self.bind(env, left, Var(Box::new(value))),
            ("MemberExpression", "ThisExpression", _, _) if !self.emit => {
                record(
                    &mut self.graph.fields,
                    (self.class.into(), key.into()),
                    value,
                );
            }
            ("MemberExpression", _, "module", "exports") => {
                env.insert("exports".into(), value);
            }
            ("MemberExpression", _, "exports", _) => {
                let exports = env
                    .entry("exports".into())
                    .or_insert_with(|| Obj(Env::new()));
                if let Obj(exports) = exports {
                    exports.insert(key.into(), value);
                }
            }
            _ => {}
        }
    }

    fn module_node(&mut self) {
        if self.from.ends_with("::<module>") {
            self.graph
                .functions
                .entry(self.from.into())
                .or_insert_with(|| self.module.function(self.from, &self.module.ast, 0));
        }
    }

    fn call(&mut self, node: &Node, env: &Env) {
        self.module_node();
        let callee = &node["callee"];
        let targets = self.targets(env, callee, kind(node) == "NewExpression");
        let args: Vec<_> = items(&node["arguments"])
            .map(|arg| self.value(env, arg))
            .collect();
        for (to, via) in targets {
            if self.emit {
                self.edge(
                    &to,
                    if via.is_empty() {
                        EdgeKind::Call
                    } else {
                        EdgeKind::Dyn
                    },
                    via,
                );
            } else {
                for (i, arg) in args.iter().enumerate() {
                    record(&mut self.graph.args, (to.clone(), i), arg.clone());
                }
            }
        }
        if self.emit && kind(node) == "CallExpression" {
            let method = member(callee);
            let key = name(callee);
            if let Some(arg) = args.first() {
                if matches!(key, "setTimeout" | "setInterval") {
                    self.callback(arg, EdgeKind::Spawn, "ts spawn");
                }
                if matches!(
                    method,
                    "map" | "filter" | "forEach" | "reduce" | "sort" | "then" | "catch" | "finally"
                ) {
                    self.callback(arg, EdgeKind::Call, "ts callback");
                }
            }
            let value = self.value(env, callee);
            self.graph
                .entries
                .call(self.module, self.from, node, &value, &args);
        }
    }
}

fn record<K: std::hash::Hash + Eq>(map: &mut HashMap<K, Value>, key: K, value: Value) {
    if value != Unknown {
        let entry = map.entry(key).or_default();
        *entry = union([std::mem::take(entry), value]);
    }
}

fn lineage<'a>(relations: &'a HashMap<String, Vec<String>>, class: &'a str) -> Vec<&'a str> {
    let mut result = Vec::new();
    let mut queue = vec![class];
    let mut seen = HashSet::new();
    while let Some(class) = queue.pop() {
        if seen.insert(class) {
            result.push(class);
            queue.extend(
                relations
                    .get(class)
                    .into_iter()
                    .flatten()
                    .rev()
                    .map(String::as_str),
            );
        }
    }
    result
}

pub(crate) fn member(node: &Node) -> &str {
    let property = &node["property"];
    if node["computed"] == true && kind(property) != "Literal" {
        ""
    } else {
        name(property)
    }
}
