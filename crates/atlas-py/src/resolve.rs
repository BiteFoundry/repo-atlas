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

struct Definitions<'a, 'i> {
    module: &'a Module,
    index: &'i mut Index<'a>,
    prefix: String,
}

impl<'a> Visitor<'a> for Definitions<'a, '_> {
    fn visit_expr(&mut self, _: &'a Expr) {}

    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        match stmt {
            Stmt::FunctionDef(def) => {
                let qual = format!("{}{}", self.prefix, def.name);
                self.index.defs.insert(self.module.id(&qual), (self.module, def));
                let prefix = std::mem::replace(&mut self.prefix, format!("{qual}.<locals>."));
                self.visit_body(&def.body);
                self.prefix = prefix;
            }
            Stmt::ClassDef(class) => {
                let qual = format!("{}{}", self.prefix, class.name);
                self.index.classes.insert(self.module.id(&qual), (self.module, class));
                let prefix = std::mem::replace(&mut self.prefix, format!("{qual}."));
                self.visit_body(&class.body);
                self.prefix = prefix;
            }
            Stmt::Import(_) | Stmt::ImportFrom(_) if self.prefix.is_empty() => {
                self.index.imports.entry(&self.module.name).or_default().extend(self.module.imports(stmt));
            }
            Stmt::Assign(assign) if self.prefix.is_empty()
                && assign.targets.iter().any(|target| matches!(target, Expr::Name(name) if name.id.as_str() == "__all__")) =>
            {
                if let Some(names) = match assign.value.as_ref() {
                    Expr::List(list) => Some(&list.elts),
                    Expr::Tuple(tuple) => Some(&tuple.elts),
                    _ => None,
                }.and_then(|elts| elts.iter().map(literal).collect::<Option<Vec<_>>>()) {
                    self.index.exports.insert(&self.module.name, names);
                }
            }
            _ => visitor::walk_stmt(self, stmt),
        }
    }
}

