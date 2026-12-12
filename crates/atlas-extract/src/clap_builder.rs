//! The clap builder adapter (docs/BUILD-GUIDE.md 2.2): the commands defined with
//! `Command::new("a").subcommand(Command::new("b"))` and the dispatch that picks them
//! (`matches.subcommand()` arms `Some(("b", m))`, `if let Some(m) = matches.subcommand_matches("b")`)
//! are read apart and matched by name, so that every subcommand gets the names of all the steps
//! above it. Which function handles an arm is picked in adapters.rs.
use crate::Ctx;
use crate::adapters::bin_of;
use crate::index::Pos;
use crate::syntax::{Arm, BuilderSub, Syntax};
use std::collections::{HashMap, HashSet};

/// A subcommand a builder dispatch picks, with its whole name.
pub(crate) struct Pick<'s> {
    pub doc: usize,
    pub arm: &'s Arm,
    /// the top command's name (the binary's when it has no literal name), then the subcommands
    pub words: Vec<String>,
    pub desc: Option<String>,
    /// the defined command it names, when the definition is found
    pub node: Option<usize>,
}

pub(crate) struct Found<'s> {
    pub picks: Vec<Pick<'s>>,
    /// (document, arm start) of every `match` arm of a builder dispatch, for the derive adapter to
    /// leave alone
    pub arms: HashSet<(usize, Pos)>,
}

/// Paths from a top command down to one command are capped (a command reused under many parents).
const PATHS_MAX: usize = 64;
/// How deep commands and dispatches are followed (a cycle stops here).
const DEPTH_MAX: usize = 16;

/// `m.subcommand()`, `m.subcommand_name()`, `m.subcommand().unwrap()`, `….expect("…")`
fn dispatch_scrutinee(s: &str) -> bool {
    let s = s.trim().trim_end_matches('?');
    ["subcommand()", "subcommand_name()"].iter().any(|m| {
        let Some(k) = s.rfind(&format!(".{m}")) else {
            return false;
        };
        let rest = &s[k + 1 + m.len()..];
        rest.is_empty()
            || rest == ".unwrap()"
            || (rest.starts_with(".expect(") && rest.ends_with(')'))
    })
}

/// A defined command (`Command::new("name")`).
struct Node<'s> {
    doc: usize,
    name: Option<&'s str>,
    about: Option<&'s str>,
    children: Vec<usize>,
    parents: Vec<usize>,
}

/// An arm of a builder dispatch.
struct Disp<'s> {
    doc: usize,
    arm: &'s Arm,
    name: &'s str,
}

/// The defined commands, each with the commands it adds (`.subcommand(…)`, written there or
/// returned by a function it calls) and the ones that add it.
fn commands<'s>(ctx: &'s Ctx) -> Vec<Node<'s>> {
    let docs = ctx.ix.documents.len();
    let syntax = |doc: usize| ctx.syntax[doc].as_ref();
    let mut nodes: Vec<Node> = Vec::new();
    let mut key: HashMap<(usize, Pos), usize> = HashMap::new();
    let mut added_here: HashSet<(usize, Pos)> = HashSet::new();
    for doc in 0..docs {
        let Some(syn) = syntax(doc) else {
            continue;
        };
        for b in &syn.builders {
            key.insert((doc, b.at), nodes.len());
            nodes.push(Node {
                doc,
                name: b.name.as_deref(),
                about: b.about.as_deref(),
                children: Vec::new(),
                parents: Vec::new(),
            });
            for s in &b.subs {
                if let BuilderSub::Here(at) = s {
                    added_here.insert((doc, *at));
                }
            }
        }
    }
    // what a function returns: the commands built in it that no other command of it adds
    let returned = |i: usize| -> Vec<usize> {
        let (d, r) = (ctx.doc_of(i), ctx.range(i));
        syntax(d).map_or_else(Vec::new, |syn| {
            syn.builders
                .iter()
                .filter(|b| r.contains(b.at) && !added_here.contains(&(d, b.at)))
                .map(|b| key[&(d, b.at)])
                .collect()
        })
    };
    let mut edges: Vec<(usize, usize)> = Vec::new();
    for doc in 0..docs {
        let Some(syn) = syntax(doc) else {
            continue;
        };
        for b in &syn.builders {
            let p = key[&(doc, b.at)];
            for s in &b.subs {
                let cs = match s {
                    BuilderSub::Here(at) => key.get(&(doc, *at)).copied().into_iter().collect(),
                    BuilderSub::Call(at) => ctx
                        .symbol_at(doc, *at)
                        .and_then(|sym| ctx.resolve(sym, doc, *at))
                        .map_or_else(Vec::new, returned),
                };
                edges.extend(cs.into_iter().filter(|&c| c != p).map(|c| (p, c)));
            }
        }
    }
    for (p, c) in edges {
        if !nodes[p].children.contains(&c) {
            nodes[p].children.push(c);
            nodes[c].parents.push(p);
        }
    }
    nodes
}

