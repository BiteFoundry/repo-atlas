use crate::{
    UnresolvedPyUiCommand,
    parse::{literal, path},
    resolve::{Flow, Value},
};
use atlas_model::schema::{Command, EdgeKind, Test};
use ruff_python_ast::{self as ast, Expr, visitor::Visitor};

pub(crate) fn pytest(id: &str, name: &str) -> Test {
    Test {
        id: Some(id.into()),
        name: name.into(),
        kind: Some("test".into()),
        krate: Some(id.split(['.', ':']).next().unwrap_or(id).into()),
        framework: Some("pytest".into()),
        entry: Some(vec![id.into()]),
        deps: None,
        entry_ctx: None,
        unresolved: None,
        input_files: None,
        since: None,
    }
}

fn is_name(expr: &Expr, name: &str) -> bool {
    matches!(expr, Expr::Name(expr) if expr.id.as_str() == name)
}

pub(crate) fn is_main(expr: &Expr) -> bool {
    if let Expr::Compare(compare) = expr
        && compare.ops.as_ref() == [ast::CmpOp::Eq]
        && let [left, right] = compare.operands.as_ref()
    {
        return (is_name(left, "__name__") && literal(right) == Some("__main__"))
            || (is_name(right, "__name__") && literal(left) == Some("__main__"));
    }
    false
}

fn command(
    flow: &mut Flow<'_, '_>,
    group: &str,
    verb: &str,
    label: &str,
    offset: usize,
    target: &Value,
) {
    let file = &flow.module.file;
    let id = format!("py:{file}:{offset}:{verb}");
    let reg = format!("{file}:{}", flow.module.line(offset));
    let (group, verb, label) = (group.to_owned(), verb.to_owned(), label.to_owned());
    match target.bare() {
        Value::Known(root) if flow.graph.functions.contains_key(root) || root == flow.from => {
            flow.graph.commands.push(Command {
                id,
                group,
                verb,
                label,
                root: root.clone(),
                desc: None,
                reg: Some(reg),
            });
        }
        Value::External(module, attr) if group == "Py UI" => {
            flow.graph
                .export
                .unresolved_ui_commands
                .push(UnresolvedPyUiCommand {
                    id,
                    group,
                    verb,
                    label,
                    module: module.clone(),
                    attr: attr.clone(),
                    reg,
                });
        }
        _ => {}
    }
}

pub(crate) fn main_command(flow: &mut Flow<'_, '_>, stmt: &ast::StmtIf) {
    let offset = stmt.range.start().into();
    let target = Value::Known(flow.from.into());
    command(flow, "CLI", "MAIN", &flow.module.name, offset, &target);
}

pub(crate) fn decorated<'a>(flow: &mut Flow<'a, '_>, def: &'a ast::StmtFunctionDef) {
    for decorator in &def.decorator_list {
        let offset = decorator.range.start().into();
        let (expr, args) = match &decorator.expression {
            Expr::Call(call) => (call.func.as_ref(), Some(&call.arguments)),
            expr => (expr, None),
        };
        let argument = args.and_then(|a| a.args.first()).and_then(literal);
        if let Expr::Attribute(attr) = expr {
            let name = def.name.as_str();
            let base = match flow.from.strip_suffix("<module>") {
                Some(prefix) => prefix.into(),
                None => format!("{}.", flow.from),
            };
            let target = Value::Known(format!("{base}{name}"));
            let method = attr.attr.as_str();
            if method == "command"
                && (is_name(&attr.value, "group")
                    || matches!(flow.value(expr).bare(), Value::External(module, name) if module == "click" && name == "command"))
            {
                let label = argument.unwrap_or(name);
                command(flow, "CLI", "CLI", label, offset, &target);
            }
            if let Some(route) = argument.filter(|route| route.starts_with('/'))
                && (is_name(&attr.value, "app")
                    || matches!(flow.value(&attr.value).bare(), Value::Foreign(module, _) if matches!(module.as_str(), "fastapi" | "flask")))
            {
                let methods = args.and_then(|a| a.find_keyword("methods"));
                if method == "route"
                    && let Some(kw) = methods
                {
                    let elements = match &kw.value {
                        Expr::List(v) => Some(&v.elts),
                        Expr::Tuple(v) => Some(&v.elts),
                        Expr::Set(v) => Some(&v.elts),
                        _ => None,
                    };
                    let verbs = elements.and_then(|elts| {
                        elts.iter()
                            .map(|e| literal(e).map(str::to_ascii_uppercase))
                            .collect::<Option<std::collections::BTreeSet<_>>>()
                    });
                    if let Some(verbs) = verbs {
                        for verb in verbs {
                            command(flow, "HTTP API", &verb, route, offset, &target);
                        }
                    } else {
                        command(flow, "HTTP API", "ANY", route, offset, &target);
                    }
                } else if let Some(verb) = http_verb(method) {
                    command(flow, "HTTP API", verb, route, offset, &target);
                }
            }
        }
        let decorator = &decorator.expression;
        if matches!(decorator, Expr::Call(_)) {
            flow.visit_expr(decorator);
        } else {
            flow.executed = true;
            flow.emit(
                &flow.value(decorator),
                offset,
                EdgeKind::Call,
                Some("decorator"),
            );
        }
    }
}

