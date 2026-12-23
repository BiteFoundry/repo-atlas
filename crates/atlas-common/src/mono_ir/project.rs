use super::debug::{DebugKeyRef, Range};
use super::raw::{Location, Metadata, RawCall, drop_glue};
use super::{DebugIndex, Lang, UnitIr};
use atlas_model::fx::{FxBuild, FxHashMap, FxHashSet, FxIndexSet};
use std::hash::BuildHasher;
use std::path::PathBuf;
use std::sync::Mutex;

/// A symbol's place in the scan's [`SymTable`].
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct SymId(u32);

impl SymId {
    pub(super) fn index(self) -> usize {
        self.0 as usize
    }
}

/// A symbol's place in its [`Module::symbols`].
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct LocalId(u32);

impl LocalId {
    pub(super) fn index(self) -> usize {
        self.0 as usize
    }
}

const SHARDS: usize = 64;

/// The symbol names of all units, each held once, so a projected [`Module`] outlives its unit.
/// Units intern in the order their threads finish: an id is a key, never an order. A name's hash
/// picks its shard, so the threads seldom wait for each other.
pub(super) struct SymTable(Vec<Mutex<FxIndexSet<Box<str>>>>);

impl Default for SymTable {
    fn default() -> Self {
        Self((0..SHARDS).map(|_| Mutex::default()).collect())
    }
}

impl SymTable {
    /// The ids of a unit's distinct `names`, each shard locked once.
    fn intern(&self, names: &[&str]) -> Vec<SymId> {
        // hash tables use the lowest and the highest bits
        let shard = |name: &str| (FxBuild::default().hash_one(name) >> 32) as usize % SHARDS;
        let mut order: Vec<_> = (names.iter().enumerate())
            .map(|(i, name)| (shard(name), i))
            .collect();
        order.sort_unstable();
        let mut ids = vec![SymId(0); names.len()];
        for run in order.chunk_by(|a, b| a.0 == b.0) {
            let shard = run[0].0;
            let mut known = self.0[shard].lock().unwrap();
            for &(_, i) in run {
                let place = known
                    .get_index_of(names[i])
                    .unwrap_or_else(|| known.insert_full(names[i].into()).0);
                ids[i] = SymId((place * SHARDS + shard) as u32);
            }
        }
        ids
    }

    pub(super) fn into_names(self) -> SymNames {
        let shards = self.0.into_iter();
        SymNames(shards.map(|s| s.into_inner().unwrap()).collect())
    }
}

/// The names of a [`SymTable`] all units are in.
pub(super) struct SymNames(Vec<FxIndexSet<Box<str>>>);

impl SymNames {
    pub(super) fn name(&self, id: SymId) -> &str {
        &self.0[id.index() % SHARDS][id.index() / SHARDS]
    }

    /// Every id's index is below this.
    pub(super) fn bound(&self) -> usize {
        self.0.iter().map(FxIndexSet::len).max().unwrap_or(0) * SHARDS
    }
}

#[derive(Default)]
struct UnitSymbols<'a> {
    ids: FxHashMap<&'a str, LocalId>,
    names: Vec<&'a str>,
}