/// Every name from the top of a command line down to the defined command `n`.
fn def_paths(ctx: &Ctx, nodes: &[Node], n: usize, depth: usize) -> Vec<Vec<String>> {
    let node = &nodes[n];
    if node.parents.is_empty() {
        let top = node.name.map_or_else(
            || bin_of(ctx, &ctx.ix.documents[node.doc].path),
            str::to_string,
        );
        return vec![vec![top]];
    }
    let Some(name) = node.name.filter(|_| depth < DEPTH_MAX) else {
        return Vec::new();
    };
    let mut out: Vec<Vec<String>> = Vec::new();
    for &p in &node.parents {
        for mut path in def_paths(ctx, nodes, p, depth + 1) {
            path.push(name.to_string());
            if out.len() < PATHS_MAX && !out.contains(&path) {
                out.push(path);
            }
        }
    }
    out
}

/// Which of a document's `match`es are on a subcommand: one on `m.subcommand()`, or on what its
/// `Some(s)` arm bound (`Some(s) => match s { ("show", c) => … }`), per arm.
fn dispatch_arms(syn: &Syntax) -> Vec<bool> {
    let mut on: Vec<bool> = syn
        .arms
        .iter()
        .map(|a| dispatch_scrutinee(&a.scrutinee))
        .collect();
    loop {
        let mut more = false;
        for (k, a) in syn.arms.iter().enumerate() {
            let s = a.scrutinee.trim().trim_start_matches(['&', '*']);
            if on[k] || s.is_empty() || !s.chars().all(|c| c.is_alphanumeric() || c == '_') {
                continue;
            }
            if syn.arms.iter().enumerate().any(|(j, o)| {
                on[j]
                    && o.pat_str.is_none()
                    && o.body.contains(a.match_at)
                    && o.binds.iter().any(|b| b == s)
            }) {
                on[k] = true;
                more = true;
            }
        }
        if !more {
            break;
        }
    }
    on
}

/// The arms of every builder dispatch (for the derive adapter to leave alone), and those that
/// pick a subcommand by name outside test code.
fn dispatches<'s>(ctx: &'s Ctx) -> (HashSet<(usize, Pos)>, Vec<Disp<'s>>) {
    let mut arms: HashSet<(usize, Pos)> = HashSet::new();
    let mut disp: Vec<Disp> = Vec::new();
    for doc in 0..ctx.ix.documents.len() {
        let Some(syn) = ctx.syntax[doc].as_ref() else {
            continue;
        };
        let on = dispatch_arms(syn);
        // matches in test code check what the parser gives; they run nothing
        let test = |a: &Arm| {
            ctx.enclosing(doc, a.range.start)
                .is_some_and(|i| !ctx.is_graph(i))
        };
        for (a, _) in syn.arms.iter().zip(&on).filter(|(_, on)| **on) {
            arms.insert((doc, a.range.start));
            if let Some(name) = a.pat_str.as_deref()
                && !test(a)
            {
                disp.push(Disp { doc, arm: a, name });
            }
        }
        for a in &syn.sub_ifs {
            if let Some(name) = a.pat_str.as_deref()
                && !test(a)
            {
                disp.push(Disp { doc, arm: a, name });
            }
        }
    }
    (arms, disp)
}

/// Which arms each dispatch arm hangs under: the arm around it, or else the arms that call the
/// function it is in (`Some(("db", m)) => db::run(m)`).
fn hang(ctx: &Ctx, disp: &[Disp]) -> Vec<Vec<usize>> {
    let n = disp.len();
    let mut parents: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (k, d) in disp.iter().enumerate() {
        let around = disp
            .iter()
            .enumerate()
            .filter(|(j, o)| *j != k && o.doc == d.doc && o.arm.body.contains(d.arm.range.start))
            .max_by_key(|(_, o)| o.arm.body.start);
        if let Some((j, _)) = around {
            parents[k].push(j);
        }
    }
    let holds: Vec<bool> = (0..n)
        .map(|j| parents.iter().any(|p| p.contains(&j)))
        .collect();
    let calls: Vec<Vec<usize>> = disp
        .iter()
        .enumerate()
        .map(|(j, o)| {
            if holds[j] {
                return Vec::new();
            }
            ctx.functions_in(o.doc, o.arm.body)
                .into_iter()
                .map(|(_, i)| i)
                .collect()
        })
        .collect();
    for (k, d) in disp.iter().enumerate() {
        if !parents[k].is_empty() {
            continue;
        }
        let Some(f) = ctx.enclosing(d.doc, d.arm.match_at) else {
            continue;
        };
        parents[k] = (0..n)
            .filter(|&j| {
                j != k
                    && calls[j].contains(&f)
                    && ctx.enclosing(disp[j].doc, disp[j].arm.match_at) != Some(f)
            })
            .collect();
    }
    parents
}

