use super::{Api, Decl, Found, Gathered, Input, Lookup, Project, Role};
use crate::Merged;
use crate::parse::FnKind;
use atlas_model::fx::FxHashMap;
use atlas_model::schema::Command;

fn exported_members<'a>(
    project: &Project,
    facts: &'a Gathered,
) -> FxHashMap<&'a str, (&'a str, u32)> {
    let mut members: FxHashMap<&str, (&str, u32)> = FxHashMap::default();
    for c in facts.classes.values() {
        if c.exported && project.public(&c.file) {
            for (u, line) in &c.public {
                members
                    .entry(u.as_str())
                    .or_insert((c.file.as_str(), *line));
            }
        }
    }
    members
}

/// The public API: graph functions declared with C linkage in a public header, public members
/// of exported classes in public headers, and functions marked visible or exported.
pub(super) fn find_api(i: &Input, facts: &Gathered, roles: &[Role]) -> Vec<Api> {
    let mut decls_of: FxHashMap<&str, Vec<&Decl>> = FxHashMap::default();
    for d in &facts.decls {
        decls_of.entry(d.usr.as_str()).or_default().push(d);
    }
    // headers first: a definition repeats the attributes of its declaration
    let source = |f: &str| {
        let ext = f.rsplit('.').next().unwrap_or("");
        ["c", "cc", "cpp", "cxx", "c++", "C"].contains(&ext)
    };
    for v in decls_of.values_mut() {
        v.sort_by(|a, b| {
            (source(&a.file), &a.file, a.line).cmp(&(source(&b.file), &b.file, b.line))
        });
    }
    let members = exported_members(i.project, facts);
    let mut api = Vec::new();
    for (k, x) in i.merged.iter().enumerate() {
        let d = &x.def;
        if roles[k] != Role::Graph || d.internal {
            continue;
        }
        let list: &[&Decl] = decls_of.get(d.usr.as_str()).map_or(&[], Vec::as_slice);
        if list.iter().any(|x| x.vis.as_deref() == Some("hidden")) {
            continue;
        }
        let c = list.iter().any(|x| x.c);
        let header = list
            .iter()
            .find(|x| x.c && d.kind == FnKind::Function && i.project.public(&x.file));
        let marked = list
            .iter()
            .find(|x| matches!(x.vis.as_deref(), Some("default" | "dllexport")));
        let member = members.get(d.usr.as_str());
        let reg = if let Some(h) = header {
            Some(format!("{}:{}", h.file, h.line))
        } else if let Some((f, l)) = member {
            Some(format!("{f}:{l}"))
        } else {
            marked.map(|x| format!("{}:{}", x.file, x.line))
        };
        let Some(reg) = reg else { continue };
        let verb = if c { "C" } else { "C++" };
        let label = if c {
            d.name.clone()
        } else {
            let mut p = d.scope.clone();
            p.push(d.name.clone());
            p.join("::")
        };
        api.push(Api {
            def: k,
            verb,
            label,
            reg,
        });
    }
    api
}

/// Signal handlers in the graph whose registration is in the graph: (handler, signals, first
/// registration), in the order of the registrations.
pub(super) fn signal_handlers(
    facts: &Gathered,
    l: &Lookup,
    roles: &[Role],
) -> Vec<(usize, Vec<String>, String)> {
    let mut handlers: Vec<(usize, Vec<String>, String)> = Vec::new();
    for s in &facts.sigs {
        let handler = match (&s.handler, &s.act) {
            (Some(h), _) => Some(h.clone()),
            (None, Some(v)) => facts
                .assigns
                .iter()
                .filter(|a| {
                    a.caller == s.caller && &a.var == v && a.file == s.file && a.line <= s.line
                })
                .max_by_key(|a| a.line)
                .map(|a| a.handler.clone()),
            _ => None,
        };
        let Some(h) = handler.and_then(|h| l.def_of(&h, &s.file)) else {
            continue;
        };
        let caller_graph = l
            .by_usr
            .get(s.caller.as_str())
            .is_none_or(|l| l.iter().any(|&k| roles[k] == Role::Graph));
        if roles[h] != Role::Graph || !caller_graph {
            continue;
        }
        let at = format!("{}:{}", s.file, s.line);
        match handlers.iter_mut().find(|x| x.0 == h) {
            Some(x) => {
                if !x.1.contains(&s.signal) {
                    x.1.push(s.signal.clone());
                }
            }
            None => handlers.push((h, vec![s.signal.clone()], at)),
        }
    }
    handlers
}

impl Found {
    /// FFI and SIGNAL commands. `summary` gives a function's summary by its index.
    pub fn commands(
        &self,
        ids: &[String],
        merged: &[Merged],
        summary: &dyn Fn(usize) -> Option<String>,
    ) -> Vec<Command> {
        let mut out: Vec<Command> = Vec::new();
        let mut count: FxHashMap<String, usize> = FxHashMap::default();
        for a in &self.api {
            *count.entry(format!("{} {}", a.verb, a.label)).or_default() += 1;
        }
        for a in &self.api {
            let mut label = a.label.clone();
            if count[&format!("{} {label}", a.verb)] > 1 {
                label.push_str(&merged[a.def].def.params);
            }
            out.push(Command {
                id: format!("{} {label}", a.verb),
                group: "FFI".into(),
                verb: a.verb.into(),
                label,
                root: ids[a.def].clone(),
                desc: summary(a.def),
                reg: Some(a.reg.clone()),
            });
        }
        for (h, sigs, at) in &self.signals {
            let d = &merged[*h].def;
            let mut p = d.scope.clone();
            p.push(d.name.clone());
            out.push(Command {
                id: format!("SIGNAL {}", ids[*h]),
                group: "내부 트리거".into(),
                verb: "SIGNAL".into(),
                label: format!("{} ({})", p.join("::"), sigs.join(", ")),
                root: ids[*h].clone(),
                desc: summary(*h),
                reg: Some(at.clone()),
            });
        }
        out
    }
}
