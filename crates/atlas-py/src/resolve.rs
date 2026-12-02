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

#[derive(Clone, Default)]
pub(crate) enum Value {
    #[default]
    Unknown,
    Known(String),
    Module(String),
    External(String, String),
    Instance(String),
    Foreign(String, String),
    Native,
    CSymbol(String),
    Var(Box<Value>),
    Dict(BTreeMap<String, Value>),
}

impl Value {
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
    imports: HashMap<&'a str, HashMap<String, Import>>,
    globals: HashMap<&'a str, Vars>,
    mros: BTreeMap<String, Vec<String>>,
}

impl Index<'_> {
    fn imported(&self, import: &Import, seen: &mut HashSet<String>) -> Value {
        match &import.attr {
            Some(attr) => self
                .member(&import.module, attr, seen)
                .unwrap_or_else(|| Value::External(import.module.clone(), attr.clone())),
            None => Value::Module(import.module.clone()),
        }
    }

    fn member(&self, module: &str, attr: &str, seen: &mut HashSet<String>) -> Option<Value> {
        let id = format!("{module}::{attr}");
        if !seen.insert(id.clone()) {
            return Some(Value::Unknown);
        }
        if let Some(value) = self.globals.get(module).and_then(|vars| vars.get(attr)) {
            return Some(value.clone());
        }
        if let Some(import) = self.imports.get(module).and_then(|names| names.get(attr))
            && (import.module != module || import.attr.as_deref() != Some(attr))
        {
            return Some(self.imported(import, seen));
        }
        if self.defs.contains_key(&id) || self.classes.contains_key(&id) {
            return Some(Value::Known(id));
        }
        let child = format!("{module}.{attr}");
        if self.modules.contains(child.as_str()) {
            return Some(Value::Module(child));
        }
        (!self.modules.contains(module)).then(|| Value::External(module.into(), attr.into()))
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
            Value::Known(class) | Value::Instance(class) => self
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
        self.member(module, attr, &mut HashSet::new())
            .unwrap_or_else(|| Value::External(module.into(), attr.into()))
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

    fn annotation(&self, module: &Module, expr: &Expr) -> Value {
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
        let body = &module.ast.body;
        let imports = body.iter().flat_map(|stmt| module.imports(stmt));
        index
            .imports
            .insert(&module.name, imports.map(|i| (i.name.clone(), i)).collect());
        let defs = &mut index.defs;
        for stmt in body {
            match stmt {
                Stmt::FunctionDef(def) => {
                    defs.insert(module.id(&def.name), (module, def));
                }
                Stmt::ClassDef(class) => {
                    let id = module.id(&class.name);
                    index.classes.insert(id.clone(), (module, class));
                    for stmt in &class.body {
                        if let Stmt::FunctionDef(def) = stmt {
                            defs.insert(format!("{id}.{}", def.name), (module, def));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let bases = index
        .classes
        .iter()
        .map(|(id, (module, class))| {
            let parents = class
                .arguments
                .iter()
                .flat_map(|args| &args.args)
                .filter_map(|expr| match index.annotation(module, expr) {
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
    for (module, class) in index.classes.values() {
        graph.define(module.function(
            class.name.as_str(),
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
    for module in modules {
        let id = module.id("<module>");
        let mut flow = Flow::new(&index, &mut graph, module, &id);
        flow.visit_body(&module.ast.body);
        let executed = flow.executed;
        index.globals.insert(&module.name, flow.vars);
        if executed {
            graph.define(module.function("<module>", 0, module.source.len(), &module.ast.body));
        }
    }
    for (id, (module, class)) in &index.classes {
        let mut flow = Flow::new(&index, &mut graph, module, id);
        flow.visit_body(&class.body);
    }
    for constructors in [true, false] {
        for (id, (module, def)) in &index.defs {
            if (def.name.as_str() == "__init__") == constructors {
                Flow::new(&index, &mut graph, module, id).function(def);
            }
        }
    }
    graph
}

pub(crate) struct Flow<'a, 'g> {
    index: &'g Index<'a>,
    pub(crate) graph: &'g mut Graph,
    pub(crate) module: &'a Module,
    pub(crate) from: &'g str,
    vars: Vars,
    class: Option<&'g str>,
    receiver: Option<&'a str>,
    pub(crate) executed: bool,
}

impl<'a, 'g> Flow<'a, 'g> {
    fn new(index: &'g Index<'a>, graph: &'g mut Graph, module: &'a Module, from: &'g str) -> Self {
        Self {
            index,
            graph,
            module,
            from,
            vars: Vars::new(),
            class: None,
            receiver: None,
            executed: false,
        }
    }

    fn function(&mut self, def: &'a ast::StmtFunctionDef) {
        self.class = self
            .from
            .rsplit_once('.')
            .map(|(class, _)| class)
            .filter(|class| self.index.classes.contains_key(*class));
        let params = &def.parameters;
        for param in params.iter() {
            let param = param.as_parameter();
            let value = param
                .annotation
                .as_deref()
                .map(|expr| self.instance(&self.index.annotation(self.module, expr)))
                .unwrap_or_default();
            self.vars.insert(param.name.to_string(), value);
        }
        let first = params.posonlyargs.first().or_else(|| params.args.first());
        if let Some(class) = self.class
            && !def
                .decorator_list
                .iter()
                .any(|dec| path(&dec.expression).as_deref() == Some("staticmethod"))
            && let Some(param) = first
        {
            let name = param.parameter.name.as_str();
            self.receiver = Some(name);
            self.vars.insert(name.into(), Value::Instance(class.into()));
        }
        self.visit_body(&def.body);
    }

    fn instance(&self, value: &Value) -> Value {
        match value.bare() {
            Value::Known(id) if self.index.classes.contains_key(id) => Value::Instance(id.clone()),
            Value::External(module, loader)
                if module == "ctypes" && matches!(loader.as_str(), "CDLL" | "WinDLL" | "PyDLL") =>
            {
                Value::Native
            }
            Value::External(module, class) => Value::Foreign(module.clone(), class.clone()),
            _ => Value::Unknown,
        }
    }

    pub(crate) fn value(&self, expr: &Expr) -> Value {
        match expr {
            Expr::Name(name) => self
                .vars
                .get(name.id.as_str())
                .cloned()
                .unwrap_or_else(|| self.index.global(&self.module.name, name.id.as_str())),
            Expr::Attribute(attr) => {
                if let Expr::Call(call) = attr.value.as_ref()
                    && path(&call.func).as_deref() == Some("super")
                    && let Some(class) = self.class
                {
                    let bases = &self.index.lineage(class)[1..];
                    return self
                        .index
                        .method(bases, attr.attr.as_str())
                        .map(Value::Known)
                        .unwrap_or_default();
                }
                self.index.attribute(
                    &self.value(&attr.value),
                    attr.attr.as_str(),
                    &self.graph.fields,
                )
            }
            Expr::Call(call) => {
                let value = self.value(&call.func);
                if let Value::Known(id) = value.bare()
                    && let Some((module, def)) = self.index.defs.get(id)
                    && let Some(returns) = def.returns.as_deref()
                {
                    return self.instance(&self.index.annotation(module, returns));
                }
                self.instance(&value)
            }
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
            Expr::Attribute(attr) if self.from.ends_with(".__init__") => {
                if let (Some(class), Some(receiver)) = (self.class, self.receiver)
                    && matches!(attr.value.as_ref(), Expr::Name(name) if name.id.as_str() == receiver)
                {
                    self.graph
                        .fields
                        .entry(class.into())
                        .or_default()
                        .insert(attr.attr.to_string(), value);
                }
            }
            _ => {}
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
                if let Some(init) = self.index.method(self.index.lineage(id), "__init__") {
                    self.graph.edge(self.from, &init, kind, via);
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
            self.emit(&self.value(&call.func), offset, EdgeKind::Call, None);
        }
        if let Expr::Attribute(attr) = call.func.as_ref()
            && let Value::Instance(class) = self.value(&attr.value)
        {
            let method = attr.attr.as_str();
            let base = self.index.method(self.index.lineage(&class), method);
            let descendants = self
                .index
                .mros
                .values()
                .filter(|mro| mro.iter().any(|id| id == &class));
            for target in descendants.filter_map(|mro| self.index.method(mro, method)) {
                if Some(&target) != base.as_ref() {
                    self.graph
                        .edge(self.from, &target, EdgeKind::Dyn, Some("py dyn"));
                }
            }
        }
    }

    fn iter_elem_type(&self, expr: &Expr) -> Value {
        if let Expr::Call(call) = expr
            && let Value::Known(id) = self.value(&call.func).bare()
            && let Some((module, def)) = self.index.defs.get(id)
            && let Some(Expr::Subscript(sub)) = def.returns.as_deref()
        {
            return self.instance(&self.index.annotation(module, &sub.slice));
        }
        Value::Unknown
    }
}

impl<'a> Visitor<'a> for Flow<'a, '_> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        match stmt {
            Stmt::FunctionDef(def) => {
                entries::decorated(self, def);
                self.visit_parameters(&def.parameters);
            }
            Stmt::ClassDef(class) => {
                self.executed = true;
                let id = self.module.id(&class.name);
                if self.index.classes.contains_key(&id) {
                    self.graph.edge(self.from, &id, EdgeKind::Call, None);
                }
                if let Some(args) = &class.arguments {
                    self.visit_arguments(args);
                }
            }
            Stmt::Import(_) | Stmt::ImportFrom(_) => {
                for import in self.module.imports(stmt) {
                    let value = self.index.imported(&import, &mut HashSet::new());
                    self.vars.insert(import.name, value);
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
                let annotation =
                    || self.instance(&self.index.annotation(self.module, &assign.annotation));
                let value = assign.value.as_deref().map(|expr| self.value(expr));
                let value = value
                    .filter(|value| !matches!(value, Value::Unknown))
                    .unwrap_or_else(annotation);
                self.assign(&assign.target, value);
            }
            Stmt::With(stmt_with) => {
                for item in &stmt_with.items {
                    self.visit_expr(&item.context_expr);
                    let val = self.value(&item.context_expr);
                    let mut bound = val.clone();
                    if let Value::Instance(class) = &val {
                        let mro = self.index.lineage(class);
                        if let Some(enter) = self.index.method(mro, "__enter__") {
                            self.graph.edge(self.from, &enter, EdgeKind::Call, None);
                            if let Some((m, def)) = self.index.defs.get(&enter)
                                && let Some(ret) = def.returns.as_deref()
                            {
                                let ret_val = self.instance(&self.index.annotation(m, ret));
                                if !matches!(ret_val, Value::Unknown) {
                                    bound = ret_val;
                                }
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
                let elem = self.iter_elem_type(&stmt_for.iter);
                if !matches!(elem, Value::Unknown) {
                    self.assign(&stmt_for.target, elem);
                }
                self.visit_body(&stmt_for.body);
                self.visit_body(&stmt_for.orelse);
            }
            Stmt::If(stmt_if)
                if self.from.ends_with("::<module>") && entries::is_main(&stmt_if.test) =>
            {
                self.executed = true;
                entries::main_command(self, stmt_if);
                visitor::walk_stmt(self, stmt);
            }
            _ => visitor::walk_stmt(self, stmt),
        }
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        if let Expr::Attribute(_) = expr
            && let Value::Known(id) = self.value(expr).bare()
            && let Some((_, def)) = self.index.defs.get(id)
            && def
                .decorator_list
                .iter()
                .any(|d| path(&d.expression).as_deref() == Some("property"))
        {
            self.graph.edge(self.from, id, EdgeKind::Call, None);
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
