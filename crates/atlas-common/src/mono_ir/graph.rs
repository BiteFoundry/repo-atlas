use super::project::{Call, Definition, Frame, Module, SymId};
use super::scan::TraitCalls;
use super::{CallLine, DebugIndex, Lang};
use atlas_model::fx::{FxHashMap, FxHashSet};
use std::collections::hash_map::Entry;
use std::collections::{BTreeSet, HashSet};
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Target {
    Node(usize),
    Boundary(usize),
}

#[derive(Clone, Copy)]
pub(super) struct Arc {
    pub(super) to: Target,
    pub(super) mediated: bool,
    pub(super) module: usize,
    pub(super) line: usize,
}

pub(super) struct Node {
    pub(super) symbol: SymId,
    pub(super) frame: Frame,
    pub(super) calls: Vec<Arc>,
    incomplete: bool,
}

impl Node {
    fn new(symbol: SymId, frame: Frame) -> Self {
        Self {
            symbol,
            frame,
            calls: Vec::new(),
            incomplete: false,
        }
    }
}

#[derive(Debug, Default)]
pub struct CppCallSite {
    pub targets: HashSet<String>,
    pub indirect_ssa: bool,
    pub incomplete: bool,
}

/// A [`CppCallSite`] whose targets are ordinals of the debug index.
#[derive(Default)]
pub(super) struct CppSite {
    pub(super) targets: FxHashSet<usize>,
    pub(super) indirect_ssa: bool,
    pub(super) incomplete: bool,
    pub(super) bodies: usize,
}

#[derive(Default)]
pub(super) struct CppEvidence {
    pub(super) sites: FxHashMap<usize, FxHashMap<u32, CppSite>>,
    pub(super) bodies: FxHashMap<usize, usize>,
    pub(super) dead: FxHashMap<usize, FxHashSet<usize>>,
    /// Calls (from, line, node) whose targets need the node's own calls, so every module's.
    pending: Vec<(usize, u32, usize)>,
    scratch: BodyScratch,
}

/// One definition's lines and cleanup targets, reused by the next.
#[derive(Default)]
struct BodyScratch {
    seen: FxHashSet<u32>,
    dead: FxHashSet<usize>,
    live: FxHashSet<usize>,
}

/// Follow a named adapter until the first workspace functions. Any unknown
/// leaf or indirect instruction makes this path unsuitable for narrowing.
/// `seen` holds the last `round` that visited each node.
fn site_targets(
    target: usize,
    nodes: &[Node],
    round: u32,
    seen: &mut [u32],
    queue: &mut Vec<usize>,
    targets: &mut Vec<usize>,
) -> bool {
    let mut complete = true;
    seen[target] = round;
    queue.push(target);
    while let Some(i) = queue.pop() {
        if let Frame::Workspace(id) = nodes[i].frame {
            targets.push(id);
            continue;
        }
        complete &= !nodes[i].incomplete && nodes[i].frame == Frame::External;
        for arc in &nodes[i].calls {
            match arc.to {
                Target::Node(to) => {
                    if std::mem::replace(&mut seen[to], round) != round {
                        queue.push(to);
                    }
                }
                Target::Boundary(id) => targets.push(id),
            }
        }
    }
    complete
}

fn local_symbols(modules: &[Module], lang: Lang) -> Vec<FxHashSet<SymId>> {
    // A compilation database can describe several executables, each defining main or
    // another external symbol. Distinct projected definitions cannot share outgoing arcs.
    let mut distinct = FxHashSet::default();
    if lang == Lang::Cpp {
        let mut owners = FxHashMap::default();
        for def in modules.iter().flat_map(|module| &module.definitions) {
            if !def.local
                && let Frame::Workspace(id) = def.frame
                && owners.insert(def.symbol, id).is_some_and(|old| old != id)
            {
                distinct.insert(def.symbol);
            }
        }
    }
    modules
        .iter()
        .map(|m| {
            m.definitions
                .iter()
                .filter(|d| d.local || distinct.contains(&d.symbol))
                .map(|d| d.symbol)
                .collect()
        })
        .collect()
}

struct Symbols {
    locals: Vec<FxHashSet<SymId>>,
    keys: FxHashMap<(Option<usize>, SymId), usize>,
    nodes: Vec<Node>,
}

impl Symbols {
    fn key(&self, m: usize, symbol: SymId) -> (Option<usize>, SymId) {
        (self.locals[m].contains(&symbol).then_some(m), symbol)
    }

    fn new(modules: &[Module], lang: Lang) -> Self {
        let mut symbols = Self {
            locals: local_symbols(modules, lang),
            keys: FxHashMap::default(),
            nodes: Vec::new(),
        };
        for (m, module) in modules.iter().enumerate() {
            for def in &module.definitions {
                let key = symbols.key(m, def.symbol);
                let i = *symbols.keys.entry(key).or_insert_with(|| {
                    symbols.nodes.push(Node::new(def.symbol, def.frame));
                    symbols.nodes.len() - 1
                });
                let node = &mut symbols.nodes[i];
                if node.frame == Frame::External || def.frame == Frame::Drop {
                    node.frame = def.frame;
                }
            }
        }
        symbols
    }

