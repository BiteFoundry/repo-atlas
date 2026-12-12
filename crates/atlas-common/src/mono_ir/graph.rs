use super::project::{Call, Definition, Frame, Module};
use super::scan::TraitCalls;
use super::{CallLine, DebugIndex, Lang, UnitIr};
use atlas_model::fx::{FxHashMap, FxHashSet};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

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

pub(super) struct Node<'a> {
    pub(super) symbol: &'a str,
    pub(super) frame: Frame,
    pub(super) calls: Vec<Arc>,
    incomplete: bool,
}

#[derive(Debug, Default)]
pub struct CppCallSite {
    pub targets: HashSet<String>,
    pub indirect_ssa: bool,
    pub incomplete: bool,
    pub(super) bodies: usize,
}

#[derive(Default)]
pub(super) struct CppEvidence {
    pub(super) owners: BTreeMap<String, BTreeSet<String>>,
    pub(super) sites: HashMap<usize, HashMap<u32, CppCallSite>>,
    pub(super) bodies: HashMap<usize, usize>,
    pub(super) dead: HashMap<usize, HashSet<usize>>,
}

/// Follow a named adapter until the first workspace functions. Any unknown
/// leaf or indirect instruction makes this path unsuitable for narrowing.
fn site_targets(
    target: usize,
    nodes: &[Node<'_>],
    index: &DebugIndex,
    targets: &mut HashSet<String>,
) -> bool {
    let mut complete = true;
    let mut queue = vec![target];
    let mut seen = HashSet::new();
    while let Some(i) = queue.pop() {
        if let Frame::Workspace(id) = nodes[i].frame {
            targets.insert(index.ids[id].clone());
            continue;
        }
        complete &= !nodes[i].incomplete && nodes[i].frame == Frame::External;
        if seen.insert(i) {
            for arc in &nodes[i].calls {
                match arc.to {
                    Target::Node(to) => queue.push(to),
                    Target::Boundary(id) => {
                        targets.insert(index.ids[id].clone());
                    }
                }
            }
        }
    }
    complete
}

fn local_symbols<'a>(modules: &[Module<'a>], lang: Lang) -> Vec<FxHashSet<&'a str>> {
    // A compilation database can describe several executables, each defining main or
    // another external symbol. Distinct projected definitions cannot share outgoing arcs.
    let mut distinct = HashSet::new();
    if lang == Lang::Cpp {
        let mut owners = HashMap::new();
        for def in modules.iter().flat_map(|module| &module.definitions) {
            if !def.raw.local
                && let Frame::Workspace(id) = def.frame
                && owners
                    .insert(&def.raw.symbol, id)
                    .is_some_and(|old| old != id)
            {
                distinct.insert(def.raw.symbol.as_str());
            }
        }
    }
    modules
        .iter()
        .map(|m| {
            m.definitions
                .iter()
                .filter(|d| d.raw.local || distinct.contains(d.raw.symbol.as_str()))
                .map(|d| d.raw.symbol.as_str())
                .collect()
        })
        .collect()
}

struct Symbols<'a> {
    locals: Vec<FxHashSet<&'a str>>,
    keys: FxHashMap<(Option<usize>, &'a str), usize>,
    nodes: Vec<Node<'a>>,
}

impl<'a> Symbols<'a> {
    fn key(&self, m: usize, symbol: &'a str) -> (Option<usize>, &'a str) {
        (self.locals[m].contains(symbol).then_some(m), symbol)
    }

