//! Workspace LLVM IR evidence for monomorphized Rust calls and vtable entries.

use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::Instant;

type DebugKey = (u32, String);
type CallLine = (usize, u32);

#[derive(Default)]
pub struct Input {
    pub workspace: PathBuf,
    pub files: Vec<PathBuf>,
    pub complete: bool,
    pub expected_targets: usize,
}

/// Exact Atlas source keys. Keep all IDs at a shared key so projection can detect ambiguity.
pub struct DebugIndex {
    files: HashMap<String, HashMap<DebugKey, Vec<usize>>>,
    ids: Vec<String>,
    trait_lines: HashSet<CallLine>,
}

impl DebugIndex {
    pub fn new<'a>(functions: impl IntoIterator<Item = (&'a str, u32, &'a str, &'a str)>) -> Self {
        let mut index = Self {
            files: HashMap::new(),
            ids: Vec::new(),
            trait_lines: HashSet::new(),
        };
        for (file, line, id, code) in functions {
            let name = id.rsplit("::").next().unwrap_or(id);
            let name = name.trim_start_matches("r#");
            let file = index.files.entry(file.replace('\\', "/")).or_default();
            let i = index.ids.len();
            index.ids.push(id.into());
            file.entry((line, name.into())).or_default().push(i);
            // Atlas includes outer attributes in the source range. LLVM records the fn token.
            if code.trim_start().starts_with('#')
                && let Ok(item) = syn::parse_str::<syn::ImplItemFn>(code)
                && item.sig.ident.to_string().trim_start_matches("r#") == name
            {
                let offset = item.sig.fn_token.span.start().line.saturating_sub(1) as u32;
                if offset > 0 {
                    file.entry((line + offset, name.into()))
                        .or_default()
                        .push(i);
                }
            }
        }
        index
    }

    pub(crate) fn track_trait_lines(&mut self, lines: impl IntoIterator<Item = CallLine>) {
        self.trait_lines.extend(lines);
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Scan {
    pub pairs: Vec<Pair>,
    pub vtable_targets: BTreeSet<String>,
    pub mono_targets: BTreeSet<String>,
    pub unresolved_targets: BTreeSet<String>,
    pub ambiguous_debug_map: usize,
    pub indirect_ssa_calls: usize,
    pub ir_bytes: u64,
    pub parse_ms: f64,
    pub contract_ms: f64,
    #[serde(skip)]
    pub(crate) mapped_units: usize,
    #[serde(skip)]
    pub(crate) trait_calls: HashMap<CallLine, TraitCalls>,
}

impl Scan {
    pub(crate) fn may_have_target(&self, id: &str) -> bool {
        self.vtable_targets.contains(id)
            || self.mono_targets.contains(id)
            || self.unresolved_targets.contains(id)
    }

    pub(crate) fn contains_pair(&self, from: &str, to: &str) -> bool {
        self.pairs
            .binary_search_by(|pair| (pair.from.as_str(), pair.to.as_str()).cmp(&(from, to)))
            .is_ok()
    }
}

#[derive(Debug, Default)]
pub(crate) struct TraitCalls {
    pub(crate) targets: HashSet<usize>,
    pub(crate) dynamic: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Pair {
    pub from: String,
    pub to: String,
    pub sample_ir_chain: Vec<Step>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Step {
    pub file: PathBuf,
    pub line: usize,
    pub symbol: String,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
enum Frame {
    #[default]
    External,
    Workspace(usize),
    Boundary,
    Drop,
}

#[derive(Default)]
struct Module {
    definitions: Vec<Definition>,
    vtable: HashSet<String>,
    mono: HashSet<usize>,
    unresolved: HashSet<usize>,
    ambiguous: usize,
    ssa: usize,
    workspace_unit: bool,
}

struct Definition {
    symbol: String,
    local: bool,
    debug: Option<u32>,
    frame: Frame,
    calls: Vec<Call>,
}

struct Call {
    symbol: Option<String>,
    debug: Option<u32>,
    line: usize,
    boundary: Frame,
    inlined_external: bool,
    trait_line: Option<u32>,
}

struct Location {
    scope: u32,
    parent: Option<u32>,
    line: u32,
}

#[derive(Default)]
struct Metadata {
    files: HashMap<u32, String>,
    unit: Option<u32>,
    subprograms: HashMap<u32, Frame>,
    scopes: HashMap<u32, u32>,
    locations: HashMap<u32, Location>,
}

// LLVM prints escaped UTF-8 bytes and doubled backslashes in quoted fields.
fn llvm_string(s: &str) -> String {
    let mut out = Vec::with_capacity(s.len());
    let mut bytes = s.bytes();
    while let Some(b) = bytes.next() {
        if b != b'\\' {
            out.push(b);
        } else if let Some(first) = bytes.next() {
            match (
                char::from(first).to_digit(16),
                bytes
                    .clone()
                    .next()
                    .and_then(|x| char::from(x).to_digit(16)),
            ) {
                (Some(hi), Some(lo)) => {
                    bytes.next();
                    out.push((hi * 16 + lo) as u8);
                }
                _ => out.push(first),
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn field<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    let start = s.find(name)?;
    s.get(start + name.len()..)
}

fn text(s: &str, name: &str) -> Option<String> {
    let field = field(s, name)?;
    let (value, _) = field.strip_prefix('"')?.split_once('"')?;
    Some(llvm_string(value))
}

fn number(s: &str) -> Option<u32> {
    let digits = s
        .as_bytes()
        .iter()
        .take_while(|b| b.is_ascii_digit())
        .count();
    s[..digits].parse().ok()
}

fn debug(s: &str) -> Option<u32> {
    number(s.rsplit_once("!dbg !")?.1)
}

fn drop_glue(symbol: &str) -> bool {
    symbol.contains("4core3ptr13drop_in_place")
        || symbol.contains("4core3ptr9drop_glue")
        || matches!(symbol, "drop_in_place" | "drop_glue")
        || symbol.starts_with("core::ptr::drop_in_place")
        || symbol.starts_with("core::ptr::drop_glue")
}

fn ident(s: &str) -> Option<(&str, &str)> {
    if let Some(quoted) = s.strip_prefix('"') {
        return quoted.split_once('"');
    }
    let end = s
        .as_bytes()
        .iter()
        .take_while(|&&b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'$' | b'-'))
        .count();
    (end != 0).then(|| s.split_at(end))
}

fn callee(mut args: &str) -> Option<(u8, &str)> {
    while let Some(i) = args.find(['@', '%', '"', ';']) {
        let sigil = args.as_bytes()[i];
        args = &args[i + 1..];
        match sigil {
            b';' => break,
            b'"' => args = args.split_once('"')?.1,
            _ => {
                if let Some((symbol, rest)) = ident(args) {
                    if rest.starts_with('(') {
                        return Some((sigil, symbol));
                    }
                    args = rest;
                }
            }
        }
    }
    None
}

fn operation(line: &str) -> Option<(&str, &str)> {
    let mut line = line.trim_start();
    if line.starts_with('%') {
        line = line.split_once(" = ")?.1;
    }
    let (first, rest) = line.split_once(' ')?;
    let (op, args) = match first {
        "tail" | "musttail" | "notail" => rest.split_once(' ')?,
        _ => (first, rest),
    };
    matches!(op, "call" | "invoke").then_some((op, args))
}

fn relative_file(fields: &str, root: &str) -> Option<String> {
    let file = text(fields, "filename: ")?.replace('\\', "/");
    let directory = text(fields, ", directory: ")
        .unwrap_or_default()
        .replace('\\', "/");
    let absolute = if file.starts_with('/') || file.as_bytes().get(1) == Some(&b':') {
        file
    } else if directory.is_empty() {
        return Some(file.trim_start_matches("./").into());
    } else {
        format!("{}/{file}", directory.trim_end_matches('/'))
    };
    #[cfg(windows)]
    let under_root = absolute
        .get(..root.len())
        .is_some_and(|p| p.eq_ignore_ascii_case(root));
    #[cfg(not(windows))]
    let under_root = absolute.starts_with(root);
    under_root.then(|| absolute[root.len()..].trim_start_matches("./").into())
}

fn read_module(path: &Path, root: &str, index: &DebugIndex) -> io::Result<Module> {
    let mut reader = BufReader::with_capacity(256 * 1024, File::open(path)?);
    let mut module = Module::default();
    let mut meta = Metadata::default();
    let mut subprograms = Vec::new();
    let (mut body, mut pending) = (false, false);
    let mut bytes = Vec::new();
    let mut line_no = 0;
    while reader.read_until(b'\n', &mut bytes)? != 0 {
        line_no += 1;
        if bytes.starts_with(b"define ") {
            if let Ok(line) = str::from_utf8(&bytes)
                && let Some((prefix, decl)) = line.split_once('@')
                && let Some((symbol, rest)) = ident(decl)
            {
                module.definitions.push(Definition {
                    local: prefix
                        .split_ascii_whitespace()
                        .any(|word| matches!(word, "private" | "internal")),
                    symbol: symbol.into(),
                    debug: debug(rest),
                    frame: Frame::External,
                    calls: Vec::new(),
                });
                body = true;
            }
        } else if body {
            if bytes.starts_with(b"}") {
                body = false;
            } else if (pending || bytes.starts_with(b"  ") || bytes.starts_with(b"\t"))
                && let Ok(line) = str::from_utf8(&bytes)
            {
                let calls = &mut module.definitions.last_mut().unwrap().calls;
                if pending && line.trim_start().starts_with("to label ") {
                    calls.last_mut().unwrap().debug = debug(line);
                }
                pending = false;
                let instruction = line.trim_start();
                if matches!(
                    instruction.as_bytes().first(),
                    Some(b'%' | b'c' | b'i' | b'm' | b't' | b'n')
                ) && let Some((op, args)) = operation(instruction)
                    && let Some((sigil, symbol)) = callee(args)
                    && (sigil == b'%' || !symbol.starts_with("llvm."))
                {
                    module.ssa += usize::from(sigil == b'%');
                    let loc = debug(line);
                    pending = op == "invoke" && loc.is_none();
                    calls.push(Call {
                        symbol: (sigil == b'@').then(|| symbol.into()),
                        debug: loc,
                        line: line_no,
                        boundary: Frame::External,
                        inlined_external: false,
                        trait_line: None,
                    });
                }
            }
        } else if bytes.starts_with(b"@vtable.")
            && let Ok(line) = str::from_utf8(&bytes)
        {
            for slot in line.split("ptr @").skip(1) {
                if let Some((symbol, _)) = ident(slot)
                    && !symbol.starts_with("alloc_")
                    && !drop_glue(symbol)
                {
                    module.vtable.insert(symbol.into());
                }
            }
        } else if bytes.starts_with(b"!")
            && let Ok(line) = str::from_utf8(&bytes)
            && let Some(id) = number(&line[1..])
            && let Some((_, metadata)) = line.split_once(" = ")
            && let Some((kind, fields)) = metadata.trim_start_matches("distinct ").split_once('(')
        {
            let file_id = || {
                field(fields, ", file: !")
                    .or_else(|| fields.strip_prefix("file: !"))
                    .and_then(number)
            };
            let scope = || field(fields, "scope: !").and_then(number);
            match kind {
                "!DIFile" => {
                    if let Some(file) = relative_file(fields, root) {
                        meta.files.insert(id, file);
                    }
                }
                "!DICompileUnit" => meta.unit = file_id(),
                "!DISubprogram" => {
                    let name = text(fields, "name: ").unwrap_or_default();
                    let name = name
                        .split('<')
                        .next()
                        .unwrap_or(&name)
                        .trim_end_matches("::");
                    let line = field(fields, ", line: ").and_then(number).unwrap_or(0);
                    subprograms.push((
                        id,
                        file_id(),
                        line,
                        name.trim_start_matches("r#").to_owned(),
                    ));
                }
                "!DILexicalBlock" | "!DILexicalBlockFile" => {
                    if let Some(parent) = scope() {
                        meta.scopes.insert(id, parent);
                    }
                }
                "!DILocation" => {
                    if let Some(scope) = scope() {
                        meta.locations.insert(
                            id,
                            Location {
                                scope,
                                parent: field(fields, ", inlinedAt: !").and_then(number),
                                line: field(fields, "line: ").and_then(number).unwrap_or(0),
                            },
                        );
                    }
                }
                _ => (),
            }
        }
        bytes.clear();
    }

    // A linked dependency can be present in a reused Cargo tree. Use its compile unit,
    // not a workspace filename in one of its inlined frames, to select modules.
    if meta
        .unit
        .is_some_and(|unit| !meta.files.contains_key(&unit))
    {
        return Ok(Module::default());
    }
    module.workspace_unit = meta.unit.is_some();
    for (id, file, line, name) in subprograms {
        let frame = if drop_glue(&name) {
            Frame::Drop
        } else if let Some(ids) = file
            .and_then(|file| meta.files.get(&file))
            .and_then(|file| index.files.get(file))
            .and_then(|keys| keys.get(&(line, name)))
        {
            if let [only] = ids.as_slice() {
                module.mono.insert(*only);
                Frame::Workspace(*only)
            } else {
                module.ambiguous += 1;
                module.unresolved.extend(ids);
                Frame::Boundary
            }
        } else {
            Frame::External
        };
        meta.subprograms.insert(id, frame);
    }

    let mut frames = Vec::new();
    for definition in &mut module.definitions {
        definition.frame = if drop_glue(&definition.symbol) {
            Frame::Drop
        } else {
            definition
                .debug
                .and_then(|id| meta.subprograms.get(&id))
                .copied()
                .unwrap_or_default()
        };
        for call in &mut definition.calls {
            if call.symbol.as_deref().is_some_and(drop_glue) {
                call.boundary = Frame::Drop;
                continue;
            }
            // The outermost location is the physical body. Each inner location
            // identifies the body inlined at its parent location.
            let mut location = call.debug;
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
                    frames.push(meta.subprograms.get(&scope).copied().unwrap_or_default());
                } else if let Frame::Workspace(from) = definition.frame
                    && index.trait_lines.contains(&(from, line))
                {
                    call.trait_line = Some(line);
                }
                location = parent;
            }
            for frame in frames.drain(..).rev() {
                match frame {
                    Frame::Workspace(_) if frame == definition.frame => (),
                    Frame::External => call.inlined_external = true,
                    _ => {
                        call.boundary = frame;
                        break;
                    }
                }
            }
        }
    }
    Ok(module)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Target {
    Node(usize),
    Boundary(usize),
}

#[derive(Clone, Copy)]
struct Arc {
    to: Target,
    mediated: bool,
    module: usize,
    line: usize,
}

struct Node<'a> {
    symbol: &'a str,
    frame: Frame,
    calls: Vec<Arc>,
}

fn graph<'a>(
    modules: &'a [Module],
    trait_calls: &mut HashMap<CallLine, TraitCalls>,
) -> (Vec<Node<'a>>, HashSet<usize>) {
    let mut keys = HashMap::new();
    let mut nodes: Vec<Node<'_>> = Vec::new();
    let locals: Vec<HashSet<&str>> = modules
        .iter()
        .map(|m| {
            m.definitions
                .iter()
                .filter(|d| d.local)
                .map(|d| d.symbol.as_str())
                .collect()
        })
        .collect();
    let key = |m: usize, symbol: &'a str| (locals[m].contains(symbol).then_some(m), symbol);
    for (m, module) in modules.iter().enumerate() {
        for def in &module.definitions {
            let i = *keys.entry(key(m, def.symbol.as_str())).or_insert_with(|| {
                nodes.push(Node {
                    symbol: &def.symbol,
                    frame: def.frame,
                    calls: Vec::new(),
                });
                nodes.len() - 1
            });
            let node = &mut nodes[i];
            if node.frame == Frame::External || def.frame == Frame::Drop {
                node.frame = def.frame;
            }
        }
    }

    let mut vtable = HashSet::new();
    for (m, module) in modules.iter().enumerate() {
        for symbol in &module.vtable {
            if let Some(&i) = keys.get(&key(m, symbol.as_str()))
                && let Frame::Workspace(id) = nodes[i].frame
            {
                vtable.insert(id);
            }
        }
        for def in &module.definitions {
            let i = keys[&key(m, def.symbol.as_str())];
            let mut seen = HashSet::new();
            for call in &def.calls {
                if let Frame::Workspace(from) = def.frame
                    && let Some(line) = call.trait_line
                {
                    let calls = trait_calls.entry((from, line)).or_default();
                    let target = call.symbol.as_deref().and_then(|s| keys.get(&key(m, s)));
                    let frame = if call.boundary == Frame::External {
                        target.map(|&i| nodes[i].frame)
                    } else {
                        Some(call.boundary)
                    };
                    if let Some(Frame::Workspace(to)) = frame {
                        calls.targets.insert(to);
                    }
                    calls.dynamic |= call.symbol.is_none();
                }
                let to = match call.boundary {
                    Frame::Workspace(id) => Target::Boundary(id),
                    Frame::Drop | Frame::Boundary => continue,
                    Frame::External => {
                        let Some(&target) =
                            call.symbol.as_deref().and_then(|s| keys.get(&key(m, s)))
                        else {
                            continue;
                        };
                        if matches!(nodes[target].frame, Frame::Drop | Frame::Boundary) {
                            continue;
                        }
                        Target::Node(target)
                    }
                };
                if seen.insert((to, call.inlined_external)) {
                    nodes[i].calls.push(Arc {
                        to,
                        mediated: call.inlined_external,
                        module: m,
                        line: call.line,
                    });
                }
            }
        }
    }
    (nodes, vtable)
}

fn contract(nodes: &[Node<'_>]) -> BTreeMap<(usize, usize), Vec<Arc>> {
    let mut pairs = BTreeMap::new();
    for (start, node) in nodes.iter().enumerate() {
        let Frame::Workspace(from) = node.frame else {
            continue;
        };
        let mut pending = VecDeque::from([start]);
        let mut parents = HashMap::new();
        while let Some(current) = pending.pop_front() {
            for &arc in &nodes[current].calls {
                let to = match arc.to {
                    Target::Boundary(id) => id,
                    Target::Node(next) => match nodes[next].frame {
                        Frame::Workspace(id) => id,
                        Frame::External => {
                            if let std::collections::hash_map::Entry::Vacant(entry) =
                                parents.entry(next)
                            {
                                entry.insert((current, arc));
                                pending.push_back(next);
                            }
                            continue;
                        }
                        _ => continue,
                    },
                };
                if current == start && !arc.mediated {
                    continue;
                }
                pairs.entry((from, to)).or_insert_with(|| {
                    let mut chain = vec![arc];
                    let mut i = current;
                    while i != start {
                        let (parent, step) = parents[&i];
                        chain.push(step);
                        i = parent;
                    }
                    chain.reverse();
                    chain
                });
            }
        }
    }
    pairs
}

/// Parse in parallel, then contract each concrete call graph up to the next Atlas function.
/// SSA calls are counted and can carry an inlined boundary, but have no inferred receiver.
pub fn scan_ir_files(workspace: &Path, files: &[PathBuf], index: &DebugIndex) -> io::Result<Scan> {
    let start = Instant::now();
    let root = std::path::absolute(workspace)?
        .to_string_lossy()
        .replace('\\', "/");
    let root = format!("{}/", root.trim_end_matches('/'));
    let sizes = files
        .iter()
        .map(|file| fs::metadata(file).map(|meta| meta.len()))
        .collect::<io::Result<Vec<_>>>()?;
    let modules = crate::par::map(
        files.len(),
        |i| sizes[i] as usize,
        |i| {
            read_module(&files[i], &root, index)
                .map_err(|err| io::Error::new(err.kind(), format!("{}: {err}", files[i].display())))
        },
    )
    .into_iter()
    .collect::<io::Result<Vec<_>>>()?;
    let parse_ms = start.elapsed().as_secs_f64() * 1000.0;
    let start = Instant::now();
    let mut trait_calls = HashMap::new();
    let (nodes, vtable) = graph(&modules, &mut trait_calls);
    let id = |i: usize| index.ids[i].clone();
    let mut pairs: Vec<_> = contract(&nodes)
        .into_iter()
        .map(|((from, to), chain)| Pair {
            from: id(from),
            to: id(to),
            sample_ir_chain: chain
                .into_iter()
                .map(|arc| Step {
                    file: files[arc.module].clone(),
                    line: arc.line,
                    symbol: match arc.to {
                        Target::Node(i) => nodes[i].symbol.into(),
                        Target::Boundary(i) => id(i),
                    },
                })
                .collect(),
        })
        .collect();
    pairs.sort_unstable_by(|a, b| (&a.from, &a.to).cmp(&(&b.from, &b.to)));
    Ok(Scan {
        pairs,
        mono_targets: modules
            .iter()
            .flat_map(|m| m.mono.iter().copied())
            .map(id)
            .collect(),
        vtable_targets: vtable.into_iter().map(id).collect(),
        unresolved_targets: modules
            .iter()
            .flat_map(|m| m.unresolved.iter().copied())
            .map(id)
            .collect(),
        ambiguous_debug_map: modules.iter().map(|m| m.ambiguous).sum(),
        indirect_ssa_calls: modules.iter().map(|m| m.ssa).sum(),
        ir_bytes: sizes.iter().sum(),
        parse_ms,
        contract_ms: start.elapsed().as_secs_f64() * 1000.0,
        mapped_units: modules.iter().filter(|m| m.workspace_unit).count(),
        trait_calls,
    })
}
