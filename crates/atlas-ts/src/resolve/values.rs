use super::*;

impl Value {
    pub fn bare(&self) -> &Self {
        match self {
            Var(value) | Param(value) => value.bare(),
            value => value,
        }
    }

    pub(super) fn strip_param(self) -> Self {
        match self {
            Param(_) => Unknown,
            Var(v) => v.strip_wrapped(Var),
            Tuple(vs) => Tuple(vs.into_iter().map(Value::strip_param).collect()),
            Union(vs) => union(vs.into_iter().map(Value::strip_param)),
            Seq(v) => v.strip_wrapped(Seq),
            Mapping(v) => v.strip_wrapped(Mapping),
            Obj(props) => Obj(props
                .into_iter()
                .map(|(k, v)| (k, v.strip_param()))
                .collect()),
            other => other,
        }
    }

    fn strip_wrapped(self, wrap: fn(Box<Value>) -> Value) -> Value {
        match self.strip_param() {
            Unknown => Unknown,
            other => wrap(Box::new(other)),
        }
    }

    pub(super) fn alternatives(&self) -> impl Iterator<Item = &Self> {
        match self.bare() {
            Union(values) => values.as_slice(),
            value => std::slice::from_ref(value),
        }
        .iter()
    }
}

pub(super) fn union(values: impl IntoIterator<Item = Value>) -> Value {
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

impl Flow<'_, '_> {
    fn get(&self, env: &Env, key: &str) -> Value {
        if let Some(v) = env.get(key) {
            return v.clone();
        }
        self.graph.local(&self.module.id, key)
    }

    pub(super) fn ty(&self, env: &Env, node: &Node) -> Value {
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

    pub(super) fn value(&self, env: &Env, node: &Node) -> Value {
        let value = |n: &Node| self.value(env, n);
        match kind(node) {
            "Identifier" | "JSXIdentifier" => self.get(env, name(node)),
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
            _ => self.primary_value(env, node),
        }
    }

    fn primary_value(&self, env: &Env, node: &Node) -> Value {
        let value = |n: &Node| self.value(env, n);
        let property = |n: &Node, key: &str| self.graph.property(&value(n), key);
        match kind(node) {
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
            "NewExpression" => self.constructed_value(env, node),
            "CallExpression" => self.call_value(env, node),
            _ if routine(node) || kind(node) == "ClassExpression" => {
                self.definition(node).map_or(Unknown, |id| Known(id.into()))
            }
            _ => Unknown,
        }
    }

    fn constructed_value(&self, env: &Env, node: &Node) -> Value {
        let value = |n: &Node| self.value(env, n);
        match value(&node["callee"]).bare() {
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
        }
    }

    fn call_value(&self, env: &Env, node: &Node) -> Value {
        let callee = &node["callee"];
        let receiver = self.value(env, &callee["object"]);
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

    pub(super) fn definition(&self, node: &Node) -> Option<&str> {
        self.graph
            .defs
            .get(&(&self.module.file, start(node)))
            .map(String::as_str)
    }
}

pub(super) fn record<K: std::hash::Hash + Eq>(map: &mut HashMap<K, Value>, key: K, value: Value) {
    if value != Unknown {
        let entry = map.entry(key).or_default();
        *entry = union([std::mem::take(entry), value]);
    }
}
