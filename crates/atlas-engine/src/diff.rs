//! Two snapshots compared: changed functions and edges, the commands
//! the change reaches, the tests to run, and the PR verdict. Results are plain data; the viewer and
//! the CLI turn them into sentences.

use crate::graph::{Graph, Node, Reach};
use crate::view::View;
use atlas_model::schema::{Atlas, Command, Coupling, Edge, EdgeKind, Function, Test};
use atlas_model::{History, Snapshot};
use indexmap::IndexMap;
use regex::Regex;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ImpactKind {
    /// A command added in the compared range
    New,
    /// Reaches a changed function without crossing a channel, spawn or network boundary
    Dir,
    /// Reaches it across at least one indirect boundary
    Ind,
    /// Reaches only a function that shares data with a changed one (a coupling group)
    Data,
}

impl ImpactKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Dir => "dir",
            Self::Ind => "ind",
            Self::Data => "data",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Impact<'a> {
    pub command: String,
    pub kind: ImpactKind,
    pub d: u32,
    pub ind: u32,
    /// The changed (or coupled) function the command reaches
    pub via: String,
    pub path: Vec<String>,
    /// The edges along `path`, one fewer than its functions
    pub edges: Vec<&'a Edge>,
    pub group: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Reason {
    /// The test was added in the compared range
    New,
    /// An entry function reaches a changed function in `d` steps
    Call { function: String, d: u32 },
    /// An entry function reaches an unchanged member of a coupling group that changed
    Data { group: String, function: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct SelectedTest {
    /// Position in the atlas's `tests`
    pub index: usize,
    pub name: String,
    pub reason: Reason,
}

/// A test the comparison does not select.
#[derive(Debug, Clone, PartialEq)]
pub struct SkippedTest {
    /// Position in the atlas's `tests`
    pub index: usize,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleId {
    Deps,
    Coupling,
    Hub,
    Dyn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleLevel {
    Full,
    Widen,
    Info,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Evidence {
    Deps {
        paths: Vec<String>,
    },
    Coupling {
        groups: Vec<String>,
    },
    Hub {
        functions: Vec<String>,
        crates: Vec<String>,
    },
    Dyn,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rule {
    pub id: RuleId,
    pub level: RuleLevel,
    pub hit: bool,
    pub evidence: Evidence,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Run the selected tests
    Select,
    /// Run the selected tests plus what a rule adds
    Widen,
    /// Run everything
    Full,
}

impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Select => "select",
            Self::Widen => "widen",
            Self::Full => "full",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChangedFile {
    pub path: String,
    pub add: u64,
    pub del: u64,
    pub sha: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Diff<'a> {
    pub base: usize,
    pub head: usize,
    pub base_sha: String,
    pub head_sha: String,
    pub added: Vec<String>,
    pub modified: Vec<String>,
    pub removed: Vec<String>,
    /// `from>to:kind`
    pub edges_added: Vec<String>,
    pub edges_removed: Vec<String>,
    pub commands_added: Vec<String>,
    pub files: Vec<ChangedFile>,
    pub impact: Vec<Impact<'a>>,
    pub tests: Vec<SelectedTest>,
    pub skipped: Vec<SkippedTest>,
    pub rules: Vec<Rule>,
    pub verdict: Verdict,
    /// Crates of changed hub functions, for `rdeps(...)` when the verdict widens
    pub hub_crates: Vec<String>,
}

/// How a function changed between two snapshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Added,
    Modified,
    Removed,
}

impl Change {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Added => "add",
            Self::Modified => "mod",
            Self::Removed => "del",
        }
    }
}

use Change::{Added as Add, Modified as Mod, Removed as Del};

/// Changed functions in comparison order: added and modified ones in head order, then removed
/// ones in base order.
pub fn changes<'a>(b: &Snapshot<'a>, h: &Snapshot<'a>) -> IndexMap<&'a str, Change> {
    let mut status = IndexMap::new();
    for (&id, f) in &h.functions {
        match b.functions.get(id) {
            None => {
                status.insert(id, Add);
            }
            Some(old) if old.hash != f.hash => {
                status.insert(id, Mod);
            }
            Some(_) => {}
        }
    }
    for &id in b.functions.keys() {
        if !h.functions.contains_key(id) {
            status.insert(id, Del);
        }
    }
    status
}

fn pairs<'a>(s: &Snapshot<'a>) -> HashSet<(&'a str, &'a str)> {
    s.edges
        .iter()
        .flat_map(|(&a, es)| es.iter().map(move |e| (a, e.to.as_str())))
        .collect()
}

fn addr(e: &Edge) -> usize {
    std::ptr::from_ref(e) as usize
}

/// The head snapshot with what the comparison removed put back and marked, as the viewer shows a
/// comparison (`U` in the viewer): removed functions go to the end in base order, removed edges to
/// the end of their source's list. Shortest paths do not take removed edges.
pub struct Merged<'a> {
    pub view: View<'a>,
    pub changes: IndexMap<&'a str, Change>,
    /// The base version of each modified function
    pub previous: HashMap<&'a str, &'a Function>,
    edges_added: HashSet<usize>,
    edges_removed: HashSet<usize>,
    pub commands_added: HashSet<&'a str>,
}

impl<'a> Merged<'a> {
    pub fn new(b: &Snapshot<'a>, h: &Snapshot<'a>) -> Self {
        let changes = changes(b, h);
        let mut s = h.clone();
        let mut previous = HashMap::new();
        for (&id, &c) in &changes {
            match c {
                Del => {
                    s.functions.insert(id, b.functions[id]);
                }
                Mod => {
                    previous.insert(id, b.functions[id]);
                }
                Add => {}
            }
        }
        let (bp, hp) = (pairs(b), pairs(h));
        let edges_added = h
            .edges
            .iter()
            .flat_map(|(&a, es)| {
                es.iter()
                    .filter(|e| !bp.contains(&(a, e.to.as_str())))
                    .map(|&e| addr(e))
                    .collect::<Vec<_>>()
            })
            .collect();
        let mut edges_removed = HashSet::new();
        for (&a, es) in &b.edges {
            for &e in es {
                if !hp.contains(&(a, e.to.as_str())) {
                    s.edges.entry(a).or_default().push(e);
                    edges_removed.insert(addr(e));
                }
            }
        }
        let base_cmds: HashSet<&str> = b.commands.iter().map(|c| c.id.as_str()).collect();
        let commands_added = h
            .commands
            .iter()
            .map(|c| c.id.as_str())
            .filter(|id| !base_cmds.contains(id))
            .collect();
        let view = View::with_hidden(s, |e| edges_removed.contains(&addr(e)));
        Self {
            view,
            changes,
            previous,
            edges_added,
            edges_removed,
            commands_added,
        }
    }

    /// "add" or "del" for an edge of the merged snapshot, None when both snapshots have it.
    pub fn edge_mark(&self, e: &Edge) -> Option<&'static str> {
        if self.edges_removed.contains(&addr(e)) {
            Some("del")
        } else if self.edges_added.contains(&addr(e)) {
            Some("add")
        } else {
            None
        }
    }
}