fn http_verb(method: &str) -> Option<&'static str> {
    Some(match method {
        "get" | "route" => "GET",
        "post" => "POST",
        "put" => "PUT",
        "delete" => "DELETE",
        "patch" => "PATCH",
        _ => return None,
    })
}

pub(crate) fn on_call<'a>(flow: &mut Flow<'_, '_>, call: &'a ast::ExprCall) -> Option<&'a Expr> {
    let offset = call.arguments.range.start().into();
    let arguments = &call.arguments;
    let keyword = |name| arguments.find_keyword(name).map(|keyword| &keyword.value);
    let func = flow.value(&call.func);
    if let Value::External(module, name) = func.bare() {
        let first = arguments.args.first();
        let (target, kind, via) = match (module.as_str(), name.as_str()) {
            ("builtins", "map" | "filter") | ("functools", "partial") => {
                (first, EdgeKind::Call, "py callback")
            }
            ("builtins", "sorted") => (keyword("key"), EdgeKind::Call, "py callback"),
            ("threading", "Thread") => (keyword("target"), EdgeKind::Spawn, "py spawn"),
            ("asyncio", "create_task") if let Some(expr @ Expr::Call(task)) = first => {
                flow.emit(
                    &flow.value(&task.func),
                    offset,
                    EdgeKind::Spawn,
                    Some("py spawn"),
                );
                return Some(expr);
            }
            _ => (None, EdgeKind::Call, ""),
        };
        if let Some(target) = target {
            flow.emit(&flow.value(target), offset, kind, Some(via));
        }
        if tkinter(module)
            && let Some(target) = keyword("command")
        {
            let label = keyword("text").and_then(literal).unwrap_or(name);
            command(flow, "Py UI", "UI", label, offset, &flow.value(target));
        }
    }
    if let Expr::Attribute(attr) = call.func.as_ref() {
        let receiver = flow.value(&attr.value);
        if attr.attr.as_str() == "bind"
            && matches!(receiver.bare(), Value::Foreign(module, _) if tkinter(module))
            && let [event, target, ..] = arguments.args.as_ref()
            && let Some(event) = literal(event)
        {
            command(flow, "Py UI", "UI", event, offset, &flow.value(target));
        }
        if attr.attr.as_str() == "connect"
            && let Some(target) = arguments.args.first()
            && matches!(receiver.bare(), Value::Foreign(module, _) | Value::External(module, _) if qt(module))
        {
            let label = path(&attr.value).unwrap_or_else(|| "connect".into());
            command(flow, "Py UI", "SIGNAL", &label, offset, &flow.value(target));
        }
    }
    None
}

fn qt(module: &str) -> bool {
    module.starts_with("PyQt")
        || module.starts_with("PySide")
        || module == "Qt"
        || module.starts_with("Qt.")
}

fn tkinter(module: &str) -> bool {
    module == "tkinter" || module.starts_with("tkinter.")
}