impl<'a> UnitSymbols<'a> {
    fn id(&mut self, name: &'a str) -> LocalId {
        *self.ids.entry(name).or_insert_with(|| {
            self.names.push(name);
            LocalId(self.names.len() as u32 - 1)
        })
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(super) enum Frame {
    #[default]
    External,
    Workspace(usize),
    Closure(usize),
    Boundary,
    Drop,
}

#[derive(Default)]
pub(super) struct Module {
    pub(super) file: PathBuf,
    /// The unit's metadata names its compile unit.
    pub(super) mapped: bool,
    pub(super) ssa: usize,
    /// The unit's distinct symbols.
    pub(super) symbols: Vec<SymId>,
    /// External generic body, forwarding callee, and concrete vtable slot in this unit.
    pub(super) forwarded: Vec<(LocalId, LocalId, LocalId)>,
    /// C++ vtable symbols with their slots.
    pub(super) cpp_tables: Vec<(LocalId, Vec<LocalId>)>,
    /// The slots of every vtable.
    pub(super) vtable: Vec<LocalId>,
    pub(super) definitions: Vec<Definition>,
    pub(super) mono: FxHashSet<usize>,
    pub(super) unresolved: FxHashSet<usize>,
    pub(super) ambiguous: usize,
    pub(super) workspace_definitions: usize,
    pub(super) unmapped_workspace_definitions: usize,
}

pub(super) struct Definition {
    pub(super) symbol: LocalId,
    pub(super) local: bool,
    pub(super) frame: Frame,
    pub(super) calls: Vec<Call>,
}

pub(super) struct Call {
    pub(super) symbol: Option<LocalId>,
    pub(super) line: usize,
    /// A cleanup on the NRVO path that never runs.
    pub(super) dead: bool,
    pub(super) boundary: Frame,
    pub(super) inline_closure: Option<usize>,
    pub(super) inlined_external: bool,
    pub(super) trait_line: Option<u32>,
}

fn rust_closure_name(name: &str) -> bool {
    let short = name
        .rsplit("::")
        .next()
        .unwrap_or(name)
        .trim_matches(['{', '}']);
    short == "closure"
        || [
            "closure",
            "closure_env",
            "async_block",
            "async_block_env",
            "async_fn",
            "async_fn_env",
        ]
        .iter()
        .any(|prefix| {
            short
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with(['#', '$']))
        })
}

/// The one innermost source function whose lines hold `line` and satisfy `allow`: none for a tie,
/// nor for one starting on `line` inside another (a lambda there may sit beside it, as a local
/// functor's).
fn enclosing(ranges: &[Range], line: u32, allow: &impl Fn(usize) -> bool) -> Option<usize> {
    let first = ranges.partition_point(|r| r.reach < line);
    let last = ranges.partition_point(|r| r.start <= line);
    let around = || {
        let near = ranges.get(first..last).unwrap_or_default().iter();
        near.filter(|r| line <= r.end && allow(r.id))
    };
    let inner = around().min_by_key(|r| r.end - r.start)?;
    let mut others = around().filter(|r| r.id != inner.id).peekable();
    let alone = inner.start != line || others.peek().is_none();
    (alone && others.all(|r| r.end - r.start > inner.end - inner.start)).then_some(inner.id)
}

/// Whether a C++ symbol is a lambda's call operator, and then whether a function encloses it:
/// MSVC `??R<lambda_0>@?0??f@@...` (`??R<lambda_1>@@...` at namespace scope), Itanium
/// `_ZZ1fvENKUlvE_clEv` / `_ZZ1fvENK3$_0clEv` (`_ZNK3$_2clEv` at namespace scope).
fn cpp_lambda(symbol: &str) -> Option<bool> {
    let msvc = symbol.strip_prefix("??R<lambda_").or_else(|| {
        let generic = symbol.strip_prefix("??$?R")?;
        generic.split_once("<lambda_").map(|(_, rest)| rest)
    });
    if let Some(rest) = msvc {
        return Some(rest.split_once(">@")?.1.starts_with('?'));
    }
    let closure = symbol.match_indices("cl").any(|(i, _)| {
        let before = &symbol[..i];
        match before.strip_suffix('_') {
            Some(b) => {
                b.trim_end_matches(|c: char| c.is_ascii_digit())
                    .ends_with('E')
                    && b.contains("Ul")
            }
            None => before
                .trim_end_matches(|c: char| c.is_ascii_digit())
                .ends_with("$_"),
        }
    });
    closure.then(|| symbol.starts_with("_ZZ"))
}

struct Source<'a> {
    file: Option<&'a str>,
    name: &'a str,
    line: u32,
    symbol: Option<&'a str>,
    lambda: Option<bool>,
}

impl Source<'_> {
    fn match_ids<'a>(&self, index: &'a DebugIndex, cpp: bool) -> Option<&'a [usize]> {
        let keys = index.files.get(self.file?)?;
        keys.get(&(self.line, self.name) as &dyn DebugKeyRef)
            .or_else(|| {
                // C debug names can retain the source spelling after macro renaming.
                let symbol = self.symbol.filter(|_| cpp)?;
                keys.get(&(self.line, symbol) as &dyn DebugKeyRef)
            })
            .map(Vec::as_slice)
    }

    fn closure_owner(
        &self,
        index: &DebugIndex,
        cpp: bool,
        allow: &impl Fn(usize) -> bool,
    ) -> Option<usize> {
        let ranges = index.ranges.get(self.file?)?;
        if cpp {
            // A lambda enclosed by a function, or one inlined everywhere (always_inline).
            let enclosed = self
                .lambda
                .unwrap_or(self.symbol.is_none() && self.name.starts_with("operator()"));
            return if enclosed {
                enclosing(ranges, self.line, allow)
            } else {
                None
            };
        }
        if rust_closure_name(self.name) || self.symbol.is_some_and(|s| s.starts_with("_RNC")) {
            return ranges
                .iter()
                .filter(|r| r.start <= self.line && self.line <= r.end && allow(r.id))
                .min_by_key(|r| r.end - r.start)
                .map(|r| r.id);
        }
        None
    }

    fn frame(
        &self,
        module: &mut Module,
        index: &DebugIndex,
        cpp: bool,
        allow: &impl Fn(usize) -> bool,
    ) -> Frame {
        if !cpp && drop_glue(self.name) {
            return Frame::Drop;
        }
        if self.lambda.is_none()
            && let Some(ids) = self.match_ids(index, cpp)
            && let Some(frame) = module.match_allowed(ids, allow)
        {
            return frame;
        }
        self.closure_owner(index, cpp, allow)
            .map_or(Frame::External, Frame::Closure)
    }
}