struct TestDef<'a> {
    test: &'a Test,
    since: usize,
}

/// One atlas, ready to compare any two of its snapshots.
pub struct Engine<'a> {
    atlas: &'a Atlas,
    history: History<'a>,
    crate_names: HashMap<&'a str, &'a str>,
    tests: Vec<TestDef<'a>>,
    full_run: Vec<Regex>,
}

/// (steps, indirect crossings) at which `r` reached function `id`.
fn reached(g: &Graph<'_>, r: &Reach<'_>, id: &str) -> Option<(u32, u32)> {
    g.node(id).and_then(|n| r.get(n)).map(|s| (s.d, s.ind))
}

/// `items.iter().filter_map(f)` in order, split over the machine's cores. Each command's impact
/// needs one or two full searches, so a 300-command workspace is worth spreading out.
fn par_map<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> Option<R> + Sync) -> Vec<R> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    if threads < 2 || items.len() < 16 {
        return items.iter().filter_map(&f).collect();
    }
    let chunk = items.len().div_ceil(threads);
    std::thread::scope(|s| {
        let parts: Vec<_> = items
            .chunks(chunk)
            .map(|part| s.spawn(|| part.iter().filter_map(&f).collect::<Vec<R>>()))
            .collect();
        parts
            .into_iter()
            .flat_map(|p| p.join().expect("impact worker"))
            .collect()
    })
}

fn edge_key(from: &str, to: &str, kind: EdgeKind) -> String {
    format!("{from}>{to}:{}", kind.as_str())
}

