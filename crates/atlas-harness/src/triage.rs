//! The candidate queue: which functions to hand to the agent, in what order.

use crate::{
    Mode, Queue,
    config::{Objective, Scope},
    macro_plan,
    workspace::adopt::ParentMap,
};
use atlas_engine::{
    CoverageSidecar, Engine, HotspotOptions, HotspotSort, HotspotsResult, MetricsSidecar, Node,
    ProfileMetric, Reached, RefsIndex, SmellItem, SmellKind, SmellOptions, SmellsResult,
    StaticMetricsIndex, StaticTestReach, TestMatch, View, build_refs_index, compute_static_metrics,
    static_test_count_for, tests_for,
};
use atlas_model::{Atlas, History, fx::FxHashSet, schema::Function};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::path::Path;
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SeedDirection {
    #[default]
    Both,
    Callers,
    Callees,
}

#[derive(Debug, Clone, Default)]
pub struct TriageScope {
    pub include_prefix: Vec<String>,
    pub files_from: Vec<String>,
    pub seeds: Vec<String>,
    /// Hops from a seed. None follows calls without a limit.
    pub depth: Option<usize>,
    pub direction: SeedDirection,
    pub time_budget_secs: Option<u64>,
}

impl TriageScope {
    pub fn with_default_depth() -> Self {
        Self {
            depth: Some(1),
            ..Self::default()
        }
    }
}

