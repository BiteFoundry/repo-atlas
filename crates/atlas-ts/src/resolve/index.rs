use super::*;

fn qualify(parent: &str, local: &str) -> String {
    parent.strip_suffix("<module>").map_or_else(
        || format!("{parent}.<locals>.{local}"),
        |prefix| format!("{prefix}{local}"),
    )
}

pub(super) fn build<'a>(project: &'a Project, graph: &mut Graph<'a>) {
    for module in &project.modules {
        let from = module_id(module);
        graph.units.entry(module.id.clone()).or_default();
        Index {
            graph,
            module,
            project,
        }
        .visit(&module.ast, &from, "", "", 0);
    }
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
                unit.export_declarations(decl);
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
            _ => self.visit_definition(n, parent, hint, owner, doc),
        }
    }

    fn visit_definition(&mut self, n: &'a Node, parent: &str, hint: &str, owner: &str, doc: usize) {
        let declared = name(&n["id"]);
        let key = if hint.is_empty() { declared } else { hint };
        match kind(n) {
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
                self.method(n, owner)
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

    fn method(&mut self, n: &'a Node, owner: &str) {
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

impl Unit {
    fn export_declarations(&mut self, decl: &Node) {
        for d in std::iter::once(decl).chain(items(&decl["declarations"])) {
            let key = name(&d["id"]);
            if !key.is_empty() {
                self.exports.insert(key.into(), Link::Local(key.into()));
            }
        }
    }
}