impl<'a> Engine<'a> {
    /// Fails only when a `policy.fullRunPaths` pattern does not compile, which validation reports
    /// as `policy_regex_invalid`.
    pub fn new(atlas: &'a Atlas) -> Result<Self, regex::Error> {
        let history = History::new(atlas);
        let sha_idx: HashMap<&str, usize> =
            (0..history.len()).map(|i| (history.sha(i), i)).collect();
        let tests = atlas
            .tests
            .iter()
            .flatten()
            .map(|t| TestDef {
                test: t,
                since: t
                    .since
                    .as_deref()
                    .and_then(|s| sha_idx.get(s).copied())
                    .unwrap_or(0),
            })
            .collect();
        let full_run = atlas
            .policy
            .iter()
            .flat_map(|p| &p.full_run_paths)
            .map(|s| Regex::new(s))
            .collect::<Result<_, _>>()?;
        let crate_names = atlas
            .crates
            .iter()
            .map(|c| (c.id.as_str(), c.name.as_str()))
            .collect();
        Ok(Self {
            atlas,
            history,
            crate_names,
            tests,
            full_run,
        })
    }

    pub fn atlas(&self) -> &'a Atlas {
        self.atlas
    }

    pub fn history(&self) -> &History<'a> {
        &self.history
    }

    /// Index of a commit sha (0 is the base commit).
    pub fn index_of(&self, sha: &str) -> Option<usize> {
        (0..self.history.len()).find(|&i| self.history.sha(i) == sha)
    }

    fn couplings(&self) -> &'a [Coupling] {
        self.atlas.couplings.as_deref().unwrap_or_default()
    }

    /// Compares snapshot `base` with snapshot `head` (`base <= head < history().len()`).
    pub fn diff(&self, base: usize, head: usize) -> Diff<'a> {
        assert!(
            base <= head && head < self.history.len(),
            "diff {base}..{head} of {}",
            self.history.len()
        );
        self.diff_snapshots(base, head).0
    }

    /// `diff` plus the two snapshots it compared, for callers that show names or labels.
    pub fn diff_snapshots(
        &self,
        base: usize,
        head: usize,
    ) -> (Diff<'a>, Snapshot<'a>, Snapshot<'a>) {
        assert!(
            base <= head && head < self.history.len(),
            "diff {base}..{head} of {}",
            self.history.len()
        );
        let b = self.history.snapshot(base);
        let mut h = b.clone();
        for c in &self.atlas.commits()[base..head] {
            h.apply(c);
        }
        let d = self.compare(base, head, &b, &h);
        (d, b, h)
    }

    fn compare(&self, bi: usize, hi: usize, b: &Snapshot<'a>, h: &Snapshot<'a>) -> Diff<'a> {
        let (gb, gh) = (Graph::new(b), Graph::new(h));
        let status = changes(b, h);
        let ids_with = |s: Change| {
            status
                .iter()
                .filter(|&(_, &v)| v == s)
                .map(|(k, _)| k.to_string())
                .collect::<Vec<_>>()
        };
        let (added, modified, removed) = (ids_with(Add), ids_with(Mod), ids_with(Del));
        let changed: Vec<&str> = status
            .iter()
            .filter(|&(_, &v)| v != Del)
            .map(|(k, _)| *k)
            .collect();
        let gone: Vec<&str> = status
            .iter()
            .filter(|&(_, &v)| v == Del)
            .map(|(k, _)| *k)
            .collect();

        let (b_edges, h_edges) = (pairs(b), pairs(h));
        let mut edges_added = Vec::new();
        for (&a, es) in &h.edges {
            for e in es {
                if !b_edges.contains(&(a, e.to.as_str())) {
                    edges_added.push(edge_key(a, &e.to, e.kind));
                }
            }
        }
        // removed edges are listed where the viewer appends them: under their source in head order
        let mut removed_by_source: IndexMap<&str, Vec<String>> =
            h.edges.keys().map(|&k| (k, Vec::new())).collect();
        for (&a, es) in &b.edges {
            for e in es {
                if !h_edges.contains(&(a, e.to.as_str())) {
                    removed_by_source
                        .entry(a)
                        .or_default()
                        .push(edge_key(a, &e.to, e.kind));
                }
            }
        }
        let edges_removed: Vec<String> = removed_by_source.into_values().flatten().collect();

        let base_cmds: HashSet<&str> = b.commands.iter().map(|c| c.id.as_str()).collect();
        let commands_added: Vec<String> = h
            .commands
            .iter()
            .filter(|c| !base_cmds.contains(c.id.as_str()))
            .map(|c| c.id.clone())
            .collect();
        let mut files = Vec::new();
        for k in bi + 1..=hi {
            let commit = &self.atlas.commits()[k - 1];
            for f in commit.files.iter().flatten() {
                files.push(ChangedFile {
                    path: f.path.clone(),
                    add: f.add,
                    del: f.del,
                    sha: commit.sha.clone(),
                });
            }
        }
        let groups: Vec<&Coupling> = self
            .couplings()
            .iter()
            .filter(|g| {
                g.functions
                    .iter()
                    .any(|id| status.contains_key(id.as_str()))
            })
            .collect();

        // impact: the nearest changed function each command reaches
        let one = |&c: &&'a Command| -> Option<Impact<'a>> {
            let sp = gh.node(&c.root).map(|n| gh.bfs(n));
            let mut best: Option<Impact> = None;
            let consider = |best: &mut Option<Impact<'a>>,
                            g: &Graph<'a>,
                            r: Option<&Reach<'a>>,
                            id: &str,
                            kind: Option<ImpactKind>| {
                let Some(r) = r else { return };
                let Some((d, ind)) = reached(g, r, id) else {
                    return;
                };
                if best
                    .as_ref()
                    .is_none_or(|x| d < x.d || (d == x.d && ind < x.ind))
                {
                    let (nodes, edges) = r.chain(g.node(id).expect("reached"));
                    *best = Some(Impact {
                        command: c.id.clone(),
                        kind: kind.unwrap_or(if ind > 0 {
                            ImpactKind::Ind
                        } else {
                            ImpactKind::Dir
                        }),
                        d,
                        ind,
                        via: id.to_string(),
                        path: nodes.into_iter().map(|n| g.id(n).to_string()).collect(),
                        edges,
                        group: None,
                    });
                }
            };
            for id in &changed {
                consider(&mut best, &gh, sp.as_ref(), id, None);
            }
            if !gone.is_empty() && base_cmds.contains(c.id.as_str()) {
                let spb = gb.node(&c.root).map(|n| gb.bfs(n));
                for id in &gone {
                    consider(&mut best, &gb, spb.as_ref(), id, None);
                }
            }
            if commands_added.contains(&c.id) {
                best = Some(Impact {
                    command: c.id.clone(),
                    kind: ImpactKind::New,
                    d: 1,
                    ind: 0,
                    via: c.root.clone(),
                    path: vec![c.root.clone()],
                    edges: Vec::new(),
                    group: None,
                });
            }
            if best.is_none() {
                for g in &groups {
                    let hit = g
                        .functions
                        .iter()
                        .find(|id| sp.as_ref().is_some_and(|r| reached(&gh, r, id).is_some()));
                    if let Some(hit) = hit {
                        consider(&mut best, &gh, sp.as_ref(), hit, Some(ImpactKind::Data));
                        if let Some(x) = best.as_mut() {
                            x.group = Some(g.id.clone());
                        }
                        break;
                    }
                }
            }
            best
        };
        let mut impact: Vec<Impact<'a>> = par_map(&h.commands, one);
        impact.sort_by(|a, b| a.kind.cmp(&b.kind).then(a.d.cmp(&b.d)));

        // tests whose entry functions reach the change. One search against the edges from every
        // changed function gives each entry its nearest change (first in change order on ties),
        // the same answer as a search from each entry.
        let (mut tests, mut skipped) = (Vec::new(), Vec::new());
        let entries = |t: &'a Test| {
            t.entry
                .iter()
                .flatten()
                .filter(|en| h.functions.contains_key(en.as_str()))
                .filter_map(|en| gh.node(en))
        };
        let changed_nodes: Vec<(Node, &str)> = changed
            .iter()
            .filter_map(|id| gh.node(id).map(|n| (n, *id)))
            .collect();
        let near = gh.nearest(&changed_nodes.iter().map(|&(n, _)| n).collect::<Vec<_>>());
        // unchanged coupled functions, with every node that reaches each
        let mut reaching: HashMap<&str, Vec<bool>> = HashMap::new();
        for g in &groups {
            for id in &g.functions {
                if !status.contains_key(id.as_str())
                    && !reaching.contains_key(id.as_str())
                    && let Some(n) = gh.node(id)
                {
                    reaching.insert(id.as_str(), gh.reaches(n));
                }
            }
        }
        for (index, t) in self.tests.iter().enumerate() {
            if t.since > hi {
                continue;
            }
            let reason = if t.since > bi {
                Some(Reason::New)
            } else {
                let mut best: Option<(&str, u32)> = None;
                for en in entries(t.test) {
                    let hops = near.hops[en as usize];
                    if hops != u32::MAX && best.is_none_or(|(_, bd)| hops + 1 < bd) {
                        best = Some((changed_nodes[near.first[en as usize] as usize].1, hops + 1));
                    }
                }
                match best {
                    Some((id, d)) => Some(Reason::Call {
                        function: id.to_string(),
                        d,
                    }),
                    None => groups.iter().find_map(|g| {
                        entries(t.test).find_map(|en| {
                            g.functions
                                .iter()
                                .find(|id| {
                                    reaching.get(id.as_str()).is_some_and(|r| r[en as usize])
                                })
                                .map(|hit| Reason::Data {
                                    group: g.id.clone(),
                                    function: hit.clone(),
                                })
                        })
                    }),
                }
            };
            match reason {
                Some(reason) => tests.push(SelectedTest {
                    index,
                    name: t.test.name.clone(),
                    reason,
                }),
                None => skipped.push(SkippedTest {
                    index,
                    name: t.test.name.clone(),
                }),
            }
        }

        // rules and verdict
        let deps: Vec<String> = files
            .iter()
            .filter(|f| self.full_run.iter().any(|r| r.is_match(&f.path)))
            .map(|f| f.path.clone())
            .collect();
        let changed_fn = |id: &str| h.functions.get(id).or_else(|| b.functions.get(id));
        let hubs: Vec<String> = status
            .keys()
            .filter(|id| changed_fn(id).is_some_and(|f| f.hub.is_some()))
            .map(|id| id.to_string())
            .collect();
        let mut hub_crates: Vec<String> = Vec::new();
        for id in &hubs {
            let krate = changed_fn(id).map(|f| f.krate.as_str()).unwrap_or_default();
            let name = self
                .crate_names
                .get(krate)
                .copied()
                .unwrap_or(krate)
                .to_string();
            if !hub_crates.contains(&name) {
                hub_crates.push(name);
            }
        }
        let dyn_path = impact
            .iter()
            .any(|x| x.edges.iter().any(|e| e.kind == EdgeKind::Dyn));
        let rules = vec![
            Rule {
                id: RuleId::Deps,
                level: RuleLevel::Full,
                hit: !deps.is_empty(),
                evidence: Evidence::Deps { paths: deps },
            },
            Rule {
                id: RuleId::Coupling,
                level: RuleLevel::Widen,
                hit: !groups.is_empty(),
                evidence: Evidence::Coupling {
                    groups: groups.iter().map(|g| g.id.clone()).collect(),
                },
            },
            Rule {
                id: RuleId::Hub,
                level: RuleLevel::Widen,
                hit: !hubs.is_empty(),
                evidence: Evidence::Hub {
                    functions: hubs,
                    crates: hub_crates.clone(),
                },
            },
            Rule {
                id: RuleId::Dyn,
                level: RuleLevel::Info,
                hit: dyn_path,
                evidence: Evidence::Dyn,
            },
        ];
        let any = |level| rules.iter().any(|r| r.hit && r.level == level);
        let verdict = if any(RuleLevel::Full) {
            Verdict::Full
        } else if any(RuleLevel::Widen) {
            Verdict::Widen
        } else {
            Verdict::Select
        };
        Diff {
            base: bi,
            head: hi,
            base_sha: self.history.sha(bi).to_string(),
            head_sha: self.history.sha(hi).to_string(),
            added,
            modified,
            removed,
            edges_added,
            edges_removed,
            commands_added,
            files,
            impact,
            tests,
            skipped,
            rules,
            verdict,
            hub_crates,
        }
    }
}

impl Diff<'_> {
    /// The nextest command for this verdict, as the viewer shows it.
    pub fn nextest(&self) -> String {
        if self.verdict == Verdict::Full {
            return "cargo nextest run --workspace".into();
        }
        let mut parts: Vec<String> = Vec::new();
        if self.verdict == Verdict::Widen {
            parts.extend(self.hub_crates.iter().map(|c| format!("rdeps({c})")));
        }
        parts.extend(self.tests.iter().map(|t| format!("test(={})", t.name)));
        if parts.is_empty() {
            return "# 선택된 테스트 없음".into();
        }
        format!("cargo nextest run -E '{}'", parts.join(" |\n  "))
    }
}
