use super::*;

/// The declaration of `f`: stored in `--no-code` data, else read from its code.
fn signature_of(f: &Function) -> String {
    (f.signature.clone()).unwrap_or_else(|| extract_signature(&f.code))
}

pub(super) fn search(s: &Session<'_>, atlas: &Atlas, view: &View<'_>, args: &Args) -> Out {
    let query = text(args, "query")?.ok_or_else(|| invalid("`query` is required".into()))?;
    let prefix = text(args, "file_prefix")?.unwrap_or("");
    let hits: Vec<Value> = view
        .search_in(query, |f| f.file.starts_with(prefix))
        .iter()
        .map(|h| {
            let mut v = function(h.function);
            v["score"] = json!(h.score);
            if let Some(s) = &h.function.summary {
                v["summary"] = json!(s);
            }
            v
        })
        .collect();
    let mut out = head(s, atlas);
    out["query"] = json!(query);
    out["hits"] = Value::Array(hits);
    Ok(out)
}

/// The function `target` names: its id, else the only function with that symbol (USR), else the
/// only one with that name. None when no function has it; the error lists the functions of one
/// name.
pub(crate) fn resolve<'a>(
    view: &View<'a>,
    target: &str,
) -> Result<Option<(&'a str, &'a Function)>, String> {
    let functions = &view.snapshot.functions;
    if let Some((&id, &f)) = functions.get_key_value(target) {
        return Ok(Some((id, f)));
    }
    let having = |is: &dyn Fn(&Function) -> bool| -> Vec<(&'a str, &'a Function)> {
        (functions
            .iter()
            .filter(|(_, f)| is(f))
            .map(|(&id, &f)| (id, f)))
        .collect()
    };
    let mut found = having(&|f| f.symbol.as_deref() == Some(target));
    if found.is_empty() {
        found = having(&|f| f.name == target);
    }
    match found.as_slice() {
        [] => Ok(None),
        [one] => Ok(Some(*one)),
        all => {
            let lines: Vec<String> = all
                .iter()
                .map(|(id, f)| {
                    let signature = signature_of(f);
                    format!("{id} ({}, {}:{}) {signature}", f.krate, f.file, f.line)
                })
                .collect();
            Err(format!(
                "이름이 {target}인 함수 {}개, id로 다시 호출:\n{}",
                all.len(),
                lines.join("\n")
            ))
        }
    }
}

pub(super) fn trace<'a>(s: &Session<'a>, atlas: &Atlas, view: &View<'a>, args: &Args) -> Out {
    let target = required(args, "target")?;
    let command = text(args, "command")?;
    let direct_only = flag(args, "direct_only")?;
    let offset = count(args, "offset", 0)?;
    let limit = count(args, "limit", 50)?;
    let Some((id, f)) = resolve(view, target).map_err(ToolCallResult::ToolError)? else {
        return Ok(not_found(s, atlas, target));
    };
    let mut t = function(f);
    if let Some(h) = &f.hub {
        t["hub"] = json!(h);
    }
    if let Some(l) = &f.lib_trait {
        t["libTrait"] = json!(l);
    }
    if f.partial == Some(true) {
        t["partial"] = json!(true);
    }
    let mut out = head(s, atlas);
    let Some(command) = command else {
        let inbound: Vec<&Edge> = view.callers(id).into_iter().map(|(_, _, e)| e).collect();
        let outbound: Vec<&Edge> = view
            .graph
            .node(id)
            .map(|n| view.graph.out(n).map(|(_, e)| e).collect())
            .unwrap_or_default();
        // the edges of one direction: how many are direct and inferred, and a page of those shown
        let listed = |edges: &[&Edge], end: &str| {
            let direct = edges.iter().filter(|e| e.conf.is_none()).count();
            let shown: Vec<&Edge> = (edges.iter().copied())
                .filter(|e| !direct_only || e.conf.is_none())
                .collect();
            let counts =
                json!({"direct": direct, "inferred": edges.len() - direct, "total": shown.len()});
            page(counts, &shown, offset, limit, "edges", |e| edge(e, &[end]))
        };
        out["mode"] = json!("neighbors");
        out["target"] = t;
        out["inbound"] = listed(&inbound, "to");
        out["outbound"] = listed(&outbound, "from");
        out["outbound"]["completeness"] = json!(completeness(f));
        return Ok(out);
    };
    command_path(s, view, command, id, direct_only, out, t)
}

