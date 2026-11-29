//! Two snapshots compared: changed functions and edges, the commands
//! the change reaches, the tests to run, and the PR verdict. Results are plain data; the viewer and
//! the CLI turn them into sentences.

use crate::graph::{Graph, Ids, Node, Toward};
use crate::view::View;
use atlas_model::fx::FxIndexMap;
use atlas_model::schema::{Atlas, Coupling, Edge, EdgeKind, Function, Test, TestDepKind};
use atlas_model::{History, Lang, Snapshot};
use regex::Regex;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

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
    /// A non-graph dependency (const/static, serde type, or test-only helper) changed
    Dep { id: String, kind: TestDepKind },
    /// An entry function reaches an unchanged member of a coupling group that changed
    Data { group: String, function: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct SelectedTest<'a> {
    pub record: &'a Test,
    /// Position in the latest list, or in the head snapshot for a historical test.
    pub index: usize,
    /// Target-scoped test identifier when present on the test record
    pub id: Option<String>,
    pub name: String,
    pub reason: Reason,
}

/// A test the comparison does not select.
#[derive(Debug, Clone, PartialEq)]
pub struct SkippedTest<'a> {
    pub record: &'a Test,
    /// Position in the latest list, or in the head snapshot for a historical test.
    pub index: usize,
    /// Target-scoped test identifier when present on the test record
    pub id: Option<String>,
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
    pub tests: Vec<SelectedTest<'a>>,
    pub skipped: Vec<SkippedTest<'a>>,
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
pub fn changes<'a>(b: &Snapshot<'a>, h: &Snapshot<'a>) -> FxIndexMap<&'a str, Change> {
    let mut status = FxIndexMap::default();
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

/// Edges of `s` whose (from, to) pair `other` does not have, grouped by source in `s` order.
/// Lists are short, so each is compared with the other snapshot's list for the same source.
fn edges_missing_from<'a>(s: &Snapshot<'a>, other: &Snapshot<'a>) -> Vec<(&'a str, &'a Edge)> {
    let mut out = Vec::new();
    for (&a, es) in &s.edges {
        let theirs = other.edges.get(a);
        for &e in es {
            if theirs.is_none_or(|l| !l.iter().any(|x| x.to == e.to)) {
                out.push((a, e));
            }
        }
    }
    out
}

fn addr(e: &Edge) -> usize {
    std::ptr::from_ref(e) as usize
}

/// The head snapshot with what the comparison removed put back and marked, as the viewer shows a
/// comparison (`U` in the viewer): removed functions go to the end in base order, removed edges to
/// the end of their source's list. Shortest paths do not take removed edges.
pub struct Merged<'a> {
    pub view: View<'a>,
    pub changes: FxIndexMap<&'a str, Change>,
    /// The base version of each modified function
    pub previous: HashMap<&'a str, &'a Function>,
    edges_added: HashSet<usize>,
    edges_removed: HashSet<usize>,
    pub commands_added: HashSet<&'a str>,
}

impl<'a> Merged<'a> {
    pub fn new(b: &Snapshot<'a>, h: &Snapshot<'a>) -> Self {
        Self::build(b, h, None)
    }

    /// `new` with a graph that finds nodes through the atlas's numbers.
    pub fn with_ids(b: &Snapshot<'a>, h: &Snapshot<'a>, ids: &Arc<Ids<'a>>) -> Self {
        Self::build(b, h, Some(ids))
    }