impl Index<'_> {
    fn exported_names(&self, module: &str, seen: &mut HashSet<String>) -> Vec<String> {
        if !seen.insert(module.into()) {
            return Vec::new();
        }
        if let Some(names) = self.exports.get(module) {
            return names.iter().map(|name| (*name).into()).collect();
        }
        let prefix = format!("{module}::");
        let mut names = self
            .defs
            .keys()
            .chain(self.classes.keys())
            .filter_map(|id| id.strip_prefix(&prefix))
            .filter(|name| !name.contains('.'))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        for import in self.imports.get(module).into_iter().flatten() {
            if import.name == "*" {
                names.extend(self.exported_names(&import.module, seen));
            } else {
                names.push(import.name.clone());
            }
        }
        names.retain(|name| !name.starts_with('_'));
        names.sort_unstable();
        names.dedup();
        names
    }

    fn expand(&self, import: Import) -> Vec<Import> {
        if import.name != "*" {
            return vec![import];
        }
        self.exported_names(&import.module, &mut HashSet::new())
            .into_iter()
            .map(|name| Import {
                attr: Some(name.clone()),
                module: import.module.clone(),
                name,
            })
            .collect()
    }

    fn member(&self, module: &str, attr: &str, seen: &mut HashSet<String>) -> Option<Value> {
        let id = format!("{module}::{attr}");
        if !seen.insert(id.clone()) {
            return Some(Value::Unknown);
        }
        if let Some(value) = self.globals.get(module).and_then(|vars| vars.get(attr)) {
            return Some(value.clone());
        }
        let imported = self.imports.get(module).and_then(|imports| {
            let import = imports.iter().rev().find(|import| import.name == attr)?;
            match &import.attr {
                Some(name) => self.member(&import.module, name, seen),
                None => Some(Value::Module(import.module.clone())),
            }
        });
        if imported
            .as_ref()
            .is_some_and(|value| *value != Value::Unknown)
        {
            return imported;
        }
        if self.defs.contains_key(&id) || self.classes.contains_key(&id) {
            return Some(Value::Known(id));
        }
        let child = format!("{module}.{attr}");
        if self.modules.contains(child.as_str()) {
            return Some(Value::Module(child));
        }
        imported.or_else(|| {
            (!self.modules.contains(module)).then(|| Value::External(module.into(), attr.into()))
        })
    }

    fn global(&self, module: &str, name: &str) -> Value {
        self.member(module, name, &mut HashSet::new())
            .unwrap_or_else(|| match name {
                "map" | "filter" | "sorted" => Value::External("builtins".into(), name.into()),
                _ => Value::Unknown,
            })
    }

    fn attribute(&self, value: &Value, attr: &str, fields: &HashMap<String, Vars>) -> Value {
        match value.bare() {
            Value::Module(module) => self.global_member(module, attr),
            Value::External(module, name) => self.global_member(&format!("{module}.{name}"), attr),
            Value::Foreign(module, class) => {
                Value::Foreign(module.clone(), format!("{class}.{attr}"))
            }
            Value::Native => Value::CSymbol(attr.into()),
            Value::Union(values) => Value::union(
                values
                    .iter()
                    .map(|value| self.attribute(value, attr, fields)),
            ),
            Value::Known(class) | Value::Instance { class, .. } => self
                .lineage(class)
                .iter()
                .find_map(|base| {
                    let id = format!("{base}.{attr}");
                    fields
                        .get(base)
                        .and_then(|vars| vars.get(attr))
                        .cloned()
                        .or_else(|| self.defs.contains_key(&id).then_some(Value::Known(id)))
                })
                .unwrap_or_default(),
            _ => Value::Unknown,
        }
    }

    fn global_member(&self, module: &str, attr: &str) -> Value {
        let value = self.member(module, attr, &mut HashSet::new());
        if matches!(value, None | Some(Value::Unknown))
            && !self
                .globals
                .get(module)
                .is_some_and(|vars| vars.contains_key(attr))
        {
            let hook = format!("{module}::__getattr__");
            if self.defs.contains_key(&hook) {
                return Value::Getattr(hook);
            }
        }
        value.unwrap_or_else(|| Value::External(module.into(), attr.into()))
    }

    fn lineage(&self, class: &str) -> &[String] {
        self.mros.get(class).map_or(&[], Vec::as_slice)
    }

    fn method(&self, bases: &[String], attr: &str) -> Option<String> {
        bases
            .iter()
            .map(|base| format!("{base}.{attr}"))
            .find(|id| self.defs.contains_key(id))
    }

    fn annotation(&self, module: &Module, expr: &Expr, class: Option<&str>) -> Value {
        let resolve = |expr| self.annotation(module, expr, class);
        match expr {
            Expr::BinOp(bin) if bin.op == ast::Operator::BitOr => {
                return Value::union([resolve(&bin.left), resolve(&bin.right)]);
            }
            Expr::Subscript(sub) => {
                let name = path(&sub.value).unwrap_or_default();
                let args = match sub.slice.as_ref() {
                    Expr::Tuple(tuple) => tuple.elts.as_slice(),
                    arg => std::slice::from_ref(arg),
                };
                return match (name.rsplit('.').next().unwrap_or_default(), args) {
                    ("Optional", [arg]) => resolve(arg),
                    ("Union", args) => Value::union(args.iter().map(resolve)),
                    (
                        "list" | "List" | "Sequence" | "Iterable" | "set" | "Set" | "Iterator",
                        [arg],
                    ) => Value::Seq(Box::new(resolve(arg))),
                    ("dict" | "Dict" | "Mapping", [key, value]) => {
                        Value::Mapping(Box::new(resolve(key)), Box::new(resolve(value)))
                    }
                    ("tuple" | "Tuple", [arg, Expr::EllipsisLiteral(_)]) => {
                        Value::Seq(Box::new(resolve(arg)))
                    }
                    ("tuple" | "Tuple", args) => Value::Tuple(args.iter().map(resolve).collect()),
                    ("type" | "Type", [arg]) => self.named_type(module, arg),
                    ("Callable", _) => Value::Unknown,
                    _ => self.instance(&self.named_type(module, &sub.value), false),
                };
            }
            _ => {}
        }
        if let Some(parsed) =
            literal(expr).and_then(|text| ruff_python_parser::parse_expression(text).ok())
            && !matches!(parsed.syntax().body.as_ref(), Expr::StringLiteral(_))
        {
            return self.annotation(module, &parsed.syntax().body, class);
        }
        if path(expr)
            .as_deref()
            .is_some_and(|name| name == "Self" || name.ends_with(".Self"))
        {
            return class.map_or(Value::Unknown, |class| Value::Instance {
                class: class.into(),
                exact: false,
            });
        }
        self.instance(&self.named_type(module, expr), false)
    }

    fn instance(&self, value: &Value, exact: bool) -> Value {
        match value.bare() {
            Value::Known(class) if self.classes.contains_key(class) => Value::Instance {
                class: class.clone(),
                exact,
            },
            Value::External(module, loader)
                if module == "ctypes" && matches!(loader.as_str(), "CDLL" | "WinDLL" | "PyDLL") =>
            {
                Value::Native
            }
            Value::External(module, class) => Value::Foreign(module.clone(), class.clone()),
            _ => Value::Unknown,
        }
    }

    fn named_type(&self, module: &Module, expr: &Expr) -> Value {
        if let Expr::Subscript(sub) = expr {
            return self.named_type(module, &sub.value);
        }
        let Some(name) = path(expr).or_else(|| literal(expr).map(str::to_owned)) else {
            return Value::Unknown;
        };
        let mut parts = name.split('.');
        let root = self.global(&module.name, parts.next().unwrap_or_default());
        parts.fold(root, |value, attr| {
            self.attribute(&value, attr, &HashMap::new())
        })
    }
}

