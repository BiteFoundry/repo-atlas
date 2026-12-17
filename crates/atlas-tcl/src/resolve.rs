use crate::{
    Scripts, TclExport, TclTestScript, UnresolvedCall, UnresolvedUiCommand,
    parse::{self, Call, Text, Word},
};
use atlas_model::{
    hash::body_hash,
    schema::{Command, Confidence, Edge, EdgeKind, Function},
};
use indexmap::{IndexMap, IndexSet};
use std::collections::{BTreeMap, HashMap, HashSet};

mod bodies;
mod names;
mod namespace;
#[cfg(test)]
mod tests;
mod walk;

use bodies::{bodies, eval_index, literal_body};
use names::{builtin, name_pattern, normalized, qualified, split_name, widget};

#[derive(Default)]
pub(crate) struct Graph {
    pub functions: IndexMap<String, Function>,
    pub edges: IndexMap<(String, String, EdgeKind), Edge>,
    pub commands: Vec<Command>,
    pub export: TclExport,
    namespaces: HashMap<String, Namespace>,
    ensembles: HashMap<String, Ensemble>,
    classes: HashSet<String>,
    /// Sorted, so that an array's elements `name(..)` sit together (`Graph::seed_var`).
    ns_vars: BTreeMap<String, Value>,
}

