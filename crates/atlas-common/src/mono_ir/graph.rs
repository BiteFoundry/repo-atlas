use super::project::{Call, Definition, Frame, LocalId, Module, SymId};
use super::scan::{TraitCalls, consume};
use super::{CallLine, DebugIndex, Lang};
use atlas_model::fx::{FxHashMap, FxHashSet};
use std::cell::RefCell;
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
#[derive(Debug, Default)]
pub struct CppOrdCallSite {
    pub targets: FxHashSet<usize>,
    pub incomplete: bool,
    pub(super) indirect_ssa: bool,
    bodies: usize,
}

#[derive(Default)]
pub(super) struct CppEvidence {
    pub(super) sites: FxHashMap<usize, FxHashMap<u32, CppOrdCallSite>>,
    /// The function of each body.
    bodies: Vec<usize>,
    /// The cleanups dead in each of a function's bodies that has any, and the number of those.
    pub(super) dead: FxHashMap<usize, (usize, FxHashSet<usize>)>,
    /// Calls (from, line, node) whose targets need the node's own calls, so every module's.
    pending: Vec<(usize, u32, usize)>,
}

/// The nodes a search has met, each by the round that last met it: a new search clears nothing.
#[derive(Default)]
pub(super) struct Visits {
    met: Vec<u32>,
    round: u32,
}

thread_local! {
    pub(super) static VISITS: RefCell<Visits> = RefCell::default();
}

impl Visits {
    pub(super) fn begin(&mut self, nodes: usize) {
        self.round += 1;
        if self.met.len() < nodes {
            self.met.resize(nodes, 0);
        }
    }

    /// Whether this search meets node `i` for the first time.
    pub(super) fn first(&mut self, i: usize) -> bool {
        std::mem::replace(&mut self.met[i], self.round) != self.round
    }
}

/// Follow a named adapter until the first workspace functions. Any unknown
/// leaf or indirect instruction makes this path unsuitable for narrowing.
fn site_targets(target: usize, nodes: &[Node], visits: &mut Visits) -> (Vec<usize>, bool) {
    let (mut targets, mut complete) = (Vec::new(), true);
    visits.begin(nodes.len());
    visits.first(target);
    let mut queue = vec![target];
    while let Some(i) = queue.pop() {
        if let Frame::Workspace(id) = nodes[i].frame {
            targets.push(id);
            continue;
        }
        complete &= !nodes[i].incomplete && nodes[i].frame == Frame::External;
        for arc in &nodes[i].calls {
            match arc.to {
                Target::Node(to) => {
                    if visits.first(to) {
                        queue.push(to);
                    }
                }
                Target::Boundary(id) => targets.push(id),
            }
        }
    }
    targets.sort_unstable();
    targets.dedup();
    (targets, complete)
}

/// The external symbols, of `bound`, whose definitions are different functions.
fn distinct_symbols(modules: &[Module], bound: usize) -> Vec<bool> {
    let mut distinct = vec![false; bound];
    let mut owners = vec![None; bound];
    for module in modules {
        for def in module.definitions.iter().filter(|d| !d.local) {
            if let Frame::Workspace(id) = def.frame {
                let symbol = module.symbols[def.symbol.index()].index();
                distinct[symbol] |= owners[symbol].replace(id).is_some_and(|old| old != id);
            }
        }
    }
    distinct
}

struct Symbols {
    /// The node of each symbol the modules share.
    shared: Vec<Option<usize>>,
    /// The nodes of the symbols each module has for itself.
    own: Vec<FxHashMap<LocalId, Option<usize>>>,
    /// The nodes of inlined closures without a standalone definition.
    closures: FxHashMap<usize, usize>,
    nodes: Vec<Node>,
}