/// (the arm at the top of the dispatch, the names from there) for dispatch arm `k`.
fn disp_paths<'a>(
    disp: &[Disp<'a>],
    parents: &[Vec<usize>],
    k: usize,
    depth: usize,
) -> Vec<(usize, Vec<&'a str>)> {
    if parents[k].is_empty() {
        return vec![(k, vec![disp[k].name])];
    }
    if depth >= DEPTH_MAX {
        return Vec::new();
    }
    let mut out: Vec<(usize, Vec<&str>)> = Vec::new();
    for &p in &parents[k] {
        for (top, mut path) in disp_paths(disp, parents, p, depth + 1) {
            path.push(disp[k].name);
            if out.len() < PATHS_MAX && !out.contains(&(top, path.clone())) {
                out.push((top, path));
            }
        }
    }
    out
}

/// The defined commands the top arm's `match` is on: those with a subcommand named `first` and,
/// among them, the most of the names the `match` picks; a tie goes to the top arm's file.
fn matched_on(
    nodes: &[Node],
    by_child: &HashMap<&str, Vec<usize>>,
    disp: &[Disp],
    top: usize,
    first: &str,
) -> Vec<usize> {
    let t = &disp[top];
    let names: HashSet<&str> = disp
        .iter()
        .filter(|o| o.doc == t.doc && o.arm.match_at == t.arm.match_at)
        .map(|o| o.name)
        .collect();
    let mut on: Vec<usize> = Vec::new();
    let mut best = 0;
    for &p in by_child.get(first).into_iter().flatten() {
        let score = nodes[p]
            .children
            .iter()
            .filter(|&&c| nodes[c].name.is_some_and(|x| names.contains(x)))
            .count();
        if score > best {
            (best, on) = (score, vec![p]);
        } else if score == best && !on.contains(&p) {
            on.push(p);
        }
    }
    // a tie: the ones defined in the file of the top arm, when there are any
    if on.len() > 1 && on.iter().any(|&p| nodes[p].doc == t.doc) {
        on.retain(|&p| nodes[p].doc == t.doc);
    }
    on
}

fn matching_children(nodes: &[Node], p: usize, words: &[&str]) -> Vec<usize> {
    let mut cur = vec![p];
    for w in words {
        cur = cur
            .iter()
            .flat_map(|&c| nodes[c].children.iter().copied())
            .filter(|&c| nodes[c].name == Some(*w))
            .collect();
        cur.dedup();
    }

    cur
}

fn pick_defined<'s>(
    ctx: &Ctx,
    nodes: &[Node],
    d: &Disp<'s>,
    words: &[&str],
    on: Vec<usize>,
    picks: &mut Vec<Pick<'s>>,
) -> bool {
    let mut found = false;
    for p in on {
        for last in matching_children(nodes, p, words) {
            found = true;
            // a defined command with subcommands of its own is a group
            if !nodes[last].children.is_empty() {
                continue;
            }
            for mut full in def_paths(ctx, nodes, p, 0) {
                full.extend(words.iter().map(|w| w.to_string()));
                if picks
                    .iter()
                    .any(|q| q.node == Some(last) && q.words == full && std::ptr::eq(q.arm, d.arm))
                {
                    continue;
                }
                picks.push(Pick {
                    doc: d.doc,
                    arm: d.arm,
                    words: full,
                    desc: nodes[last].about.map(str::to_string),
                    node: Some(last),
                });
            }
        }
    }

    found
}

pub(crate) fn find<'s>(ctx: &'s Ctx, abouts: &HashMap<(String, String), String>) -> Found<'s> {
    // the defined commands and which adds which
    let nodes = commands(ctx);
    let mut by_child: HashMap<&str, Vec<usize>> = HashMap::new();
    for (p, n) in nodes.iter().enumerate() {
        for &c in &n.children {
            if let Some(name) = nodes[c].name {
                by_child.entry(name).or_default().push(p);
            }
        }
    }

    // the dispatch arms, and which hangs under which
    let (arms, disp) = dispatches(ctx);
    let parents = hang(ctx, &disp);
    // an arm that hands its subcommand on is a group, not a command
    let group: Vec<bool> = (0..disp.len())
        .map(|j| parents.iter().any(|p| p.contains(&j)))
        .collect();

    let mut picks: Vec<Pick> = Vec::new();
    for (k, d) in disp.iter().enumerate() {
        if group[k] {
            continue;
        }
        let file = &ctx.ix.documents[d.doc].path;
        for (top, words) in disp_paths(&disp, &parents, k, 0) {
            let on = matched_on(&nodes, &by_child, &disp, top, words[0]);
            if pick_defined(ctx, &nodes, d, &words, on, &mut picks) {
                continue;
            }
            // no definition found: the binary and the names the arms give
            let pkg = ctx
                .ws
                .package_of(file)
                .map(|p| p.name.clone())
                .unwrap_or_default();
            let mut full = vec![bin_of(ctx, file)];
            full.extend(words.iter().map(|w| w.to_string()));
            picks.push(Pick {
                doc: d.doc,
                arm: d.arm,
                words: full,
                desc: abouts.get(&(pkg, d.name.to_string())).cloned(),
                node: None,
            });
        }
    }
    Found { picks, arms }
}