    fn node(&self, m: usize, symbol: SymId) -> Option<usize> {
        self.keys.get(&self.key(m, symbol)).copied()
    }

    /// Adds the module's table slots to `totals`; returns the workspace slots each external
    /// generic body forwards to.
    fn tables(
        &self,
        m: usize,
        module: &Module,
        totals: &mut Totals,
    ) -> FxHashMap<SymId, FxHashSet<usize>> {
        let mut forwarded = FxHashMap::<_, FxHashSet<_>>::default();
        let frame = |s| {
            self.node(m, s)
                .map(|i| self.nodes[i].frame)
                .unwrap_or_default()
        };
        let workspace = |&s: &SymId| match frame(s) {
            Frame::Workspace(id) => Some(id),
            _ => None,
        };
        for &(body, callee, slot) in &module.forwarded {
            if frame(callee) == Frame::External
                && let Some(to) = workspace(&slot)
            {
                forwarded.entry(body).or_default().insert(to);
            }
        }
        for (owner, slots) in &module.cpp_tables {
            let targets = totals.owners.entry(*owner).or_default();
            targets.extend(slots.iter().filter_map(workspace));
        }
        totals
            .vtable
            .extend(module.vtable.iter().filter_map(workspace));
        forwarded
    }

    fn destination(&self, boundary: Frame, target: Option<usize>) -> Option<Target> {
        match boundary {
            Frame::Workspace(id) => Some(Target::Boundary(id)),
            Frame::Drop | Frame::Boundary | Frame::Closure(_) => None,
            Frame::External => {
                let target = target?;
                if matches!(self.nodes[target].frame, Frame::Drop | Frame::Boundary) {
                    return None;
                }
                Some(Target::Node(target))
            }
        }
    }
}

/// What a scan reports of its modules besides their calls.
#[derive(Default)]
pub(super) struct Totals {
    /// Each module's IR file.
    pub(super) files: Vec<PathBuf>,
    pub(super) owners: FxHashMap<SymId, BTreeSet<usize>>,
    pub(super) vtable: FxHashSet<usize>,
    pub(super) trait_calls: FxHashMap<CallLine, TraitCalls>,
    pub(super) registrations: BTreeSet<(usize, usize)>,
    pub(super) defined: FxHashSet<usize>,
    pub(super) mono: FxHashSet<usize>,
    pub(super) unresolved: FxHashSet<usize>,
    pub(super) ambiguous: usize,
    pub(super) workspace_definitions: usize,
    pub(super) unmapped_workspace_definitions: usize,
    pub(super) ssa: usize,
    pub(super) mapped_units: usize,
}

impl Totals {
    fn add(&mut self, module: Module) {
        self.defined
            .extend(module.definitions.iter().filter_map(|d| match d.frame {
                Frame::Workspace(i) => Some(i),
                _ => None,
            }));
        self.files.push(module.file);
        self.mono.extend(module.mono);
        self.unresolved.extend(module.unresolved);
        self.ambiguous += module.ambiguous;
        self.workspace_definitions += module.workspace_definitions;
        self.unmapped_workspace_definitions += module.unmapped_workspace_definitions;
        self.ssa += module.ssa;
        self.mapped_units += usize::from(module.mapped);
    }
}

#[derive(Default)]
struct Links {
    totals: Totals,
    inline_closures: FxHashMap<usize, usize>,
    seen: FxHashSet<(usize, Target, bool)>,
}

impl Links {
    fn record(
        &mut self,
        def: &Definition,
        call: &Call,
        lang: Lang,
        forwarded: &FxHashMap<SymId, FxHashSet<usize>>,
        target: Option<Frame>,
    ) {
        let (Frame::Workspace(owner) | Frame::Closure(owner)) = def.frame else {
            return;
        };
        if call.boundary == Frame::External
            && let Some(targets) = call.symbol.and_then(|s| forwarded.get(&s))
        {
            let from = call.inline_closure.unwrap_or(owner);
            for &to in targets {
                if from != to {
                    self.totals.registrations.insert((from, to));
                }
            }
        }
        if lang == Lang::Rust
            && call.inline_closure.is_none()
            && let Some(line) = call.trait_line
        {
            let calls = self.totals.trait_calls.entry((owner, line)).or_default();
            let frame = if call.boundary == Frame::External {
                target
            } else {
                Some(call.boundary)
            };
            if let Some(Frame::Workspace(to)) = frame {
                calls.targets.insert(to);
            }
            calls.dynamic |= call.symbol.is_none();
        }
    }

