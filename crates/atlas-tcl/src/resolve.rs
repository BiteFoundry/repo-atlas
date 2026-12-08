use crate::{
    Scripts, TclExport, TclTestScript, UnresolvedCall, UnresolvedUiCommand,
    parse::{self, Call, Text, Word},
};
use atlas_model::{
    hash::body_hash,
    schema::{Command, Confidence, Edge, EdgeKind, Function},
};
use indexmap::{IndexMap, IndexSet};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(crate) struct Graph {
    pub functions: IndexMap<String, Function>,
    pub edges: IndexMap<(String, String, EdgeKind), Edge>,
    pub commands: Vec<Command>,
    pub export: TclExport,
    namespaces: HashMap<String, Namespace>,
    ensembles: HashMap<String, Ensemble>,
    classes: HashSet<String>,
    ns_vars: Vars,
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

fn split_name(name: &str) -> (&str, &str) {
    name.rsplit_once("::").unwrap_or(("", name))
}

fn name_pattern(pattern: &str, name: &str) -> bool {
    let mut pat = pattern.chars();
    let mut text = name.chars();
    match (pat.next(), text.next()) {
        (Some('*'), _) => {
            let rest = pat.as_str().trim_start_matches('*');
            name_pattern(rest, "")
                || name
                    .char_indices()
                    .any(|(i, _)| name_pattern(rest, &name[i..]))
        }
        (Some('?'), Some(_)) => name_pattern(pat.as_str(), text.as_str()),
        (Some('\\'), c @ Some(_)) => pat.next() == c && name_pattern(pat.as_str(), text.as_str()),
        (Some('['), Some(c)) => {
            let Some((set, rest)) = pat.as_str().split_once(']') else {
                return false;
            };
            let mut set = set.chars().peekable();
            while let Some(start) = set.next() {
                let end = if set.next_if_eq(&'-').is_some() {
                    set.next().unwrap_or('-')
                } else {
                    start
                };
                if start.min(end) <= c && c <= start.max(end) {
                    return name_pattern(rest, text.as_str());
                }
            }
            false
        }
        (Some(p), Some(c)) => p == c && name_pattern(pat.as_str(), text.as_str()),
        (None, None) => true,
        _ => false,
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

fn bodies<'a>(name: &str, w: &[Word<'a>], subs: &mut Vec<Call<'a>>) -> Vec<Text<'a>> {
    let mut expression = |i| {
        if let Some(text) = w.get(i).and_then(literal_body) {
            subs.extend(text.expr_subs());
        }
    };
    let mut indexes = Vec::new();
    match name {
        "if" => {
            let mut i = 2;
            loop {
                expression(i - 1);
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
        "while" => {
            expression(1);
            indexes.push(2);
        }
        "for" => {
            expression(2);
            indexes.extend([1, 4, 3]);
        }
        "expr" => (1..w.len()).for_each(expression),
        "foreach" | "lmap" => indexes.push(w.len() - 1),
        "switch" => {
            let mut args = w[1..].iter();
            while let Some(word) = args.next() {
                match word.literal() {
                    Some("-exact" | "-glob" | "-regexp" | "-nocase") => {}
                    Some("-matchvar" | "-indexvar") => {
                        args.next();
                    }
                    Some("--") => {
                        args.next();
                        break;
                    }
                    _ => break,
                }
            }
            let arms = args.as_slice();
            let list;
            let arms = if let [word] = arms {
                list = literal_body(word).map_or_else(Vec::new, Text::list);
                &list
            } else {
                arms
            };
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
    class: Option<&'a str>,
    local: bool,
    kind: Option<EdgeKind>,
}

/// `**` crosses folders, `*` and `?` stay inside one; both sides use `/`.
fn matches_glob(pattern: &str, path: &str) -> bool {
    fn glob(pattern: &[u8], path: &[u8]) -> bool {
        match pattern {
            [] => path.is_empty(),
            [b'*', b'*', b'/', rest @ ..] => {
                glob(rest, path)
                    || (0..path.len()).any(|i| path[i] == b'/' && glob(rest, &path[i + 1..]))
            }
            [b'*', b'*', rest @ ..] => (0..=path.len()).any(|i| glob(rest, &path[i..])),
            [b'*', rest @ ..] => (0..=path.len())
                .take_while(|&i| i == 0 || path[i - 1] != b'/')
                .any(|i| glob(rest, &path[i..])),
            [b'?', rest @ ..] => path.first().is_some_and(|c| *c != b'/') && glob(rest, &path[1..]),
            [c, rest @ ..] => path.first() == Some(c) && glob(rest, &path[1..]),
        }
    }
    glob(pattern.as_bytes(), path.as_bytes())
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
    for (file, text) in files {
        let calls = parse::parse(text);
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

    fn lookup(&self, ns: &str, name: &str, sub: Option<&str>) -> Option<String> {
        let full = qualified(ns, name);
        let mut seen = HashSet::new();
        let target = self.lookup_qualified(&full, sub, &mut seen);
        if target.is_some() || full == normalized(name) {
            target
        } else {
            self.lookup_qualified(normalized(name), sub, &mut seen)
        }
    }

    fn lookup_qualified(
        &self,
        full: &str,
        sub: Option<&str>,
        seen: &mut HashSet<Invocation>,
    ) -> Option<String> {
        let key = (full.to_owned(), sub.map(str::to_owned));
        if !seen.insert(key.clone()) {
            return None;
        }
        let (ns, name) = split_name(full);
        let target = if let Some(id) = self.export.procs.get(full) {
            Some(id.clone())
        } else if let Some(ensemble) = self.ensembles.get(full) {
            sub.and_then(|sub| match &ensemble.map {
                Some(map) => {
                    let (head, arg) = map.get(sub)?;
                    self.lookup_qualified(head, arg.as_deref(), seen)
                }
                None => self.lookup_qualified(&qualified(&ensemble.ns, sub), None, seen),
            })
        } else {
            self.namespaces.get(ns).and_then(|local| {
                local.imports.iter().find_map(|(source, pat)| {
                    let exports = &self.namespaces.get(source)?.exports;
                    (name_pattern(pat, name) && exports.iter().any(|p| name_pattern(p, name)))
                        .then(|| self.lookup_qualified(&qualified(source, name), sub, seen))
                        .flatten()
                })
            })
        };
        seen.remove(&key);
        target
    }

    fn namespace(&mut self, ns: &str, w: &[Word<'_>]) {
        match arg(w, 1) {
            Some("export") => {
                let exports = &mut self.namespaces.entry(ns.into()).or_default().exports;
                let mut args = w[2..].iter().filter_map(Word::literal).peekable();
                if args.next_if_eq(&"-clear").is_some() {
                    exports.clear();
                }
                exports.extend(args.map(str::to_owned));
            }
            Some("import") => {
                let imports = &mut self.namespaces.entry(ns.into()).or_default().imports;
                let force = arg(w, 2) == Some("-force");
                for pat in w[2 + usize::from(force)..].iter().filter_map(Word::literal) {
                    let full = qualified(ns, pat);
                    let (source, pattern) = split_name(&full);
                    let entry = (source.into(), pattern.into());
                    if force {
                        imports.insert(0, entry);
                    } else {
                        imports.push(entry);
                    }
                }
            }
            Some("ensemble") if arg(w, 2) == Some("create") => {
                let mut name = ns.to_owned();
                let mut map = None;
                for [key, value] in w[3..].as_chunks::<2>().0 {
                    match (key.literal(), value.literal()) {
                        (Some("-command"), Some(command)) => name = qualified(ns, command),
                        (Some("-map"), Some(_)) => {
                            let items = value.text.list();
                            let entries =
                                items.as_chunks::<2>().0.iter().filter_map(|[sub, target]| {
                                    let (head, arg) = invocation(&target.text.list())?;
                                    Some((sub.literal()?.into(), (qualified(ns, &head), arg)))
                                });
                            map = Some(entries.collect());
                        }
                        _ => {}
                    }
                }
                self.ensembles.insert(name, Ensemble { ns: ns.into(), map });
            }
            _ => {}
        }
    }

    fn value(&self, scope: Scope<'_>, vars: &Vars, word: &Word<'_>) -> Option<Value> {
        if let Some(name) = word.var {
            return self.var(scope, vars, name).cloned();
        }
        let ns = scope.ns;
        if let Some(w) = substituted_words(word)
            && let Some(head) = arg(w, 0)
        {
            if normalized(head) == "namespace" && arg(w, 1) == Some("current") {
                return Some(Value::Prefix((format!("::{ns}"), None), None));
            }
            if arg(w, 1) == Some("new")
                && let Some(class) = self.class(ns, head)
            {
                return Some(Value::Object(class.clone()));
            }
        }
        prefix(word, ns)
    }

    fn class(&self, ns: &str, name: &str) -> Option<&String> {
        self.classes
            .get(&qualified(ns, name))
            .or_else(|| self.classes.get(normalized(name)))
    }

    fn var<'s>(&'s self, scope: Scope<'_>, vars: &'s Vars, name: &str) -> Option<&'s Value> {
        vars.get(name).or_else(|| {
            let base = name.split('(').next().unwrap_or(name);
            if !scope.local || base.contains("::") {
                self.ns_vars.get(&qualified(scope.ns, name))
            } else {
                None
            }
        })
    }

    fn callback_target(
        &self,
        scope: Scope<'_>,
        vars: &Vars,
        word: &Word<'_>,
    ) -> Option<(Invocation, Option<String>)> {
        if let Some(name) = word.var {
            self.var(scope, vars, name)?.target(None)
        } else if word.bracket {
            prefix(word, scope.ns)?.target(None)
        } else {
            None
        }
    }

    fn seed_var(&self, ns: &str, vars: &mut Vars, name: &str) {
        let key = qualified(ns, name);
        let (_, local) = split_name(name);
        for (var, value) in &self.ns_vars {
            if let Some(suffix) = var.strip_prefix(&key)
                && (suffix.is_empty() || suffix.starts_with('('))
            {
                vars.insert(format!("{local}{suffix}"), value.clone());
            }
        }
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

    fn walk(&mut self, calls: &[Call<'_>], scope: Scope<'_>, vars: &mut Vars) {
        let definitions = scope.from.is_empty();
        for call in calls {
            let w = &call.words;
            for word in w {
                self.walk(&word.subs, scope, vars);
            }
            let name = arg(w, 0).map(normalized).unwrap_or_default();
            let line = call.code.at.line;
            let namespace = name == "namespace" && arg(w, 1) == Some("eval");
            let class = name == "oo::class" && arg(w, 1) == Some("create");
            if namespace || class {
                let symbol = arg(w, 2).or_else(|| {
                    match self
                        .var(scope, vars, w.get(2)?.var?)
                        .filter(|_| namespace)?
                    {
                        Value::Prefix((ns, None), _) => Some(ns.as_str()),
                        _ => None,
                    }
                });
                if let Some(symbol) = symbol {
                    let symbol = qualified(scope.ns, symbol);
                    if class && definitions {
                        self.classes.insert(symbol.clone());
                    }
                    let nested = Scope {
                        ns: if namespace { &symbol } else { scope.ns },
                        class: class.then_some(symbol.as_str()),
                        local: false,
                        ..scope
                    };
                    if let Some(body) = w.get(3) {
                        if let Some(body) = literal_body(body) {
                            self.walk(&body.script(), nested, &mut Vars::new());
                        } else if namespace && definitions && body.quoted {
                            for call in body.text.script() {
                                if arg(&call.words, 0).map(normalized) == Some("namespace") {
                                    self.namespace(&symbol, &call.words);
                                }
                            }
                        }
                    }
                }
                continue;
            }
            let (symbol, body) = match (name, scope.class, scope.local) {
                ("proc", _, _) => (arg(w, 1), 3),
                ("method", Some(_), false) => (arg(w, 1), 3),
                ("constructor", Some(_), false) => (Some("constructor"), 2),
                ("destructor", Some(_), false) => (Some("destructor"), 1),
                _ => (None, 0),
            };
            if let Some(symbol) = symbol
                && let Some(body) = w.get(body).and_then(literal_body)
            {
                let proc = name == "proc";
                let ns = if proc {
                    scope.ns
                } else {
                    scope.class.unwrap_or_default()
                };
                let name = qualified(ns, symbol);
                let mut nested = Scope {
                    ns: if proc { split_name(&name).0 } else { scope.ns },
                    class: scope.class.filter(|_| !proc),
                    local: true,
                    ..scope
                };
                let id;
                if definitions {
                    id = self.define(&name, scope.file, call.code, call.comment);
                    self.export.procs.insert(name.clone(), id);
                } else if let Some(target) = self.export.procs.get(&name) {
                    id = target.clone();
                    nested.from = &id;
                }
                self.walk(&body.script(), nested, &mut Vars::new());
                continue;
            }
            if definitions && name == "namespace" && !scope.local {
                self.namespace(scope.ns, w);
            }
            match (name, &w[1..]) {
                ("set", [key, word]) if let Some(var) = key.literal() => {
                    let value = self.value(scope, vars, word);
                    self.assign_var(scope, vars, var, value, definitions);
                }
                ("unset", args) => {
                    for var in args.iter().filter_map(Word::literal) {
                        self.assign_var(scope, vars, var, None, definitions);
                    }
                }
                ("global", args) if scope.local && !definitions => {
                    for var in args.iter().filter_map(Word::literal) {
                        self.seed_var("", vars, var);
                    }
                }
                ("variable", args) => {
                    for pair in args.chunks(2) {
                        let Some(var) = arg(pair, 0) else { continue };
                        if let Some(word) = pair.get(1) {
                            let key = if scope.local { split_name(var).1 } else { var };
                            let value = self.value(scope, vars, word);
                            self.assign_var(scope, vars, key, value, definitions);
                        } else if scope.local && !definitions {
                            self.seed_var(scope.ns, vars, var);
                        }
                    }
                }
                _ => {}
            }
            if !definitions {
                let i = eval_index(name, w);
                let kind = scope.kind.unwrap_or(EdgeKind::Call);
                let dynamic = w
                    .get(i)
                    .and_then(|word| self.var(scope, vars, word.var?)?.target(arg(w, i + 1)));
                if let Some((target, ns)) = dynamic {
                    let scope = Scope {
                        ns: ns.as_deref().unwrap_or(scope.ns),
                        ..scope
                    };
                    self.record(scope, target, line, scope.kind.unwrap_or(EdgeKind::Dyn));
                } else if let ("my", Some(class), Some(method)) = (name, scope.class, arg(w, 1)) {
                    self.record(scope, (format!("::{class}::{method}"), None), line, kind);
                } else if let Some(target) = invocation(w) {
                    self.record(scope, target, line, kind);
                }
                if name == "source"
                    && let Some(to) = self.source(scope.file, &w[w.len() - 1])
                {
                    self.edge(scope.from, &to, kind);
                }
                if name == "after" && w.len() >= 3 && !matches!(arg(w, 1), Some("cancel" | "info"))
                {
                    self.after(scope, &w[2], vars);
                }
                if let Some(site) = registration(name, w) {
                    self.ui(scope, site, vars);
                }
            }
            let mut subs = Vec::new();
            let scripts = bodies(name, w, &mut subs);
            self.walk(&subs, scope, vars);
            for body in scripts {
                let mut local = vars.clone();
                self.walk(&body.script(), scope, &mut local);
                vars.retain(|name, value| local.get(name) == Some(value));
            }
        }
    }

    fn assign_var(
        &mut self,
        scope: Scope<'_>,
        vars: &mut Vars,
        var: &str,
        value: Option<Value>,
        definitions: bool,
    ) {
        if definitions && !scope.local {
            let full = qualified(scope.ns, var);
            self.ns_vars.remove(&full);
            if let Some(value) = &value {
                self.ns_vars.insert(full, value.clone());
            }
        }
        vars.remove(var);
        if let Some(value) = value {
            vars.insert(var.into(), value);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs_match_paths() {
        assert!(matches_glob("tests/**/*.tcl", "tests/smoke.tcl"));
        assert!(matches_glob("tests/**/*.tcl", "tests/a/b/smoke.tcl"));
        assert!(matches_glob("**/*.test", "x/y.test"));
        assert!(matches_glob("t?st/*.tcl", "test/a.tcl"));
        assert!(!matches_glob("tests/*.tcl", "tests/a/smoke.tcl"));
        assert!(!matches_glob("tests/**/*.tcl", "scripts/app.tcl"));
    }

    #[test]
    fn test_scripts_keep_their_commands_out_of_the_graph() {
        let files = Scripts::from([
            (
                "scripts/app.tcl".to_owned(),
                "proc run {} { store read }\n".to_owned(),
            ),
            (
                "tests/smoke.tcl".to_owned(),
                "proc helper {} { engine_step }\n\
                 if {[ready]} { store read }\n\
                 foreach x {1 2} { store write; store read }\n\
                 test t-1 {desc} -setup { boot } -body { run } -result ok\n\
                 test t-2 {desc} { legacy } ok\n"
                    .to_owned(),
            ),
        ]);
        let graph = extract(&files, &["tests/**/*.tcl".to_owned()]);
        assert!(
            graph
                .functions
                .values()
                .all(|f| f.file == "scripts/app.tcl")
        );
        assert!(!graph.export.scripts.contains_key("tests/smoke.tcl"));
        let [script] = graph.export.test_scripts.as_slice() else {
            panic!("one test script");
        };
        assert_eq!(
            (&*script.file, &*script.name),
            ("tests/smoke.tcl", "tests/smoke")
        );
        let commands: Vec<_> = script
            .commands
            .iter()
            .map(|(name, arg)| format!("{name} {}", arg.as_deref().unwrap_or("")))
            .collect();
        assert_eq!(
            commands,
            [
                "engine_step ",
                "ready ",
                "store read",
                "store write",
                "boot ",
                "run ",
                "legacy "
            ]
        );
    }
}
