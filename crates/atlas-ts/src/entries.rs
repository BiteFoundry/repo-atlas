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

struct CallSite<'a> {
    offset: usize,
    ident: &'a str,
    attr: &'a str,
    receiver: &'a str,
    method: &'static str,
    literal: &'a str,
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

        let site = CallSite {
            offset: start(callee.get("property").unwrap_or(callee)),
            ident: name(callee),
            attr,
            receiver: name(&callee["object"]),
            method: http_method(attr),
            literal: call["arguments"][0]["value"].as_str().unwrap_or(""),
        };
        self.register_command(m, from, &site, args);
        self.http_call(m, from, call, &site, target);
        if matches!(target.bare(), Value::External(package, id) if id == "invoke" && (package == "@tauri-apps/api" || package.starts_with("@tauri-apps/api/")))
            && !site.literal.is_empty()
        {
            self.export.tauri_invokes.push(TauriInvoke {
                from_id: from.into(),
                command: site.literal.into(),
                file: m.file.clone(),
                line: m.line(site.offset),
            });
        }
    }

    fn register_command(&mut self, m: &Module, from: &str, site: &CallSite<'_>, args: &[Value]) {
        let CallSite {
            offset,
            ident,
            attr,
            receiver,
            method,
            literal,
        } = *site;
        let handler = |i: usize| match args.get(i).map(Value::bare) {
            Some(Value::Known(id)) => Some(id.as_str()),
            _ => None,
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
    }

    fn http_call(
        &mut self,
        m: &Module,
        from: &str,
        call: &Node,
        site: &CallSite<'_>,
        target: &Value,
    ) {
        if site.ident == "fetch"
            || (!site.method.is_empty()
                && (site.receiver == "axios"
                    || matches!(target.bare(), Value::External(package, id) if package == "axios" && id == site.attr)))
        {
            let first = &call["arguments"][0];
            let path = if kind(first) == "TemplateLiteral" {
                items(&first["quasis"])
                    .filter_map(|q| q["value"]["cooked"].as_str())
                    .collect::<Vec<_>>()
                    .join("*")
            } else {
                site.literal.into()
            };
            if !path.is_empty() {
                let method = if site.ident == "fetch" {
                    items(&call["arguments"][1]["properties"])
                        .find(|p| name(&p["key"]) == "method")
                        .and_then(|p| p["value"]["value"].as_str())
                        .unwrap_or("GET")
                } else {
                    site.method
                };
                self.export.http_calls.push(HttpClientCall {
                    from_id: from.into(),
                    method: method.to_ascii_uppercase(),
                    path,
                    file: m.file.clone(),
                    line: m.line(site.offset),
                });
            }
        }
    }
}

fn http_method(attr: &str) -> &'static str {
    match attr {
        "get" => "GET",
        "post" => "POST",
        "put" => "PUT",
        "delete" => "DELETE",
        "patch" => "PATCH",
        _ => "",
    }
}