type Invocation = (String, Option<String>);
type Vars = HashMap<String, Value>;
type Registration<'a, 's> = (&'static str, String, &'s Word<'a>, bool);

#[derive(Default)]
struct Namespace {
    exports: Vec<String>,
    imports: Vec<(String, String)>,
}

struct Ensemble {
    ns: String,
    map: Option<HashMap<String, Invocation>>,
}

#[derive(Clone, PartialEq)]
enum Value {
    Prefix(Invocation, Option<String>),
    Object(String),
}

impl Value {
    fn target(&self, arg: Option<&str>) -> Option<(Invocation, Option<String>)> {
        match self {
            Self::Prefix(target, ns) => {
                let mut target = target.clone();
                target.1 = target.1.or_else(|| arg.map(str::to_owned));
                Some((target, ns.clone()))
            }
            Self::Object(class) => Some(((format!("::{class}::{}", arg?), None), None)),
        }
    }
}

fn arg<'a>(words: &'a [Word<'_>], n: usize) -> Option<&'a str> {
    words.get(n)?.literal()
}
fn invocation(words: &[Word<'_>]) -> Option<Invocation> {
    Some((arg(words, 0)?.into(), arg(words, 1).map(str::to_owned)))
}

#[derive(Clone, Copy, Default)]
struct Scope<'a> {
    file: &'a str,
    ns: &'a str,
    from: &'a str,
    class: Option<&'a str>,
    local: bool,
    kind: Option<EdgeKind>,
}

/// `**` crosses folders, `*` and `?` stay inside one; both sides use `/`.
fn matches_glob(pattern: &str, path: &str) -> bool {
    /// Whether `pattern[p..]` matches `path[s..]`, each answer kept in `memo` so that stars
    /// cost `pattern.len() * path.len()` steps at most rather than one per way of splitting.
    fn glob(pattern: &[u8], path: &[u8], p: usize, s: usize, memo: &mut [Option<bool>]) -> bool {
        let slot = p * (path.len() + 1) + s;
        if let Some(hit) = memo[slot] {
            return hit;
        }
        let mut rest = |skip: usize, s: usize| glob(pattern, path, p + skip, s, memo);
        let hit = match &pattern[p..] {
            [] => s == path.len(),
            [b'*', b'*', b'/', ..] => {
                rest(3, s) || (s..path.len()).any(|i| path[i] == b'/' && rest(3, i + 1))
            }
            [b'*', b'*', ..] => (s..=path.len()).any(|i| rest(2, i)),
            [b'*', ..] => (s..=path.len())
                .take_while(|&i| i == s || path[i - 1] != b'/')
                .any(|i| rest(1, i)),
            [b'?', ..] => path.get(s).is_some_and(|c| *c != b'/') && rest(1, s + 1),
            [c, ..] => path.get(s) == Some(c) && rest(1, s + 1),
        };
        memo[slot] = Some(hit);
        hit
    }
    let (pattern, path) = (pattern.as_bytes(), path.as_bytes());
    let mut memo = vec![None; (pattern.len() + 1) * (path.len() + 1)];
    glob(pattern, path, 0, 0, &mut memo)
}

#[test]
fn globs_with_many_stars_finish() {
    let name = "a".repeat(64);
    assert!(!matches_glob(&format!("{}b", "*a".repeat(20)), &name));
    assert!(matches_glob(&format!("{}a", "**a".repeat(20)), &name));
    assert!(!matches_glob(
        &format!("{}x", "**/".repeat(12)),
        &"a/".repeat(40)
    ));
}

/// The commands a test script invokes, through the bodies of control flow, procs and tests.
fn test_commands(calls: &[Call<'_>], out: &mut IndexSet<Invocation>) {
    for call in calls {
        let w = &call.words;
        for word in w {
            test_commands(&word.subs, out);
        }
        let name = arg(w, 0).map(normalized).unwrap_or_default();
        let test = matches!(name, "test" | "tcltest::test");
        if !name.is_empty() && !test && !builtin(name) {
            out.insert((name.into(), arg(w, 1).map(str::to_owned)));
        }
        let mut subs = Vec::new();
        let mut scripts = bodies(name, w, &mut subs);
        test_commands(&subs, out);
        let body = |i: usize| w.get(i).and_then(literal_body);
        match name {
            "proc" => scripts.extend(body(3)),
            "namespace" if arg(w, 1) == Some("eval") => scripts.extend(body(3)),
            // `test name description -setup {..} -body {..}`, or `.. ?constraints? body result`
            _ if test && arg(w, 3).is_some_and(|s| s.starts_with('-')) => {
                scripts.extend((3..w.len()).filter_map(|i| {
                    matches!(arg(w, i), Some("-setup" | "-body" | "-cleanup"))
                        .then(|| body(i + 1))
                        .flatten()
                }));
            }
            _ if test => scripts.extend(w.len().checked_sub(2).and_then(body)),
            _ => {}
        }
        for script in scripts {
            test_commands(&script.script(), out);
        }
    }
}

pub(crate) fn extract(files: &Scripts, test_globs: &[String]) -> Graph {
    let mut graph = Graph::default();
    let mut programs = Vec::new();
    let files: Vec<_> = files.iter().collect();
    let parsed = atlas_common::par::map(
        files.len(),
        |i| files[i].1.len(),
        |i| parse::parse(files[i].1),
    );
    for ((file, text), calls) in files.into_iter().zip(parsed) {
        if test_globs.iter().any(|glob| matches_glob(glob, file)) {
            let mut commands = IndexSet::new();
            test_commands(&calls, &mut commands);
            graph.export.test_scripts.push(TclTestScript {
                file: file.clone(),
                name: file
                    .rsplit_once('.')
                    .map_or(file.as_str(), |(stem, _)| stem)
                    .into(),
                commands: commands.into_iter().collect(),
            });
            continue;
        }
        if let Some(first) = calls.first() {
            let code = Text {
                raw: text,
                ..first.code
            };
            let id = graph.define(&format!("{file}::<init>"), file, code, None);
            let scope = Scope {
                file,
                ..Scope::default()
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
            end_line: None,
            unresolved_calls: None,
            indirect_calls: None,
            unindexed_calls: None,
            external_calls: None,
            meta: None,
            partial: None,
            sem_hash: None,
            sem_lines: None,
            dep_hash: None,
            signature: None,
            metrics: None,
        };
        self.functions.insert(id.clone(), function);
        id
    }

    fn edge(&mut self, from: &str, to: &str, kind: EdgeKind) {
        let via = match kind {
            EdgeKind::Dyn => Some("tcl var"),
            EdgeKind::Spawn => Some("tk after"),
            _ => None,
        };
        let edge = Edge {
            from: from.into(),
            to: to.into(),
            kind,
            cond: None,
            ctx: None,
            via: via.map(str::to_owned),
            conf: via.map(|_| Confidence::Inferred),
            sites: None,
            candidates: None,
        };
        self.edges.insert((from.into(), to.into(), kind), edge);
    }
    fn record(&mut self, scope: Scope<'_>, target: Invocation, line: u32, kind: EdgeKind) {
        let (name, first_arg) = target;
        if let Some(to) = self.lookup(scope.ns, &name, first_arg.as_deref()) {
            self.edge(scope.from, &to, kind);
            return;
        }
        if self.class(scope.ns, &name).is_some() {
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

    fn after(&mut self, scope: Scope<'_>, callback: &Word<'_>, vars: &Vars) {
        let (script, bound) = callback_script(callback, scope.ns);
        let ns = bound.unwrap_or_default();
        let deferred = Scope {
            ns,
            class: None,
            local: false,
            kind: Some(EdgeKind::Spawn),
            ..scope
        };
        if let Some(body) = literal_body(script) {
            self.walk(&body.script(), deferred, &mut Vars::new());
        } else if let Some((target, bound)) = self.callback_target(scope, vars, script) {
            let deferred = Scope {
                ns: bound.as_deref().unwrap_or(ns),
                ..deferred
            };
            self.record(deferred, target, script.text.at.line, EdgeKind::Spawn);
        }
    }

    fn source(&self, file: &str, word: &Word<'_>) -> Option<String> {
        let scripts = &self.export.scripts;
        if let Some(path) = word.literal() {
            return scripts.get(path.trim_start_matches("./")).cloned();
        }
        let words = substituted_words(word)?;
        if arg(words, 0) != Some("file") || arg(words, 1) != Some("join") {
            return None;
        }
        let mut parts = &words[2..];
        let mut path = std::path::PathBuf::new();
        if let Some(base) = parts.first().and_then(substituted_words) {
            let [cmd, dirname, script] = base else {
                return None;
            };
            let [info, sub] = substituted_words(script)? else {
                return None;
            };
            if [cmd, dirname, info, sub].map(Word::literal)
                != ["file", "dirname", "info", "script"].map(Some)
            {
                return None;
            }
            path.push(std::path::Path::new(file).parent()?);
            parts = &parts[1..];
        }
        for part in parts {
            for component in std::path::Path::new(part.literal()?).components() {
                use std::path::Component;
                match component {
                    Component::CurDir => {}
                    Component::Normal(name) => path.push(name),
                    Component::ParentDir if path.pop() => {}
                    _ => return None,
                }
            }
        }
        scripts.get(&path.to_str()?.replace('\\', "/")).cloned()
    }

    fn ui(&mut self, scope: Scope<'_>, site: Registration<'_, '_>, vars: &Vars) {
        let (verb, label, callback, link) = site;
        let at = callback.text.at;
        let id = format!("tk::{}:{}:{}", scope.file, at.line, at.col);
        let reg = format!("{}:{}", scope.file, at.line);
        let group = String::from("Tk UI");
        let (script, scripted_ns) = callback_script(callback, scope.ns);
        let ns = scripted_ns.unwrap_or_default();
        let calls = literal_body(script).map_or_else(Vec::new, Text::script);
        let mut targets = calls.iter().filter_map(|call| invocation(&call.words));
        let literal = if calls.len() == 1 {
            targets.next()
        } else if link || scripted_ns.is_some() {
            targets.find(|(name, arg)| self.lookup(ns, name, arg.as_deref()).is_some())
        } else {
            None
        };
        if calls.len() > 1 || literal.is_none() {
            self.walk(
                &calls,
                Scope {
                    ns,
                    local: false,
                    class: None,
                    ..scope
                },
                &mut Vars::new(),
            );
        }
        let target = self
            .callback_target(scope, vars, script)
            .or_else(|| literal.map(|invocation| (invocation, None)));
        let Some(((name, first_arg), bound)) = target else {
            return;
        };
        let name_label = normalized(&name).trim();
        let label = if label.trim().is_empty() {
            if name_label.is_empty() {
                verb.into()
            } else {
                name_label.into()
            }
        } else {
            label
        };
        let Some(root) = self.lookup(bound.as_deref().unwrap_or(ns), &name, first_arg.as_deref())
        else {
            if !name.trim().is_empty() && !builtin(normalized(&name)) {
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
        if script.var.is_some() {
            self.edge(scope.from, &root, EdgeKind::Dyn);
        } else if link || bound.is_some() || scripted_ns.is_some() {
            self.edge(scope.from, &root, EdgeKind::Call);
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

fn callback_script<'a, 's, 'n>(word: &'s Word<'a>, ns: &'n str) -> (&'s Word<'a>, Option<&'n str>) {
    if let Some(w) = substituted_words(word)
        && arg(w, 0).map(normalized) == Some("namespace")
        && arg(w, 1) == Some("code")
        && let Some(script) = w.get(2)
    {
        return (script, Some(ns));
    }
    (word, None)
}

fn prefix(word: &Word<'_>, ns: &str) -> Option<Value> {
    let (script, bound) = callback_script(word, ns);
    let target = if script.literal().is_some() {
        invocation(&script.text.list())
    } else {
        let w = substituted_words(script)?;
        (arg(w, 0).map(normalized) == Some("list"))
            .then(|| invocation(&w[1..]))
            .flatten()
    }?;
    Some(Value::Prefix(target, bound.map(str::to_owned)))
}

fn registration<'a, 's>(name: &str, w: &'s [Word<'a>]) -> Option<Registration<'a, 's>> {
    let tag = arg(w, 1).unwrap_or_default();
    if name == "bind" && w.len() == 4 {
        return Some(("BIND", format!("{tag} {}", arg(w, 2)?), &w[3], false));
    }
    if name == "wm" && tag == "protocol" {
        let display = |i| {
            w.get(i)
                .map(|word: &Word<'_>| word.literal().unwrap_or(word.text.raw))
        };
        return Some((
            "WM",
            format!("{} {}", display(2)?, display(3)?),
            w.get(4)?,
            true,
        ));
    }
    let menu = name.starts_with('.') && tag == "add" && arg(w, 2) == Some("command");
    let (verb, fallback, start, link) = if name.starts_with('.') {
        match tag {
            "entryconfigure" => ("MENU", name, 3, true),
            "configure" => ("UI", name, 2, true),
            _ if menu => ("MENU", name, 3, false),
            _ => return None,
        }
    } else if widget(name) {
        ("UI", tag, 2, false)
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
    Some((verb, label.into(), callback, link))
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