    fn build(b: &Snapshot<'a>, h: &Snapshot<'a>, ids: Option<&Arc<Ids<'a>>>) -> Self {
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
        let edges_added = edges_missing_from(h, b)
            .into_iter()
            .map(|(_, e)| addr(e))
            .collect();
        let mut edges_removed = HashSet::new();
        for (a, e) in edges_missing_from(b, h) {
            s.edges.entry(a).or_default().push(e);
            edges_removed.insert(addr(e));
        }
        let base_cmds: HashSet<&str> = b.commands.iter().map(|c| c.id.as_str()).collect();
        let commands_added = h
            .commands
            .iter()
            .map(|c| c.id.as_str())
            .filter(|id| !base_cmds.contains(id))
            .collect();
        let hidden = |e: &Edge| edges_removed.contains(&addr(e));
        let view = match ids {
            Some(ids) => View::with_ids(s, ids, hidden),
            None => View::with_hidden(s, hidden),
        };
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
    ids: Arc<Ids<'a>>,
    history: History<'a>,
    crate_names: HashMap<&'a str, &'a str>,
    tests: Vec<TestDef<'a>>,
    full_run: Vec<Regex>,
}

fn dep_priority(kind: TestDepKind) -> u8 {
    match kind {
        TestDepKind::Helper => 0,
        TestDepKind::Const => 1,
        TestDepKind::Type => 2,
    }
}

/// First non-graph dependency whose fingerprint changed between `bt` and `ht`, ordered by
/// directness (`helper` → `const` → `type`) then id.
fn changed_test_dep<'a>(
    bt: &'a Test,
    ht: &'a Test,
    base_dep_hashes: &HashMap<(&'a str, TestDepKind), HashSet<&'a str>>,
) -> Option<(&'a str, TestDepKind)> {
    let h_deps = ht.deps.as_deref()?;
    if h_deps.is_empty() {
        return None;
    }
    let base_map: HashMap<(&str, TestDepKind), &str> = bt
        .deps
        .iter()
        .flatten()
        .map(|d| ((d.id.as_str(), d.kind), d.hash.as_str()))
        .collect();
    let mut best: Option<(&str, TestDepKind)> = None;
    for hd in h_deps {
        let changed = match base_map.get(&(hd.id.as_str(), hd.kind)) {
            Some(&old_hash) => old_hash != hd.hash.as_str(),
            None => base_dep_hashes
                .get(&(hd.id.as_str(), hd.kind))
                .is_some_and(|hashes| !hashes.contains(hd.hash.as_str())),
        };
        if changed
            && best.is_none_or(|(bid, bkind)| {
                (dep_priority(hd.kind), hd.id.as_str()) < (dep_priority(bkind), bid)
            })
        {
            best = Some((hd.id.as_str(), hd.kind));
        }
    }
    best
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
            ids: Arc::new(Ids::new(atlas)),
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

    /// Numbers for the atlas's ids, shared by the graphs this engine's views build.
    pub fn ids(&self) -> &Arc<Ids<'a>> {
        &self.ids
    }

