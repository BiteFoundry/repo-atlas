//! What the graph map draws: one command's functions, or the whole repository.
//!
//! A command's map has the command on layer 0 and each function on the layer of its steps from
//! the command (촌수). Past \`limit\` functions the map keeps the nearest ones (by steps, then in
//! the order of their shortest paths) and puts one "more" node per crate under them. The whole
//! repository is drawn function by function while it fits in \`limit\`, and folded into one node
//! per crate (and one per command group) when it does not.

use crate::view::View;
use atlas_model::fx::{FxHashMap, FxIndexMap};
use std::collections::VecDeque;

/// Functions a map draws before it cuts (BUILD-GUIDE 3장).
pub const LIMIT: usize = 400;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item<'a> {
    Command(&'a str),
    Function(&'a str),
    /// functions of a crate the cut left out
    More {
        krate: &'a str,
        count: usize,
    },
    /// a folded crate
    Crate {
        krate: &'a str,
        count: usize,
    },
    /// a folded command group
    Group {
        group: &'a str,
        count: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Region<'a> {
    Commands,
    Crate(&'a str),
    /// the folded crates
    Crates,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneNode<'a> {
    pub item: Item<'a>,
    pub region: usize,
    pub rank: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneEdge {
    pub from: usize,
    pub to: usize,
    /// the edge's place in the source function's list, for an edge of the snapshot
    pub arc: Option<usize>,
    /// \`entry\` from a command, the edge kind, or \`call\` for edges into a "more" node or
    /// between folded nodes
    pub kind: &'static str,
    /// edges this one stands for (1 unless folded)
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Scene<'a> {
    pub nodes: Vec<SceneNode<'a>>,
    pub regions: Vec<Region<'a>>,
    pub edges: Vec<SceneEdge>,
    /// functions drawn, and functions the map stands for
    pub shown: usize,
    pub total: usize,
}

impl<'a> View<'a> {
    /// The map of one command. None when there is no such command.
    pub fn command_scene(&self, command: &str, limit: usize) -> Option<Scene<'a>> {
        let s = &self.snapshot;
        let c = *s.commands.iter().find(|c| c.id == command)?;
        let limit = limit.max(1);
        let g = &self.graph;
        let mut scene = Scene {
            regions: vec![Region::Commands],
            ..Scene::default()
        };
        scene.nodes.push(SceneNode {
            item: Item::Command(c.id.as_str()),
            region: 0,
            rank: 0,
        });
        let Some(root) = g
            .node(&c.root)
            .filter(|_| s.functions.contains_key(c.root.as_str()))
        else {
            return Some(scene);
        };
        // hops over every listed edge, for functions the shortest paths do not reach (an edge
        // hidden from searches, or a removed one in a comparison), respecting call contexts
        let (hops, bfs_order, active_edges) = g.scene_reach(root);
        let fns = self.ranked_functions(command, &hops, &bfs_order);
        scene.total = fns.len();
        let kept = fns.len().min(limit);
        scene.shown = kept;
        let mut index: FxHashMap<&str, usize> = FxHashMap::default();
        let mut regions: FxIndexMap<&str, usize> = FxIndexMap::default();
        let mut region_of = |krate: &'a str, regions_list: &mut Vec<Region<'a>>| {
            *regions.entry(krate).or_insert_with(|| {
                regions_list.push(Region::Crate(krate));
                regions_list.len() - 1
            })
        };
        let mut max_rank = 0;
        for &(rank, _, n) in &fns[..kept] {
            let id = g.id(n);
            let region = region_of(s.functions[id].krate.as_str(), &mut scene.regions);
            index.insert(id, scene.nodes.len());
            scene.nodes.push(SceneNode {
                item: Item::Function(id),
                region,
                rank,
            });
            max_rank = max_rank.max(rank);
        }
        // one "more" node per crate of the functions left out
        let mut more: FxIndexMap<&str, usize> = FxIndexMap::default();
        let mut dropped: FxHashMap<&str, &str> = FxHashMap::default();
        for &(_, _, n) in &fns[kept..] {
            let id = g.id(n);
            let krate = s.functions[id].krate.as_str();
            *more.entry(krate).or_default() += 1;
            dropped.insert(id, krate);
        }
        let mut more_node: FxHashMap<&str, usize> = FxHashMap::default();
        for (&krate, &count) in &more {
            let region = region_of(krate, &mut scene.regions);
            more_node.insert(krate, scene.nodes.len());
            scene.nodes.push(SceneNode {
                item: Item::More { krate, count },
                region,
                rank: max_rank + 1,
            });
        }
        scene.edges.push(SceneEdge {
            from: 0,
            to: 1,
            arc: None,
            kind: "entry",
            count: 1,
        });
        for &(_, _, n) in &fns[..kept] {
            let id = g.id(n);
            let from = index[id];
            let mut to_more: FxIndexMap<usize, usize> = FxIndexMap::default();
            for (i, e) in s.edges.get(id).into_iter().flatten().enumerate() {
                if active_edges
                    .as_ref()
                    .is_some_and(|act| !act.contains(&(std::ptr::from_ref(*e) as usize)))
                {
                    continue;
                }
                if let Some(&to) = index.get(e.to.as_str()) {
                    scene.edges.push(SceneEdge {
                        from,
                        to,
                        arc: Some(i),
                        kind: e.kind.as_str(),
                        count: 1,
                    });
                } else if let Some(krate) = dropped.get(e.to.as_str()) {
                    *to_more.entry(more_node[krate]).or_default() += 1;
                }
            }
            for (to, count) in to_more {
                scene.edges.push(SceneEdge {
                    from,
                    to,
                    arc: None,
                    kind: "call",
                    count,
                });
            }
        }
        Some(scene)
    }

    fn ranked_functions(
        &self,
        command: &str,
        hops: &[u32],
        bfs_order: &[u32],
    ) -> Vec<(u32, usize, u32)> {
        let g = &self.graph;
        let sp = self.shortest(command);
        let mut place = vec![usize::MAX; g.len()];
        let mut tail = 0;
        if let Some(r) = sp {
            for (i, &n) in r.order().iter().enumerate() {
                place[n as usize] = i;
            }
            tail = r.order().len();
        }
        let mut fns: Vec<(u32, usize, u32)> = bfs_order
            .iter()
            .enumerate()
            .map(|(i, &n)| {
                let rank = sp
                    .and_then(|r| r.get(n))
                    .map_or(hops[n as usize], |st| st.d);
                let at = place[n as usize];
                (rank, if at == usize::MAX { tail + i } else { at }, n)
            })
            .collect();
        fns.sort_unstable();
        fns
    }

    /// The map of the whole repository.
    pub fn repo_scene(&self, limit: usize) -> Scene<'a> {
        let s = &self.snapshot;
        if s.functions.len() <= limit {
            self.repo_functions()
        } else {
            self.repo_folded()
        }
    }

    fn repo_functions(&self) -> Scene<'a> {
        let s = &self.snapshot;
        let mut scene = Scene {
            regions: vec![Region::Commands],
            shown: s.functions.len(),
            total: s.functions.len(),
            ..Scene::default()
        };
        for c in &s.commands {
            scene.nodes.push(SceneNode {
                item: Item::Command(c.id.as_str()),
                region: 0,
                rank: 0,
            });
        }
        let ids: Vec<&'a str> = s.functions.keys().copied().collect();
        let index: FxHashMap<&str, usize> =
            ids.iter().enumerate().map(|(i, &id)| (id, i)).collect();
        let succ: Vec<Vec<(usize, usize)>> = ids
            .iter()
            .map(|id| {
                s.edges
                    .get(id)
                    .into_iter()
                    .flatten()
                    .enumerate()
                    .filter_map(|(arc, e)| index.get(e.to.as_str()).map(|&t| (t, arc)))
                    .collect()
            })
            .collect();
        let roots: Vec<usize> = s
            .commands
            .iter()
            .filter_map(|c| index.get(c.root.as_str()).copied())
            .collect();
        let ranks = layer_ranks(&succ, &roots);
        let mut regions: FxIndexMap<&str, usize> = FxIndexMap::default();
        let base = scene.nodes.len();
        for (i, &id) in ids.iter().enumerate() {
            let krate = s.functions[id].krate.as_str();
            let region = *regions.entry(krate).or_insert_with(|| {
                scene.regions.push(Region::Crate(krate));
                scene.regions.len() - 1
            });
            scene.nodes.push(SceneNode {
                item: Item::Function(id),
                region,
                rank: ranks[i],
            });
        }
        for (ci, c) in s.commands.iter().enumerate() {
            if let Some(&r) = index.get(c.root.as_str()) {
                scene.edges.push(SceneEdge {
                    from: ci,
                    to: base + r,
                    arc: None,
                    kind: "entry",
                    count: 1,
                });
            }
        }
        for (i, list) in succ.iter().enumerate() {
            let Some(edges) = s.edges.get(ids[i]) else {
                continue;
            };
            for &(t, arc) in list {
                scene.edges.push(SceneEdge {
                    from: base + i,
                    to: base + t,
                    arc: Some(arc),
                    kind: edges[arc].kind.as_str(),
                    count: 1,
                });
            }
        }
        scene
    }

    fn repo_folded(&self) -> Scene<'a> {
        let s = &self.snapshot;
        let mut scene = Scene {
            regions: vec![Region::Commands, Region::Crates],
            shown: 0,
            total: s.functions.len(),
            ..Scene::default()
        };
        let mut groups: FxIndexMap<&str, usize> = FxIndexMap::default();
        for c in &s.commands {
            *groups.entry(c.group.as_str()).or_default() += 1;
        }
        let mut crates: FxIndexMap<&str, usize> = FxIndexMap::default();
        for f in s.functions.values() {
            *crates.entry(f.krate.as_str()).or_default() += 1;
        }
        let ng = groups.len();
        let krate_of = |id: &str| s.functions.get(id).map(|f| f.krate.as_str());
        // folded edges, counted
        let mut entry: FxIndexMap<(usize, usize), usize> = FxIndexMap::default();
        for c in &s.commands {
            if let Some(k) = krate_of(&c.root) {
                let g = groups.get_index_of(c.group.as_str()).expect("group");
                *entry
                    .entry((g, crates.get_index_of(k).expect("crate")))
                    .or_default() += 1;
            }
        }
        let g = &self.graph;
        let crate_of: Vec<usize> = g
            .functions()
            .map(|n| {
                crates
                    .get_index_of(s.functions[g.id(n)].krate.as_str())
                    .expect("crate")
            })
            .collect();
        let mut calls: FxIndexMap<(usize, usize), usize> = FxIndexMap::default();
        for u in g.functions() {
            let a = crate_of[u as usize];
            for (v, _) in g.out(u) {
                if g.is_function(v) {
                    let b = crate_of[v as usize];
                    if a != b {
                        *calls.entry((a, b)).or_default() += 1;
                    }
                }
            }
        }
        let mut succ: Vec<Vec<(usize, usize)>> = vec![Vec::new(); crates.len()];
        for &(a, b) in calls.keys() {
            succ[a].push((b, 0));
        }
        let roots: Vec<usize> = entry.keys().map(|&(_, k)| k).collect();
        let ranks = layer_ranks(&succ, &roots);
        for (&group, &count) in &groups {
            scene.nodes.push(SceneNode {
                item: Item::Group { group, count },
                region: 0,
                rank: 0,
            });
        }
        for (i, (&krate, &count)) in crates.iter().enumerate() {
            scene.nodes.push(SceneNode {
                item: Item::Crate { krate, count },
                region: 1,
                rank: ranks[i],
            });
        }
        for (&(g, k), &count) in &entry {
            scene.edges.push(SceneEdge {
                from: g,
                to: ng + k,
                arc: None,
                kind: "entry",
                count,
            });
        }
        for (&(a, b), &count) in &calls {
            scene.edges.push(SceneEdge {
                from: ng + a,
                to: ng + b,
                arc: None,
                kind: "call",
                count,
            });
        }
        scene
    }
}