impl Module {
    fn match_allowed(&mut self, ids: &[usize], allow: &impl Fn(usize) -> bool) -> Option<Frame> {
        let mut kept = ids.iter().copied().filter(|&x| allow(x));
        let first = kept.next()?;
        if let Some(second) = kept.next() {
            self.ambiguous += 1;
            self.unresolved.extend([first, second]);
            self.unresolved.extend(kept);
            Some(Frame::Boundary)
        } else {
            self.mono.insert(first);
            Some(Frame::Workspace(first))
        }
    }
}

#[derive(Default)]
struct Subprograms {
    frames: FxHashMap<u32, Frame>,
    workspace_debug: FxHashSet<u32>,
    cpp_files: FxHashMap<u32, u32>,
}

fn project_subprograms(
    unit: &UnitIr,
    index: &DebugIndex,
    cpp: bool,
    allow: &impl Fn(usize) -> bool,
    module: &mut Module,
) -> Subprograms {
    let mut subs = Subprograms::default();
    let meta = &unit.metadata;
    let mut unmatched = FxHashMap::<&str, FxHashSet<&str>>::default();
    let symbols: FxHashMap<_, _> = unit
        .definitions
        .iter()
        .filter_map(|d| d.debug.map(|id| (id, d.symbol.as_str())))
        .collect();
    for (id, file, line, name) in &meta.subprograms {
        if cpp && let Some(file) = file {
            subs.cpp_files.insert(*id, *file);
        }
        let file = file.and_then(|file| meta.files.get(&file));
        if cpp && file.is_some() {
            subs.workspace_debug.insert(*id);
        }
        // A lambda's call operator can share its line and name with a named functor's.
        let symbol = symbols.get(id).copied();
        let lambda = symbol.filter(|_| cpp).and_then(cpp_lambda);
        let source = Source {
            file: file.map(String::as_str),
            name,
            line: *line,
            symbol,
            lambda,
        };
        let frame = source.frame(module, index, cpp, allow);
        if cpp
            && frame == Frame::External
            && lambda.is_none()
            && symbol.is_some()
            && let Some(file) = file.filter(|f| index.files.contains_key(*f))
        {
            unmatched.entry(file).or_default().insert(name);
        }
        subs.frames.insert(*id, frame);
    }
    // A specialization whose debug name matches but whose position failed to
    // project cannot supply negative evidence for that source function.
    for (file, names) in unmatched {
        for ((_, name), ids) in &index.files[file] {
            if names.contains(name.as_str()) {
                module
                    .unresolved
                    .extend(ids.iter().copied().filter(|&x| allow(x)));
            }
        }
    }
    subs
}

/// What a unit's scopes were found to be, so each chain of them is followed once.
#[derive(Default)]
struct Scopes {
    /// The frame of the subprogram around a scope.
    frames: FxHashMap<u32, Frame>,
    /// The body a scope was last looked for in, and whether it is in that body's own file and text.
    bodies: FxHashMap<u32, (u32, bool)>,
}

/// Whether `scope` leads to the subprogram `body` without leaving its file.
fn in_body(meta: &Metadata, mut scope: u32, body: u32, body_file: Option<&u32>) -> bool {
    while let Some(&outer) = meta.scopes.get(&scope) {
        if meta
            .scope_files
            .get(&scope)
            .is_some_and(|f| Some(f) != body_file)
        {
            break;
        }
        scope = outer;
    }
    scope == body
}

impl Subprograms {
    /// The line of a C++ call that stands in its body's own text.
    fn cpp_call_line(
        &self,
        meta: &Metadata,
        scope: u32,
        line: u32,
        body: u32,
        scopes: &mut Scopes,
    ) -> Option<u32> {
        if line == 0 {
            return None;
        }
        let found = match scopes.bodies.get(&scope) {
            Some(&(of, found)) if of == body => found,
            _ => {
                let found = in_body(meta, scope, body, self.cpp_files.get(&body));
                scopes.bodies.insert(scope, (body, found));
                found
            }
        };
        found.then_some(line)
    }