fn command_path<'a>(
    s: &Session<'a>,
    view: &View<'a>,
    command: &str,
    id: &str,
    direct_only: bool,
    mut out: Value,
    t: Value,
) -> Out {
    if !view.snapshot.commands.iter().any(|c| c.id == command) {
        return Err(ToolCallResult::ToolError(format!(
            "해당 커맨드 없음: {command}"
        )));
    }
    let path = if direct_only {
        let direct = (s.direct)
            .get_or_init(|| View::with_hidden(view.snapshot.clone(), |e| e.conf.is_some()));
        direct.path_to(command, id)
    } else {
        view.path_to(command, id)
    };
    out["mode"] = json!("command_path");
    out["command"] = json!(command);
    out["target"] = t;
    out["reachable"] = json!(path.is_some());
    if direct_only && path.is_none() {
        out["reachableWithInferred"] = json!(view.path_to(command, id).is_some());
    }
    let (ids, edges) = path.unwrap_or_default();
    out["steps"] = ids
        .iter()
        .map(|s| {
            view.snapshot
                .functions
                .get(s)
                .map_or_else(|| json!({"id": s}), |f| function(f))
        })
        .collect();
    out["edges"] = edges.iter().map(|e| edge(e, &[])).collect();
    Ok(out)
}

/// The functions whose `meta.overrides` has a method `is` passes, and the first such method.
pub(super) fn overriders<'a>(
    view: &View<'a>,
    is: impl Fn(&OverrideRef) -> bool,
) -> (Option<&'a OverrideRef>, Vec<Value>) {
    let (mut method, mut by) = (None, Vec::new());
    for &f in view.snapshot.functions.values() {
        let overrides = f.meta.as_ref().and_then(|m| m.overrides.as_deref());
        if let Some(o) = overrides.unwrap_or_default().iter().find(|o| is(o)) {
            method.get_or_insert(o);
            by.push(json!({"id": f.id, "symbol": f.symbol, "name": f.name, "file": f.file, "line": f.line}));
        }
    }
    (method, by)
}

pub(super) fn symbol(s: &Session<'_>, atlas: &Atlas, view: &View<'_>, args: &Args) -> Out {
    let target = required(args, "target")?;
    let mut out = head(s, atlas);
    out["found"] = json!(true);
    let Some((_, f)) = resolve(view, target).map_err(ToolCallResult::ToolError)? else {
        // a pure virtual or declared-only method has no record, only the overrides naming it
        let (Some(o), by) = overriders(view, |o| o.symbol == target || o.name == target) else {
            return Ok(not_found(s, atlas, target));
        };
        out["declaredOnly"] = json!(true);
        out["symbol"] = json!(o.symbol);
        out["name"] = json!(o.name);
        out["overriddenBy"] = Value::Array(by);
        return Ok(out);
    };
    let mut record = json!(f);
    for k in ["code", "hash", "keywords", "doc"] {
        record.as_object_mut().expect("a function").shift_remove(k);
    }
    if f.partial == Some(false) {
        record
            .as_object_mut()
            .expect("a function")
            .shift_remove("partial");
    }
    record["signature"] = json!(signature_of(f));
    out["function"] = record;
    out["overriddenBy"] =
        Value::Array(overriders(view, |o| Some(&o.symbol) == f.symbol.as_ref()).1);
    out["outboundCompleteness"] = json!(completeness(f));
    Ok(out)
}