    fn new(modules: &[Module<'a>], lang: Lang) -> Self {
        let mut symbols = Self {
            locals: local_symbols(modules, lang),
            keys: FxHashMap::default(),
            nodes: Vec::new(),
        };
        for (m, module) in modules.iter().enumerate() {
            for def in &module.definitions {
                let key = symbols.key(m, &def.raw.symbol);
                let i = *symbols.keys.entry(key).or_insert_with(|| {
                    symbols.nodes.push(Node {
                        symbol: &def.raw.symbol,
                        frame: def.frame,
                        calls: Vec::new(),
                        incomplete: false,
                    });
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

    fn target(&self, m: usize, call: &Call<'a>) -> Option<usize> {
        let symbol = call.raw.symbol.as_deref()?;
        self.keys.get(&self.key(m, symbol)).copied()
    }

    fn tables(
        &self,
        m: usize,
        unit: &'a UnitIr,
        module: &Module<'a>,
        index: &DebugIndex,
        cpp: &mut CppEvidence,
        vtable: &mut HashSet<usize>,
    ) -> HashMap<&'a str, HashSet<usize>> {
        let mut forwarded = HashMap::<&str, HashSet<usize>>::new();
        let frame = |s| {
            self.keys
                .get(&self.key(m, s))
                .map(|&i| self.nodes[i].frame)
                .unwrap_or_default()
        };
        for &(body, callee, slot) in &module.forwarded {
            if frame(callee) == Frame::External
                && let Frame::Workspace(to) = frame(slot)
            {
                forwarded.entry(body).or_default().insert(to);
            }
        }
        for (owner, slots) in &unit.cpp_tables {
            let targets = cpp.owners.entry(owner.clone()).or_default();
            targets.extend(slots.iter().filter_map(|s| match frame(s) {
                Frame::Workspace(id) => Some(index.ids[id].clone()),
                _ => None,
            }));
        }
        let rust_slots = unit.rust_tables.values().flatten();
        for symbol in unit.vtable.iter().chain(rust_slots) {
            if let Frame::Workspace(id) = frame(symbol) {
                vtable.insert(id);
            }
        }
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

struct Links<'a> {
    trait_calls: &'a mut HashMap<CallLine, TraitCalls>,
    registrations: &'a mut BTreeSet<(usize, usize)>,
    inline_closures: HashMap<usize, usize>,
    seen: FxHashSet<(usize, Target, bool)>,
}

impl Links<'_> {
    fn record(
        &mut self,
        frame: Frame,
        call: &Call<'_>,
        lang: Lang,
        forwarded: &HashMap<&str, HashSet<usize>>,
        target: Option<Frame>,
    ) {
        let (Frame::Workspace(owner) | Frame::Closure(owner)) = frame else {
            return;
        };
        if call.boundary == Frame::External
            && let Some(targets) = call.raw.symbol.as_deref().and_then(|s| forwarded.get(s))
        {
            let from = call.inline_closure.unwrap_or(owner);
            for &to in targets {
                if from != to {
                    self.registrations.insert((from, to));
                }
            }
        }
        if lang == Lang::Rust
            && call.inline_closure.is_none()
            && let Some(line) = call.trait_line
        {
            let calls = self.trait_calls.entry((owner, line)).or_default();
            let frame = if call.boundary == Frame::External {
                target
            } else {
                Some(call.boundary)
            };
            if let Some(Frame::Workspace(to)) = frame {
                calls.targets.insert(to);
            }
            calls.dynamic |= call.raw.symbol.is_none();
        }
    }

    fn connect<'a>(
        &mut self,
        symbols: &mut Symbols<'a>,
        m: usize,
        def: &Definition<'a>,
        lang: Lang,
        forwarded: &HashMap<&str, HashSet<usize>>,
    ) {
        let i = symbols.keys[&symbols.key(m, &def.raw.symbol)];
        self.seen.clear();
        for call in &def.calls {
            let target = symbols.target(m, call);
            self.record(
                def.frame,
                call,
                lang,
                forwarded,
                target.map(|i| symbols.nodes[i].frame),
            );
            let Some(to) = symbols.destination(call.boundary, target) else {
                symbols.nodes[i].incomplete = true;
                continue;
            };
            // An inlined closure may have no standalone definition in this module.
            let source = call.inline_closure.map_or(i, |owner| {
                *self.inline_closures.entry(owner).or_insert_with(|| {
                    symbols.nodes.push(Node {
                        symbol: &def.raw.symbol,
                        frame: Frame::Closure(owner),
                        calls: Vec::new(),
                        incomplete: false,
                    });
                    symbols.nodes.len() - 1
                })
            });
            if self.seen.insert((source, to, call.inlined_external)) {
                symbols.nodes[source].calls.push(Arc {
                    to,
                    mediated: call.inlined_external,
                    module: m,
                    line: call.raw.line,
                });
            }
        }
    }
}

impl CppCallSite {
    fn record(
        &mut self,
        call: &Call<'_>,
        target: Option<usize>,
        nodes: &[Node<'_>],
        index: &DebugIndex,
    ) {
        self.indirect_ssa |= call.raw.symbol.is_none();
        match call.boundary {
            Frame::Workspace(id) => {
                self.targets.insert(index.ids[id].clone());
            }
            Frame::External => {
                self.incomplete |=
                    !target.is_some_and(|i| site_targets(i, nodes, index, &mut self.targets))
            }
            _ => self.incomplete = true,
        }
    }
}

impl CppEvidence {
    fn intersect_dead(&mut self, from: usize, dead: HashSet<usize>) {
        self.dead
            .entry(from)
            .and_modify(|old| old.retain(|id| dead.contains(id)))
            .or_insert(dead);
    }

    fn for_module<'a>(
        symbols: &Symbols<'a>,
        m: usize,
        unit: &UnitIr,
        module: &Module<'a>,
        index: &DebugIndex,
    ) -> Self {
        let mut local = Self::default();
        for def in &module.definitions {
            let i = symbols.keys[&symbols.key(m, &def.raw.symbol)];
            let Frame::Workspace(from) = symbols.nodes[i].frame else {
                continue;
            };
            *local.bodies.entry(from).or_default() += 1;
            let sites = local.sites.entry(from).or_default();
            let mapped = def.frame == Frame::Workspace(from)
                && def.calls.iter().all(|c| c.trait_line.is_some());
            let mut seen = HashSet::new();
            let mut dead = HashSet::new();
            let mut live = HashSet::new();
            for call in &def.calls {
                let target = symbols.target(m, call);
                if let Frame::Workspace(id) = call.boundary {
                    live.insert(id);
                }
                if let Some(Frame::Workspace(id)) = target.map(|i| symbols.nodes[i].frame) {
                    if unit.dead_cleanups.contains(&call.raw.line) {
                        dead.insert(id);
                    } else {
                        live.insert(id);
                    }
                }
                let Some(line) = call
                    .trait_line
                    .filter(|&line| index.trait_lines.contains(&(from, line)))
                else {
                    continue;
                };
                let site = sites.entry(line).or_default();
                site.bodies += usize::from(mapped && seen.insert(line));
                site.record(call, target, &symbols.nodes, index);
            }
            dead.retain(|id| !live.contains(id));
            local.intersect_dead(from, dead);
        }
        local
    }

    fn merge(&mut self, local: Self) {
        for (from, bodies) in local.bodies {
            *self.bodies.entry(from).or_default() += bodies;
        }
        for (from, sites) in local.sites {
            let all = self.sites.entry(from).or_default();
            for (line, site) in sites {
                let into = all.entry(line).or_default();
                into.targets.extend(site.targets);
                into.indirect_ssa |= site.indirect_ssa;
                into.incomplete |= site.incomplete;
                into.bodies += site.bodies;
            }
        }
        // A module without the function has no say; an empty set from one that has it does.
        for (from, dead) in local.dead {
            self.intersect_dead(from, dead);
        }
    }
}

pub(super) fn graph<'a>(
    units: &'a [UnitIr],
    modules: &[Module<'a>],
    index: &DebugIndex,
    lang: Lang,
    trait_calls: &mut HashMap<CallLine, TraitCalls>,
    registrations: &mut BTreeSet<(usize, usize)>,
) -> (Vec<Node<'a>>, HashSet<usize>, CppEvidence) {
    let mut cpp = CppEvidence::default();
    let mut symbols = Symbols::new(modules, lang);
    let mut vtable = HashSet::new();
    let mut links = Links {
        trait_calls,
        registrations,
        inline_closures: HashMap::new(),
        seen: FxHashSet::default(),
    };
    for (m, module) in modules.iter().enumerate() {
        let forwarded = symbols.tables(m, &units[m], module, index, &mut cpp, &mut vtable);
        for def in &module.definitions {
            links.connect(&mut symbols, m, def, lang, &forwarded);
        }
    }
    if lang == Lang::Cpp {
        // Each module's evidence on its own thread, folded in module order as one pass would.
        let evidence = crate::par::map(
            modules.len(),
            |m| modules[m].definitions.len(),
            |m| CppEvidence::for_module(&symbols, m, &units[m], &modules[m], index),
        );
        for local in evidence {
            cpp.merge(local);
        }
    }
    (symbols.nodes, vtable, cpp)
}