fn mro(
    class: &str,
    bases: &BTreeMap<String, Vec<String>>,
    cache: &mut BTreeMap<String, Vec<String>>,
    active: &mut HashSet<String>,
) -> Vec<String> {
    if let Some(order) = cache.get(class) {
        return order.clone();
    }
    if !active.insert(class.into()) {
        return Vec::new();
    }
    let parents = &bases[class];
    let mut chains: Vec<_> = parents
        .iter()
        .map(|parent| mro(parent, bases, cache, active))
        .collect();
    chains.push(parents.clone());
    let mut order = vec![class.to_owned()];
    // C3: the next head must not appear in any other chain's tail.
    while let Some(head) = chains
        .iter()
        .filter_map(|chain| chain.first())
        .find(|head| {
            chains
                .iter()
                .all(|chain| !chain.iter().skip(1).any(|item| item == *head))
        })
        .cloned()
    {
        order.push(head.clone());
        for chain in &mut chains {
            if chain.first() == Some(&head) {
                chain.remove(0);
            }
        }
    }
    active.remove(class);
    cache.insert(class.into(), order.clone());
    order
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
    let mut index = Index::default();
    for module in modules {
        let mut prefix = Some(module.name.as_str());
        while let Some(name) = prefix {
            index.modules.insert(name);
            prefix = name.rsplit_once('.').map(|(parent, _)| parent);
        }
        Definitions {
            module,
            index: &mut index,
            prefix: String::new(),
        }
        .visit_body(&module.ast.body);
    }
    index.imports = index
        .imports
        .iter()
        .map(|(&module, imports)| {
            (
                module,
                imports
                    .iter()
                    .cloned()
                    .flat_map(|import| index.expand(import))
                    .collect(),
            )
        })
        .collect();
    let bases = index
        .classes
        .iter()
        .map(|(id, (module, class))| {
            let parents = class
                .arguments
                .iter()
                .flat_map(|args| &args.args)
                .filter_map(|expr| match index.named_type(module, expr) {
                    Value::Known(id) if index.classes.contains_key(&id) => Some(id),
                    _ => None,
                })
                .collect();
            (id.clone(), parents)
        })
        .collect::<BTreeMap<_, _>>();
    for class in bases.keys() {
        mro(class, &bases, &mut index.mros, &mut HashSet::new());
    }

    let mut graph = Graph::default();
    let mut inference = Inference::default();
    walk(&mut index, modules, &mut graph, &mut inference, true);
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
        functions.insert(format!("{}.{qual}", module.name), id.clone());
        if def.name.as_str().starts_with("test_") && !qual.contains('.') {
            graph.tests.push(entries::pytest(id, def.name.as_str()));
        }
    }
    walk(&mut index, modules, &mut graph, &mut inference, false);
    graph
}

