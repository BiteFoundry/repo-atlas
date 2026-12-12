use super::*;

impl Graph<'_> {
    pub(super) fn local(&self, module: &str, key: &str) -> Value {
        self.lookup(module, key, false, &mut HashSet::new())
    }

    pub(super) fn lookup(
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

    pub(super) fn class_ref(&self, module: &str, node: &Node) -> Option<String> {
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

    pub(super) fn method(&self, class: &str, key: &str, static_: bool) -> Option<String> {
        lineage(&self.bases, class)
            .into_iter()
            .find_map(|c| self.methods.get(&(c.into(), key.into(), static_)).cloned())
    }

    pub(super) fn property(&self, value: &Value, key: &str) -> Value {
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

pub(super) fn lineage<'a>(
    relations: &'a HashMap<String, Vec<String>>,
    class: &'a str,
) -> Vec<&'a str> {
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