    /// `body` is the calling definition's subprogram and frame.
    fn project_call(
        &self,
        raw: &RawCall,
        body: (Option<u32>, Frame),
        meta: &Metadata,
        index: &DebugIndex,
        cpp: bool,
        (frames, scopes): (&mut Vec<Frame>, &mut Scopes),
    ) -> Call {
        let (debug, frame) = body;
        let mut call = Call {
            symbol: None,
            line: raw.line,
            dead: false,
            boundary: Frame::External,
            inline_closure: None,
            inlined_external: false,
            trait_line: None,
        };
        // The outermost location is the physical body. Each inner location
        // identifies the body inlined at its parent location.
        let mut location = raw.debug;
        while let Some(&Location {
            scope,
            parent,
            line,
        }) = location.and_then(|id| meta.locations.get(&id))
        {
            if parent.is_some() {
                frames.push(*scopes.frames.entry(scope).or_insert_with(|| {
                    let mut root = scope;
                    while let Some(&outer) = meta.scopes.get(&root) {
                        root = outer;
                    }
                    self.frames.get(&root).copied().unwrap_or_default()
                }));
            } else if let Frame::Workspace(from) | Frame::Closure(from) = frame {
                if cpp {
                    call.trait_line =
                        debug.and_then(|body| self.cpp_call_line(meta, scope, line, body, scopes));
                } else if index.trait_lines.contains(&(from, line)) {
                    call.trait_line = Some(line);
                }
            }
            location = parent;
        }
        call.apply_frames(frame, frames);
        call
    }
}

impl Call {
    fn apply_frames(&mut self, body: Frame, frames: &mut Vec<Frame>) {
        for frame in frames.drain(..).rev() {
            match frame {
                Frame::Workspace(_) if frame == body && self.inline_closure.is_none() => {}
                Frame::Closure(owner) => self.inline_closure = Some(owner),
                Frame::External => self.inlined_external = true,
                _ => {
                    self.boundary = frame;
                    break;
                }
            }
        }
    }
}

/// Projects `unit` onto the functions of `index` that `allow` keeps, its symbols interned in
/// `table`; without one they get ids of the unit's own.
pub(super) fn project_unit(
    unit: &UnitIr,
    index: &DebugIndex,
    lang: Lang,
    table: Option<&SymTable>,
    allow: impl Fn(usize) -> bool,
) -> Module {
    let meta = &unit.metadata;
    let mut module = Module {
        file: unit.file.clone(),
        mapped: meta.unit.is_some(),
        ssa: unit.ssa,
        ..Module::default()
    };
    let mut symbols = UnitSymbols::default();
    let cpp = lang == Lang::Cpp;
    let subs = project_subprograms(unit, index, cpp, &allow, &mut module);
    let (mut frames, mut scopes) = (Vec::new(), Scopes::default());
    for raw in &unit.definitions {
        let frame = if !cpp && drop_glue(&raw.symbol) {
            Frame::Drop
        } else {
            raw.debug
                .and_then(|id| subs.frames.get(&id))
                .copied()
                .unwrap_or_default()
        };
        if raw
            .debug
            .is_some_and(|id| subs.workspace_debug.contains(&id))
        {
            module.workspace_definitions += 1;
            module.unmapped_workspace_definitions +=
                usize::from(!matches!(frame, Frame::Workspace(_)));
        }
        let generic_file = raw.debug.and_then(|id| unit.generic_subprograms.get(&id));
        let external_generic = frame == Frame::External
            && generic_file.is_some_and(|file| {
                !meta
                    .files
                    .get(file)
                    .is_some_and(|path| index.files.contains_key(path))
            });
        let mut definition = Definition {
            symbol: symbols.id(&raw.symbol),
            local: raw.local,
            frame,
            calls: Vec::with_capacity(raw.calls.len()),
        };
        let body = (raw.debug, frame);
        for raw in &raw.calls {
            if !cpp && raw.symbol.as_deref().is_some_and(drop_glue) {
                continue;
            }
            let mut call =
                subs.project_call(raw, body, meta, index, cpp, (&mut frames, &mut scopes));
            call.symbol = raw.symbol.as_deref().map(|s| symbols.id(s));
            call.dead = unit.dead_cleanups.contains(&raw.line);
            if external_generic
                && call.boundary == Frame::External
                && call.inline_closure.is_none()
                && let Some(callee) = call.symbol
                && let Some(tables) = unit.table_args.get(&raw.line)
            {
                let slots = tables
                    .iter()
                    .filter_map(|t| unit.rust_tables.get(t))
                    .flatten();
                module
                    .forwarded
                    .extend(slots.map(|slot| (definition.symbol, callee, symbols.id(slot))));
            }
            definition.calls.push(call);
        }
        module.definitions.push(definition);
    }
    for (owner, slots) in &unit.cpp_tables {
        let slots = slots.iter().map(|s| symbols.id(s)).collect();
        module.cpp_tables.push((symbols.id(owner), slots));
    }
    let slots = unit
        .vtable
        .iter()
        .chain(unit.rust_tables.values().flatten());
    module.vtable = slots.map(|s| symbols.id(s)).collect();
    module.symbols = match table {
        Some(table) => table.intern(&symbols.names),
        None => (0..symbols.names.len() as u32).map(SymId).collect(),
    };
    module
}