/// The scope of a run: what the seeds call, without a depth limit unless one is given.
pub fn run_scope(
    seeds: &[String],
    direction: Option<SeedDirection>,
    depth: Option<usize>,
    include_prefix: &[String],
) -> TriageScope {
    TriageScope {
        include_prefix: include_prefix.to_vec(),
        seeds: seeds.to_vec(),
        depth,
        direction: direction.unwrap_or(SeedDirection::Callees),
        ..TriageScope::default()
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IncompleteTriage {
    pub incomplete: bool,
    pub reason: String,
    pub elapsed_ms: u64,
    pub scanned: usize,
    pub scored: usize,
}

#[derive(Debug)]
pub enum TriageOutcome {
    Complete(Vec<Candidate>),
    TimedOut(IncompleteTriage),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Confidence {
    High,
    Medium,
    Low,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidateBrief {
    pub evidence: Vec<String>,
    pub hypothesis: String,
    pub side_effects: Vec<String>,
    pub confidence: Confidence,
    pub relevant_tests: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tests_reason: Option<atlas_engine::ZeroTestsReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_benchmark: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub affected_commands: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    pub id: String,
    /// a smell kind, `hotspot`, `profile`, `memory`, `target` or a macro pattern
    pub kind: String,
    pub file: String,
    pub line: u32,
    pub score: f64,
    pub reason: String,
    /// commands that reach the function
    pub commands: usize,
    /// tests that reach the function
    pub tests: usize,
    /// Empty for a function. The first cluster member is the primary function.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<String>,
    /// Recovered from the current workspace on resume.
    #[serde(skip)]
    pub type_def: Option<(String, u32)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brief: Option<CandidateBrief>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCandidate {
    pub id: String,
    pub kind: String,
    pub file: String,
    pub fn_hash: String,
    pub members: Vec<String>,
    pub member_files: Vec<String>,
    pub type_def: Option<(String, u32)>,
}

pub fn resolve_candidate(atlas: &Atlas, cand: &Candidate) -> Option<ResolvedCandidate> {
    let micro = cand.members.is_empty();
    let members = if micro {
        std::slice::from_ref(&cand.id)
    } else {
        &cand.members
    };
    let mut functions = members
        .iter()
        .map(|id| atlas.base.functions.iter().find(|f| f.id == *id))
        .collect::<Option<Vec<_>>>()?;
    let primary = functions[0];
    let type_def = if micro { None } else { cand.type_def.clone() };
    let mut member_files = Vec::new();
    for f in &functions {
        if !member_files.contains(&f.file) {
            member_files.push(f.file.clone());
        }
    }
    let fn_hash = if micro {
        primary.hash.clone()
    } else {
        functions.sort_by_key(|f| &f.id);
        let payload: String = functions
            .iter()
            .map(|f| format!("{}\0{}\n", f.id, f.hash))
            .collect();
        atlas_model::hash::file_hash(payload.as_bytes())[..16].to_owned()
    };
    Some(ResolvedCandidate {
        id: cand.id.clone(),
        kind: cand.kind.clone(),
        file: type_def.as_ref().map_or(&primary.file, |d| &d.0).clone(),
        fn_hash,
        members: members.to_vec(),
        member_files,
        type_def,
    })
}

pub fn resolve_macro_type_def(atlas: &Atlas, root: &Path, cand_id: &str) -> Option<(String, u32)> {
    let key = cand_id.strip_prefix("macro:type:")?;
    if let Some(refs) = &atlas.refs {
        let sym = refs.symbols.iter().find(|s| s.symbol == key)?;
        return Some((sym.file.clone(), sym.line));
    }
    let (file, name) = key.rsplit_once("::")?;
    macro_plan::rust_definitions(atlas, root)
        .remove(name)
        .filter(|d| d.0 == file)
}

fn slashes(path: &str) -> Cow<'_, str> {
    if path.contains('\\') {
        Cow::Owned(path.replace('\\', "/"))
    } else {
        Cow::Borrowed(path)
    }
}

fn matches_exclude_prefix(path: &str, prefix: &str) -> bool {
    is_under(&slashes(path), slashes(prefix).trim_end_matches('/'))
}

/// Whether `path` is `dir` or in it, both with `/` separators.
fn is_under(path: &str, dir: &str) -> bool {
    path.strip_prefix(dir)
        .is_some_and(|tail| tail.is_empty() || tail.starts_with('/'))
}

pub fn matches_readonly_prefix(path: &str, prefix: &str) -> bool {
    slashes(path).starts_with(&*slashes(prefix))
}

/// Whether a file is under a prefix the queue excludes or a read-only one. The prefixes are
/// normalized once for all files.
fn excluder(queue: &Queue, readonly: &[String]) -> impl Fn(&str) -> bool {
    let excluded: Vec<_> = (queue.exclude_prefix.iter())
        .map(|p| slashes(p).trim_end_matches('/').to_owned())
        .collect();
    let readonly: Vec<_> = readonly.iter().map(|p| slashes(p)).collect();
    move |file| {
        let file = slashes(file);
        excluded.iter().any(|dir| is_under(&file, dir))
            || readonly.iter().any(|p| file.starts_with(&**p))
    }
}

/// The base snapshot, as `Engine::new(atlas)?.view(0)` gives it, without copying it when no commit
/// follows. The engine's one error, a policy pattern that does not compile, comes from an atlas
/// that has the policy and nothing else.
fn base_view(atlas: &Atlas) -> anyhow::Result<View<'_>> {
    if atlas.policy.is_some() {
        Engine::new(&Atlas::from_value(serde_json::json!({
            "schema": atlas_model::SCHEMA, "repo": {"name": ""}, "crates": [],
            "base": {"commit": {"sha": ""}, "functions": [], "edges": [], "commands": []},
            "policy": atlas.policy,
        }))?)?;
    }
    let history = History::new(atlas);
    Ok(View::new(if atlas.commits().is_empty() {
        history.into_last()
    } else {
        history.snapshot(0)
    }))
}

enum ResolvedSeed {
    Command { id: String, root: Node },
    Function(Node),
}

fn resolve_seed(view: &View<'_>, seed: &str) -> anyhow::Result<ResolvedSeed> {
    let functions = &view.snapshot.functions;
    if let Some(n) = functions.get_index_of(seed) {
        return Ok(ResolvedSeed::Function(n as Node));
    }
    let commands = &view.snapshot.commands;
    let mut found: Vec<_> = commands.iter().filter(|c| c.id == seed).collect();
    if found.is_empty() {
        found = commands.iter().filter(|c| c.label == seed).collect();
    }
    match found.as_slice() {
        [] => {}
        [c] => {
            let root = view.graph.node(&c.root).ok_or_else(|| {
                anyhow::anyhow!("handler {} of seed {seed} is not in the atlas", c.root)
            })?;
            return Ok(ResolvedSeed::Command {
                id: c.id.clone(),
                root,
            });
        }
        _ => anyhow::bail!(
            "ambiguous seed {seed}, specify an id from {}",
            found
                .iter()
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
    let matching = |matches: &dyn Fn(&Function) -> bool| {
        functions
            .iter()
            .filter_map(|(&id, f)| matches(f).then_some(id))
            .collect::<Vec<_>>()
    };
    let mut ids = matching(&|f| f.symbol.as_deref() == Some(seed));
    if ids.is_empty() {
        ids = matching(&|f| f.name == seed);
    }
    match ids.as_slice() {
        [] => anyhow::bail!("seed not found in atlas: {seed}"),
        [id] => Ok(ResolvedSeed::Function(view.graph.node(id).unwrap())),
        _ => anyhow::bail!(
            "ambiguous seed {seed}, specify an id from {}",
            ids.join(", ")
        ),
    }
}

fn seed_nodes(
    view: &View<'_>,
    scope: &TriageScope,
    expired: impl Fn() -> bool,
) -> anyhow::Result<Option<FxHashSet<Node>>> {
    let mut seen = FxHashSet::default();
    let mut queue = VecDeque::new();
    let mut reached = Vec::new();
    for seed in &scope.seeds {
        if expired() {
            return Ok(None);
        }
        let node = match resolve_seed(view, seed)? {
            // The command's own search respects call contexts, which the walk below does not.
            ResolvedSeed::Command { id, .. }
                if scope.depth.is_none() && scope.direction == SeedDirection::Callees =>
            {
                let reach = view.shortest(&id).unwrap();
                reached.extend((0..view.graph.len() as Node).filter(|&n| reach.has(n)));
                continue;
            }
            ResolvedSeed::Command { root, .. } | ResolvedSeed::Function(root) => root,
        };
        if seen.insert(node) {
            queue.push_back((node, 0));
        }
    }
    while let Some((node, depth)) = queue.pop_front() {
        if expired() {
            return Ok(None);
        }
        if Some(depth) == scope.depth {
            break;
        }
        let mut visit = |n| {
            if seen.insert(n) {
                queue.push_back((n, depth + 1));
            }
        };
        if scope.direction != SeedDirection::Callers {
            for (to, _) in view.graph.out(node) {
                visit(to);
            }
        }
        if scope.direction != SeedDirection::Callees {
            for (from, ..) in view.graph.arcs_into(node) {
                visit(from);
            }
        }
    }
    seen.extend(reached);
    Ok(Some(seen))
}

/// A [`TriageScope`] resolved against one atlas.
pub struct ScopeFilter<'a> {
    /// Functions in the seed neighborhood. None without seeds.
    ids: Option<FxHashSet<&'a str>>,
    files: FxHashSet<String>,
    include_prefix: &'a [String],
}

impl<'a> ScopeFilter<'a> {
    pub fn new(atlas: &'a Atlas, scope: &'a TriageScope) -> anyhow::Result<Self> {
        let view = base_view(atlas)?;
        Ok(Self::of_view(&view, scope, || false)?.expect("no time budget"))
    }

    fn of_view(
        view: &View<'a>,
        scope: &'a TriageScope,
        expired: impl Fn() -> bool,
    ) -> anyhow::Result<Option<Self>> {
        let Some(nodes) = seed_nodes(view, scope, expired)? else {
            return Ok(None);
        };
        Ok(Some(Self {
            ids: (!scope.seeds.is_empty())
                .then(|| nodes.into_iter().map(|n| view.graph.id(n)).collect()),
            files: (scope.files_from.iter())
                .map(|p| normalize(p).into_owned())
                .collect(),
            include_prefix: &scope.include_prefix,
        }))
    }

    fn file(&self, file: &str) -> bool {
        (self.files.is_empty() && self.include_prefix.is_empty())
            || (!self.files.is_empty() && self.files.contains(&*normalize(file)))
            || self
                .include_prefix
                .iter()
                .any(|p| matches_exclude_prefix(file, p))
    }

    fn function(&self, f: &Function) -> bool {
        self.ids
            .as_ref()
            .is_none_or(|ids| ids.contains(f.id.as_str()))
            && self.file(&f.file)
    }

    /// Whether every function and the type definition the candidate edits are in scope.
    pub fn candidate(&self, c: &ResolvedCandidate) -> bool {
        self.ids
            .as_ref()
            .is_none_or(|ids| c.members.iter().all(|id| ids.contains(id.as_str())))
            && c.member_files.iter().all(|f| self.file(f))
            && c.type_def.as_ref().is_none_or(|(f, _)| self.file(f))
    }
}

fn normalize(path: &str) -> Cow<'_, str> {
    match slashes(path) {
        Cow::Borrowed(p) => Cow::Borrowed(p.trim_start_matches("./")),
        Cow::Owned(p) => Cow::Owned(p.trim_start_matches("./").to_owned()),
    }
}

/// At most `limit` functions, each once. `struct`: god_function, then hub, then duplicate smells, then
/// the top hotspots; functions a command reaches come first, then those a test reaches. `perf`: the
/// sidecar's profiled functions by [`composite`] score, then the [`PERF_SMELLS`] in turn; functions a
/// command reaches come first. Within that the engine's order stays.
pub fn candidates(
    atlas: &Atlas,
    queue: &Queue,
    sidecar: Option<&MetricsSidecar>,
    readonly: &[String],
    target: Option<&str>,
) -> anyhow::Result<Vec<Candidate>> {
    candidates_with_coverage(atlas, queue, sidecar, readonly, target, None)
}

/// [`candidates`] whose test counts include what a coverage sidecar has.
pub fn candidates_with_coverage(
    atlas: &Atlas,
    queue: &Queue,
    sidecar: Option<&MetricsSidecar>,
    readonly: &[String],
    target: Option<&str>,
    coverage: Option<&CoverageSidecar>,
) -> anyhow::Result<Vec<Candidate>> {
    let scope = &TriageScope::with_default_depth();
    let result = ranked_candidates(atlas, queue, sidecar, readonly, scope, target, coverage)?;
    match result {
        TriageOutcome::Complete(out) => Ok(out),
        TriageOutcome::TimedOut(t) => anyhow::bail!("{}", t.reason),
    }
}

fn select_target(
    atlas: &Atlas,
    view: &View<'_>,
    mut out: Vec<Candidate>,
    excluded: impl Fn(&str) -> bool,
    filter: &ScopeFilter<'_>,
    target: Option<&str>,
    coverage: Option<&CoverageSidecar>,
) -> anyhow::Result<Vec<Candidate>> {
    if let Some(id) = target {
        out.retain(|c| c.id == id);
        if out.is_empty() {
            let f = view
                .snapshot
                .functions
                .get(id)
                .ok_or_else(|| anyhow::anyhow!("target not found in atlas: {id}"))?;
            anyhow::ensure!(
                !excluded(&f.file),
                "target {id} is in excluded/read-only path {}",
                f.file
            );
            anyhow::ensure!(
                filter.function(f),
                "target {id} is outside the scope set by seed and include_prefix"
            );
            out.push(candidate(
                atlas,
                view,
                f,
                "target".into(),
                0.0,
                "explicit target".into(),
                coverage,
            ));
        }
    }
    Ok(out)
}

pub(super) fn metric<'a, T>(map: &'a BTreeMap<String, T>, f: &Function) -> Option<&'a T> {
    map.get(&f.id).or_else(|| map.get(f.symbol.as_deref()?))
}

/// The CPU share a function answers for: its own, and that of the external leaves it calls.
pub(crate) fn cpu_share(p: &ProfileMetric) -> f64 {
    p.self_pct + p.external_self_pct.unwrap_or(0.0)
}

/// The external leaves that a profile names for a function's external share, largest first.
pub(crate) fn external_via(p: &ProfileMetric) -> String {
    if p.external_callees.is_empty() {
        return String::new();
    }
    let leaves = p.external_callees.iter();
    let leaves: Vec<_> = leaves
        .map(|c| format!("`{}` {:.1}%", c.symbol, c.pct))
        .collect();
    format!(" (via {})", leaves.join(", "))
}

/// Unexplained inclusive share hints at external or unmapped calls for ranking.
/// Overlapping callee costs and incomplete edges prevent a mathematical lower bound. The external
/// share already counts for the function.
pub(crate) fn unattributed_cpu_pct(view: &View<'_>, sidecar: &MetricsSidecar, f: &Function) -> f64 {
    if sidecar.profile_source.as_deref() == Some("dhat") {
        return 0.0;
    }
    let Some(p) = metric(&sidecar.profile, f) else {
        return 0.0;
    };
    let Some(total) = p.total_pct else { return 0.0 };
    let mut seen = HashSet::from([f.id.as_str()]);
    let callee_sum: f64 = view
        .snapshot
        .edges
        .get(f.id.as_str())
        .into_iter()
        .flatten()
        .filter(|e| {
            e.kind == atlas_model::schema::EdgeKind::Call
                && e.conf.is_none()
                && seen.insert(e.to.as_str())
        })
        .filter_map(|e| view.snapshot.functions.get(e.to.as_str()))
        .filter_map(|g| metric(&sidecar.profile, g))
        .map(|c| c.total_pct.unwrap_or_else(|| cpu_share(c)))
        .sum();
    (total - cpu_share(p) - callee_sum).max(0.0)
}

#[allow(clippy::too_many_arguments)]
pub fn rsi_candidates(
    atlas: &Atlas,
    queue: &Queue,
    objective: Objective,
    sidecar: Option<&MetricsSidecar>,
    readonly: &[String],
    exhausted: &HashSet<(String, String)>,
    skip_ids: &HashSet<String>,
    target: Option<&str>,
) -> anyhow::Result<Vec<Candidate>> {
    rsi_candidates_with_scope(
        atlas,
        queue,
        objective,
        sidecar,
        readonly,
        exhausted,
        skip_ids,
        target,
        Scope::Micro,
        Path::new("."),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn rsi_candidates_with_scope(
    atlas: &Atlas,
    queue: &Queue,
    objective: Objective,
    sidecar: Option<&MetricsSidecar>,
    readonly: &[String],
    exhausted: &HashSet<(String, String)>,
    skip_ids: &HashSet<String>,
    target: Option<&str>,
    scope: Scope,
    root: &Path,
) -> anyhow::Result<Vec<Candidate>> {
    rsi_candidates_scoped(
        atlas,
        queue,
        objective,
        sidecar,
        readonly,
        exhausted,
        skip_ids,
        target,
        scope,
        root,
        &TriageScope::default(),
    )
}

/// The smells `perf` ranks after the profile, in the order they take turns.
const PERF_SMELLS: [SmellKind; 3] = [
    SmellKind::NestedLoop,
    SmellKind::LoopHotOp,
    SmellKind::RedundantCall,
];

/// The score of a measured function: its share, up to half as much again for the kinds of
/// [`PERF_SMELLS`] it has.
fn composite(share: f64, smells: Option<&HashSet<SmellKind>>) -> f64 {
    let smell_bonus = smells.map_or(0, HashSet::len) as f64;
    share * (1.0 + 0.25 * smell_bonus.min(2.0))
}

fn smell_kinds(smells: &[SmellItem]) -> HashMap<String, HashSet<SmellKind>> {
    let mut kinds: HashMap<_, HashSet<_>> = HashMap::new();
    for i in smells.iter().filter(|i| PERF_SMELLS.contains(&i.kind)) {
        kinds.entry(i.target.clone()).or_default().insert(i.kind);
    }
    kinds
}

/// Best first: by score, then fan-in, then id.
fn by_score(a: (f64, u32, &str), b: (f64, u32, &str)) -> Ordering {
    (b.0.total_cmp(&a.0))
        .then(b.1.cmp(&a.1))
        .then_with(|| a.2.cmp(b.2))
}

/// Lists that take turns, one tier after the other.
type Tiers<T> = Vec<Vec<std::vec::IntoIter<T>>>;

/// `rows` with `key` (not reached by a command, kind) as tiers: what a command reaches first, and
/// in each half the other kinds before the [`PERF_SMELLS`], whose scores do not compare.
fn loop_tiers<T>(rows: impl IntoIterator<Item = T>, key: impl Fn(&T) -> (bool, &str)) -> Tiers<T> {
    let mut tiers: [[Vec<T>; 3]; 4] = Default::default();
    for row in rows {
        let (unreached, kind) = key(&row);
        let smell = PERF_SMELLS.iter().position(|k| k.as_str() == kind);
        tiers[2 * usize::from(unreached) + usize::from(smell.is_some())][smell.unwrap_or(0)]
            .push(row);
    }
    tiers.map(|lists| lists.map(Vec::into_iter).into()).into()
}

/// The rows of `tiers`, each `id` once.
fn in_turn<K: Eq + std::hash::Hash, T>(
    mut tiers: Tiers<T>,
    id: impl Fn(&T) -> K,
) -> impl Iterator<Item = T> {
    let mut seen = HashSet::new();
    std::iter::from_fn(move || {
        tiers.iter_mut().find_map(|lists| {
            let mut unseen = lists.iter_mut().enumerate();
            let (k, next) =
                unseen.find_map(|(k, list)| Some((k, list.find(|row| seen.insert(id(row)))?)))?;
            // an exhausted list gives up its turn
            lists.rotate_left(k + 1);
            Some(next)
        })
    })
}

/// Scores in the full graph, then keeps what `filter` allows before the limit applies.
#[allow(clippy::too_many_arguments)]
pub fn rsi_candidates_scoped(
    atlas: &Atlas,
    queue: &Queue,
    objective: Objective,
    sidecar: Option<&MetricsSidecar>,
    readonly: &[String],
    exhausted: &HashSet<(String, String)>,
    skip_ids: &HashSet<String>,
    target: Option<&str>,
    scope: Scope,
    root: &Path,
    filter: &TriageScope,
) -> anyhow::Result<Vec<Candidate>> {
    rsi_candidates_scoped_with_memory(
        atlas, queue, objective, sidecar, readonly, exhausted, skip_ids, target, scope, root,
        filter, None, None,
    )
}

/// Scores in the full graph with optional cross-run memory hints applied before the limit. With
/// `parent`, whose ids the memory has, candidates have only functions and types of the parent too.
#[allow(clippy::too_many_arguments)]
pub fn rsi_candidates_scoped_with_memory(
    atlas: &Atlas,
    queue: &Queue,
    objective: Objective,
    sidecar: Option<&MetricsSidecar>,
    readonly: &[String],
    exhausted: &HashSet<(String, String)>,
    skip_ids: &HashSet<String>,
    target: Option<&str>,
    scope: Scope,
    root: &Path,
    filter: &TriageScope,
    memory: Option<&crate::memory::MemoryView>,
    parent: Option<&ParentMap<'_>>,
) -> anyhow::Result<Vec<Candidate>> {
    rsi_candidates_scoped_with_memory_with_coverage(
        atlas, queue, objective, sidecar, readonly, exhausted, skip_ids, target, scope, root,
        filter, memory, parent, None,
    )
}

/// [`rsi_candidates_scoped_with_memory`] whose test counts include what a coverage sidecar has.
#[allow(clippy::too_many_arguments)]
pub fn rsi_candidates_scoped_with_memory_with_coverage(
    atlas: &Atlas,
    queue: &Queue,
    objective: Objective,
    sidecar: Option<&MetricsSidecar>,
    readonly: &[String],
    exhausted: &HashSet<(String, String)>,
    skip_ids: &HashSet<String>,
    target: Option<&str>,
    scope: Scope,
    root: &Path,
    filter: &TriageScope,
    memory: Option<&crate::memory::MemoryView>,
    parent: Option<&ParentMap<'_>>,
    coverage: Option<&CoverageSidecar>,
) -> anyhow::Result<Vec<Candidate>> {
    let view = base_view(atlas)?;
    let filter = ScopeFilter::of_view(&view, filter, || false)?.expect("no time budget");
    let excluded = excluder(queue, readonly);
    let known = |f: &Function| parent.is_none_or(|p| p.has(&f.id));
    let demoted = |id: &str, members: &[String]| {
        target.is_none()
            && memory.is_some_and(|m| match parent {
                Some(p) => (p.candidate_id(id, members)).is_some_and(|id| m.is_demoted(&id)),
                None => m.is_demoted(id),
            })
    };
    let eligible = |f: &Function| {
        !excluded(&f.file)
            && known(f)
            && filter.function(f)
            && (target == Some(&f.id)
                || (!skip_ids.contains(&f.id)
                    // The log names the parent's function and hash.
                    && !parent.map_or_else(
                        || exhausted.contains(&(f.id.clone(), f.hash.clone())),
                        |p| p.parent_fn_key(&f.id).is_some_and(|k| exhausted.contains(&k)),
                    )))
    };
    let index = compute_static_metrics(atlas, &view);
    let with_macros = target.is_none() && (scope == Scope::Macro || scope == Scope::Hybrid);
    // the first three only seed macro clusters
    let kinds = [
        SmellKind::GodFunction,
        SmellKind::Hub,
        SmellKind::Duplicate,
        SmellKind::NestedLoop,
        SmellKind::LoopHotOp,
        SmellKind::RedundantCall,
    ];
    let kinds = if with_macros { &kinds } else { &kinds[3..] };
    let options = SmellOptions::default();
    let mut loops = SmellsResult::of_kinds(kinds, atlas, &view, &index, None, &options).items;
    let mut macros = Vec::new();
    if with_macros {
        if let Some(s) = sidecar {
            macros =
                macro_plan::discover(atlas, &view, root, s, objective, &loops, &excluded, known);
            macros.retain(|c| {
                parent.is_none_or(|p| p.candidate_id(&c.id, &c.members).is_some())
                    && resolve_candidate(atlas, c).is_some_and(|r| {
                        filter.candidate(&r)
                            && !parent.map_or_else(
                                || exhausted.contains(&(r.id, r.fn_hash)),
                                |p| {
                                    (p.parent_candidate_key(c))
                                        .is_some_and(|k| exhausted.contains(&k))
                                },
                            )
                            && !skip_ids.contains(&c.id)
                    })
            });
            let last = |c: &Candidate| demoted(&c.id, &c.members);
            macros = macro_plan::select_with_memory_with_coverage(
                atlas,
                &view,
                macros,
                queue.limit,
                last,
                coverage,
            );
        }
        if scope == Scope::Macro {
            return Ok(macros);
        }
    }
    loops.retain(|i| PERF_SMELLS.contains(&i.kind));
    loops.sort_by_key(|i| i.kind);
    let smells = smell_kinds(&loops);
    // of the smells only an allocation in a loop says something about memory
    let hot_op = HashSet::from([SmellKind::LoopHotOp]);

    let rank = |memory: bool| {
        let mut rows = Vec::new();
        // behind every one of `rows`: unattributed CPU, or memory that is all freed by the peak
        let mut secondary_rows = Vec::new();
        if let Some(s) = sidecar {
            for &f in view.snapshot.functions.values() {
                let id = f.id.as_str();
                let kinds = smells.get(id);
                if memory {
                    let kinds = kinds.filter(|k| k.contains(&SmellKind::LoopHotOp));
                    let kinds = kinds.map(|_| &hot_op);
                    let Some(m) = metric(&s.memory, f) else {
                        continue;
                    };
                    // only on the way to an allocation
                    if m.alloc_bytes == 0
                        && m.peak_live_bytes.unwrap_or(0) == 0
                        && m.alloc_pct <= 0.0
                        && m.peak_live_pct.unwrap_or(0.0) <= 0.0
                    {
                        continue;
                    }
                    let peak = m
                        .peak_live_pct
                        .map_or(String::new(), |p| format!("peakLivePct={p}, "));
                    let mut reason = format!(
                        "{peak}allocPct={}, allocBytes={}",
                        m.alloc_pct, m.alloc_bytes
                    );
                    if let Some(b) = m.blocks.filter(|&b| b > 0) {
                        reason.push_str(&format!(", blocks={b}, avgBytes={}", m.alloc_bytes / b));
                    }
                    if let Some(t) = m.total_alloc_pct.filter(|&t| t > m.alloc_pct + 1.0) {
                        reason.push_str(&format!(", totalAllocPct={t:.1}"));
                    }
                    let live = m.peak_live_pct.filter(|&p| p > 0.0);
                    let score = composite(live.unwrap_or(m.alloc_pct), kinds);
                    let tier = if live.is_none() && m.peak_live_pct.is_some() {
                        &mut secondary_rows
                    } else {
                        &mut rows
                    };
                    tier.push((f, "memory", score, m.alloc_pct, reason));
                } else if s.profile_source.as_deref() != Some("dhat")
                    && let Some(p) = metric(&s.profile, f)
                {
                    let unattr = unattributed_cpu_pct(&view, s, f);
                    let share = cpu_share(p);
                    if share <= 0.0 && unattr <= 0.0 {
                        continue;
                    }
                    let depth = index.by_id[id].loop_depth;
                    let mut reason = format!("selfPct={}, loopDepth={depth}", p.self_pct);
                    if unattr >= 1.0
                        && let Some(total) = p.total_pct
                    {
                        reason.push_str(&format!(
                            ", totalPct={total:.1}, unattributedPct={unattr:.1}"
                        ));
                    }
                    if share > 0.0 {
                        rows.push((f, "profile", composite(share, kinds), 0.0, reason));
                    } else {
                        let score = composite(unattr, kinds);
                        secondary_rows.push((f, "profile", score, 0.0, reason));
                    }
                }
            }
        }
        let mut smell_rows = Vec::new();
        for i in &loops {
            if !memory || i.kind == SmellKind::LoopHotOp {
                let f = view.snapshot.functions[i.target.as_str()];
                smell_rows.push((f, i.kind.as_str(), i.score, 0.0, i.reason.clone()));
            }
        }
        for group in [&mut rows, &mut secondary_rows] {
            group.sort_by(|a, b| {
                let fan_in = |f: &Function| index.by_id[f.id.as_str()].fan_in;
                // two equal peaks: the larger share of all allocations first
                (b.2.total_cmp(&a.2).then(b.3.total_cmp(&a.3))).then_with(|| {
                    by_score((0.0, fan_in(a.0), &a.0.id), (0.0, fan_in(b.0), &b.0.id))
                })
            });
        }
        for group in [&mut rows, &mut secondary_rows, &mut smell_rows] {
            group.retain(|(f, ..)| eligible(f));
            // Rank by cached reach before computing kinship and test paths for the selected IDs.
            group.sort_by_key(|(f, ..)| view.reached(&f.id) != Some(Reached::Command));
        }
        rows.extend(secondary_rows);
        (rows.into_iter(), smell_rows.into_iter())
    };
    let tiers = match objective {
        Objective::Runtime => {
            let (prof, smells) = rank(false);
            let mut tiers = vec![vec![prof]];
            tiers.extend(loop_tiers(smells, |(f, kind, ..)| {
                (view.reached(&f.id) != Some(Reached::Command), kind)
            }));
            tiers
        }
        Objective::Memory => {
            let (prof, smells) = rank(true);
            vec![vec![prof], vec![smells]]
        }
        Objective::Pareto => {
            let (cpu_prof, cpu_smells) = rank(false);
            let (mem_prof, mem_smells) = rank(true);
            vec![vec![cpu_prof, mem_prof], vec![cpu_smells, mem_smells]]
        }
    };
    let mut ranked: Vec<_> = in_turn(tiers, |(f, ..)| f.id.as_str()).collect();
    ranked.sort_by_cached_key(|(f, ..)| demoted(&f.id, &[]));
    let micro = (ranked.into_iter().take(queue.limit)).map(|(f, kind, score, _, reason)| {
        candidate(atlas, &view, f, kind.into(), score, reason, coverage)
    });
    if macros.is_empty() {
        let found = micro.collect();
        return select_target(atlas, &view, found, excluded, &filter, target, coverage);
    }
    let mut micro = micro;
    let mut macros = macros.into_iter();
    let mut micro_turn = true;
    let mut seen = HashSet::new();
    let mut mixed: Vec<_> = std::iter::from_fn(|| {
        let mut unique = |c: &Candidate| seen.insert(c.id.clone());
        let next = if micro_turn {
            micro.find(&mut unique).or_else(|| macros.find(unique))
        } else {
            macros.find(&mut unique).or_else(|| micro.find(unique))
        };
        micro_turn = !micro_turn;
        next
    })
    .take(memory.map_or(queue.limit, |_| usize::MAX))
    .collect();
    mixed.sort_by_cached_key(|c| demoted(&c.id, &c.members));
    mixed.truncate(queue.limit);
    Ok(mixed)
}

fn candidate(
    atlas: &Atlas,
    view: &View<'_>,
    f: &Function,
    kind: String,
    score: f64,
    reason: String,
    coverage: Option<&CoverageSidecar>,
) -> Candidate {
    let tests = match coverage {
        None => static_test_count_for(atlas, view, &f.id),
        Some(_) => tests_for(atlas, view, &[&f.id], coverage).tests.len(),
    };
    let commands = view.command_count_for(&f.id);
    with_counts(f, kind, score, reason, commands, tests)
}

fn with_counts(
    f: &Function,
    kind: String,
    score: f64,
    reason: String,
    commands: usize,
    tests: usize,
) -> Candidate {
    Candidate {
        commands,
        tests,
        file: f.file.clone(),
        line: f.line,
        id: f.id.clone(),
        kind,
        score,
        reason,
        members: Vec::new(),
        type_def: None,
        brief: None,
    }
}

/// Rank in the full view. File selectors form a union, intersected with the seed neighborhood.
pub fn pick_scoped(
    atlas: &Atlas,
    queue: &Queue,
    sidecar: Option<&MetricsSidecar>,
    readonly: &[String],
    scope: &TriageScope,
) -> anyhow::Result<TriageOutcome> {
    pick_scoped_with_coverage(atlas, queue, sidecar, readonly, scope, None)
}

/// [`pick_scoped`] whose test counts include what a coverage sidecar has.
pub fn pick_scoped_with_coverage(
    atlas: &Atlas,
    queue: &Queue,
    sidecar: Option<&MetricsSidecar>,
    readonly: &[String],
    scope: &TriageScope,
    coverage: Option<&CoverageSidecar>,
) -> anyhow::Result<TriageOutcome> {
    ranked_candidates(atlas, queue, sidecar, readonly, scope, None, coverage)
}

fn ranked_candidates(
    atlas: &Atlas,
    queue: &Queue,
    sidecar: Option<&MetricsSidecar>,
    readonly: &[String],
    scope: &TriageScope,
    target: Option<&str>,
    coverage: Option<&CoverageSidecar>,
) -> anyhow::Result<TriageOutcome> {
    let start = Instant::now();
    let expired = || {
        scope
            .time_budget_secs
            .is_some_and(|s| start.elapsed().as_secs() >= s)
    };
    let timeout = |scanned, scored| {
        Ok(TriageOutcome::TimedOut(IncompleteTriage {
            incomplete: true,
            reason: "time_budget_exceeded".into(),
            elapsed_ms: start.elapsed().as_millis() as u64,
            scanned,
            scored,
        }))
    };
    if expired() {
        return timeout(0, 0);
    }
    let view = &base_view(atlas)?;
    let Some(filter) = ScopeFilter::of_view(view, scope, expired)? else {
        return timeout(0, 0);
    };
    if expired() {
        return timeout(0, 0);
    }
    let (mode, limit) = (queue.mode, queue.limit);
    let index = compute_static_metrics(atlas, view);
    let scanned = index.by_id.len();
    if expired() {
        return timeout(scanned, 0);
    }
    let (kinds, sort_by): (&[SmellKind], _) = match mode {
        Mode::Struct => (
            &[SmellKind::GodFunction, SmellKind::Hub, SmellKind::Duplicate],
            HotspotSort::Score,
        ),
        Mode::Perf => (&PERF_SMELLS, HotspotSort::Profile),
    };
    // the kinds in the order above (their scores do not compare), each in the engine's order
    let options = SmellOptions::default();
    let mut smelly = SmellsResult::of_kinds(kinds, atlas, view, &index, None, &options).items;
    if expired() {
        return timeout(scanned, 0);
    }
    smelly.sort_by_key(|i| kinds.iter().position(|k| *k == i.kind));
    let smells = smell_kinds(&smelly);
    let smelly = smelly.into_iter();
    // a duplicate names its hash: its first function stands for the group
    let smelly = smelly.map(|i| {
        let id = i.metrics["functions"][0]["id"].as_str();
        let id = Cow::Owned(id.unwrap_or(&i.target).to_string());
        (id, i.kind.as_str(), i.score, i.reason)
    });
    let options = HotspotOptions {
        sort_by,
        ..HotspotOptions::default()
    };
    // without a profile every row would be dropped below
    let unprofiled = mode == Mode::Perf && sidecar.is_none_or(|s| s.profile.is_empty());
    let hot = if unprofiled {
        Vec::new()
    } else {
        HotspotsResult::ranked(view, &index, sidecar, &options)
    };
    if expired() {
        return timeout(scanned, 0);
    }
    let rows = hot.into_iter().filter_map(|r| {
        let m = r.metrics;
        let row = |kind, score, reason| Some((r.id, m.fan_in, kind, score, reason));
        match (mode, &r.profile) {
            (Mode::Perf, Some(p)) if cpu_share(p) > 0.0 => {
                let reason = format!("selfPct={}, loopDepth={}", p.self_pct, m.loop_depth);
                row("profile", composite(cpu_share(p), smells.get(r.id)), reason)
            }
            (Mode::Perf, _) => None,
            (Mode::Struct, _) => {
                let (lines, cyc, fan_in, fan_out) = (m.lines, m.cyclomatic, m.fan_in, m.fan_out);
                let reason =
                    format!("lines={lines}, cyclomatic={cyc}, fanIn={fan_in}, fanOut={fan_out}");
                row("hotspot", r.score, reason)
            }
        }
    });
    let mut rows: Vec<_> = rows.collect();
    if mode == Mode::Perf {
        rows.sort_by(|a, b| by_score((a.3, a.1, a.0), (b.3, b.1, b.0)));
    }
    let rows = (rows.into_iter())
        .map(|(id, _, kind, score, reason)| (Cow::Borrowed(id), kind, score, reason));
    let found: Box<dyn Iterator<Item = _>> = match mode {
        Mode::Struct => Box::new(smelly.chain(rows)),
        Mode::Perf => Box::new(rows.chain(smelly)),
    };

    let excluded = excluder(queue, readonly);
    let tests = StaticTestReach::new(atlas, view);
    let tested = (mode == Mode::Struct).then(|| tests.functions_reached_by_any_test());
    let mut seen = FxHashSet::default();
    let mut out = Vec::new();
    for (id, kind, score, reason) in found {
        if expired() {
            return timeout(scanned, seen.len());
        }
        if let Some((n, _, &f)) = view.snapshot.functions.get_full(&*id)
            && !excluded(&f.file)
            && filter.function(f)
        {
            seen.insert(n);
            let key = (
                view.reached(&id) != Some(Reached::Command),
                tested.as_ref().is_some_and(|t| !t[n]),
            );
            out.push((key, n as Node, f, kind, score, reason));
        }
    }
    let scored = seen.len();
    out.sort_by_key(|r| r.0);
    let tiers = loop_tiers(out, |r| (r.0.0, r.3));
    let out: Vec<_> = in_turn(tiers, |r| r.1).take(limit).collect();
    let nodes: Vec<_> = out.iter().map(|r| r.1).collect();
    if expired() {
        return timeout(scanned, scored);
    }
    let Some(commands) = view.command_counts_while(&nodes, || !expired()) else {
        return timeout(scanned, scored);
    };
    let counts = match coverage {
        None => tests.counts_while(&nodes, || !expired()),
        Some(_) => (out.iter())
            .map(|r| (!expired()).then(|| tests_for(atlas, view, &[&r.2.id], coverage).tests.len()))
            .collect(),
    };
    let Some(counts) = counts else {
        return timeout(scanned, scored);
    };
    let winners = out
        .into_iter()
        .enumerate()
        .map(|(i, (_, _, f, kind, score, reason))| {
            with_counts(f, kind.into(), score, reason, commands[i], counts[i])
        })
        .collect();
    if expired() {
        return timeout(scanned, scored);
    }
    select_target(atlas, view, winners, excluded, &filter, target, coverage)
        .map(TriageOutcome::Complete)
}

/// The longest list in a brief.
const BRIEF_ITEMS: usize = 8;

/// Fills in the `brief` of each candidate the atlas still has: what was seen, what may be done about
/// it and what to check. `root`, the checkout, is where a benchmark folder or a type definition is
/// looked for.
pub fn attach_briefs(
    atlas: &Atlas,
    candidates: &mut [Candidate],
    sidecar: Option<&MetricsSidecar>,
    root: Option<&Path>,
) -> anyhow::Result<()> {
    attach_briefs_with_coverage(atlas, candidates, sidecar, root, None)
}

/// [`attach_briefs`] with the tests a coverage sidecar has.
pub fn attach_briefs_with_coverage(
    atlas: &Atlas,
    candidates: &mut [Candidate],
    sidecar: Option<&MetricsSidecar>,
    root: Option<&Path>,
    coverage: Option<&CoverageSidecar>,
) -> anyhow::Result<()> {
    let view = base_view(atlas)?;
    let index = compute_static_metrics(atlas, &view);
    let options = SmellOptions::default();
    let smells = SmellsResult::of_kinds(&PERF_SMELLS, atlas, &view, &index, None, &options).items;
    let refs = build_refs_index(atlas);
    for c in candidates {
        if let Some(r) = resolve_candidate(atlas, c) {
            let mut brief = brief(
                atlas, &view, &index, &smells, &refs, sidecar, coverage, c, &r,
            );
            if let Some(root) = root {
                let def = r
                    .type_def
                    .or_else(|| resolve_macro_type_def(atlas, root, &c.id));
                if let Some((file, line)) = def {
                    brief.evidence.push(format!("shared type at {file}:{line}"));
                }
                if let Some(dir) = benchmarks(root, &r.member_files[0]) {
                    brief.suggested_benchmark = Some(format!("the benchmarks in `{dir}`"));
                }
            }
            c.brief = Some(brief);
        }
    }
    Ok(())
}

/// The benchmark folder nearest to `file`, from its own folder up to `root`.
fn benchmarks(root: &Path, file: &str) -> Option<String> {
    let file = slashes(file);
    let folders = Path::new(&*file).ancestors().skip(1);
    folders
        .flat_map(|d| ["benches", "bench", "benchmarks"].map(|name| d.join(name)))
        .find(|d| root.join(d).is_dir())
        .map(|d| slashes(&d.to_string_lossy()).into_owned())
}

#[allow(clippy::too_many_arguments)]
fn brief(
    atlas: &Atlas,
    view: &View<'_>,
    index: &StaticMetricsIndex,
    smells: &[SmellItem],
    refs: &RefsIndex,
    sidecar: Option<&MetricsSidecar>,
    coverage: Option<&CoverageSidecar>,
    c: &Candidate,
    r: &ResolvedCandidate,
) -> CandidateBrief {
    let ids: Vec<&str> = r.members.iter().map(String::as_str).collect();
    let mut evidence = vec![format!("{}: {}", c.kind, c.reason)];
    let mut measured = false;
    for &id in &ids {
        let (f, m) = (view.snapshot.functions[id], index.by_id[id]);
        let mut line = format!(
            "`{id}`: lines={}, cyclomatic={}, loopDepth={}, fanIn={}, fanOut={}",
            m.lines, m.cyclomatic, m.loop_depth, m.fan_in, m.fan_out
        );
        if let Some(s) = sidecar {
            let (cpu, mem) = macro_plan::shares(s, f);
            for (label, share) in [("cpu", cpu), ("memory", mem)] {
                if share > 0.0 {
                    let _ = write!(line, ", {label} {share:.1}%");
                }
            }
            if let Some(p) = metric(&s.profile, f)
                && let Some(ext) = p.external_self_pct.filter(|&ext| ext >= 1.0)
                && !p.external_callees.is_empty()
            {
                let _ = write!(line, ", external {ext:.1}%{}", external_via(p));
            }
            let ambiguous = metric(&s.profile, f).is_some_and(|p| p.ambiguous)
                || metric(&s.memory, f).is_some_and(|m| m.ambiguous);
            measured |= !ambiguous && cpu.max(mem) >= 1.0;
        }
        evidence.push(line);
    }
    let own = smells.iter().filter(|i| {
        ids.contains(&i.target.as_str()) && (i.kind.as_str(), &i.reason) != (&c.kind, &c.reason)
    });
    evidence.extend(own.take(BRIEF_ITEMS).map(|i| {
        let line = i.line.unwrap_or_default();
        format!(
            "{} in `{}` at line {line}: {}",
            i.kind.as_str(),
            i.target,
            i.reason
        )
    }));

    let outside = |users: &mut dyn Iterator<Item = &String>| {
        let users = users.filter(|u| !ids.contains(&u.as_str()));
        users.collect::<BTreeSet<_>>().len()
    };
    let mut side_effects = BTreeSet::new();
    if let Some(all) = &atlas.refs {
        for u in ids.iter().filter_map(|&id| all.by_fn.get(id)).flatten() {
            let Some(s) = all
                .symbols
                .get(u.sym as usize)
                .filter(|_| u.access & 6 != 0)
            else {
                continue;
            };
            side_effects.insert(format!(
                "{} {} `{}`; other functions using it: {}",
                if u.access & 2 != 0 {
                    "writes"
                } else {
                    "may write"
                },
                s.kind.as_str(),
                s.name,
                outside(&mut refs.by_sym[u.sym as usize].iter().map(|user| &user.0))
            ));
        }
    }
    for shared in atlas.couplings.iter().flatten() {
        if shared.functions.iter().any(|f| ids.contains(&f.as_str())) {
            let others = outside(&mut shared.functions.iter());
            side_effects.insert(format!(
                "shares `{}`; other functions: {others}",
                shared.label
            ));
        }
    }

    let found = tests_for(atlas, view, &ids, coverage);
    let tests = found.tests;
    let commands: BTreeSet<_> = (ids.iter().flat_map(|id| view.kinship(id)))
        .map(|k| k.command.id.clone())
        .collect();
    let confidence = match (measured, !tests.is_empty()) {
        // a test only mapped to the file may not run the function
        (true, true) if tests.iter().any(|t| !t.is_file_map()) => Confidence::High,
        (false, false) => Confidence::Low,
        // read off the text alone
        (false, true) if c.kind == SmellKind::RedundantCall.as_str() => Confidence::Low,
        _ => Confidence::Medium,
    };
    CandidateBrief {
        evidence,
        hypothesis: hypothesis(&c.kind).into(),
        side_effects: side_effects.into_iter().take(BRIEF_ITEMS).collect(),
        confidence,
        relevant_tests: (tests.iter().take(BRIEF_ITEMS))
            .map(|t| format!("{}{}", t.name, file_map_mark(t)))
            .collect(),
        tests_reason: found.zero_tests_reason,
        suggested_benchmark: (commands.first())
            .map(|c| format!("command `{c}`, timed before and after")),
        affected_commands: commands.into_iter().take(BRIEF_ITEMS).collect(),
    }
}

/// What follows the name of a test that is only mapped to the file.
pub(crate) fn file_map_mark(t: &TestMatch) -> &'static str {
    if t.is_file_map() { " [file_map]" } else { "" }
}

fn hypothesis(kind: &str) -> &'static str {
    match kind {
        "nested_loop" => {
            "The callee loops on every pass of the caller's loop: hoisting, batching or caching the call may cut the multiplied work."
        }
        "loop_hot_op" => {
            "The loop allocates, locks or does I/O on every pass: reusing a buffer or moving the operation out of the loop may save it."
        }
        "redundant_call" => {
            "A call may be repeated or its result unused (a heuristic): keep one result if the call turns out to have no side effects that matter."
        }
        "profile" => {
            "The function takes a measured share of CPU time: less work here should show in the total."
        }
        "memory" => {
            "The function holds or allocates a measured share of memory: fewer or smaller allocations here should show in the total."
        }
        "duplicate" => "The same body exists more than once: one shared function would do.",
        "god_function" | "hub" => {
            "The function does or connects too much: splitting it along its branches may make it simpler."
        }
        k if k.starts_with("macro_") => {
            "The members work on the same data or path: a change across them may save what no single one can."
        }
        _ => {
            "The function ranks high on size, branches and connections: simplifying it may pay off."
        }
    }
}

/// `brief` as a Markdown list.
pub fn brief_markdown(brief: &CandidateBrief) -> String {
    let mut out = format!("- hypothesis: {}\n", brief.hypothesis);
    let confidence = match brief.confidence {
        Confidence::High => "high",
        Confidence::Medium => "medium",
        Confidence::Low => "low",
    };
    let _ = writeln!(out, "- confidence: {confidence}");
    for (label, items) in [
        ("evidence", &brief.evidence),
        ("side effects", &brief.side_effects),
        ("tests", &brief.relevant_tests),
        ("commands", &brief.affected_commands),
    ] {
        if !items.is_empty() {
            let _ = writeln!(out, "- {label}:\n  - {}", items.join("\n  - "));
        } else if label == "tests"
            && let Some(reason) = brief.tests_reason
        {
            let _ = writeln!(out, "- tests: 0 (reason: {})", reason.as_str());
        }
    }
    if let Some(benchmark) = &brief.suggested_benchmark {
        let _ = writeln!(out, "- benchmark: {benchmark}");
    }
    out
}

/// The candidates as a Markdown report, each with its brief when it has one.
pub fn format_markdown(candidates: &[Candidate]) -> String {
    let mut out = String::from("# Triage candidates\n");
    for (n, c) in candidates.iter().enumerate() {
        let _ = write!(
            out,
            "\n## {}. `{}`\n\n- {} (score {:.2}): {}\n- at {}:{}, reached by {} commands and {} tests\n",
            n + 1,
            c.id,
            c.kind,
            c.score,
            c.reason,
            c.file,
            c.line,
            c.commands,
            c.tests
        );
        if let Some(brief) = &c.brief {
            out.push_str(&brief_markdown(brief));
        }
    }
    out
}

#[cfg(test)]
pub fn triage(
    atlas: &Atlas,
    mode: Mode,
    sidecar: Option<&MetricsSidecar>,
    limit: usize,
) -> anyhow::Result<Vec<Candidate>> {
    let mut queue = crate::fixture::run_args(&[]).queue;
    queue.mode = mode;
    queue.limit = limit;
    candidates(atlas, &queue, sidecar, &[], None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::atlas;

    fn paired() -> (Atlas, MetricsSidecar) {
        let a = atlas(
            &[
                ("a", 1, "fn a() {}"),
                ("b", 2, "fn b() {}"),
                ("c", 3, "fn c() {}"),
                ("d", 4, "fn d() {}"),
            ],
            &[("a", "b", 0), ("c", "d", 0)],
            &["b"],
            &["a", "c"],
        );
        let s = MetricsSidecar::from_json(
            r#"{"schema":"repo-atlas-metrics/1",
            "profile":{"a":{"selfPct":8},"b":{"selfPct":7},"c":{"selfPct":3},"d":{"selfPct":2}}}"#,
        )
        .unwrap();
        (a, s)
    }

    #[test]
    fn base_view_leaves_commits_out_and_refuses_a_bad_policy() {
        let (a, _) = paired();
        let mut json = serde_json::to_value(&a).unwrap();
        json["commits"] = serde_json::json!([
            {"sha": "1", "delta": {"functions": {"removed": ["b"]}}}
        ]);
        json["policy"] = serde_json::json!({"fullRunPaths": [r"\.cmake$"]});
        let mut later = Atlas::from_value(json).unwrap();
        for atlas in [&a, &later] {
            let engine = Engine::new(atlas).unwrap().view(0);
            let view = base_view(atlas).unwrap();
            assert_eq!(view.snapshot, engine.snapshot);
            assert!(view.graph.node("b").is_some());
        }
        later.policy.as_mut().unwrap().full_run_paths = vec!["(".into()];
        assert_eq!(
            base_view(&later).err().unwrap().to_string(),
            Engine::new(&later).err().unwrap().to_string()
        );
    }

    #[test]
    fn resolution_preserves_micro_json_and_hashes_sorted_members_only() {
        let (mut a, s) = paired();
        let mut c = ranked(&a, &s, Objective::Runtime, 1).remove(0);
        assert_eq!(
            serde_json::to_string(&c).unwrap(),
            r#"{"id":"a","kind":"profile","file":"src/lib.rs","line":1,"score":8.0,"reason":"selfPct=8, loopDepth=0","commands":1,"tests":0}"#
        );
        let single = resolve_candidate(&a, &c).unwrap();
        assert_eq!(
            serde_json::from_value::<Candidate>(serde_json::json!(c)).unwrap(),
            c
        );
        assert_eq!(single.fn_hash, "a");
        assert_eq!(single.members, ["a"]);
        assert_eq!(single.member_files, ["src/lib.rs"]);
        c.id = "macro:chain:a".into();
        c.members = vec!["a".into(), "b".into(), "c".into()];
        a.base.functions[2].file = "c.rs".into();
        let r = resolve_candidate(&a, &c).unwrap();
        assert_eq!(r.file, "src/lib.rs");
        assert_eq!(
            r.fn_hash,
            &atlas_model::hash::file_hash(b"a\0a\nb\0b\nc\0c\n")[..16]
        );
        assert_eq!(r.member_files, ["src/lib.rs", "c.rs"]);
        c.members.reverse();
        c.type_def = Some(("types.rs".into(), 22));
        let restored: Candidate = serde_json::from_value(serde_json::json!(c)).unwrap();
        assert_eq!(restored.members, c.members);
        assert_eq!(restored.type_def, None);
        let other = resolve_candidate(&a, &c).unwrap();
        assert_eq!(other.fn_hash, r.fn_hash);
        assert_eq!(other.file, "types.rs");
        a.base.functions[1].hash = "changed".into();
        assert_ne!(resolve_candidate(&a, &c).unwrap().fn_hash, r.fn_hash);
        a.base.functions.remove(1);
        assert!(resolve_candidate(&a, &c).is_none());
    }

    #[test]
    fn exhausted_and_skipped_anchors_do_not_suppress_overlapping_clusters_at_limit_one() {
        let (a, s) = paired();
        let q = crate::fixture::run_args(&["--limit", "1"]).queue;
        let pick = |exhausted: &HashSet<_>, skip: &HashSet<_>| {
            rsi_candidates_with_scope(
                &a,
                &q,
                Objective::Runtime,
                Some(&s),
                &[],
                exhausted,
                skip,
                None,
                Scope::Macro,
                Path::new("."),
            )
            .unwrap()
            .remove(0)
        };
        let winner = pick(&HashSet::new(), &HashSet::new());
        assert_eq!(winner.id, "macro:chain:a");
        let r = resolve_candidate(&a, &winner).unwrap();
        let exhausted = HashSet::from([(r.id.clone(), r.fn_hash)]);
        assert_eq!(pick(&exhausted, &HashSet::new()).id, "macro:chain:b");
        assert_eq!(
            pick(&HashSet::new(), &HashSet::from([r.id])).id,
            "macro:chain:b"
        );
        assert_eq!(
            pick(&exhausted, &HashSet::from(["macro:chain:b".into()])).id,
            "macro:chain:c"
        );
    }

    /// The log of a run that only takes its candidates from an atlas names the functions of the
    /// parent, each by the id and hash it has there.
    #[test]
    fn a_parent_map_finds_an_exhausted_candidate_by_the_key_of_the_parent() {
        let (triage, s) = paired();
        let mut parent = triage.clone();
        for f in &mut parent.base.functions {
            f.id = format!("core::{}", f.id);
            f.hash = format!("parent-{}", f.hash);
        }
        let map = ParentMap::new(&triage, &parent);
        let q = crate::fixture::run_args(&["--limit", "1"]).queue;
        let pick = |scope, exhausted: &HashSet<(String, String)>| {
            rsi_candidates_scoped_with_memory(
                &triage,
                &q,
                Objective::Runtime,
                Some(&s),
                &[],
                exhausted,
                &HashSet::new(),
                None,
                scope,
                Path::new("."),
                &Default::default(),
                None,
                Some(&map),
            )
            .unwrap()
            .remove(0)
        };
        for (scope, micro) in [(Scope::Micro, true), (Scope::Macro, false)] {
            let winner = pick(scope, &HashSet::new());
            assert_eq!(winner.members.is_empty(), micro);
            // as a round logs it: the candidate of the parent, resolved in the parent's base
            let logged = resolve_candidate(&parent, &map.candidate(winner.clone()).unwrap());
            let logged = logged.map(|r| (r.id, r.fn_hash)).unwrap();
            let own = resolve_candidate(&triage, &winner).unwrap();
            let own = (own.id, own.fn_hash);
            assert!(logged.0 != own.0 && logged.1 != own.1, "{logged:?} {own:?}");
            assert_eq!(pick(scope, &HashSet::from([own])).id, winner.id);
            let next = pick(scope, &HashSet::from([logged]));
            assert_ne!(next.id, winner.id);
            assert_eq!(next.members.is_empty(), micro);
        }
    }

    #[test]
    fn hybrid_alternates_and_drains_remaining_tier_while_target_is_always_micro() {
        let (a, s) = paired();
        let pick = |scope, readonly: &[String], target, limit| {
            let mut q = crate::fixture::run_args(&[]).queue;
            q.limit = limit;
            rsi_candidates_with_scope(
                &a,
                &q,
                Objective::Runtime,
                Some(&s),
                readonly,
                &HashSet::new(),
                &HashSet::new(),
                target,
                scope,
                Path::new("."),
            )
        };
        let all = pick(Scope::Hybrid, &[], None, 10).unwrap();
        assert_eq!(
            ids(&all),
            [
                ("a", "profile"),
                ("macro:chain:a", "macro_chain"),
                ("b", "profile"),
                ("macro:chain:c", "macro_chain"),
                ("c", "profile"),
                ("d", "profile")
            ]
        );
        assert_eq!(pick(Scope::Hybrid, &[], None, 3).unwrap(), all[..3]);
        for scope in [Scope::Hybrid, Scope::Macro] {
            assert_eq!(
                ids(&pick(scope, &[], Some("b"), 2).unwrap()),
                [("b", "profile")]
            );
            assert!(pick(scope, &["src/".into()], Some("b"), 2).is_err());
        }
    }

    fn run_ids(
        a: &Atlas,
        s: &MetricsSidecar,
        kind: Scope,
        limit: usize,
        target: Option<&str>,
        scope: &TriageScope,
    ) -> anyhow::Result<Vec<String>> {
        let mut q = crate::fixture::run_args(&[]).queue;
        q.limit = limit;
        let none = Default::default();
        let found = rsi_candidates_scoped(
            a,
            &q,
            Objective::Runtime,
            Some(s),
            &[],
            &none,
            &Default::default(),
            target,
            kind,
            Path::new("."),
            scope,
        )?;
        Ok(found.into_iter().map(|c| c.id).collect())
    }

    #[test]
    fn run_scope_filters_micro_macro_and_target_before_the_limit() {
        let (mut a, s) = paired();
        a.base.commands[1].label = "serve".into();
        let seed = |id: &str| run_scope(&[id.into()], None, None, &[]);
        assert_eq!(seed("a").direction, SeedDirection::Callees);
        let pick =
            |kind, limit, target, scope: &TriageScope| run_ids(&a, &s, kind, limit, target, scope);
        assert_eq!(pick(Scope::Micro, 1, None, &seed("serve")).unwrap(), ["c"]);
        assert_eq!(
            pick(Scope::Micro, 9, None, &seed("serve")).unwrap(),
            ["c", "d"]
        );
        assert_eq!(
            pick(Scope::Macro, 1, None, &seed("serve")).unwrap(),
            ["macro:chain:c"]
        );
        // One member outside the scope drops the cluster.
        let root = run_scope(&["serve".into()], None, Some(0), &[]);
        assert_eq!(pick(Scope::Hybrid, 9, None, &root).unwrap(), ["c"]);
        assert_eq!(pick(Scope::Micro, 9, Some("d"), &seed("c")).unwrap(), ["d"]);
        let err = pick(Scope::Micro, 9, Some("b"), &seed("c")).unwrap_err();
        assert!(err.to_string().contains("outside the scope"), "{err}");
        assert!(pick(Scope::Micro, 9, None, &seed("absent")).is_err());
        a.base.commands[0].label = "serve".into();
        let err = run_ids(&a, &s, Scope::Micro, 9, None, &seed("serve")).unwrap_err();
        assert!(err.to_string().contains("ambiguous seed serve"), "{err}");
    }

    #[test]
    fn include_prefix_covers_the_type_definition_of_a_cluster() {
        let (mut a, s) = paired();
        a.refs = Some(
            serde_json::from_value(serde_json::json!({
                "symbols": [{"symbol": "T", "name": "T", "kind": "type", "file": "inc/t.h", "line": 1}],
                "byFn": {"a": [{"sym": 0}], "b": [{"sym": 0}]}
            }))
            .unwrap(),
        );
        a.base.edges.clear();
        let pick = |prefixes: &[&str]| {
            let prefixes: Vec<_> = prefixes.iter().map(|p| p.to_string()).collect();
            let scope = run_scope(&[], None, None, &prefixes);
            run_ids(&a, &s, Scope::Macro, 9, None, &scope).unwrap()
        };
        assert_eq!(pick(&[]), ["macro:type:T"]);
        assert_eq!(pick(&["src", "inc"]), ["macro:type:T"]);
        assert!(pick(&["src"]).is_empty());
        assert!(pick(&["inc"]).is_empty());
    }

    #[test]
    fn unlimited_command_seed_follows_call_contexts() {
        use atlas_model::schema::EdgeContext;
        let mut a = atlas(
            &[("a", 1, ""), ("b", 2, ""), ("c", 3, ""), ("d", 4, "")],
            &[("a", "b", 0), ("b", "c", 0), ("b", "d", 0)],
            &[],
            &["a"],
        );
        a.base.commands[0].id = "cmd".into();
        let ctx = |from: Option<&str>, to: Option<&str>| {
            Some(vec![EdgeContext {
                from: from.map(Into::into),
                to: to.map(Into::into),
            }])
        };
        a.base.edges[0].ctx = ctx(None, Some("x"));
        a.base.edges[1].ctx = ctx(Some("x"), None);
        a.base.edges[2].ctx = ctx(Some("y"), None);
        let nodes = |seed: &str, depth| {
            let scope = run_scope(&[seed.into()], None, depth, &[]);
            let filter = ScopeFilter::new(&a, &scope).unwrap();
            let mut ids: Vec<_> = filter.ids.unwrap().into_iter().collect();
            ids.sort();
            ids.concat()
        };
        assert_eq!(nodes("cmd", None), "abc");
        assert_eq!(nodes("a", None), "abcd");
        assert_eq!(nodes("cmd", Some(1)), "ab");
        assert_eq!(nodes("cmd", Some(0)), "a");
    }

    fn ids(found: &[Candidate]) -> Vec<(&str, &str)> {
        (found.iter().map(|c| (c.id.as_str(), c.kind.as_str()))).collect()
    }

    fn scoped(
        a: &Atlas,
        queue: &Queue,
        sidecar: Option<&MetricsSidecar>,
        scope: &TriageScope,
    ) -> Vec<Candidate> {
        let TriageOutcome::Complete(found) = pick_scoped(a, queue, sidecar, &[], scope).unwrap()
        else {
            panic!("unexpected timeout")
        };
        found
    }

    #[test]
    fn e01_3_files_preserve_global_scores_order_and_outside_reach() {
        let (mut a, s) = paired();
        for (f, file) in
            a.base
                .functions
                .iter_mut()
                .zip(["lib2/a.rs", r"lib\b.rs", "lib/c.rs", "extra/d.rs"])
        {
            f.file = file.into();
        }
        a.base.functions[0].end_line = Some(210);
        a.base.functions[2].end_line = Some(150);
        a.tests.as_mut().unwrap()[0].entry = Some(vec!["a".into()]);
        let mut q = crate::fixture::run_args(&["--limit", "1000000"]).queue;
        for mode in [Mode::Struct, Mode::Perf] {
            q.mode = mode;
            let full = candidates(&a, &q, Some(&s), &[], None).unwrap();
            assert_eq!(full.len(), 4);
            let b = full.iter().find(|c| c.id == "b").unwrap();
            assert_eq!((b.commands, b.tests), (1, 1));
            assert_eq!(full[0].id, "a");
            for (prefix, files, keep) in [
                (vec![r"lib\".into()], vec![], "bc"),
                (
                    vec![],
                    vec!["./lib/b.rs".into(), r"extra\d.rs".into()],
                    "bd",
                ),
                (vec!["lib/".into()], vec!["extra/d.rs".into()], "bcd"),
            ] {
                let scope = TriageScope {
                    include_prefix: prefix,
                    files_from: files,
                    ..TriageScope::default()
                };
                let expected: Vec<_> = full
                    .iter()
                    .filter(|c| keep.contains(&c.id))
                    .cloned()
                    .collect();
                assert_eq!(scoped(&a, &q, Some(&s), &scope), expected);
                let mut one = q.clone();
                one.limit = 1;
                assert_eq!(scoped(&a, &one, Some(&s), &scope), expected[..1]);
            }
        }
        let scope = TriageScope {
            include_prefix: vec!["lib".into()],
            ..TriageScope::default()
        };
        q.exclude_prefix.push("lib/b.rs".into());
        let TriageOutcome::Complete(found) =
            pick_scoped(&a, &q, Some(&s), &["lib/c".into()], &scope).unwrap()
        else {
            panic!("unexpected timeout")
        };
        assert!(found.is_empty());
    }

    #[test]
    fn e01_3_seed_directions_depth_intersection_and_resolution_order() {
        let mut a = atlas(
            &[
                ("a", 1, ""),
                ("b", 2, ""),
                ("c", 3, ""),
                ("d", 4, ""),
                ("e", 5, ""),
            ],
            &[
                ("a", "b", 0),
                ("b", "c", 0),
                ("c", "d", 0),
                ("d", "c", 0),
                ("e", "d", 0),
            ],
            &["a"],
            &["a"],
        );
        let f = &mut a.base.functions;
        f[0].name = "shared".into();
        f[0].symbol = Some("b".into());
        f[1].symbol = Some("usr".into());
        f[1].name = "unique".into();
        f[2].name = "usr".into();
        f[2].symbol = Some("collision".into());
        f[2].file = "other/c.rs".into();
        f[3].name = "shared".into();
        f[3].symbol = Some("collision".into());
        let q = crate::fixture::run_args(&[]).queue;
        let mut scope = TriageScope {
            seeds: vec!["b".into()],
            ..TriageScope::with_default_depth()
        };
        let check = |scope: &TriageScope, expected: &[&str]| {
            let found = scoped(&a, &q, None, scope);
            let mut ids = found.iter().map(|c| c.id.as_str()).collect::<Vec<_>>();
            ids.sort();
            assert_eq!(ids, expected);
        };
        check(&scope, &["a", "b", "c"]);
        scope.direction = SeedDirection::Callers;
        check(&scope, &["a", "b"]);
        scope.direction = SeedDirection::Callees;
        check(&scope, &["b", "c"]);
        scope.depth = Some(2);
        check(&scope, &["b", "c", "d"]);
        scope.direction = SeedDirection::Both;
        scope.depth = Some(3);
        check(&scope, &["a", "b", "c", "d", "e"]);
        scope.direction = SeedDirection::Callees;
        scope.include_prefix = vec!["src".into()];
        check(&scope, &["b", "d"]);
        scope.include_prefix.clear();
        scope.files_from = vec!["other/c.rs".into(), "unrelated".into()];
        check(&scope, &["c"]);
        scope.files_from.clear();
        scope.depth = Some(0);
        for seed in ["b", "usr", "unique"] {
            scope.seeds = vec![seed.into()];
            check(&scope, &["b"]);
        }
        scope.seeds.extend(["b".into(), "e".into()]);
        check(&scope, &["b", "e"]);
        for (seed, message) in [
            ("collision", "c, d"),
            ("shared", "a, d"),
            ("absent", "not found"),
        ] {
            scope.seeds = vec![seed.into()];
            let error = pick_scoped(&a, &q, None, &[], &scope)
                .unwrap_err()
                .to_string();
            assert!(error.contains(seed) && error.contains(message), "{error}");
        }
    }

    #[test]
    fn e01_3_rank_reach_before_limiting_even_when_the_hottest_row_is_unreached() {
        let (mut a, mut s) = paired();
        a.base.commands.remove(0);
        a.base.functions[0].end_line = Some(99);
        s.profile.get_mut("a").unwrap().self_pct = 98.0;
        let mut q = crate::fixture::run_args(&["--limit", "1"]).queue;
        for mode in [Mode::Struct, Mode::Perf] {
            q.mode = mode;
            let one = candidates(&a, &q, Some(&s), &[], None).unwrap();
            assert_eq!(one.len(), 1);
            assert_eq!(one[0].commands, 1);
            let full = triage(&a, mode, Some(&s), 1_000_000).unwrap();
            assert_eq!(one, full[..1]);
        }
    }

    #[test]
    fn e01_3_guarded_call_is_uncovered_even_when_its_command_reaches_it() {
        use atlas_model::schema::{EdgeContext, TestEntryCtx};
        let mut a = atlas(
            &[
                ("entry", 1, "fn entry() {}"),
                ("guarded", 2, "fn guarded() {}"),
                ("plain", 3, "fn plain() {}"),
            ],
            &[("entry", "guarded", 0), ("entry", "plain", 0)],
            &["entry"],
            &["entry"],
        );
        a.base.functions[0].file = "driver.rs".into();
        a.base.functions[1].end_line = Some(200);
        a.base.edges[0].ctx = Some(vec![EdgeContext {
            from: Some("run".into()),
            to: None,
        }]);
        a.tests.as_mut().unwrap()[0].entry_ctx = Some(vec![TestEntryCtx {
            entry: "entry".into(),
            ctx: vec!["version".into()],
        }]);
        let mut q = crate::fixture::run_args(&["--exclude-prefix", "driver.rs"]).queue;
        let all = candidates(&a, &q, None, &[], None).unwrap();
        assert_eq!(
            ids(&all),
            [("plain", "hotspot"), ("guarded", "god_function")]
        );
        assert_eq!((all[0].tests, all[1].tests), (1, 0));
        assert_eq!((all[0].commands, all[1].commands), (1, 1));
        q.limit = 1;
        assert_eq!(candidates(&a, &q, None, &[], None).unwrap(), all[..1]);
        let explicit = candidates(&a, &q, None, &[], Some("guarded")).unwrap();
        assert_eq!(ids(&explicit), [("guarded", "target")]);
        assert_eq!((explicit[0].commands, explicit[0].tests), (1, 0));
        assert!(candidates(&a, &q, None, &[], Some("entry")).is_err());
    }

    #[test]
    fn e01_4_large_graph_and_zero_budget() {
        let names: Vec<_> = (0..10_001).map(|n| format!("f{n}")).collect();
        let functions: Vec<_> = names
            .iter()
            .map(|id| (id.as_str(), 1, "fn f() {}"))
            .collect();
        let edges: Vec<_> = names
            .windows(2)
            .map(|p| (p[0].as_str(), p[1].as_str(), 0))
            .collect();
        let a = atlas(&functions, &edges, &["f9990"], &["f0"]);
        let q = crate::fixture::run_args(&["--limit", "5"]).queue;
        let start = Instant::now();
        let found = scoped(&a, &q, None, &TriageScope::default());
        eprintln!("10,001-function triage took {:?}", start.elapsed());
        assert_eq!(found.len(), 5);
        assert!(found.iter().all(|c| (c.commands, c.tests) == (1, 1)));
        let scope = TriageScope {
            time_budget_secs: Some(0),
            ..TriageScope::default()
        };
        let TriageOutcome::TimedOut(t) = pick_scoped(&a, &q, None, &[], &scope).unwrap() else {
            panic!("zero budget must not return candidates")
        };
        assert_eq!(
            serde_json::to_value(&t).unwrap(),
            serde_json::json!({
                "incomplete": true, "reason": "time_budget_exceeded", "elapsedMs": t.elapsed_ms,
                "scanned": 0, "scored": 0
            })
        );
    }

    #[test]
    fn rsi_fills_the_limit_after_skipping_exhausted_and_completed_functions() {
        let mut a = atlas(
            &[
                ("a", 1, "fn a() {}"),
                ("b", 2, "fn b() {}"),
                ("c", 3, "fn c() {}"),
            ],
            &[],
            &[],
            &[],
        );
        let s = MetricsSidecar::from_json(
            r#"{"schema":"repo-atlas-metrics/1",
            "profile":{"a":{"selfPct":50},"b":{"selfPct":30},"c":{"selfPct":20}}}"#,
        )
        .unwrap();
        let queue = crate::fixture::run_args(&["--limit", "1"]).queue;
        let exhausted = HashSet::from([("a".into(), "a".into())]);
        let skip = HashSet::from(["b".into()]);
        let pick = |a: &Atlas, readonly: &[String], target| {
            rsi_candidates(
                a,
                &queue,
                Objective::Runtime,
                Some(&s),
                readonly,
                &exhausted,
                &skip,
                target,
            )
        };
        assert_eq!(ids(&pick(&a, &[], None).unwrap()), [("c", "profile")]);
        assert_eq!(ids(&pick(&a, &[], Some("a")).unwrap()), [("a", "profile")]);
        assert!(pick(&a, &["src/".into()], Some("a")).is_err());
        a.base.functions[0].hash = "new".into();
        assert_eq!(ids(&pick(&a, &[], None).unwrap()), [("a", "profile")]);
    }

    fn ranked(a: &Atlas, s: &MetricsSidecar, objective: Objective, limit: usize) -> Vec<Candidate> {
        let mut q = crate::fixture::run_args(&[]).queue;
        q.limit = limit;
        rsi_candidates(
            a,
            &q,
            objective,
            Some(s),
            &[],
            &HashSet::new(),
            &HashSet::new(),
            None,
        )
        .unwrap()
    }

    #[test]
    fn unexplained_cpu_promotes_callers_and_counts_only_distinct_direct_calls() {
        use atlas_model::schema::{Confidence, EdgeKind};
        let mut a = atlas(
            &[
                ("a", 1, "fn a() {}"),
                ("b", 2, "fn b() {}"),
                ("c", 3, "fn c() {}"),
                ("d", 4, "fn d() {}"),
                ("e", 5, "fn e() {}"),
            ],
            &[
                ("a", "b", 0),
                ("a", "c", 0),
                ("b", "d", 0),
                ("c", "d", 0),
                ("a", "d", 0),
                ("a", "e", 0),
            ],
            &[],
            &["a"],
        );
        a.base.functions[0].symbol = Some("caller".into());
        a.base.functions[1].symbol = Some("callee".into());
        a.base.edges[4].conf = Some(Confidence::Inferred);
        a.base.edges[5].kind = EdgeKind::Dyn;
        a.base.edges.push(a.base.edges[0].clone());
        let mut recursive = a.base.edges[0].clone();
        recursive.to = "a".into();
        a.base.edges.push(recursive);
        let mut s = MetricsSidecar::from_json(
            r#"{"schema":"repo-atlas-metrics/1",
            "profile":{"caller":{"totalPct":25},"callee":{"selfPct":2,"totalPct":8},
            "c":{"selfPct":6},"d":{"selfPct":4},"e":{"selfPct":2}}}"#,
        )
        .unwrap();
        let engine = Engine::new(&a).unwrap();
        let view = engine.view(0);
        let caller = &a.base.functions[0];
        assert_eq!(unattributed_cpu_pct(&view, &s, caller), 11.0);
        assert_eq!(unattributed_cpu_pct(&view, &s, &a.base.functions[2]), 0.0);
        // Self-time hotspots rank first; zero-self unattributed callers follow as a secondary tier.
        let all = ranked(&a, &s, Objective::Runtime, 10);
        assert_eq!(
            ids(&all),
            [
                ("c", "profile"),
                ("d", "profile"),
                ("b", "profile"),
                ("e", "profile"),
                ("a", "profile"),
            ]
        );
        let fallback = &all[4];
        assert_eq!((fallback.id.as_str(), fallback.score), ("a", 11.0));
        assert_eq!(
            fallback.reason,
            "selfPct=0, loopDepth=0, totalPct=25.0, unattributedPct=11.0"
        );
        // A low-self wrapper with high unexplained inclusive share never outranks a real self hotspot.
        s.profile.get_mut("caller").unwrap().self_pct = 0.5;
        s.profile.get_mut("caller").unwrap().total_pct = Some(55.0);
        let wrapped = ranked(&a, &s, Objective::Runtime, 5);
        assert_eq!(wrapped[0].id, "c");
        assert_eq!(wrapped[4].id, "a");
        assert_eq!(wrapped[4].score, 0.5);
        s.profile.get_mut("caller").unwrap().self_pct = 0.0;
        s.profile.get_mut("caller").unwrap().total_pct = Some(25.0);
        let clusters = macro_plan::discover(
            &a,
            &view,
            Path::new("."),
            &s,
            Objective::Runtime,
            &[],
            |_| false,
            |_| true,
        );
        // Sum self (14) and zero-self unexplained share (11 for a; b already has self_pct > 0).
        assert_eq!(
            clusters
                .iter()
                .find(|c| c.id == "macro:chain:a")
                .unwrap()
                .score,
            25.0
        );
        s.profile_source = Some("dhat".into());
        assert_eq!(unattributed_cpu_pct(&view, &s, caller), 0.0);
        s.profile_source = None;
        s.profile.get_mut("caller").unwrap().total_pct = Some(10.0);
        s.profile.get_mut("c").unwrap().total_pct = Some(7.0);
        assert_eq!(unattributed_cpu_pct(&view, &s, caller), 0.0);
    }

    #[test]
    fn churn_diagnostics_preserve_peak_ranking_and_skip_zero_blocks() {
        let a = atlas(
            &[("a", 1, "fn a() {}"), ("b", 2, "fn b() {}")],
            &[],
            &[],
            &[],
        );
        let s = MetricsSidecar::from_json(r#"{"schema":"repo-atlas-metrics/1",
            "memory":{"a":{"allocPct":5,"peakLivePct":20,"allocBytes":127,"blocks":3,"totalAllocPct":20.1},
                      "b":{"allocPct":10,"blocks":0,"totalAllocPct":11}}}"#).unwrap();
        let found = ranked(&a, &s, Objective::Memory, 2);
        assert_eq!(
            found[0].reason,
            "peakLivePct=20, allocPct=5, allocBytes=127, blocks=3, avgBytes=42, totalAllocPct=20.1"
        );
        assert_eq!(found[1].reason, "allocPct=10, allocBytes=0");
    }

    #[test]
    fn a_callee_without_a_total_answers_for_its_external_leaves() {
        let a = atlas(
            &[("a", 1, "fn a() {}"), ("b", 2, "fn b() {}")],
            &[("a", "b", 0)],
            &[],
            &["a"],
        );
        let s = MetricsSidecar::from_json(
            r#"{"schema":"repo-atlas-metrics/1","profile":{
            "a":{"selfPct":5,"totalPct":50},"b":{"selfPct":10,"externalSelfPct":30}}}"#,
        )
        .unwrap();
        let view = base_view(&a).unwrap();
        assert_eq!(unattributed_cpu_pct(&view, &s, &a.base.functions[0]), 5.0);
    }

    #[test]
    fn briefs_name_the_external_leaves_of_a_member() {
        let a = atlas(
            &[("a", 1, "fn a() {}"), ("b", 2, "fn b() {}")],
            &[("a", "b", 0)],
            &[],
            &["a"],
        );
        let s = MetricsSidecar::from_json(
            r#"{"schema":"repo-atlas-metrics/1","profile":{
            "a":{"selfPct":8,"externalSelfPct":20,"externalCallees":[
                {"symbol":"memcpy","pct":12.34},{"symbol":"malloc","pct":5}]},
            "b":{"selfPct":3,"externalSelfPct":0.5,"externalCallees":[
                {"symbol":"free","pct":0.5}]}}}"#,
        )
        .unwrap();
        let mut found = triage(&a, Mode::Perf, Some(&s), 9).unwrap();
        assert_eq!(found[0].id, "a");
        found[0].members = vec!["a".into(), "b".into()];
        attach_briefs(&a, &mut found, Some(&s), None).unwrap();
        let evidence = &found[0].brief.as_ref().unwrap().evidence;
        let via = ", cpu 28.0%, external 20.0% (via `memcpy` 12.3%, `malloc` 5.0%)";
        assert!(evidence[1].ends_with(via), "{evidence:?}");
        // an external share under 1% is not worth its leaves
        assert!(evidence[2].ends_with(", cpu 3.5%"), "{evidence:?}");
    }

    #[test]
    fn external_leaves_count_for_their_caller_once() {
        let a = atlas(
            &[("a", 1, "fn a() {}"), ("b", 2, "fn b() {}")],
            &[("a", "b", 0)],
            &[],
            &["a"],
        );
        let s = MetricsSidecar::from_json(
            r#"{"schema":"repo-atlas-metrics/1","profile":{
            "a":{"externalSelfPct":20,"totalPct":50},"b":{"selfPct":10,"totalPct":10}}}"#,
        )
        .unwrap();
        let view = base_view(&a).unwrap();
        assert_eq!(unattributed_cpu_pct(&view, &s, &a.base.functions[0]), 20.0);
        for found in [
            ranked(&a, &s, Objective::Runtime, 9),
            triage(&a, Mode::Perf, Some(&s), 9).unwrap(),
        ] {
            let rows: Vec<_> = found.iter().map(|c| (c.id.as_str(), c.score)).collect();
            assert_eq!(rows, [("a", 20.0), ("b", 10.0)]);
            assert!(found[0].reason.starts_with("selfPct=0, loopDepth=0"));
        }
    }

    #[test]
    fn memory_freed_by_the_peak_ranks_behind_what_is_live() {
        let a = atlas(
            &[
                ("path", 1, "fn path() {}"),
                ("churn", 2, "fn churn() {}"),
                ("more_churn", 3, "fn more_churn() {}"),
                ("live", 4, "fn live() {}"),
                ("no_peak", 5, "fn no_peak() {}"),
            ],
            &[],
            &[],
            &[],
        );
        let s = MetricsSidecar::from_json(
            r#"{"schema":"repo-atlas-metrics/1","memory":{
            "path":{"allocPct":0,"peakLivePct":0,"peakLiveBytes":0,"totalAllocPct":90},
            "churn":{"allocPct":30,"peakLivePct":0,"allocBytes":300},
            "more_churn":{"allocPct":60,"peakLivePct":0,"allocBytes":600},
            "live":{"allocPct":1,"peakLivePct":1,"allocBytes":10},"no_peak":{"allocPct":4}}}"#,
        )
        .unwrap();
        let found = ranked(&a, &s, Objective::Memory, 9);
        let rows: Vec<_> = found.iter().map(|c| (c.id.as_str(), c.score)).collect();
        assert_eq!(
            rows,
            [
                ("no_peak", 4.0),
                ("live", 1.0),
                ("more_churn", 60.0),
                ("churn", 30.0)
            ]
        );
        assert_eq!(
            found[2].reason,
            "peakLivePct=0, allocPct=60, allocBytes=600"
        );
    }

    #[test]
    fn a_coverage_sidecar_counts_in_tests_and_a_mapped_file_gives_no_high_confidence() {
        let (mut a, s) = paired();
        a.tests = None;
        let mut q = crate::fixture::run_args(&[]).queue;
        q.mode = Mode::Perf;
        let run = |rest: &str| {
            let cov = CoverageSidecar::from_json(&format!(
                r#"{{"schema":"repo-atlas-coverage/1",{rest}}}"#
            ))
            .unwrap();
            let mut found = candidates_with_coverage(&a, &q, Some(&s), &[], None, Some(&cov));
            let found = found.as_mut().unwrap();
            for scope in [Scope::Micro, Scope::Macro] {
                let rsi = rsi_candidates_scoped_with_memory_with_coverage(
                    &a,
                    &q,
                    Objective::Runtime,
                    Some(&s),
                    &[],
                    &HashSet::new(),
                    &HashSet::new(),
                    None,
                    scope,
                    Path::new("."),
                    &TriageScope::default(),
                    None,
                    None,
                    Some(&cov),
                );
                assert_eq!(rsi.unwrap()[0].tests, found[0].tests);
            }
            attach_briefs_with_coverage(&a, found, Some(&s), None, Some(&cov)).unwrap();
            (found[0].tests, found[0].brief.clone().unwrap())
        };
        let (tests, brief) = run(r#""tests":[{"id":"suite","mappedFiles":["src/lib.rs"]}]"#);
        assert_eq!((tests, brief.confidence), (1, Confidence::Medium));
        assert_eq!(brief.relevant_tests, ["suite [file_map]"]);
        assert_eq!(brief.tests_reason, None);
        let (tests, brief) = run(r#""symbols":["a"],"tests":[{"id":"ran","symbolIndices":[0]}]"#);
        assert_eq!((tests, brief.confidence), (1, Confidence::High));
        let (tests, brief) = run(r#""observedFiles":["other.rs"]"#);
        assert_eq!((tests, brief.confidence), (0, Confidence::Medium));
        assert!(brief_markdown(&brief).contains("- tests: 0 (reason: out_of_scope)\n"));
    }

    #[test]
    fn dhat_mirror_never_ranks_as_cpu_and_memory_uses_peak_then_alloc_then_loops() {
        let cloning =
            "fn f(v: &[String]) {\n    for x in v {\n        let a = x.clone();\n    }\n}";
        let a = atlas(
            &[
                ("a", 1, "fn a() {}"),
                ("b", 2, "fn b() {}"),
                ("c", 3, "fn c() {}"),
                ("clone", 4, cloning),
            ],
            &[],
            &[],
            &[],
        );
        let mut s = MetricsSidecar::from_json(
            r#"{"schema":"repo-atlas-metrics/1","profileSource":"dhat",
            "profile":{"a":{"selfPct":60}},
            "memory":{"a":{"peakLivePct":10,"allocPct":30,"allocBytes":300},
                      "b":{"peakLivePct":10,"allocPct":50},"c":{"peakLivePct":20,"allocPct":5}}}"#,
        )
        .unwrap();
        assert_eq!(
            ids(&ranked(&a, &s, Objective::Runtime, 4)),
            [("clone", "loop_hot_op")]
        );
        let found = ranked(&a, &s, Objective::Memory, 4);
        assert_eq!(
            ids(&found),
            [
                ("c", "memory"),
                ("b", "memory"),
                ("a", "memory"),
                ("clone", "loop_hot_op")
            ]
        );
        assert_eq!(
            found[2].reason,
            "peakLivePct=10, allocPct=30, allocBytes=300"
        );
        assert_eq!(
            ids(&ranked(&a, &s, Objective::Pareto, 4)),
            [
                ("c", "memory"),
                ("b", "memory"),
                ("a", "memory"),
                ("clone", "loop_hot_op")
            ]
        );
        for m in s.memory.values_mut() {
            m.peak_live_pct = None;
        }
        assert_eq!(
            ids(&ranked(&a, &s, Objective::Memory, 1)),
            [("b", "memory")]
        );
    }

    #[test]
    fn pareto_alternates_distinct_functions_with_command_reach_first() {
        let a = atlas(
            &[
                ("a", 1, "fn a() {}"),
                ("b", 2, "fn b() {}"),
                ("c", 3, "fn c() {}"),
                ("d", 4, "fn d() {}"),
            ],
            &[],
            &[],
            &["a", "c"],
        );
        let s = MetricsSidecar::from_json(
            r#"{"schema":"repo-atlas-metrics/1",
            "profile":{"a":{"selfPct":10},"b":{"selfPct":90},"d":{"selfPct":0}},
            "memory":{"a":{"allocPct":30},"c":{"allocPct":10},"d":{"allocPct":60}}}"#,
        )
        .unwrap();
        let found = ranked(&a, &s, Objective::Pareto, 4);
        assert_eq!(
            ids(&found),
            [
                ("a", "profile"),
                ("c", "memory"),
                ("b", "profile"),
                ("d", "memory")
            ]
        );
        assert_eq!(ranked(&a, &s, Objective::Pareto, 3), found[..3]);
    }

    #[test]
    fn struct_puts_reached_and_tested_functions_first_and_god_functions_before_hubs() {
        let god = format!("fn f() {{\n{}}}", "    a();\n".repeat(130));
        let bigger = format!("fn f() {{\n{}}}", "    a();\n".repeat(200));
        let hub = format!("fn hub() {{\n{}}}", "    a();\n".repeat(6));
        let callers: Vec<String> = (0..15).map(|i| format!("caller{i}")).collect();
        let mut functions = vec![
            ("lonely_god", 1, bigger.as_str()),
            ("tested_god", 300, &god),
            (
                "main",
                500,
                "fn main() {\n    reached_god();\n    caller0()\n}",
            ),
            ("reached_god", 600, &god),
            ("hub", 800, &hub),
        ];
        let mut edges = vec![("main", "reached_god", 0), ("main", "caller0", 0)];
        for c in &callers {
            functions.push((c, 900, "fn caller() {\n    hub()\n}"));
            edges.push((c, "hub", 0));
        }
        let a = atlas(
            &functions,
            &edges,
            &["tested_god", "reached_god", "hub"],
            &["main"],
        );
        let found = triage(&a, Mode::Struct, None, 30).unwrap();
        let smelly: Vec<_> = ids(&found)
            .into_iter()
            .filter(|c| c.1 != "hotspot")
            .collect();
        // the hub's score is the larger one, and the god function still comes first
        assert_eq!(
            smelly,
            [
                ("reached_god", "god_function"),
                ("hub", "hub"),
                ("tested_god", "god_function"),
                ("lonely_god", "god_function"),
            ]
        );
        assert!(found[1].score > found[0].score);
        assert_eq!(
            (found[0].id.as_str(), found[0].commands, found[0].tests),
            ("reached_god", 1, 1)
        );
        let lonely = found.iter().find(|c| c.id == "lonely_god").unwrap();
        assert_eq!((lonely.commands, lonely.tests), (0, 0));
        assert!(ids(&found).contains(&("main", "hotspot")));
        // each function once, and no more than asked for
        assert_eq!(found.len(), functions.len());
        assert_eq!(
            ids(&triage(&a, Mode::Struct, None, 2).unwrap()),
            smelly[..2]
        );
    }

    #[test]
    fn excluded_smells_and_hotspots_leave_room_for_product_code() {
        let god = format!("fn big() {{\n{}}}", "    work();\n".repeat(150));
        let mut a = atlas(
            &[
                ("vendor", 1, &god),
                ("locked", 1, &god),
                ("product", 1, "fn f() {}"),
            ],
            &[],
            &[],
            &[],
        );
        for (f, file) in a.base.functions.iter_mut().zip([
            r"third_party\big.rs",
            "src/locked_gen.rs",
            "third_party2/f.rs",
        ]) {
            f.file = file.into();
        }
        for directory in ["third_party", "third_party/", r"third_party\"] {
            let args = crate::fixture::run_args(&[
                "--limit",
                "1",
                "--exclude-prefix",
                directory,
                "--readonly-prefix",
                r"src\lock",
            ]);
            let found = candidates(&a, &args.queue, None, &args.readonly_prefix, None).unwrap();
            assert_eq!(ids(&found), [("product", "hotspot")]);
        }
    }

    #[test]
    fn perf_takes_the_profile_and_nested_loops_reached_ones_first() {
        let looping = "fn f() {\n    for x in xs {\n        g(x)\n    }\n}";
        let a = atlas(
            &[
                ("hot_but_unreached", 1, "fn f() {}"),
                ("main", 10, "fn main() {\n    warm();\n    outer()\n}"),
                ("warm", 20, "fn warm() {}"),
                ("outer", 30, looping),
                ("inner", 40, looping),
            ],
            &[
                ("main", "warm", 0),
                ("main", "outer", 0),
                ("outer", "inner", 1),
            ],
            &[],
            &["main"],
        );
        let sidecar = MetricsSidecar::from_json(
            r#"{"schema": "repo-atlas-metrics/1", "profile": {
                "hot_but_unreached": {"selfPct": 60.0}, "main": {"selfPct": 0.0, "totalPct": 100.0}, "warm": {"selfPct": 10.0}}}"#,
        )
        .unwrap();
        let found = triage(&a, Mode::Perf, Some(&sidecar), 10).unwrap();
        assert_eq!(
            ids(&found),
            [
                ("warm", "profile"),
                ("outer", "nested_loop"),
                ("hot_but_unreached", "profile")
            ]
        );
        assert_eq!(found[0].score, 10.0);
        // without a profile only the smell is left
        assert_eq!(
            ids(&triage(&a, Mode::Perf, None, 10).unwrap()),
            [("outer", "nested_loop")]
        );
    }

    #[test]
    fn perf_takes_allocations_locks_and_io_in_a_loop_after_nested_loops() {
        let looping = "fn f() {\n    for x in xs {\n        g(x)\n    }\n}";
        let cloning =
            "fn f(v: &[String]) {\n    for x in v {\n        let a = x.clone();\n    }\n}";
        let a = atlas(
            &[
                ("cloning", 1, cloning),
                ("outer", 30, looping),
                ("inner", 40, looping),
            ],
            &[("outer", "inner", 1)],
            &[],
            &[],
        );
        let found = triage(&a, Mode::Perf, None, 10).unwrap();
        assert_eq!(
            ids(&found),
            [("outer", "nested_loop"), ("cloning", "loop_hot_op")]
        );
        assert!(found[1].reason.contains(".clone"), "{}", found[1].reason);
        assert!(
            triage(&a, Mode::Struct, None, 10)
                .unwrap()
                .iter()
                .all(|c| c.kind == "hotspot")
        );
    }

    const CLONING: &str =
        "fn f(v: &[String]) {\n    for x in v {\n        let a = x.clone();\n    }\n}";

    #[test]
    fn cli_and_rsi_rank_a_profile_by_the_same_score_with_fan_in_and_id_breaking_ties() {
        let a = atlas(
            &[
                ("busy", 1, CLONING),
                ("plain", 10, "fn plain() {}"),
                ("x1", 11, "fn x1() {}"),
                ("x2", 12, "fn x2() {}"),
                ("x3", 13, "fn x3() {}"),
            ],
            &[("plain", "x3", 0)],
            &[],
            &[],
        );
        let s = MetricsSidecar::from_json(
            r#"{"schema":"repo-atlas-metrics/1","profile":{"busy":{"selfPct":9},
            "plain":{"selfPct":10},"x1":{"selfPct":5},"x2":{"selfPct":5},"x3":{"selfPct":5}}}"#,
        )
        .unwrap();
        let cli = triage(&a, Mode::Perf, Some(&s), 10).unwrap();
        let rows: Vec<_> = cli.iter().map(|c| (c.id.as_str(), c.score)).collect();
        assert_eq!(
            rows,
            [
                ("busy", 11.25),
                ("plain", 10.0),
                ("x3", 5.0),
                ("x1", 5.0),
                ("x2", 5.0)
            ]
        );
        assert_eq!(ranked(&a, &s, Objective::Runtime, 10), cli);
        assert!(cli.iter().all(|c| c.brief.is_none()));
        let all = HashSet::from(PERF_SMELLS);
        assert_eq!(composite(8.0, Some(&all)), 12.0);
    }

    #[test]
    fn a_redundant_call_is_a_perf_candidate_and_takes_its_turn() {
        let twice = "fn f(x: u32) {\n    let a = cost(x);\n    let b = cost(x);\n}";
        let a = atlas(
            &[("f", 1, twice), ("cost", 9, "fn cost(x: u32) -> u32 { x }")],
            &[("f", "cost", 0)],
            &[],
            &[],
        );
        let none = MetricsSidecar::from_json(r#"{"schema":"repo-atlas-metrics/1"}"#).unwrap();
        for found in [
            triage(&a, Mode::Perf, None, 9).unwrap(),
            ranked(&a, &none, Objective::Runtime, 9),
        ] {
            assert_eq!(ids(&found), [("f", "redundant_call")]);
            assert!(found[0].reason.starts_with("heuristic: "));
        }
        let rows = [
            (1, "nested_loop"),
            (2, "nested_loop"),
            (3, "nested_loop"),
            (4, "loop_hot_op"),
            (5, "redundant_call"),
            (6, "redundant_call"),
        ];
        let tiers = loop_tiers(rows, |r| (false, r.1));
        let order: Vec<_> = in_turn(tiers, |r| r.0).map(|r| r.0).collect();
        assert_eq!(order, [1, 4, 5, 2, 6, 3]);
    }

    #[test]
    fn memory_puts_demoted_candidates_last_before_the_limit() {
        use crate::memory::{MemoryHint, MemoryView};
        let (a, s) = paired();
        let pick = |memory: Option<&MemoryView>, scope, limit, target| -> Vec<String> {
            let mut q = crate::fixture::run_args(&[]).queue;
            q.limit = limit;
            let found = rsi_candidates_scoped_with_memory(
                &a,
                &q,
                Objective::Runtime,
                Some(&s),
                &[],
                &HashSet::new(),
                &HashSet::new(),
                target,
                scope,
                Path::new("."),
                &TriageScope::default(),
                memory,
                None,
            );
            found.unwrap().into_iter().map(|c| c.id).collect()
        };
        let mut memory = MemoryView::default();
        let hint = MemoryHint {
            demote: true,
            ..MemoryHint::default()
        };
        memory.by_candidate.insert("a".into(), hint);
        assert_eq!(pick(None, Scope::Micro, 1, None), ["a"]);
        assert_eq!(pick(Some(&memory), Scope::Micro, 1, None), ["b"]);
        assert_eq!(
            pick(Some(&memory), Scope::Micro, 9, None),
            ["b", "c", "d", "a"]
        );
        // an explicit target is taken whatever is remembered of it
        assert_eq!(pick(Some(&memory), Scope::Micro, 1, Some("a")), ["a"]);
        let hybrid = pick(Some(&memory), Scope::Hybrid, 9, None);
        assert_eq!(hybrid.len(), pick(None, Scope::Hybrid, 9, None).len());
        assert_eq!(hybrid.last().unwrap(), "a");
        assert_eq!(pick(Some(&memory), Scope::Hybrid, 5, None), hybrid[..5]);
        memory.policy.retry_memory = true;
        assert_eq!(pick(Some(&memory), Scope::Micro, 1, None), ["a"]);
    }

    #[test]
    fn briefs_are_attached_on_demand_and_shown_as_markdown() {
        let root = crate::fixture::temp("brief");
        std::fs::create_dir_all(root.join("benches")).unwrap();
        let mut a = atlas(
            &[
                ("a", 1, CLONING),
                ("b", 9, "fn b() {}"),
                ("gone", 10, "fn gone() {}"),
            ],
            &[("a", "b", 0)],
            &["a"],
            &["a"],
        );
        a.refs = Some(
            serde_json::from_value(serde_json::json!({
                "symbols": [{"symbol": "g", "name": "g", "kind": "global", "file": "g.h", "line": 1},
                    {"symbol": "k", "name": "k", "kind": "global", "file": "g.h", "line": 2}],
                "byFn": {"a": [{"sym": 0, "access": 3}, {"sym": 1, "access": 1}],
                    "b": [{"sym": 0, "access": 1}]}
            }))
            .unwrap(),
        );
        let s = MetricsSidecar::from_json(
            r#"{"schema":"repo-atlas-metrics/1","profile":{"a":{"selfPct":8},"b":{"selfPct":0.5}}}"#,
        )
        .unwrap();
        let mut found = triage(&a, Mode::Perf, Some(&s), 9).unwrap();
        assert!(found.iter().all(|c| c.brief.is_none()));
        let plain = format_markdown(&found);
        assert!(plain.contains("## 1. `a`\n\n- profile (score 10.00): selfPct=8, loopDepth=1\n"));
        assert!(!plain.contains("hypothesis"));

        found[1].members = vec!["a".into(), "b".into()];
        let mut gone = found[0].clone();
        gone.id = "no::such".into();
        found.push(gone);
        attach_briefs(&a, &mut found, Some(&s), Some(&root)).unwrap();
        let brief = found[0].brief.as_ref().unwrap();
        assert_eq!(brief.confidence, Confidence::High);
        assert_eq!(brief.evidence[0], "profile: selfPct=8, loopDepth=1");
        assert!(brief.evidence[1].ends_with("cpu 8.0%"), "{brief:?}");
        assert!(brief.evidence[2].starts_with("loop_hot_op in `a` at line 3: "));
        // what is only read is no side effect
        assert_eq!(
            brief.side_effects,
            ["writes global `g`; other functions using it: 1"]
        );
        assert_eq!(brief.relevant_tests, ["tests::a"]);
        assert_eq!(brief.affected_commands, ["a"]);
        assert_eq!(
            brief.suggested_benchmark.as_deref(),
            Some("the benchmarks in `benches`")
        );
        let cluster = found[1].brief.as_ref().unwrap();
        assert_eq!(
            cluster.side_effects,
            ["writes global `g`; other functions using it: 0"]
        );
        assert!(found[2].brief.is_none());
        let shown = format_markdown(&found);
        for want in [
            "- hypothesis: The function takes",
            "- confidence: high\n- evidence:\n  - profile: ",
            "- side effects:\n  - writes global `g`",
            "- tests:\n  - tests::a\n",
            "- benchmark: the benchmarks in `benches`\n",
        ] {
            assert!(shown.contains(want), "{want} missing in {shown}");
        }
        attach_briefs(&a, &mut found, None, None).unwrap();
        let brief = found[0].brief.as_ref().unwrap();
        assert_eq!(brief.confidence, Confidence::Medium);
        assert_eq!(
            brief.suggested_benchmark.as_deref(),
            Some("command `a`, timed before and after")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn nested_loops_and_hot_ops_take_turns_after_profile_and_within_command_reach() {
        let looping = "fn f() {\n    for x in xs {\n        g(x)\n    }\n}";
        let cloning =
            "fn f(v: &[String]) {\n    for x in v {\n        let a = x.clone();\n    }\n}";
        let nested: Vec<_> = (0..10).map(|i| format!("n{i}")).collect();
        let mut functions = vec![("inner", 1, looping)];
        functions.extend(nested.iter().map(|id| (id.as_str(), 10, looping)));
        functions.extend(["h0", "h1", "h2"].map(|id| (id, 90, cloning)));
        let mut calls: Vec<_> = nested.iter().map(|id| (id.as_str(), "inner", 1)).collect();
        let runtime =
            |a: &Atlas, s: &MetricsSidecar, limit| ranked(a, s, Objective::Runtime, limit);
        let perf =
            |a: &Atlas, s: &MetricsSidecar, limit| triage(a, Mode::Perf, Some(s), limit).unwrap();
        let none = MetricsSidecar::from_json(r#"{"schema":"repo-atlas-metrics/1"}"#).unwrap();
        let kinds =
            |found: &[Candidate]| -> Vec<_> { found.iter().map(|c| c.kind.clone()).collect() };

        let a = atlas(&functions, &calls, &[], &[]);
        for found in [runtime(&a, &none, 20), perf(&a, &none, 20)] {
            assert_eq!(kinds(&found[..6]), ["nested_loop", "loop_hot_op"].repeat(3));
            // the longer list goes on alone, and each kind keeps its order
            assert_eq!(kinds(&found[6..]), ["nested_loop"].repeat(7));
            let of = |kind| ids(&found).into_iter().filter(move |c| c.1 == kind);
            assert!(of("nested_loop").map(|c| c.0).eq(nested.iter()));
            assert!(of("loop_hot_op").map(|c| c.0).eq(["h0", "h1", "h2"]));
        }
        assert_eq!(perf(&a, &none, 6), perf(&a, &none, 20)[..6]);
        assert_eq!(runtime(&a, &none, 6), runtime(&a, &none, 20)[..6]);
        assert_eq!(
            ids(&ranked(&a, &none, Objective::Memory, 6)),
            ["h0", "h1", "h2"].map(|id| (id, "loop_hot_op"))
        );

        // a profiled function comes first and takes no turn; h1 has both smells and one row
        calls.push(("h1", "inner", 1));
        let a = atlas(&functions, &calls, &[], &["n8", "n9", "h1", "h2"]);
        let s = MetricsSidecar::from_json(
            r#"{"schema":"repo-atlas-metrics/1","profile":{"n8":{"selfPct":5}}}"#,
        )
        .unwrap();
        for found in [runtime(&a, &s, 6), perf(&a, &s, 6)] {
            assert_eq!(found[0].id, "n8");
            assert_eq!(found[0].kind, "profile");
            let mut reached: Vec<_> = found[1..4].iter().map(|c| c.id.as_str()).collect();
            reached.sort_unstable();
            assert_eq!(reached, ["h1", "h2", "n9"]);
            assert_eq!(
                ids(&found[4..]),
                [("n0", "nested_loop"), ("h0", "loop_hot_op")]
            );
        }
    }
}
