use super::debug::DebugKeyRef;
use super::raw::{Location, Metadata, RawCall, drop_glue};
use super::{DebugIndex, Lang, UnitIr};
use atlas_model::fx::{FxHashMap, FxHashSet, FxIndexSet};
use std::path::PathBuf;
use std::sync::Mutex;

/// A symbol's place in the scan's [`SymTable`].
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct SymId(u32);

/// The symbol names of all units, each held once, so a projected [`Module`] outlives its unit.
/// Units intern in the order their threads finish: an id is a key, never an order.
#[derive(Default)]
pub(super) struct SymTable(FxIndexSet<Box<str>>);

impl SymTable {
    pub(super) fn name(&self, id: SymId) -> &str {
        &self.0[id.0 as usize]
    }

    fn intern(&mut self, name: &str) -> SymId {
        let known = self.0.get_index_of(name);
        SymId(known.unwrap_or_else(|| self.0.insert_full(name.into()).0) as u32)
    }
}

/// One unit's symbols under ids of its own, so the shared table is locked once per unit.
#[derive(Default)]
struct UnitSymbols<'a> {
    ids: FxHashMap<&'a str, SymId>,
    names: Vec<&'a str>,
}

impl<'a> UnitSymbols<'a> {
    fn id(&mut self, name: &'a str) -> SymId {
        *self.ids.entry(name).or_insert_with(|| {
            self.names.push(name);
            SymId(self.names.len() as u32 - 1)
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
    /// External generic body, forwarding callee, and concrete vtable slot in this unit.
    pub(super) forwarded: Vec<(SymId, SymId, SymId)>,
    /// C++ vtable symbols with their slots.
    pub(super) cpp_tables: Vec<(SymId, Vec<SymId>)>,
    /// The slots of every vtable.
    pub(super) vtable: Vec<SymId>,
    pub(super) definitions: Vec<Definition>,
    pub(super) mono: FxHashSet<usize>,
    pub(super) unresolved: FxHashSet<usize>,
    pub(super) ambiguous: usize,
    pub(super) workspace_definitions: usize,
    pub(super) unmapped_workspace_definitions: usize,
}

pub(super) struct Definition {
    pub(super) symbol: SymId,
    pub(super) local: bool,
    pub(super) frame: Frame,
    pub(super) calls: Vec<Call>,
}

pub(super) struct Call {
    pub(super) symbol: Option<SymId>,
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
fn enclosing(
    ranges: &[(u32, u32, usize)],
    line: u32,
    allow: &impl Fn(usize) -> bool,
) -> Option<usize> {
    let around: Vec<_> = ranges
        .iter()
        .filter(|r| r.0 <= line && line <= r.1 && allow(r.2))
        .collect();
    let inner = *around.iter().min_by_key(|r| r.1 - r.0)?;
    let mut others = around.iter().filter(|r| r.2 != inner.2).peekable();
    let alone = inner.0 != line || others.peek().is_none();
    (alone && others.all(|r| r.1 - r.0 > inner.1 - inner.0)).then_some(inner.2)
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
                .filter(|&&(start, end, id)| start <= self.line && self.line <= end && allow(id))
                .min_by_key(|&&(start, end, _)| end - start)
                .map(|&(_, _, owner)| owner);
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
    /// Replaces the unit's own symbol ids with those of the shared table.
    fn intern(&mut self, names: &[&str], table: &Mutex<SymTable>) {
        let ids: Vec<SymId> = {
            let mut table = table.lock().unwrap();
            names.iter().map(|name| table.intern(name)).collect()
        };
        let shared = |id: &mut SymId| *id = ids[id.0 as usize];
        for def in &mut self.definitions {
            shared(&mut def.symbol);
            let callees = def.calls.iter_mut().filter_map(|c| c.symbol.as_mut());
            callees.for_each(shared);
        }
        for (body, callee, slot) in &mut self.forwarded {
            [body, callee, slot].into_iter().for_each(shared);
        }
        for (owner, slots) in &mut self.cpp_tables {
            shared(owner);
            slots.iter_mut().for_each(shared);
        }
        self.vtable.iter_mut().for_each(shared);
    }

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

fn cpp_call_line(
    meta: &Metadata,
    mut scope: u32,
    line: u32,
    body_file: Option<&u32>,
    debug: Option<u32>,
) -> Option<u32> {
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
    (line != 0 && Some(scope) == debug).then_some(line)
}

impl Subprograms {
    /// `body` is the calling definition's subprogram and frame.
    fn project_call(
        &self,
        raw: &RawCall,
        body: (Option<u32>, Frame),
        meta: &Metadata,
        index: &DebugIndex,
        cpp: bool,
        frames: &mut Vec<Frame>,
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
            mut scope,
            parent,
            line,
        }) = location.and_then(|id| meta.locations.get(&id))
        {
            if parent.is_some() {
                while let Some(&outer) = meta.scopes.get(&scope) {
                    scope = outer;
                }
                frames.push(self.frames.get(&scope).copied().unwrap_or_default());
            } else if let Frame::Workspace(from) | Frame::Closure(from) = frame {
                if cpp {
                    let body_file = debug.and_then(|id| self.cpp_files.get(&id));
                    call.trait_line = cpp_call_line(meta, scope, line, body_file, debug);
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

/// Projects `unit` onto the functions of `index` that `allow` keeps, its symbols interned in `table`.
pub(super) fn project_unit(
    unit: &UnitIr,
    index: &DebugIndex,
    lang: Lang,
    table: &Mutex<SymTable>,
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
    let mut frames = Vec::new();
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
            let mut call = subs.project_call(raw, body, meta, index, cpp, &mut frames);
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
    module.intern(&symbols.names, table);
    module
}
