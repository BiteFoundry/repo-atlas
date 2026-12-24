//! Change impact analysis (C6): direct/transitive callers, affected commands, public surfaces,
//! covering tests, and transparent risk scoring for one or more target function IDs.

use crate::sidecar::CoverageSidecar;
use crate::{Graph, View};
use atlas_model::Snapshot;
use atlas_model::fx::FxHashMap;
use atlas_model::schema::{Atlas, Confidence, Edge};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::collections::hash_map::Entry;

/// Type of code change being evaluated for impact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChangeKind {
    Rename,
    Signature,
    Body,
    Delete,
    Move,
}

impl ChangeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rename => "rename",
            Self::Signature => "signature",
            Self::Body => "body",
            Self::Delete => "delete",
            Self::Move => "move",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "rename" => Some(Self::Rename),
            "signature" => Some(Self::Signature),
            "body" => Some(Self::Body),
            "delete" => Some(Self::Delete),
            "move" => Some(Self::Move),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImpactOptions {
    pub change: ChangeKind,
    pub depth: usize,
    pub direct_only: bool,
}

impl Default for ImpactOptions {
    fn default() -> Self {
        Self {
            change: ChangeKind::Body,
            depth: 3,
            direct_only: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImpactCaller {
    pub id: String,
    pub file: String,
    pub line: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conf: Option<Confidence>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    pub sites_count: usize,
    pub depth: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImpactCommand {
    pub id: String,
    pub label: String,
    pub group: String,
    pub verb: String,
    pub distance: usize,
    pub indirect: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImpactSurface {
    pub kind: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reg: Option<String>,
    pub via_handler: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImpactTest {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub krate: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub framework: Option<String>,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distance: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RiskFactor {
    pub name: String,
    pub value: usize,
    pub points: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RiskScore {
    pub score: u32,
    pub level: String,
    pub factors: Vec<RiskFactor>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImpactResult {
    pub change: String,
    pub direct: Vec<ImpactCaller>,
    pub transitive: Vec<ImpactCaller>,
    pub commands: Vec<ImpactCommand>,
    pub surfaces: Vec<ImpactSurface>,
    pub tests: Vec<ImpactTest>,
    pub risk: RiskScore,
    pub has_inferred_callers: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zero_tests_reason: Option<crate::ZeroTestsReason>,
}

/// One function's place in a reverse search from the targets.
pub(crate) struct Reach<'a> {
    /// calls between it and the nearest target (0 for a target)
    pub dist: usize,
    /// whether every shortest path crosses a channel, spawn or network edge
    pub indirect: bool,
    /// its edge toward the targets, a non-inferred one when there is a choice
    pub edge: Option<&'a Edge>,
}

impl<'a> Reach<'a> {
    fn consider(&mut self, dist: usize, indirect: bool, edge: &'a Edge) {
        if self.dist == dist {
            self.indirect &= indirect;
            if edge.conf.is_none() && self.edge.is_some_and(|old| old.conf.is_some()) {
                self.edge = Some(edge);
            }
        }
    }
}

fn reverse_edges<'a>(
    snap: &Snapshot<'a>,
    keep: impl Fn(&Edge) -> bool,
) -> FxHashMap<&'a str, Vec<&'a Edge>> {
    let mut rev: FxHashMap<&str, Vec<&'a Edge>> = FxHashMap::default();
    for &e in snap.edges.values().flatten() {
        if keep(e) {
            rev.entry(e.to.as_str()).or_default().push(e);
        }
    }
    rev
}

/// Breadth-first search backwards from the targets that are functions of `snap`, over the edges
/// for which `keep` is true.
pub(crate) fn reverse_reach<'a>(
    snap: &Snapshot<'a>,
    targets: &[&str],
    keep: impl Fn(&Edge) -> bool,
) -> FxHashMap<&'a str, Reach<'a>> {
    let rev = reverse_edges(snap, keep);
    let mut reach: FxHashMap<&'a str, Reach<'a>> = FxHashMap::default();
    let mut queue = VecDeque::new();
    for t in targets {
        if let Some((&id, _)) = snap.functions.get_key_value(*t) {
            let start = Reach {
                dist: 0,
                indirect: false,
                edge: None,
            };
            if reach.insert(id, start).is_none() {
                queue.push_back(id);
            }
        }
    }
    while let Some(id) = queue.pop_front() {
        let (dist, crossed) = (reach[id].dist + 1, reach[id].indirect);
        for &e in rev.get(id).into_iter().flatten() {
            let indirect = crossed || e.kind.is_indirect();
            match reach.entry(e.from.as_str()) {
                Entry::Vacant(v) => {
                    v.insert(Reach {
                        dist,
                        indirect,
                        edge: Some(e),
                    });
                    queue.push_back(e.from.as_str());
                }
                Entry::Occupied(mut o) => {
                    o.get_mut().consider(dist, indirect, e);
                }
            }
        }
    }
    reach
}

/// Computes change impact for `targets` (one function ID, or all overriders of a pure-virtual
/// declaration).
pub fn impact(
    atlas: &Atlas,
    view: &View<'_>,
    targets: &[&str],
    opts: &ImpactOptions,
    coverage: Option<&CoverageSidecar>,
) -> ImpactResult {
    let snap = &view.snapshot;
    let keep = |e: &Edge| !opts.direct_only || e.conf.is_none();
    let reach = reverse_reach(snap, targets, keep);
    let mut out = ImpactResult {
        change: opts.change.as_str().into(),
        risk: RiskScore {
            level: "low".into(),
            ..RiskScore::default()
        },
        ..ImpactResult::default()
    };
    if reach.is_empty() {
        return out;
    }

    collect_callers(&mut out, snap, &reach, opts.depth, keep);
    collect_commands(&mut out, view, targets, opts.direct_only);

    for surf in atlas.surfaces.as_deref().unwrap_or_default() {
        let nearest = surf
            .handlers
            .iter()
            .filter_map(|h| Some((reach.get(h.as_str())?.dist, h)))
            .min();
        if let Some((_, h)) = nearest {
            out.surfaces.push(ImpactSurface {
                kind: surf.kind.clone(),
                name: surf.name.clone(),
                reg: surf.reg.clone(),
                via_handler: h.clone(),
            });
        }
    }
    out.surfaces.sort_by(|a, b| {
        (&a.kind, &a.name, &a.via_handler).cmp(&(&b.kind, &b.name, &b.via_handler))
    });

    let found = crate::tests_for(atlas, view, targets, coverage);
    out.zero_tests_reason = found.zero_tests_reason;
    out.tests = (found.tests.into_iter())
        .map(|t| ImpactTest {
            name: t.name,
            krate: t.krate,
            framework: t.framework,
            source: t.source,
            distance: t.distance,
        })
        .collect();

    out.risk = risk(opts.change, &out);
    out
}

fn collect_callers(
    out: &mut ImpactResult,
    snap: &Snapshot<'_>,
    reach: &FxHashMap<&str, Reach<'_>>,
    depth: usize,
    keep: impl Fn(&Edge) -> bool,
) {
    let is_target = |id: &str| reach.get(id).is_some_and(|r| r.dist == 0);
    let caller = |e: &Edge, depth: usize| {
        let f = snap.functions.get(e.from.as_str());
        ImpactCaller {
            id: e.from.clone(),
            file: f.map_or_else(String::new, |f| f.file.clone()),
            line: f.map_or(0, |f| f.line),
            conf: e.conf,
            via: e.via.clone(),
            sites_count: e.sites.as_ref().map_or(0, Vec::len),
            depth,
        }
    };

    // a caller of several targets is listed once: its call sites added up, a certain edge
    // rather than an inferred one
    let mut direct: FxHashMap<&str, ImpactCaller> = FxHashMap::default();
    for &e in snap.edges.values().flatten() {
        if !is_target(&e.to) || is_target(&e.from) {
            continue;
        }
        out.has_inferred_callers |= e.conf.is_some();
        if !keep(e) {
            continue;
        }
        match direct.entry(e.from.as_str()) {
            Entry::Vacant(v) => {
                v.insert(caller(e, 1));
            }
            Entry::Occupied(mut o) => {
                let c = o.get_mut();
                c.sites_count += e.sites.as_ref().map_or(0, Vec::len);
                if c.conf.is_some() && e.conf.is_none() {
                    c.conf = None;
                    c.via = e.via.clone();
                }
            }
        }
    }
    out.direct = direct.into_values().collect();
    out.transitive = reach
        .values()
        .filter(|r| (2..=depth).contains(&r.dist))
        .filter_map(|r| Some(caller(r.edge?, r.dist)))
        .collect();
    for list in [&mut out.direct, &mut out.transitive] {
        list.sort_by(|a, b| {
            (a.depth, &a.file, a.line, &a.id).cmp(&(b.depth, &b.file, b.line, &b.id))
        });
    }
}

fn collect_commands(out: &mut ImpactResult, view: &View<'_>, targets: &[&str], direct_only: bool) {
    let snap = &view.snapshot;
    // a command starts at its root unconstrained, so edge contexts decide what it reaches
    let direct_graph = direct_only.then(|| Graph::with_hidden(snap, |e| e.conf.is_some()));
    let graph = direct_graph.as_ref().unwrap_or(&view.graph);
    let target_nodes: Vec<_> = targets
        .iter()
        .filter_map(|t| graph.node(t).filter(|&n| graph.is_function(n)))
        .collect();
    let toward = graph.toward(&target_nodes);
    for cmd in &snap.commands {
        let Some(root) = graph.node(&cmd.root) else {
            continue;
        };
        let hops = toward.hops[root as usize];
        if hops != u32::MAX {
            out.commands.push(ImpactCommand {
                id: cmd.id.clone(),
                label: cmd.label.clone(),
                group: cmd.group.clone(),
                verb: cmd.verb.clone(),
                distance: hops as usize,
                indirect: toward.ind[root as usize] > 0,
            });
        }
    }
    out.commands
        .sort_by(|a, b| (a.distance, &a.id).cmp(&(b.distance, &b.id)));
}

/// The score is the sum of its factors, at most 100; only factors that add points are listed.
fn risk(change: ChangeKind, r: &ImpactResult) -> RiskScore {
    let change_points = match change {
        ChangeKind::Delete => 20,
        ChangeKind::Signature => 15,
        ChangeKind::Move | ChangeKind::Rename => 10,
        ChangeKind::Body => 5,
    };
    // a test only mapped to the file may not run the target
    let untested = r.tests.iter().all(|t| t.source == "file_map");
    let capped = |n: usize, each: u32, cap: u32| (n as u32).saturating_mul(each).min(cap);
    let factors: Vec<RiskFactor> = [
        ("change_kind", 1, change_points),
        (
            "direct_callers",
            r.direct.len(),
            capped(r.direct.len(), 3, 25),
        ),
        (
            "transitive_callers",
            r.transitive.len(),
            capped(r.transitive.len(), 1, 15),
        ),
        (
            "commands",
            r.commands.len(),
            capped(r.commands.len(), 5, 20),
        ),
        (
            "public_surfaces",
            r.surfaces.len(),
            capped(r.surfaces.len(), 8, 25),
        ),
        (
            "inferred_callers",
            1,
            u32::from(r.has_inferred_callers) * 10,
        ),
        ("no_tests", 1, u32::from(untested) * 15),
    ]
    .into_iter()
    .filter(|&(_, _, points)| points > 0)
    .map(|(name, value, points)| RiskFactor {
        name: name.into(),
        value,
        points,
    })
    .collect();
    let score = factors.iter().map(|f| f.points).sum::<u32>().min(100);
    let level = match score {
        0..=24 => "low",
        25..=49 => "medium",
        50..=74 => "high",
        _ => "critical",
    };
    RiskScore {
        score,
        level: level.into(),
        factors,
    }
}
