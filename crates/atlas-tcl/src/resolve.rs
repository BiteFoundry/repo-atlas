use crate::{
    Scripts, TclExport, UnresolvedCall, UnresolvedUiCommand,
    parse::{self, Call, Text, Word},
};
use atlas_model::{
    hash::body_hash,
    schema::{Command, Confidence, Edge, EdgeKind, Function},
};
use indexmap::IndexMap;
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct Graph {
    pub functions: IndexMap<String, Function>,
    pub edges: IndexMap<(String, String, EdgeKind), Edge>,
    pub commands: Vec<Command>,
    pub export: TclExport,
}

type Invocation = (String, Option<String>);
type Vars = HashMap<String, Invocation>;
type Registration<'a, 's> = (&'static str, String, &'s Word<'a>);

fn arg<'a>(words: &'a [Word<'_>], n: usize) -> Option<&'a str> {
    words.get(n)?.literal()
}
fn invocation(words: &[Word<'_>]) -> Option<Invocation> {
    Some((arg(words, 0)?.into(), arg(words, 1).map(str::to_owned)))
}

fn normalized(name: &str) -> &str {
    name.trim_start_matches("::")
}
fn qualified(ns: &str, name: &str) -> String {
    if name.starts_with("::") || ns.is_empty() {
        normalized(name).into()
    } else {
        format!("{ns}::{name}")
    }
}

fn builtin(name: &str) -> bool {
    const BUILTINS: &str = "append apply array binary break catch cd chan clock close concat continue coroutine dict encoding eof error eval exec exit expr fblocked fconfigure fcopy file fileevent flush for foreach format gets glob global if incr info interp join lappend lassign lindex linsert list llength lmap load lrange lrepeat lreplace lreverse lsearch lset lsort namespace open package pid proc puts pwd read regexp regsub rename return scan seek set socket source split string subst switch tailcall tell throw time trace try unload unset update uplevel upvar variable vwait while yield yieldto zlib after auto_load unknown oo::class itcl::class
    bell bind bindtags clipboard destroy event focus font grab grid image lower option pack place raise selection tk tkwait winfo wm";
    name.starts_with('.')
        || widget(name)
        || BUILTINS.split_ascii_whitespace().any(|word| word == name)
}

fn widget(name: &str) -> bool {
    const WIDGETS: &str = "button canvas checkbutton combobox entry frame label labelframe listbox menu menubutton message notebook panedwindow progressbar radiobutton scale scrollbar separator sizegrip spinbox text toplevel treeview";
    WIDGETS
        .split_ascii_whitespace()
        .any(|word| word == name.strip_prefix("ttk::").unwrap_or(name))
}

fn literal_body<'a>(word: &Word<'a>) -> Option<Text<'a>> {
    word.literal().filter(|s| *s != "-").map(|_| word.text)
}

fn eval_index(name: &str, w: &[Word<'_>]) -> usize {
    match name {
        "uplevel" if arg(w, 1).is_some_and(|s| s.starts_with('#') || s.parse::<u32>().is_ok()) => 2,
        "uplevel" | "eval" => 1,
        _ => 0,
    }
}

fn bodies<'a>(name: &str, w: &[Word<'a>]) -> Vec<Text<'a>> {
    let mut indexes = Vec::new();
    match name {
        "if" => {
            let mut i = 2;
            loop {
                i += usize::from(arg(w, i) == Some("then"));
                indexes.push(i);
                if arg(w, i + 1) != Some("elseif") {
                    indexes.push(i + 1 + usize::from(arg(w, i + 1) == Some("else")));
                    break;
                }
                i += 3;
            }
        }
        "catch" | "try" => indexes.push(1),
        "eval" | "uplevel" => indexes.push(eval_index(name, w)),
        "while" => indexes.push(2),
        "for" => indexes.extend([1, 4, 3]),
        "foreach" | "lmap" => indexes.push(w.len() - 1),
        "switch" => {
            let arms = w
                .last()
                .and_then(literal_body)
                .map_or_else(Vec::new, Text::list);
            return arms
                .iter()
                .skip(1)
                .step_by(2)
                .filter_map(literal_body)
                .collect();
        }
        _ => {}
    }
    indexes
        .into_iter()
        .filter_map(|i| literal_body(w.get(i)?))
        .collect()
}

#[derive(Clone, Copy, Default)]
struct Scope<'a> {
    file: &'a str,
    ns: &'a str,
    from: &'a str,
}