fn walk<'a>(
    index: &mut Index<'a>,
    modules: &'a [Module],
    graph: &mut Graph,
    inference: &mut Inference,
    collect: bool,
) {
    for module in modules {
        let id = module.id("<module>");
        let mut flow = Flow::new(index, graph, inference, collect, module, &id);
        flow.visit_body(&module.ast.body);
        let executed = flow.executed;
        index.globals.insert(&module.name, flow.vars);
        if executed {
            graph.define(module.function("<module>", 0, module.source.len(), &module.ast.body));
        }
    }
    for (id, (module, class)) in &index.classes {
        let mut flow = Flow::new(index, graph, inference, collect, module, id);
        flow.visit_body(&class.body);
    }
    for constructors in [true, false] {
        for (id, (module, def)) in &index.defs {
            let method = !id.contains(".<locals>.")
                && id
                    .rsplit_once('.')
                    .is_some_and(|(class, _)| index.classes.contains_key(class));
            if (method && initializer(def.name.as_str())) == constructors {
                Flow::new(index, graph, inference, collect, module, id).function(def);
            }
        }
    }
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

impl<'a, 'g> Flow<'a, 'g> {
    fn new(
        index: &'g Index<'a>,
        graph: &'g mut Graph,
        inference: &'g mut Inference,
        collect: bool,
        module: &'a Module,
        from: &'g str,
    ) -> Self {
        Self {
            index,
            graph,
            inference,
            collect,
            module,
            from,
            vars: Vars::new(),
            class: None,
            receiver: None,
            executed: false,
        }
    }

    fn enclosing_class<'id>(&self, id: &'id str) -> Option<&'id str> {
        let outer = id.split(".<locals>.").next().unwrap_or(id);
        outer
            .rsplit_once('.')
            .map(|(class, _)| class)
            .filter(|class| self.index.classes.contains_key(*class))
    }

    fn function(&mut self, def: &'a ast::StmtFunctionDef) {
        self.class = self.enclosing_class(self.from);
        let outer = self.from.split(".<locals>.").next().unwrap_or(self.from);
        if let Some(class) = self.class
            && let Some((_, method)) = self.index.defs.get(outer)
            && !decorated_as(method, &["staticmethod"])
            && let Some(first) = method
                .parameters
                .posonlyargs
                .first()
                .or_else(|| method.parameters.args.first())
        {
            let name = first.parameter.name.as_str();
            self.receiver = Some(name);
            if outer == self.from {
                let value = if decorated_as(method, &["classmethod"]) {
                    Value::Known(class.into())
                } else {
                    Value::Instance {
                        class: class.into(),
                        exact: false,
                    }
                };
                self.vars.insert(name.into(), value);
            }
        }
        if let Some(vars) = self.inference.closures.get(self.from) {
            self.vars.clone_from(vars);
        }
        for param in def.parameters.iter() {
            let param = param.as_parameter();
            if outer == self.from && Some(param.name.as_str()) == self.receiver {
                continue;
            }
            let value = param.annotation.as_deref().map_or_else(
                || {
                    self.inference
                        .args
                        .get(self.from)
                        .and_then(|args| args.get(param.name.as_str()))
                        .cloned()
                        .unwrap_or_default()
                },
                |expr| self.index.annotation(self.module, expr, self.class),
            );
            self.vars.insert(param.name.to_string(), value);
        }
        self.visit_body(&def.body);
    }

    fn definition_id(&self, name: &ast::Identifier) -> String {
        if self.index.defs.contains_key(self.from) {
            format!("{}.<locals>.{name}", self.from)
        } else if self.index.classes.contains_key(self.from) {
            format!("{}.{name}", self.from)
        } else {
            self.module.id(name)
        }
    }

    fn returns(&self, id: &str) -> Value {
        let inferred = self.inference.returns.get(id).cloned().unwrap_or_default();
        if let Some((module, def)) = self.index.defs.get(id)
            && let Some(expr) = &def.returns
        {
            let value = self
                .index
                .annotation(module, expr, self.enclosing_class(id));
            if value != Value::Unknown {
                return if inferred != Value::Unknown {
                    Value::union([value, inferred])
                } else {
                    value
                };
            }
        }
        inferred
    }

    fn attribute(&self, expr: &ast::ExprAttribute) -> Value {
        if let Expr::Call(call) = expr.value.as_ref()
            && path(&call.func).as_deref() == Some("super")
            && let Some(class) = self.class
        {
            return self
                .index
                .method(&self.index.lineage(class)[1..], expr.attr.as_str())
                .map(Value::Known)
                .unwrap_or_default();
        }
        self.index.attribute(
            &self.value(&expr.value),
            expr.attr.as_str(),
            &self.graph.fields,
        )
    }

    fn property_result(&self, value: Value) -> Value {
        match value {
            Value::Known(id) if self.is_property(&id) => self.returns(&id),
            Value::Getattr(id) => self.returns(&id),
            Value::Union(values) => {
                Value::union(values.into_iter().map(|value| self.property_result(value)))
            }
            value => value,
        }
    }

    fn is_property(&self, id: &str) -> bool {
        self.index.defs.get(id).is_some_and(|(_, def)| {
            decorated_as(
                def,
                &["property", "cached_property", "functools.cached_property"],
            ) || def
                .decorator_list
                .iter()
                .any(|dec| path(&dec.expression).is_some_and(|name| name.ends_with(".setter")))
        })
    }

    fn call_result(&self, value: &Value) -> Value {
        match value.bare() {
            Value::Known(id) if self.index.defs.contains_key(id) => self.returns(id),
            Value::Instance { class, .. } => self
                .index
                .method(self.index.lineage(class), "__call__")
                .map_or(Value::Unknown, |id| self.returns(&id)),
            Value::Union(values) => {
                Value::union(values.iter().map(|value| self.call_result(value)))
            }
            value => self.index.instance(value, true),
        }
    }

    pub(crate) fn value(&self, expr: &Expr) -> Value {
        match expr {
            Expr::Name(name) => self
                .vars
                .get(name.id.as_str())
                .cloned()
                .unwrap_or_else(|| self.index.global(&self.module.name, name.id.as_str())),
            Expr::Attribute(attr) => self.property_result(self.attribute(attr)),
            Expr::Call(call) => {
                if let Some(name) = path(&call.func) {
                    let short = name.rsplit('.').next().unwrap_or(name.as_str());
                    if short == "enumerate"
                        && let Some(arg) = call.arguments.args.first()
                    {
                        return Value::Seq(Box::new(Value::Tuple(vec![
                            Value::Unknown,
                            self.value(arg).element(),
                        ])));
                    }
                    if short == "cast"
                        && let [_, val] = call.arguments.args.as_ref()
                    {
                        return self.value(val);
                    }
                    if short == "type"
                        && let [arg] = call.arguments.args.as_ref()
                    {
                        return Value::union(self.value(arg).alternatives().iter().filter_map(
                            |v| match v {
                                Value::Instance { class, .. } => Some(Value::Known(class.clone())),
                                _ => None,
                            },
                        ));
                    }
                }
                if let Expr::Attribute(attr) = call.func.as_ref()
                    && let Value::Mapping(key, value) = self.value(&attr.value)
                {
                    return match attr.attr.as_str() {
                        "items" => Value::Seq(Box::new(Value::Tuple(vec![*key, *value]))),
                        "values" => Value::Seq(value),
                        "keys" => Value::Seq(key),
                        "get" | "pop" => *value,
                        _ => Value::Unknown,
                    };
                }
                self.call_result(&self.value(&call.func))
            }
            Expr::Subscript(sub) => match self.value(&sub.value) {
                Value::Mapping(_, value) => *value,
                Value::Dict(values) => literal(&sub.slice)
                    .and_then(|key| values.get(key).cloned())
                    .unwrap_or_default(),
                value => value.element(),
            },
            Expr::Tuple(tuple) => {
                Value::Tuple(tuple.elts.iter().map(|expr| self.value(expr)).collect())
            }
            Expr::List(list) => self.sequence(&list.elts),
            Expr::Set(set) => self.sequence(&set.elts),
            Expr::Dict(dict) => Value::Dict(
                dict.items
                    .iter()
                    .filter_map(|item| {
                        Some((literal(item.key.as_ref()?)?.into(), self.value(&item.value)))
                    })
                    .collect(),
            ),
            _ => Value::Unknown,
        }
    }

    fn sequence(&self, items: &[Expr]) -> Value {
        let elem = Value::union(items.iter().map(|expr| self.value(expr)));
        if elem == Value::Unknown {
            Value::Unknown
        } else {
            Value::Seq(Box::new(elem))
        }
    }

    fn assign(&mut self, target: &Expr, value: Value) {
        match target {
            Expr::Name(name) => {
                if self.index.classes.contains_key(self.from) && !matches!(value, Value::Unknown) {
                    self.graph
                        .fields
                        .entry(self.from.into())
                        .or_default()
                        .insert(name.id.to_string(), value.clone());
                }
                let value = match &value {
                    Value::Known(id) if self.index.defs.contains_key(id) => {
                        Value::Var(Box::new(value))
                    }
                    Value::External(..) => Value::Var(Box::new(value)),
                    _ => value,
                };
                self.vars.insert(name.id.to_string(), value);
            }
            Expr::Attribute(attr) if value != Value::Unknown => {
                if let (Some(class), Some(receiver)) = (self.class, self.receiver)
                    && matches!(attr.value.as_ref(), Expr::Name(name) if name.id.as_str() == receiver)
                {
                    let field = self
                        .graph
                        .fields
                        .entry(class.into())
                        .or_default()
                        .entry(attr.attr.to_string());
                    if self
                        .from
                        .rsplit_once('.')
                        .is_some_and(|(_, name)| initializer(name))
                    {
                        field.insert_entry(value);
                    } else {
                        field.or_insert(value);
                    }
                }
            }
            Expr::Tuple(tuple) => self.unpack(&tuple.elts, value),
            Expr::List(list) => self.unpack(&list.elts, value),
            _ => {}
        }
    }

    fn unpack(&mut self, targets: &[Expr], value: Value) {
        if let Value::Tuple(values) = value {
            for (target, value) in targets.iter().zip(values) {
                self.assign(target, value);
            }
        } else if let Value::Seq(elem) = value {
            for target in targets {
                self.assign(target, (*elem).clone());
            }
        }
    }

    pub(crate) fn emit(&mut self, value: &Value, offset: usize, kind: EdgeKind, via: Option<&str>) {
        let line = self.module.line(offset);
        let mut foreign = |module: &str, attr: &str, class: Option<&str>| {
            if module != "builtins" {
                self.graph.export.external_calls.push(ExternalPyCall {
                    from_id: self.from.into(),
                    module: module.into(),
                    attr: attr.into(),
                    class_name: class.map(str::to_owned),
                    file: self.module.file.clone(),
                    line,
                });
            }
        };
        let (kind, via) = if via.is_none() && matches!(value, Value::Var(_)) {
            (EdgeKind::Dyn, Some("py var"))
        } else {
            (kind, via)
        };
        match value.bare() {
            Value::Known(id) if self.index.classes.contains_key(id) => {
                for method in ["__new__", "__init__"] {
                    if let Some(target) = self.index.method(self.index.lineage(id), method) {
                        self.graph.edge(self.from, &target, kind, via);
                    }
                }
            }
            Value::Instance { class, exact } => {
                if let Some(target) = self.index.method(self.index.lineage(class), "__call__") {
                    self.graph.edge(self.from, &target, kind, via);
                }
                self.overrides(class, *exact, "__call__");
            }
            Value::Union(values) => {
                for value in values {
                    self.emit(value, offset, kind, via);
                }
            }
            Value::Known(id) => self.graph.edge(self.from, id, kind, via),
            Value::External(module, attr) => foreign(module, attr, None),
            Value::Foreign(module, path) => {
                if let Some((class, attr)) = path.split_once('.') {
                    foreign(module, attr, Some(class));
                }
            }
            Value::CSymbol(symbol) => self.graph.export.ctypes_calls.push(CtypesCall {
                from_id: self.from.into(),
                symbol: symbol.clone(),
                file: self.module.file.clone(),
                line,
            }),
            _ => {}
        }
    }

    fn call(&mut self, call: &ast::ExprCall) {
        let offset = call.range_start.into();
        if let Expr::Subscript(sub) = call.func.as_ref()
            && let Value::Dict(entries) = self.value(&sub.value)
        {
            let key = literal(&sub.slice);
            for (name, target) in entries {
                if key.is_none_or(|key| key == name) {
                    self.emit(&target, offset, EdgeKind::Dyn, Some("py dict"));
                }
            }
        } else {
            let target = self.value(&call.func);
            self.emit(&target, offset, EdgeKind::Call, None);
            if self.collect {
                let args = call
                    .arguments
                    .args
                    .iter()
                    .map(|arg| self.value(arg))
                    .collect::<Vec<_>>();
                let bound = matches!(call.func.as_ref(), Expr::Attribute(attr)
                    if matches!(self.value(&attr.value).bare(), Value::Instance { .. } | Value::Union(_))
                        || matches!(attr.value.as_ref(), Expr::Call(call) if path(&call.func).as_deref() == Some("super")));
                self.collect_args(target.bare(), &args, bound);
            }
        }
        if let Expr::Attribute(attr) = call.func.as_ref() {
            let receiver = self.value(&attr.value);
            for value in receiver.alternatives() {
                if let Value::Instance { class, exact } = value {
                    self.overrides(class, *exact, attr.attr.as_str());
                }
            }
        }
    }

    fn overrides(&mut self, class: &str, exact: bool, name: &str) {
        if exact {
            return;
        }
        let base = self.index.method(self.index.lineage(class), name);
        for mro in self
            .index
            .mros
            .values()
            .filter(|mro| mro.iter().skip(1).any(|id| id == class))
        {
            if let Some(target) = self.index.method(mro, name)
                && Some(&target) != base.as_ref()
            {
                self.graph
                    .edge(self.from, &target, EdgeKind::Dyn, Some("py dyn"));
            }
        }
    }

    fn collect_args(&mut self, target: &Value, args: &[Value], bound: bool) {
        match target {
            Value::Known(id) if self.index.classes.contains_key(id) => {
                for name in ["__new__", "__init__"] {
                    if let Some(method) = self.index.method(self.index.lineage(id), name) {
                        self.collect_args(&Value::Known(method), args, true);
                    }
                }
            }
            Value::Known(id) => {
                if let Some((_, def)) = self.index.defs.get(id) {
                    let skip = decorated_as(def, &["classmethod"])
                        || (bound && !decorated_as(def, &["staticmethod"]));
                    let params = def
                        .parameters
                        .posonlyargs
                        .iter()
                        .chain(&def.parameters.args)
                        .skip(usize::from(skip));
                    let values = self.inference.args.entry(id.clone()).or_default();
                    for (param, arg) in params.zip(args) {
                        if param.parameter.annotation.is_none() && *arg != Value::Unknown {
                            values
                                .entry(param.parameter.name.to_string())
                                .or_default()
                                .merge(arg.bare().clone());
                        }
                    }
                }
            }
            Value::Instance { class, .. } => {
                if let Some(method) = self.index.method(self.index.lineage(class), "__call__") {
                    self.collect_args(&Value::Known(method), args, true);
                }
            }
            Value::Union(values) => {
                for value in values {
                    self.collect_args(value.bare(), args, bound);
                }
            }
            _ => {}
        }
    }

    fn narrow_type(&self, expr: &Expr) -> Value {
        if let Expr::Tuple(tuple) = expr {
            Value::union(tuple.elts.iter().map(|expr| self.narrow_type(expr)))
        } else {
            self.index.instance(&self.value(expr), false)
        }
    }

    fn scoped_binding(&mut self, name: &str, value: Value, body: &'a [Stmt]) {
        let old = self.vars.insert(name.into(), value);
        self.visit_body(body);
        self.vars.remove(name);
        self.vars.extend(old.map(|old| (name.into(), old)));
    }

    fn read_attribute(&mut self, value: &Value, load: bool) {
        for value in value.alternatives() {
            match value {
                Value::Known(id) if self.is_property(id) => {
                    self.graph.edge(self.from, id, EdgeKind::Call, None)
                }
                Value::Getattr(id) if load => {
                    self.executed = true;
                    self.graph
                        .edge(self.from, id, EdgeKind::Dyn, Some("py getattr"));
                }
                _ => {}
            }
        }
    }
}