/// Layers from 1 for a graph under commands: the fewest steps from any of \`roots\`. What they do
/// not reach starts again at layer 1, first from what nothing calls, then in data order.
fn layer_ranks(succ: &[Vec<(usize, usize)>], roots: &[usize]) -> Vec<u32> {
    let n = succ.len();
    let mut rank = vec![0u32; n];
    let mut queue = VecDeque::new();
    let spread = |starts: &mut dyn Iterator<Item = usize>,
                  rank: &mut Vec<u32>,
                  queue: &mut VecDeque<usize>| {
        for r in starts {
            if rank[r] == 0 {
                rank[r] = 1;
                queue.push_back(r);
            }
        }
        while let Some(u) = queue.pop_front() {
            for &(v, _) in &succ[u] {
                if rank[v] == 0 {
                    rank[v] = rank[u] + 1;
                    queue.push_back(v);
                }
            }
        }
    };
    spread(&mut roots.iter().copied(), &mut rank, &mut queue);
    let mut called = vec![false; n];
    for list in succ {
        for &(v, _) in list {
            called[v] = true;
        }
    }
    let uncalled: Vec<usize> = (0..n).filter(|&i| !called[i]).collect();
    spread(&mut uncalled.into_iter(), &mut rank, &mut queue);
    for i in 0..n {
        spread(&mut std::iter::once(i), &mut rank, &mut queue);
    }
    rank
}