impl Symbols {
    /// `bound` is above the index of every symbol.
    fn new(modules: &[Module], bound: usize, lang: Lang) -> Self {
        // A compilation database can describe several executables, each defining main or
        // another external symbol. Distinct projected definitions cannot share outgoing arcs.
        let distinct = if lang == Lang::Cpp {
            distinct_symbols(modules, bound)
        } else {
            vec![false; bound]
        };
        let mut shared = vec![None; bound];
        let mut nodes = Vec::<Node>::new();
        let own = modules.iter().map(|module| {
            let symbol = |def: &Definition| module.symbols[def.symbol.index()];
            let mut own: FxHashMap<_, _> = (module.definitions.iter())
                .filter(|d| d.local || distinct[symbol(d).index()])
                .map(|d| (d.symbol, None))
                .collect();
            for def in &module.definitions {
                let place = match own.get_mut(&def.symbol) {
                    Some(place) => place,
                    None => &mut shared[symbol(def).index()],
                };
                let i = *place.get_or_insert_with(|| {
                    nodes.push(Node::new(symbol(def), def.frame));
                    nodes.len() - 1
                });
                let node = &mut nodes[i];
                if node.frame == Frame::External || def.frame == Frame::Drop {
                    node.frame = def.frame;
                }
            }
            own
        });
        Self {
            own: own.collect(),
            shared,
            closures: FxHashMap::default(),
            nodes,
        }
    }

    /// The node of each of module `m`'s symbols that has a definition.
    fn resolve(&self, m: usize, module: &Module) -> Vec<Option<usize>> {
        let shared = module.symbols.iter().map(|s| self.shared[s.index()]);
        let mut nodes: Vec<_> = shared.collect();
        for (symbol, &node) in &self.own[m] {
            nodes[symbol.index()] = node;
        }
        nodes
    }

    /// Adds the arcs of one module, in the order they were found.
    fn add(&mut self, links: &mut Links) {
        for i in links.incomplete.drain(..) {
            self.nodes[i].incomplete = true;
        }
        for run in links.arcs.chunk_by(|a, b| a.0 == b.0) {
            let i = match run[0].0 {
                Source::Node(i) => i,
                Source::Closure(owner, symbol) => {
                    *self.closures.entry(owner).or_insert_with(|| {
                        self.nodes.push(Node::new(symbol, Frame::Closure(owner)));
                        self.nodes.len() - 1
                    })
                }
            };
            // Many modules hold the same inline function: a search takes the first of equal arcs.
            let calls = &mut self.nodes[i].calls;
            let same = |(old, (_, new)): (&Arc, &(Source, Arc))| {
                old.to == new.to && old.mediated == new.mediated
            };
            if calls.len() < run.len() || !calls.iter().zip(run).all(same) {
                calls.extend(run.iter().map(|&(_, arc)| arc));
            }
        }
        links.arcs.clear();
    }

