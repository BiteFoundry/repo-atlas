use crate::{
    HttpClientCall, TauriInvoke, TsExport,
    parse::{Module, Node, items, kind, name, start},
    resolve::{Value, member},
};
use atlas_model::schema::{Command, Test};

#[derive(Default)]
pub(crate) struct Entries {
    pub commands: Vec<Command>,
    pub tests: Vec<Test>,
    pub export: TsExport,
}

impl Entries {
    pub fn command(
        &mut self,
        m: &Module,
        offset: usize,
        (group, verb, label): (&str, &str, &str),
        root: &str,
    ) {
        let label = if label.trim().is_empty() { verb } else { label };
        self.commands.push(Command {
            id: format!("ts:{}:{offset}:{verb}", m.file),
            group: group.into(),
            verb: verb.into(),
            label: label.into(),
            root: root.into(),
            desc: None,
            reg: Some(format!("{}:{}", m.file, m.line(offset))),
        });
    }

    pub fn call(&mut self, m: &Module, from: &str, call: &Node, target: &Value, args: &[Value]) {
        let callee = &call["callee"];
        let attr = member(callee);
        let receiver = name(&callee["object"]);
        let ident = name(callee);
        let offset = start(callee.get("property").unwrap_or(callee));
        let first = &call["arguments"][0];
        let literal = first["value"].as_str().unwrap_or("");
        let handler = |i: usize| match args.get(i).map(Value::bare) {
            Some(Value::Known(id)) => Some(id.as_str()),
            _ => None,
        };
        let method = match attr {
            "get" => "GET",
            "post" => "POST",
            "put" => "PUT",
            "delete" => "DELETE",
            "patch" => "PATCH",
            _ => "",
        };
        let operation = if attr.is_empty() { ident } else { attr };
        let registration = match operation {
            "render" | "createRoot" => {
                Some((("Web UI", "MOUNT", operation), handler(0).unwrap_or(from)))
            }
            "addEventListener" => Some((
                (
                    "Web UI",
                    "EVENT",
                    if literal.is_empty() { "event" } else { literal },
                ),
                handler(1).unwrap_or(from),
            )),
            _ if receiver == "app" && !method.is_empty() && literal.starts_with('/') => {
                handler(1).map(|root| (("HTTP API", method, literal), root))
            }
            _ => None,
        };
        if let Some((command, root)) = registration {
            self.command(m, offset, command, root);
        }
        if matches!(ident, "test" | "it")
            && !literal.is_empty()
            && let Some(root) = handler(1)
        {
            self.tests.push(Test {
                id: Some(format!("ts:{}:{offset}:test", m.file)),
                name: literal.into(),
                kind: Some("test".into()),
                krate: Some(m.package.clone()),
                framework: Some("js-test".into()),
                entry: Some(vec![root.into()]),
                deps: None,
                entry_ctx: None,
                unresolved: None,
                input_files: None,
                since: None,
            });
        }
        let external = |package: &str, symbol: &str| matches!(target.bare(), Value::External(m, id) if m == package && id == symbol);
        if ident == "fetch"
            || (!method.is_empty() && (receiver == "axios" || external("axios", attr)))
        {
            let path = if kind(first) == "TemplateLiteral" {
                items(&first["quasis"])
                    .filter_map(|q| q["value"]["cooked"].as_str())
                    .collect::<Vec<_>>()
                    .join("*")
            } else {
                literal.into()
            };
            if !path.is_empty() {
                let method = if ident == "fetch" {
                    items(&call["arguments"][1]["properties"])
                        .find(|p| name(&p["key"]) == "method")
                        .and_then(|p| p["value"]["value"].as_str())
                        .unwrap_or("GET")
                } else {
                    method
                };
                self.export.http_calls.push(HttpClientCall {
                    from_id: from.into(),
                    method: method.to_ascii_uppercase(),
                    path,
                    file: m.file.clone(),
                    line: m.line(offset),
                });
            }
        }
        if matches!(target.bare(), Value::External(package, id) if id == "invoke" && (package == "@tauri-apps/api" || package.starts_with("@tauri-apps/api/")))
            && !literal.is_empty()
        {
            self.export.tauri_invokes.push(TauriInvoke {
                from_id: from.into(),
                command: literal.into(),
                file: m.file.clone(),
                line: m.line(offset),
            });
        }
    }
}