impl<'a> Visitor<'a> for Flow<'a, '_> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        match stmt {
            Stmt::FunctionDef(def) => {
                entries::decorated(self, def);
                self.visit_parameters(&def.parameters);
                for decorator in &def.decorator_list {
                    if let expr @ Expr::Call(_) = &decorator.expression {
                        self.emit(
                            &self.value(expr),
                            decorator.range.start().into(),
                            EdgeKind::Call,
                            Some("decorator"),
                        );
                    }
                }
                if self.index.defs.contains_key(self.from) {
                    let id = self.definition_id(&def.name);
                    self.vars
                        .insert(def.name.to_string(), Value::Known(id.clone()));
                    self.inference.closures.insert(id, self.vars.clone());
                }
            }
            Stmt::Return(stmt_return) if self.collect => {
                if let Some(expr) = &stmt_return.value {
                    let value = self.value(expr).polymorphic();
                    let local_fn =
                        matches!(value.bare(), Value::Known(id) if id.contains(".<locals>."));
                    if local_fn
                        || self.index.defs.get(self.from).is_some_and(|(module, def)| {
                            def.returns.as_deref().is_none_or(|ret| {
                                self.index.annotation(module, ret, self.class) == Value::Unknown
                            })
                        })
                    {
                        self.inference
                            .returns
                            .entry(self.from.into())
                            .or_default()
                            .merge(value);
                    }
                }
                visitor::walk_stmt(self, stmt);
            }
            Stmt::ClassDef(class) => {
                self.executed = true;
                let id = self.definition_id(&class.name);
                if self.index.classes.contains_key(&id) {
                    self.graph.edge(self.from, &id, EdgeKind::Call, None);
                }
                if let Some(args) = &class.arguments {
                    self.visit_arguments(args);
                }
            }
            Stmt::Import(_) | Stmt::ImportFrom(_) => {
                for import in self.module.imports(stmt) {
                    let wildcard = import.name == "*";
                    for import in self.index.expand(import) {
                        let mut value = match &import.attr {
                            Some(attr) => self.index.global_member(&import.module, attr),
                            None => Value::Module(import.module),
                        };
                        if let Value::Getattr(id) = &value {
                            self.read_attribute(&value, true);
                            value = self.returns(id);
                        } else if wildcard && value == Value::Unknown {
                            continue;
                        }
                        self.vars.insert(import.name, value);
                    }
                }
            }
            Stmt::Assign(assign) => {
                self.visit_expr(&assign.value);
                let value = self.value(&assign.value);
                for target in &assign.targets {
                    self.visit_expr(target);
                    self.assign(target, value.clone());
                }
            }
            Stmt::AnnAssign(assign) => {
                visitor::walk_stmt(self, stmt);
                let annotation = || {
                    self.index.annotation(
                        self.module,
                        &assign.annotation,
                        self.class.or_else(|| {
                            self.index
                                .classes
                                .contains_key(self.from)
                                .then_some(self.from)
                        }),
                    )
                };
                let value = assign.value.as_deref().map(|expr| self.value(expr));
                let value = value
                    .filter(|value| {
                        !matches!(value, Value::Unknown)
                            && !matches!(value, Value::Dict(entries) if entries.is_empty())
                    })
                    .unwrap_or_else(annotation);
                self.assign(&assign.target, value);
            }
            Stmt::With(stmt_with) => {
                for item in &stmt_with.items {
                    self.visit_expr(&item.context_expr);
                    let val = self.value(&item.context_expr);
                    let mut bound = val.clone();
                    if let Value::Instance { class, .. } = &val {
                        let mro = self.index.lineage(class);
                        if let Some(enter) = self.index.method(mro, "__enter__") {
                            self.graph.edge(self.from, &enter, EdgeKind::Call, None);
                            let ret = self.returns(&enter);
                            if ret != Value::Unknown {
                                bound = ret;
                            }
                        }
                        if let Some(exit) = self.index.method(mro, "__exit__") {
                            self.graph.edge(self.from, &exit, EdgeKind::Call, None);
                        }
                    }
                    if let Some(opt) = &item.optional_vars {
                        self.assign(opt, bound);
                    }
                }
                self.visit_body(&stmt_with.body);
            }
            Stmt::For(stmt_for) => {
                self.visit_expr(&stmt_for.iter);
                let elem = self.value(&stmt_for.iter).element();
                if !matches!(elem, Value::Unknown) {
                    self.assign(&stmt_for.target, elem);
                }
                self.visit_body(&stmt_for.body);
                self.visit_body(&stmt_for.orelse);
            }
            Stmt::If(stmt_if) => {
                if self.from.ends_with("::<module>") && entries::is_main(&stmt_if.test) {
                    self.executed = true;
                    entries::main_command(self, stmt_if);
                }
                self.visit_expr(&stmt_if.test);
                if let Expr::Call(call) = stmt_if.test.as_ref()
                    && path(&call.func).as_deref() == Some("isinstance")
                    && let [Expr::Name(name), types] = call.arguments.args.as_ref()
                {
                    let original = self.value(&call.arguments.args[0]);
                    let value = if matches!(original, Value::Instance { exact: true, .. }) {
                        original
                    } else {
                        self.narrow_type(types)
                    };
                    self.scoped_binding(name.id.as_str(), value, &stmt_if.body);
                } else {
                    self.visit_body(&stmt_if.body);
                }
                for clause in &stmt_if.elif_else_clauses {
                    self.visit_elif_else_clause(clause);
                }
            }
            _ => visitor::walk_stmt(self, stmt),
        }
    }

    fn visit_except_handler(&mut self, handler: &'a ast::ExceptHandler) {
        let ast::ExceptHandler::ExceptHandler(handler) = handler;
        if let Some(expr) = &handler.type_ {
            self.visit_expr(expr);
            if let Some(name) = &handler.name {
                self.scoped_binding(name.as_str(), self.narrow_type(expr), &handler.body);
                return;
            }
        }
        self.visit_body(&handler.body);
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        if let Expr::Attribute(attr) = expr
            && matches!(attr.ctx, ast::ExprContext::Load | ast::ExprContext::Store)
        {
            self.read_attribute(
                &self.attribute(attr),
                matches!(attr.ctx, ast::ExprContext::Load),
            );
        }
        if let Expr::Call(call) = expr {
            self.executed = true;
            self.call(call);
            let coroutine = entries::on_call(self, call);
            if let Some(coroutine) = coroutine {
                self.visit_expr(&call.func);
                visitor::walk_expr(self, coroutine);
                for keyword in &call.arguments.keywords {
                    self.visit_keyword(keyword);
                }
                return;
            }
        }
        visitor::walk_expr(self, expr);
    }
}
