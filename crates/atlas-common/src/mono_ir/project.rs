use super::debug::DebugKeyRef;
use super::raw::{Location, Metadata, RawCall, RawDefinition, drop_glue};
use super::{DebugIndex, Lang, UnitIr};
use std::collections::{HashMap, HashSet};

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
pub(super) struct Module<'a> {
    /// External generic body, forwarding callee, and concrete vtable slot in this unit.
    pub(super) forwarded: Vec<(&'a str, &'a str, &'a str)>,
    pub(super) definitions: Vec<Definition<'a>>,
    pub(super) mono: HashSet<usize>,
    pub(super) unresolved: HashSet<usize>,
    pub(super) ambiguous: usize,
    pub(super) workspace_definitions: usize,
    pub(super) unmapped_workspace_definitions: usize,
}

pub(super) struct Definition<'a> {
    pub(super) raw: &'a RawDefinition,
    pub(super) frame: Frame,
    pub(super) calls: Vec<Call<'a>>,
}

pub(super) struct Call<'a> {
    pub(super) raw: &'a RawCall,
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
        module: &mut Module<'_>,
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

impl Module<'_> {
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
    frames: HashMap<u32, Frame>,
    workspace_debug: HashSet<u32>,
    cpp_files: HashMap<u32, u32>,
}

fn project_subprograms(
    unit: &UnitIr,
    index: &DebugIndex,
    cpp: bool,
    allow: &impl Fn(usize) -> bool,
    module: &mut Module<'_>,
) -> Subprograms {
    let mut subs = Subprograms::default();
    let meta = &unit.metadata;
    let mut unmatched = HashMap::<&str, HashSet<&str>>::new();
    let symbols: HashMap<_, _> = unit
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
    fn project_call<'a>(
        &self,
        raw: &'a RawCall,
        definition: &Definition<'_>,
        meta: &Metadata,
        index: &DebugIndex,
        cpp: bool,
        frames: &mut Vec<Frame>,
    ) -> Call<'a> {
        let mut call = Call {
            raw,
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
            } else if let Frame::Workspace(from) | Frame::Closure(from) = definition.frame {
                if cpp {
                    let debug = definition.raw.debug;
                    let body_file = debug.and_then(|id| self.cpp_files.get(&id));
                    call.trait_line = cpp_call_line(meta, scope, line, body_file, debug);
                } else if index.trait_lines.contains(&(from, line)) {
                    call.trait_line = Some(line);
                }
            }
            location = parent;
        }
        call.apply_frames(definition.frame, frames);
        call
    }
}

impl Call<'_> {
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

pub(super) fn project_unit<'a>(unit: &'a UnitIr, index: &DebugIndex, lang: Lang) -> Module<'a> {
    project_unit_with(unit, index, lang, |_| true)
}

pub(super) fn project_unit_with<'a>(
    unit: &'a UnitIr,
    index: &DebugIndex,
    lang: Lang,
    allow: impl Fn(usize) -> bool,
) -> Module<'a> {
    let mut module = Module::default();
    let meta = &unit.metadata;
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
            raw,
            frame,
            calls: Vec::with_capacity(raw.calls.len()),
        };
        for raw in &raw.calls {
            if !cpp && raw.symbol.as_deref().is_some_and(drop_glue) {
                continue;
            }
            let call = subs.project_call(raw, &definition, meta, index, cpp, &mut frames);
            if external_generic
                && call.boundary == Frame::External
                && call.inline_closure.is_none()
                && let Some(callee) = raw.symbol.as_deref()
                && let Some(tables) = unit.table_args.get(&raw.line)
            {
                let slots = tables
                    .iter()
                    .filter_map(|t| unit.rust_tables.get(t))
                    .flatten();
                let body = definition.raw.symbol.as_str();
                module
                    .forwarded
                    .extend(slots.map(|slot| (body, callee, slot.as_str())));
            }
            definition.calls.push(call);
        }
        module.definitions.push(definition);
    }
    module
}