    /// Snapshot `i` as a view.
    pub fn view(&self, i: usize) -> View<'a> {
        View::with_ids(self.history.snapshot(i), &self.ids, |_| false)
    }

    /// The merged snapshot of comparing `base` with `head`.
    pub fn merged(&self, base: usize, head: usize) -> Merged<'a> {
        Merged::with_ids(
            &self.history.snapshot(base),
            &self.history.snapshot(head),
            &self.ids,
        )
    }

    /// Index of a commit sha (0 is the base commit).
    pub fn index_of(&self, sha: &str) -> Option<usize> {
        (0..self.history.len()).find(|&i| self.history.sha(i) == sha)
    }

    fn couplings(&self) -> &'a [Coupling] {
        self.atlas.couplings.as_deref().unwrap_or_default()
    }

    /// Each commit's verdict against the commit before it (index 0, the base, has none). The
    /// verdict needs only the changed functions, the changed files, the coupling groups and the
    /// hub marks, so this keeps the functions of one snapshot and skips impact and tests.
    pub fn verdicts(&self) -> Vec<Option<Verdict>> {
        let mut fns: HashMap<&'a str, &'a Function> = self
            .atlas
            .base
            .functions
            .iter()
            .map(|f| (f.id.as_str(), f))
            .collect();
        let mut out = vec![None];
        for c in self.atlas.commits() {
            let fx = c.delta.as_ref().and_then(|d| d.functions.as_ref());
            // changed ids, with the record that tells whether each is a hub (head, else base)
            let mut changed: Vec<(&'a str, &'a Function)> = Vec::new();
            for f in fx
                .into_iter()
                .flat_map(|x| x.added.iter().flatten().chain(x.modified.iter().flatten()))
            {
                if fns.get(f.id.as_str()).is_none_or(|old| old.hash != f.hash) {
                    changed.push((f.id.as_str(), f));
                }
                fns.insert(f.id.as_str(), f);
            }
            for id in fx.into_iter().flat_map(|x| x.removed.iter().flatten()) {
                if let Some(old) = fns.remove(id.as_str()) {
                    changed.push((id.as_str(), old));
                }
            }
            let deps = c
                .files
                .iter()
                .flatten()
                .any(|f| self.full_run.iter().any(|r| r.is_match(&f.path)));
            let coupled = self.couplings().iter().any(|g| {
                g.functions
                    .iter()
                    .any(|id| changed.iter().any(|(x, _)| x == id))
            });
            let hub = changed.iter().any(|(_, f)| f.hub.is_some());
            out.push(Some(if deps {
                Verdict::Full
            } else if coupled || hub {
                Verdict::Widen
            } else {
                Verdict::Select
            }));
        }
        out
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
        h.apply_all(&self.atlas.commits()[base..head]);
        let d = self.compare(base, head, &b, &h);
        (d, b, h)
    }

    fn compare(&self, bi: usize, hi: usize, b: &Snapshot<'a>, h: &Snapshot<'a>) -> Diff<'a> {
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

        let (edges_added, edges_removed) = edge_changes(b, h);
        let base_cmds: HashSet<&str> = b.commands.iter().map(|c| c.id.as_str()).collect();
        let commands_added: Vec<String> = h
            .commands
            .iter()
            .filter(|c| !base_cmds.contains(c.id.as_str()))
            .map(|c| c.id.clone())
            .collect();
        let files = self.changed_files(bi, hi);
        let groups = self.coupling_groups(&status);
        let cmp = Compared {
            bi,
            hi,
            b,
            h,
            gh: Graph::with_ids(h, &self.ids, |_| false),
            status,
            changed,
            gone,
            groups,
            base_cmds,
            commands_added,
        };
        let impact = self.impact(&cmp);
        let (tests, skipped) = self.select_tests(&cmp);
        let (rules, verdict, hub_crates) = self.rules_and_verdict(&cmp, &files, &impact);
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
            commands_added: cmp.commands_added,
            files,
            impact,
            tests,
            skipped,
            rules,
            verdict,
            hub_crates,
        }
    }

    /// The files of the commits after `bi` up to `hi`, in commit order.
    fn changed_files(&self, bi: usize, hi: usize) -> Vec<ChangedFile> {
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
        files
    }

    /// The coupling groups that list at least one changed function.
    fn coupling_groups(&self, status: &FxIndexMap<&str, Change>) -> Vec<&'a Coupling> {
        self.couplings()
            .iter()
            .filter(|g| {
                g.functions
                    .iter()
                    .any(|id| status.contains_key(id.as_str()))
            })
            .collect()
    }

    /// The nearest changed function each command reaches, as one `Impact` per affected command.
    fn impact(&self, cmp: &Compared<'_, 'a>) -> Vec<Impact<'a>> {
        let (b, h, gh) = (cmp.b, cmp.h, &cmp.gh);
        let (changed, gone, groups) = (&cmp.changed[..], &cmp.gone[..], &cmp.groups[..]);
        let (base_cmds, commands_added) = (&cmp.base_cmds, &cmp.commands_added);
        // One search backwards from the changed functions (earlier in change order wins at equal
        // distance), one from the removed ones in the base snapshot; each command's path is then
        // walked forward from its handler.
        let towards = |g: &Graph<'a>, ids: &[&str]| -> (Vec<&'a str>, Option<Toward>) {
            let found: Vec<(Node, &'a str)> = ids
                .iter()
                .filter_map(|id| g.node(id).map(|n| (n, g.id(n))))
                .collect();
            if found.is_empty() {
                return (Vec::new(), None);
            }
            let t = g.toward(&found.iter().map(|&(n, _)| n).collect::<Vec<_>>());
            (found.into_iter().map(|(_, id)| id).collect(), Some(t))
        };
        let (h_targets, h_toward) = towards(gh, changed);
        // the base graph matters only for removed functions
        let gb = (!gone.is_empty()).then(|| Graph::with_ids(b, &self.ids, |_| false));
        let (b_targets, b_toward) = match &gb {
            Some(g) => towards(g, gone),
            None => (Vec::new(), None),
        };
        // a coupled function's own search, made when a command first needs it
        let mut coupled: HashMap<&str, Option<Toward>> = HashMap::new();
        let mut impact: Vec<Impact<'a>> = Vec::new();
        for &c in &h.commands {
            let found = |g: &Graph<'a>, t: &Toward, targets: &[&'a str]| {
                let root = g.node(&c.root)?;
                let (nodes, edges) = g.walk(root, t)?;
                let r = root as usize;
                Some((
                    t.hops[r] + 1,
                    t.ind[r],
                    targets[t.first[r] as usize],
                    nodes,
                    edges,
                ))
            };
            let mut best = h_toward
                .as_ref()
                .and_then(|t| found(gh, t, &h_targets))
                .map(|x| (x, gh));
            if base_cmds.contains(c.id.as_str())
                && let Some(gb) = &gb
                && let Some(t) = &b_toward
                && let Some(x) = found(gb, t, &b_targets)
                && best
                    .as_ref()
                    .is_none_or(|(y, _)| x.0 < y.0 || (x.0 == y.0 && x.1 < y.1))
            {
                best = Some((x, gb));
            }
            let mut kind = None;
            let mut group = None;
            if commands_added.contains(&c.id) {
                impact.push(Impact {
                    command: c.id.clone(),
                    kind: ImpactKind::New,
                    d: 1,
                    ind: 0,
                    via: c.root.clone(),
                    path: vec![c.root.clone()],
                    edges: Vec::new(),
                    group: None,
                });
                continue;
            }
            if best.is_none()
                && let Some(root) = gh.node(&c.root)
            {
                'groups: for g in groups {
                    for id in &g.functions {
                        let Some(n) = gh.node(id) else { continue };
                        let t = coupled
                            .entry(gh.id(n))
                            .or_insert_with(|| Some(gh.toward(&[n])));
                        if let Some(t) = t.as_ref()
                            && t.hops[root as usize] != u32::MAX
                        {
                            best = found(gh, t, &[gh.id(n)]).map(|x| (x, gh));
                            kind = Some(ImpactKind::Data);
                            group = Some(g.id.clone());
                            break 'groups;
                        }
                    }
                }
            }
            if let Some(((d, ind, via, nodes, edges), g)) = best {
                impact.push(Impact {
                    command: c.id.clone(),
                    kind: kind.unwrap_or(if ind > 0 {
                        ImpactKind::Ind
                    } else {
                        ImpactKind::Dir
                    }),
                    d,
                    ind,
                    via: via.to_string(),
                    path: nodes.into_iter().map(|n| g.id(n).to_string()).collect(),
                    edges,
                    group,
                });
            }
        }
        impact.sort_by(|a, b| a.kind.cmp(&b.kind).then(a.d.cmp(&b.d)));
        impact
    }

    /// The tests whose entry functions reach the change, with the reason, and the skipped rest.
    fn select_tests(
        &self,
        cmp: &Compared<'_, 'a>,
    ) -> (Vec<SelectedTest<'a>>, Vec<SkippedTest<'a>>) {
        let (bi, hi, h, gh) = (cmp.bi, cmp.hi, cmp.h, &cmp.gh);
        let (status, changed, groups) = (&cmp.status, &cmp.changed[..], &cmp.groups[..]);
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
        for g in groups {
            for id in &g.functions {
                if !status.contains_key(id.as_str())
                    && !reaching.contains_key(id.as_str())
                    && let Some(n) = gh.node(id)
                {
                    reaching.insert(id.as_str(), gh.reaches(n));
                }
            }
        }
        if let (Some(b_tests), Some(h_tests)) = (&cmp.b.tests, &cmp.h.tests) {
            let latest_index: HashMap<Cow<'_, str>, usize> = self
                .atlas
                .tests
                .iter()
                .flatten()
                .enumerate()
                .map(|(i, t)| (t.identity_key(), i))
                .collect();
            let mut base_dep_hashes: HashMap<(&str, TestDepKind), HashSet<&str>> = HashMap::new();
            for bt in b_tests.values() {
                for d in bt.deps.iter().flatten() {
                    base_dep_hashes
                        .entry((d.id.as_str(), d.kind))
                        .or_default()
                        .insert(d.hash.as_str());
                }
            }
            for (pos, (key, &ht)) in h_tests.iter().enumerate() {
                let index = latest_index.get(key).copied().unwrap_or(pos);
                let reason = match b_tests.get(key).copied() {
                    None => Some(Reason::New),
                    Some(bt) => {
                        let mut best: Option<(&str, u32)> = None;
                        for en in entries(ht) {
                            let hops = near.hops[en as usize];
                            if hops != u32::MAX && best.is_none_or(|(_, bd)| hops + 1 < bd) {
                                best = Some((
                                    changed_nodes[near.first[en as usize] as usize].1,
                                    hops + 1,
                                ));
                            }
                        }
                        if let Some((id, d)) = best {
                            Some(Reason::Call {
                                function: id.to_string(),
                                d,
                            })
                        } else if let Some((id, kind)) = changed_test_dep(bt, ht, &base_dep_hashes)
                        {
                            Some(Reason::Dep {
                                id: id.to_string(),
                                kind,
                            })
                        } else {
                            groups.iter().find_map(|g| {
                                entries(ht).find_map(|en| {
                                    g.functions
                                        .iter()
                                        .find(|id| {
                                            reaching
                                                .get(id.as_str())
                                                .is_some_and(|r| r[en as usize])
                                        })
                                        .map(|hit| Reason::Data {
                                            group: g.id.clone(),
                                            function: hit.clone(),
                                        })
                                })
                            })
                        }
                    }
                };
                match reason {
                    Some(reason) => tests.push(SelectedTest {
                        index,
                        record: ht,
                        id: ht.id.clone(),
                        name: ht.name.clone(),
                        reason,
                    }),
                    None => skipped.push(SkippedTest {
                        index,
                        record: ht,
                        id: ht.id.clone(),
                        name: ht.name.clone(),
                    }),
                }
            }
            return (tests, skipped);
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
                    record: t.test,
                    index,
                    id: t.test.id.clone(),
                    name: t.test.name.clone(),
                    reason,
                }),
                None => skipped.push(SkippedTest {
                    record: t.test,
                    index,
                    id: t.test.id.clone(),
                    name: t.test.name.clone(),
                }),
            }
        }
        (tests, skipped)
    }

    /// The rules that hit, the verdict they give, and the crates of the changed hubs.
    fn rules_and_verdict(
        &self,
        cmp: &Compared<'_, 'a>,
        files: &[ChangedFile],
        impact: &[Impact<'a>],
    ) -> (Vec<Rule>, Verdict, Vec<String>) {
        let (b, h, status, groups) = (cmp.b, cmp.h, &cmp.status, &cmp.groups[..]);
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
        (rules, verdict, hub_crates)
    }
}