pub(crate) fn extract(files: &Scripts) -> Graph {
    let mut graph = Graph::default();
    let mut programs = Vec::new();
    for (file, text) in files {
        let calls = parse::parse(text);
        if let Some(first) = calls.first() {
            let code = Text {
                raw: text,
                ..first.code
            };
            let id = graph.define(&format!("{file}::<init>"), file, code, None);
            let scope = Scope {
                file,
                ns: "",
                from: "",
            };
            graph.walk(&calls, scope, &mut Vars::new());
            graph.export.scripts.insert(file.clone(), id.clone());
            programs.push((scope, calls, id));
        }
    }
    for (scope, calls, id) in programs {
        graph.walk(&calls, Scope { from: &id, ..scope }, &mut Vars::new());
    }
    graph
}

impl Graph {
    fn define(&mut self, name: &str, file: &str, code: Text<'_>, summary: Option<&str>) -> String {
        let id = format!("tcl::{name}");
        let function = Function {
            id: id.clone(),
            krate: "tcl".into(),
            name: name.into(),
            file: file.into(),
            line: code.at.line,
            summary: summary.filter(|s| !s.is_empty()).map(str::to_owned),
            code: code.raw.into(),
            hash: body_hash(code.raw),
            symbol: Some(id.clone()),
            keywords: None,
            doc: None,
            hub: None,
            note: None,
            lib_trait: None,
        };
        self.functions.insert(id.clone(), function);
        id
    }

    fn lookup(&self, ns: &str, name: &str) -> Option<String> {
        let procs = &self.export.procs;
        procs
            .get(&qualified(ns, name))
            .or_else(|| procs.get(normalized(name)))
            .cloned()
    }
    fn edge(&mut self, from: &str, to: &str, kind: EdgeKind) {
        let dynamic = kind == EdgeKind::Dyn;
        let edge = Edge {
            from: from.into(),
            to: to.into(),
            kind,
            cond: None,
            ctx: None,
            via: dynamic.then(|| "tcl var".into()),
            conf: dynamic.then_some(Confidence::Inferred),
        };
        self.edges.insert((from.into(), to.into(), kind), edge);
    }
    fn record(&mut self, scope: Scope<'_>, target: Invocation, line: u32, kind: EdgeKind) {
        let (name, first_arg) = target;
        if let Some(to) = self.lookup(scope.ns, &name) {
            self.edge(scope.from, &to, kind);
            return;
        }
        let name = normalized(&name);
        if !name.is_empty() && !builtin(name) {
            self.export.unresolved_calls.push(UnresolvedCall {
                from_id: scope.from.into(),
                cmd_name: name.into(),
                first_arg,
                file: scope.file.into(),
                line,
            });
        }
    }