    /// Adds the arcs of `def`, whose node is `i` and whose calls name the nodes `callees`.
    fn connect(
        &mut self,
        symbols: &mut Symbols,
        (m, i): (usize, usize),
        def: &Definition,
        callees: &[Option<usize>],
        lang: Lang,
        forwarded: &FxHashMap<SymId, FxHashSet<usize>>,
    ) {
        self.seen.clear();
        for (call, &target) in def.calls.iter().zip(callees) {
            let frame = target.map(|i| symbols.nodes[i].frame);
            self.record(def, call, lang, forwarded, frame);
            let Some(to) = symbols.destination(call.boundary, target) else {
                symbols.nodes[i].incomplete = true;
                continue;
            };
            // An inlined closure may have no standalone definition in this module.
            let source = call.inline_closure.map_or(i, |owner| {
                *self.inline_closures.entry(owner).or_insert_with(|| {
                    let closure = Node::new(def.symbol, Frame::Closure(owner));
                    symbols.nodes.push(closure);
                    symbols.nodes.len() - 1
                })
            });
            if self.seen.insert((source, to, call.inlined_external)) {
                symbols.nodes[source].calls.push(Arc {
                    to,
                    mediated: call.inlined_external,
                    module: m,
                    line: call.line,
                });
            }
        }
    }
}

impl CppEvidence {
    /// Adds the evidence of `def`, whose node is `i` and whose calls name the nodes `callees`.
    fn definition(
        &mut self,
        nodes: &[Node],
        i: usize,
        def: &Definition,
        callees: &[Option<usize>],
        index: &DebugIndex,
    ) {
        let Frame::Workspace(from) = nodes[i].frame else {
            return;
        };
        *self.bodies.entry(from).or_default() += 1;
        let sites = self.sites.entry(from).or_default();
        let mapped =
            def.frame == Frame::Workspace(from) && def.calls.iter().all(|c| c.trait_line.is_some());
        let BodyScratch { seen, dead, live } = &mut self.scratch;
        seen.clear();
        dead.clear();
        live.clear();
        for (call, &target) in def.calls.iter().zip(callees) {
            if let Frame::Workspace(id) = call.boundary {
                live.insert(id);
            }
            let frame = target.map(|i| nodes[i].frame);
            if let Some(Frame::Workspace(id)) = frame {
                if call.dead { &mut *dead } else { &mut *live }.insert(id);
            }
            let Some(line) = call
                .trait_line
                .filter(|&line| index.trait_lines.contains(&(from, line)))
            else {
                continue;
            };
            let site = sites.entry(line).or_default();
            site.bodies += usize::from(mapped && seen.insert(line));
            site.indirect_ssa |= call.symbol.is_none();
            match (call.boundary, frame, target) {
                (Frame::Workspace(id), ..) | (Frame::External, Some(Frame::Workspace(id)), _) => {
                    site.targets.insert(id);
                }
                (Frame::External, _, Some(node)) => self.pending.push((from, line, node)),
                _ => site.incomplete = true,
            }
        }
        dead.retain(|id| !live.contains(id));
        // A module without the function has no say; an empty set from one that has it does.
        match self.dead.entry(from) {
            Entry::Occupied(mut old) => old.get_mut().retain(|id| dead.contains(id)),
            Entry::Vacant(new) => {
                new.insert(dead.iter().copied().collect());
            }
        }
    }

    /// Adds what the pending calls reach, following each distinct node once.
    fn settle(&mut self, nodes: &[Node]) {
        let mut pending = std::mem::take(&mut self.pending);
        pending.sort_unstable_by_key(|&(from, line, node)| (node, from, line));
        pending.dedup();
        let mut seen = vec![0; nodes.len()];
        let (mut queue, mut targets) = (Vec::new(), Vec::new());
        for (round, calls) in (1..).zip(pending.chunk_by(|a, b| a.2 == b.2)) {
            targets.clear();
            let node = calls[0].2;
            let complete = site_targets(node, nodes, round, &mut seen, &mut queue, &mut targets);
            targets.sort_unstable();
            targets.dedup();
            for (from, line, _) in calls {
                let sites = self.sites.get_mut(from);
                let site = sites
                    .and_then(|s| s.get_mut(line))
                    .expect("a recorded site");
                site.targets.extend(&targets);
                site.incomplete |= !complete;
            }
        }
    }
}

/// Links the calls of all modules, dropping each module once its calls are in the graph.
pub(super) fn graph(
    modules: Vec<Module>,
    index: &DebugIndex,
    lang: Lang,
) -> (Vec<Node>, Totals, CppEvidence) {
    let mut cpp = CppEvidence::default();
    // The symbol tables end with this block, before the graph is searched.
    let (nodes, totals) = {
        let mut symbols = Symbols::new(&modules, lang);
        let mut links = Links::default();
        let mut callees = Vec::new();
        for (m, module) in modules.into_iter().enumerate() {
            let forwarded = symbols.tables(m, &module, &mut links.totals);
            for def in &module.definitions {
                let i = symbols.node(m, def.symbol).expect("a defined symbol");
                callees.clear();
                callees.extend((def.calls.iter()).map(|c| symbols.node(m, c.symbol?)));
                links.connect(&mut symbols, (m, i), def, &callees, lang, &forwarded);
                if lang == Lang::Cpp {
                    cpp.definition(&symbols.nodes, i, def, &callees, index);
                }
            }
            links.totals.add(module);
        }
        (symbols.nodes, links.totals)
    };
    cpp.settle(&nodes);
    (nodes, totals, cpp)
}