/// What the stages of `compare` share: the two snapshots, the head graph, and the changes found.
struct Compared<'c, 'a> {
    bi: usize,
    hi: usize,
    b: &'c Snapshot<'a>,
    h: &'c Snapshot<'a>,
    gh: Graph<'a>,
    status: FxIndexMap<&'a str, Change>,
    changed: Vec<&'a str>,
    gone: Vec<&'a str>,
    groups: Vec<&'a Coupling>,
    base_cmds: HashSet<&'c str>,
    commands_added: Vec<String>,
}

/// The edges head added and removed against base, as `edge_key`s. Removed edges are listed
/// where the viewer appends them: under their source in head order.
fn edge_changes(b: &Snapshot<'_>, h: &Snapshot<'_>) -> (Vec<String>, Vec<String>) {
    let edges_added: Vec<String> = edges_missing_from(h, b)
        .into_iter()
        .map(|(a, e)| edge_key(a, &e.to, e.kind))
        .collect();
    let mut removed_by_source: FxIndexMap<&str, Vec<String>> =
        h.edges.keys().map(|&k| (k, Vec::new())).collect();
    for (a, e) in edges_missing_from(b, h) {
        removed_by_source
            .entry(a)
            .or_default()
            .push(edge_key(a, &e.to, e.kind));
    }
    let edges_removed: Vec<String> = removed_by_source.into_values().flatten().collect();
    (edges_added, edges_removed)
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
        let mut seen = HashSet::new();
        let mut repeated = HashSet::new();
        for name in self
            .tests
            .iter()
            .map(|t| &t.name)
            .chain(self.skipped.iter().map(|t| &t.name))
        {
            if !seen.insert(name) {
                repeated.insert(name);
            }
        }
        for t in &self.tests {
            let by_name = format!("test(={})", t.name);
            if repeated.contains(&t.name)
                && let Some((package, rest)) = t.id.as_deref().and_then(|id| id.split_once("::"))
                && let Some((target, _)) = rest.split_once("::")
                && let Some((kind, binary)) = target.split_once(':')
                && matches!(
                    kind,
                    "test" | "lib" | "bin" | "example" | "bench" | "proc-macro"
                )
            {
                let kind = if kind == "proc-macro" { "lib" } else { kind };
                parts.push(format!(
                    "(package(={package}) & kind({kind}) & binary(={binary}) & {by_name})"
                ));
            } else {
                parts.push(by_name);
            }
        }
        if parts.is_empty() {
            return "# 선택된 테스트 없음".into();
        }
        format!("cargo nextest run -E '{}'", parts.join(" |\n  "))
    }

    /// The ctest command for this verdict (C and C++ data), as the viewer shows it: the selected
    /// tests by name (gtest and Catch2 tests are registered as `Suite.Name`). ctest cannot pick the
    /// tests of the targets that depend on another, so a widened selection runs them all.
    pub fn ctest(&self) -> String {
        const ALL: &str = "ctest --output-on-failure";
        if self.verdict == Verdict::Full {
            return ALL.into();
        }
        if self.verdict == Verdict::Widen && !self.hub_crates.is_empty() {
            return format!(
                "# 타깃 {}에 의존하는 테스트 전체\n{ALL}",
                self.hub_crates.join(", ")
            );
        }
        if self.tests.is_empty() {
            return "# 선택된 테스트 없음".into();
        }
        let names: Vec<String> = self.tests.iter().map(|t| regex_escape(&t.name)).collect();
        format!("{ALL} \\\n  -R '^({})$'", names.join("|"))
    }

    /// The command that runs the selected tests: [`Diff::nextest`] for Rust data, [`Diff::ctest`]
    /// for C and C++ data (`repo.lang`).
    pub fn test_command(&self, lang: Lang) -> String {
        if lang.is_c_family() {
            self.ctest()
        } else {
            self.nextest()
        }
    }
}

/// A test name as ctest's regular expression reads it literally.
fn regex_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if r"\.^$|()[]{}*+?".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}