    fn walk(&mut self, calls: &[Call<'_>], scope: Scope<'_>, vars: &mut Vars) {
        let definitions = scope.from.is_empty();
        for call in calls {
            let w = &call.words;
            for word in w {
                self.walk(&word.subs, scope, vars);
            }
            let name = arg(w, 0).map(normalized).unwrap_or_default();
            let line = call.code.at.line;
            let proc = name == "proc";
            let declaration = proc || (name == "namespace" && arg(w, 1) == Some("eval"));
            let symbol = arg(w, if proc { 1 } else { 2 });
            if declaration
                && let Some(name) = symbol
                && let Some(body) = w.get(3).and_then(literal_body)
            {
                let name = qualified(scope.ns, name);
                let mut nested = Scope { ns: &name, ..scope };
                let id;
                if proc {
                    nested.ns = name.rsplit_once("::").map_or("", |(ns, _)| ns);
                    if definitions {
                        id = self.define(&name, scope.file, call.code, call.comment);
                        self.export.procs.insert(name.clone(), id);
                    } else if let Some(target) = self.export.procs.get(&name) {
                        id = target.clone();
                        nested.from = &id;
                    }
                }
                self.walk(&body.script(), nested, &mut Vars::new());
                continue;
            }
            if !definitions {
                let i = eval_index(name, w);
                if let Some(mut target) = w
                    .get(i)
                    .and_then(|word| word.var.and_then(|var| vars.get(var).cloned()))
                {
                    target.1 = target.1.or_else(|| arg(w, i + 1).map(str::to_owned));
                    self.record(scope, target, line, EdgeKind::Dyn);
                } else if let Some(target) = invocation(w) {
                    self.record(scope, target, line, EdgeKind::Call);
                }
                if name == "set"
                    && w.len() == 3
                    && let Some(var) = arg(w, 1)
                {
                    vars.remove(var);
                    if let Some(target) = prefix(&w[2]) {
                        vars.insert(var.into(), target);
                    }
                }
                if name == "unset" {
                    vars.retain(|v, _| !w[1..].iter().any(|word| word.literal() == Some(v)));
                }
                if name == "source"
                    && let Some(to) = self.source(&w[w.len() - 1])
                {
                    self.edge(scope.from, &to, EdgeKind::Call);
                }
                if let Some(site) = registration(name, w) {
                    self.ui(scope, site, vars);
                }
            }
            for body in bodies(name, w) {
                let mut local = vars.clone();
                self.walk(&body.script(), scope, &mut local);
                vars.retain(|name, value| local.get(name) == Some(value));
            }
        }
    }

    fn source(&self, word: &Word<'_>) -> Option<String> {
        let scripts = &self.export.scripts;
        if let Some(path) = word.literal() {
            return scripts.get(path.trim_start_matches("./")).cloned();
        }
        let words = substituted_words(word)?;
        if arg(words, 0) != Some("file") || arg(words, 1) != Some("join") {
            return None;
        }
        let path = words.get(2..)?.last()?.literal()?;
        let suffix = format!("/{path}");
        let mut matches = scripts
            .iter()
            .filter(|(file, _)| file.as_str() == path || file.ends_with(&suffix));
        let (_, to) = matches.next()?;
        matches.next().is_none().then(|| to.clone())
    }

    fn ui(&mut self, scope: Scope<'_>, site: Registration<'_, '_>, vars: &Vars) {
        let (verb, label, callback) = site;
        let at = callback.text.at;
        let id = format!("tk::{}:{}:{}", scope.file, at.line, at.col);
        let reg = format!("{}:{}", scope.file, at.line);
        let group = String::from("Tk UI");
        let calls = literal_body(callback).map_or_else(Vec::new, Text::script);
        let dynamic = callback.var.and_then(|name| vars.get(name)).cloned();
        let target = dynamic.clone().or_else(|| match calls.as_slice() {
            [call] => invocation(&call.words),
            [] if callback.bracket => prefix(callback),
            _ => None,
        });
        let Some((name, first_arg)) = target else {
            self.walk(&calls, Scope { ns: "", ..scope }, &mut Vars::new());
            return;
        };
        let label = if label.trim().is_empty() {
            normalized(&name).to_string()
        } else {
            label
        };
        let Some(root) = self.lookup("", &name) else {
            if !builtin(normalized(&name)) {
                self.export
                    .unresolved_ui_commands
                    .push(UnresolvedUiCommand {
                        id,
                        group,
                        verb: verb.into(),
                        label,
                        cmd_name: normalized(&name).into(),
                        first_arg,
                        reg,
                    });
            }
            return;
        };
        if dynamic.is_some() {
            self.edge(scope.from, &root, EdgeKind::Dyn);
        }
        self.commands.push(Command {
            id,
            group,
            verb: verb.into(),
            label,
            root,
            desc: None,
            reg: Some(reg),
        });
    }
}

fn substituted_words<'a, 's>(word: &'s Word<'a>) -> Option<&'s [Word<'a>]> {
    match word.subs.as_slice() {
        [call] if word.bracket => Some(&call.words),
        _ => None,
    }
}

fn prefix(word: &Word<'_>) -> Option<Invocation> {
    if word.literal().is_some() {
        return invocation(&word.text.list());
    }
    let words = substituted_words(word)?;
    (arg(words, 0).map(normalized) == Some("list"))
        .then(|| invocation(&words[1..]))
        .flatten()
}

fn registration<'a, 's>(name: &str, w: &'s [Word<'a>]) -> Option<Registration<'a, 's>> {
    let tag = arg(w, 1).unwrap_or_default();
    if name == "bind" && w.len() == 4 {
        return Some(("BIND", format!("{tag} {}", arg(w, 2)?), &w[3]));
    }
    let menu = name.starts_with('.') && tag == "add" && arg(w, 2) == Some("command");
    let (verb, fallback, start) = if menu {
        ("MENU", name, 3)
    } else if widget(name) {
        ("UI", tag, 2)
    } else {
        return None;
    };
    let pairs = w.get(start..)?.as_chunks::<2>().0.iter();
    let label = pairs
        .clone()
        .find(|[key, _]| matches!(key.literal(), Some("-text" | "-label")))
        .and_then(|[_, value]| value.literal())
        .unwrap_or(fallback);
    let [_, callback] = pairs
        .rev()
        .find(|[key, _]| key.literal() == Some("-command"))?;
    Some((verb, label.into(), callback))
}

/// Extract literal command heads and first arguments from a Tcl evaluation snippet.
pub fn extract_snippet_commands(snippet: &str) -> Vec<(String, Option<String>)> {
    let mut graph = Graph::default();
    graph.walk(
        &parse::parse(snippet),
        Scope {
            from: "<snippet>",
            ..Scope::default()
        },
        &mut Vars::new(),
    );
    graph
        .export
        .unresolved_calls
        .into_iter()
        .map(|c| (c.cmd_name, c.first_arg))
        .collect()
}
