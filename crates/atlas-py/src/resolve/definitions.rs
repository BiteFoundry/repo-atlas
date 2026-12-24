use super::*;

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
                self.index.imports.entry(&self.module.key).or_default().extend(self.module.imports(stmt));
            }
            Stmt::Assign(assign) if self.prefix.is_empty()
                && assign.targets.iter().any(|target| matches!(target, Expr::Name(name) if name.id.as_str() == "__all__")) =>
            {
                if let Some(names) = match assign.value.as_ref() {
                    Expr::List(list) => Some(&list.elts),
                    Expr::Tuple(tuple) => Some(&tuple.elts),
                    _ => None,
                }.and_then(|elts| elts.iter().map(literal).collect::<Option<Vec<_>>>()) {
                    self.index.exports.insert(&self.module.key, names);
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

    pub(super) fn expand(&self, import: Import) -> Vec<Import> {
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

    pub(super) fn global(&self, module: &str, name: &str) -> Value {
        self.member(module, name, &mut HashSet::new())
            .unwrap_or_else(|| match name {
                "map" | "filter" | "sorted" => Value::External("builtins".into(), name.into()),
                _ => Value::Unknown,
            })
    }

    pub(super) fn attribute(
        &self,
        value: &Value,
        attr: &str,
        fields: &HashMap<String, Vars>,
    ) -> Value {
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

    pub(super) fn global_member(&self, module: &str, attr: &str) -> Value {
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

    pub(super) fn lineage(&self, class: &str) -> &[String] {
        self.mros.get(class).map_or(&[], Vec::as_slice)
    }

    pub(super) fn method(&self, bases: &[String], attr: &str) -> Option<String> {
        bases
            .iter()
            .map(|base| format!("{base}.{attr}"))
            .find(|id| self.defs.contains_key(id))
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

pub(super) fn build(modules: &[Module]) -> Index<'_> {
    let mut index = Index::default();
    for module in modules {
        index.modules.insert(&module.key);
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
    index
}