    /// Adds the module's table slots to `totals`; returns the workspace slots each external
    /// generic body forwards to. `resolved` holds the nodes of its symbols.
    fn tables(
        &self,
        resolved: &[Option<usize>],
        module: &Module,
        totals: &mut Totals,
    ) -> FxHashMap<LocalId, FxHashSet<usize>> {
        let mut forwarded = FxHashMap::<_, FxHashSet<_>>::default();
        let frame = |s: LocalId| {
            resolved[s.index()]
                .map(|i| self.nodes[i].frame)
                .unwrap_or_default()
        };
        let workspace = |&s: &LocalId| match frame(s) {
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
            let owner = module.symbols[owner.index()];
            let targets = totals.owners.entry(owner).or_default();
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

/// Where an arc leaves from: a node, or an inlined closure (its owner, the symbol it is in).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Source {
    Node(usize),
    Closure(usize, SymId),
}

/// The calls of a module, before they are in the graph.
#[derive(Default)]
struct Links {
    totals: Totals,
    arcs: Vec<(Source, Arc)>,
    incomplete: Vec<usize>,
    seen: FxHashSet<(Source, Target, bool)>,
}

impl Links {
    fn record(
        &mut self,
        def: &Definition,
        call: &Call,
        lang: Lang,
        forwarded: &FxHashMap<LocalId, FxHashSet<usize>>,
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

    /// Adds the arcs of `def` in module `m`, whose symbols have the nodes `resolved`.
    fn connect(
        &mut self,
        symbols: &Symbols,
        (m, resolved): (usize, &[Option<usize>]),
        module: &Module,
        def: &Definition,
        lang: Lang,
        forwarded: &FxHashMap<LocalId, FxHashSet<usize>>,
    ) {
        let i = resolved[def.symbol.index()].expect("a defined symbol");
        self.seen.clear();
        for call in &def.calls {
            let target = call.symbol.and_then(|s| resolved[s.index()]);
            let frame = target.map(|i| symbols.nodes[i].frame);
            self.record(def, call, lang, forwarded, frame);
            let Some(to) = symbols.destination(call.boundary, target) else {
                self.incomplete.push(i);
                continue;
            };
            // An inlined closure may have no standalone definition in this module.
            let source = call.inline_closure.map_or(Source::Node(i), |owner| {
                Source::Closure(owner, module.symbols[def.symbol.index()])
            });
            if self.seen.insert((source, to, call.inlined_external)) {
                let arc = Arc {
                    to,
                    mediated: call.inlined_external,
                    module: m,
                    line: call.line,
                };
                self.arcs.push((source, arc));
            }
        }
    }
}

impl CppEvidence {
    /// Adds the evidence of `def`, whose module's symbols have the nodes `resolved`.
    fn definition(
        &mut self,
        nodes: &[Node],
        resolved: &[Option<usize>],
        def: &Definition,
        index: &DebugIndex,
    ) {
        let i = resolved[def.symbol.index()].expect("a defined symbol");
        let Frame::Workspace(from) = nodes[i].frame else {
            return;
        };
        self.bodies.push(from);
        let callee = |call: &Call| {
            let node = resolved[call.symbol?.index()]?;
            Some((node, nodes[node].frame))
        };
        let mut dead = FxHashSet::default();
        for call in def.calls.iter().filter(|c| c.dead) {
            if let Some((_, Frame::Workspace(id))) = callee(call) {
                dead.insert(id);
            }
        }
        if !dead.is_empty() {
            for call in &def.calls {
                if let Frame::Workspace(id) = call.boundary {
                    dead.remove(&id);
                }
                if !call.dead
                    && let Some((_, Frame::Workspace(id))) = callee(call)
                {
                    dead.remove(&id);
                }
            }
        }
        if !dead.is_empty() {
            self.narrow_dead(from, 1, dead);
        }
        let mapped =
            def.frame == Frame::Workspace(from) && def.calls.iter().all(|c| c.trait_line.is_some());
        let mut seen = FxHashSet::default();
        for call in &def.calls {
            let Some(line) = call
                .trait_line
                .filter(|&line| index.trait_lines.contains(&(from, line)))
            else {
                continue;
            };
            let site = self.sites.entry(from).or_default().entry(line).or_default();
            site.bodies += usize::from(mapped && seen.insert(line));
            site.indirect_ssa |= call.symbol.is_none();
            match (call.boundary, callee(call)) {
                (Frame::Workspace(id), _) | (Frame::External, Some((_, Frame::Workspace(id)))) => {
                    site.targets.insert(id);
                }
                (Frame::External, Some((node, _))) => self.pending.push((from, line, node)),
                _ => site.incomplete = true,
            }
        }
    }

    /// Keeps of the cleanups dead in `from` those also `dead` in `bodies` more of its bodies.
    fn narrow_dead(&mut self, from: usize, bodies: usize, dead: FxHashSet<usize>) {
        match self.dead.entry(from) {
            Entry::Occupied(mut old) => {
                let (count, old) = old.get_mut();
                *count += bodies;
                old.retain(|id| dead.contains(id));
            }
            Entry::Vacant(new) => {
                new.insert((bodies, dead));
            }
        }
    }

    fn merge(&mut self, other: Self) {
        self.bodies.extend(other.bodies);
        self.pending.extend(other.pending);
        for (from, (bodies, dead)) in other.dead {
            self.narrow_dead(from, bodies, dead);
        }
        for (from, lines) in other.sites {
            let known = self.sites.entry(from).or_default();
            for (line, site) in lines {
                let old = known.entry(line).or_default();
                old.bodies += site.bodies;
                old.indirect_ssa |= site.indirect_ssa;
                old.incomplete |= site.incomplete;
                old.targets.extend(site.targets);
            }
        }
    }

    /// Completes the evidence with what the pending calls reach, following each distinct node
    /// once, and with the functions (of `functions`) that have a body without evidence.
    fn settle(&mut self, nodes: &[Node], functions: usize, unresolved: &FxHashSet<usize>) {
        let mut pending = std::mem::take(&mut self.pending);
        pending.sort_unstable_by_key(|&(from, line, node)| (node, from, line));
        pending.dedup();
        let calls: Vec<_> = pending.chunk_by(|a, b| a.2 == b.2).collect();
        let found = crate::par::map(
            calls.len(),
            |_| 1,
            |k| VISITS.with_borrow_mut(|visits| site_targets(calls[k][0].2, nodes, visits)),
        );
        for (calls, (targets, complete)) in calls.into_iter().zip(found) {
            for (from, line, _) in calls {
                let sites = self.sites.get_mut(from);
                let site = sites
                    .and_then(|s| s.get_mut(line))
                    .expect("a recorded site");
                site.targets.extend(&targets);
                site.incomplete |= !complete;
            }
        }
        let mut bodies = vec![0; functions];
        for &from in &self.bodies {
            bodies[from] += 1;
        }
        for (from, sites) in &mut self.sites {
            for site in sites.values_mut() {
                site.incomplete |= site.indirect_ssa
                    || site.targets.is_empty()
                    || site.bodies != bodies[*from]
                    || unresolved.contains(from);
            }
        }
        // A module without the function has no say; a body without dead cleanups does.
        self.dead
            .retain(|from, (count, _)| *count == bodies[*from] && !unresolved.contains(from));
    }
}

/// Links the calls of all modules, dropping each module once its calls are in the graph.
/// `bound` is above the index of every symbol.
pub(super) fn graph(
    modules: Vec<Module>,
    bound: usize,
    index: &DebugIndex,
    lang: Lang,
) -> (Vec<Node>, Totals, CppEvidence) {
    let mut cpp = CppEvidence::default();
    // The symbol tables end with this block, before the graph is searched.
    let (nodes, totals) = {
        let mut symbols = Symbols::new(&modules, bound, lang);
        let mut links = Links::default();
        for (m, module) in modules.into_iter().enumerate() {
            let resolved = symbols.resolve(m, &module);
            let forwarded = symbols.tables(&resolved, &module, &mut links.totals);
            for def in &module.definitions {
                links.connect(&symbols, (m, &resolved), &module, def, lang, &forwarded);
                if lang == Lang::Cpp {
                    cpp.definition(&symbols.nodes, &resolved, def, index);
                }
            }
            symbols.add(&mut links);
            links.totals.add(module);
        }
        (symbols.nodes, links.totals)
    };
    cpp.settle(&nodes, index.ids.len(), &totals.unresolved);
    (nodes, totals, cpp)
}

/// [`graph`] of C++ modules in parallel, with only the `defined` and `unresolved` totals.
pub(super) fn graph_cpp(
    modules: Vec<Module>,
    bound: usize,
    index: &DebugIndex,
) -> (Vec<Node>, Totals, CppEvidence) {
    let (mut totals, mut cpp) = (Totals::default(), CppEvidence::default());
    let nodes = {
        let mut symbols = Symbols::new(&modules, bound, Lang::Cpp);
        let weight = |module: &Module| module.definitions.len();
        let linked = consume(modules, weight, |m, module| {
            let resolved = symbols.resolve(m, &module);
            let (mut links, mut cpp) = (Links::default(), CppEvidence::default());
            let forwarded = FxHashMap::default();
            for def in &module.definitions {
                let at = (m, &*resolved);
                links.connect(&symbols, at, &module, def, Lang::Cpp, &forwarded);
                cpp.definition(&symbols.nodes, &resolved, def, index);
            }
            links.totals.add(module);
            (links, cpp)
        });
        for (mut links, part) in linked {
            symbols.add(&mut links);
            totals.defined.extend(links.totals.defined);
            totals.unresolved.extend(links.totals.unresolved);
            cpp.merge(part);
        }
        symbols.nodes
    };
    cpp.settle(&nodes, index.ids.len(), &totals.unresolved);
    (nodes, totals, cpp)
}
