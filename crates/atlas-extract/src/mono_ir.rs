//! Workspace LLVM IR evidence for calls and vtable entries.

use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize};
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Lang {
    #[default]
    Rust,
    Cpp,
}

/// Exact Atlas source keys. Keep all IDs at a shared key so projection can detect ambiguity.
pub struct DebugIndex {
    lang: Lang,
    files: HashMap<String, HashMap<DebugKey, Vec<usize>>>,
    ranges: HashMap<String, Vec<(u32, u32, usize)>>,
    ids: Vec<String>,
    trait_lines: HashSet<CallLine>,
}

impl DebugIndex {
    pub fn new<'a>(functions: impl IntoIterator<Item = (&'a str, u32, &'a str, &'a str)>) -> Self {
        let mut index = Self {
            lang: Lang::Rust,
            files: HashMap::new(),
            ranges: HashMap::new(),
            ids: Vec::new(),
            trait_lines: HashSet::new(),
        };
        for (file, line, id, code) in functions {
            let name = id.rsplit("::").next().unwrap_or(id);
            let name = name.trim_start_matches("r#");
            let path = file.replace('\\', "/");
            let i = index.ids.len();
            let end = line + code.lines().count().saturating_sub(1) as u32;
            index
                .ranges
                .entry(path.clone())
                .or_default()
                .push((line, end, i));
            let file = index.files.entry(path).or_default();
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

    pub fn new_cpp<'a>(
        functions: impl IntoIterator<Item = (&'a str, u32, &'a str, &'a str, &'a str)>,
    ) -> Self {
        let mut index = Self {
            lang: Lang::Cpp,
            files: HashMap::new(),
            ranges: HashMap::new(),
            ids: Vec::new(),
            trait_lines: HashSet::new(),
        };
        let mut ids = HashMap::new();
        let mut headers = HashMap::<String, HashMap<DebugKey, Vec<usize>>>::new();
        for (file, line, id, name, code) in functions {
            let i = *ids.entry(id).or_insert_with(|| {
                index.ids.push(id.into());
                index.ids.len() - 1
            });
            let name = cpp_short_name(name);
            let file = file.replace('\\', "/");
            let keys = index.files.entry(file.clone()).or_default();
            insert_key(keys, (line, name.into()), i);
            let header = code.split_once('{').map_or(code, |(header, _)| header);
            if let Some((signature, _)) = header.split_once('(')
                && let Some(spelling) = signature
                    .trim_end()
                    .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .next()
                && !spelling.is_empty()
                && name
                    .strip_suffix(spelling)
                    .is_some_and(|prefix| prefix.ends_with('_'))
            {
                // A TU can compile a C header with an optional macro namespace prefix.
                insert_key(
                    headers.entry(file.clone()).or_default(),
                    (line, spelling.into()),
                    i,
                );
            }
            // Atlas records the extent start. Clang can point at the name or opening brace.
            if let Some((_, later)) = header.split_once('\n') {
                let keys = headers.entry(file).or_default();
                for offset in 1..=later.split('\n').count() as u32 {
                    insert_key(keys, (line + offset, name.into()), i);
                }
            }
        }
        for (file, aliases) in headers {
            let exact = index.files.entry(file).or_default();
            for (key, ids) in aliases {
                exact.entry(key).or_insert(ids);
            }
        }
        index
    }

    /// Attribute macros can give a handwritten trait method the debug location of its impl header.
    pub(crate) fn track_impl_headers(&mut self, ctx: &crate::Ctx, by_def: &HashMap<usize, usize>) {
        for (doc, syntax) in ctx.syntax.iter().enumerate() {
            let Some(keys) = self.files.get_mut(&ctx.ix.documents[doc].path) else {
                continue;
            };
            for im in syntax.iter().flat_map(|s| &s.trait_impls) {
                for (at, name, _) in &im.methods {
                    if let Some(id) = ctx.def_at(doc, *at).and_then(|i| by_def.get(&i)) {
                        for line in im.range.start.line..=im.trait_at.line {
                            insert_key(keys, (line + 1, name.clone()), *id);
                        }
                    }
                }
            }
        }
    }

    pub(crate) fn track_trait_lines(&mut self, lines: impl IntoIterator<Item = CallLine>) {
        self.trait_lines.extend(lines);
    }
}

fn insert_key(keys: &mut HashMap<DebugKey, Vec<usize>>, key: DebugKey, id: usize) {
    let ids = keys.entry(key).or_default();
    if !ids.contains(&id) {
        ids.push(id);
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Scan {
    pub pairs: Vec<Pair>,
    #[serde(skip)]
    pub defined_ids: HashSet<String>,
    #[serde(skip)]
    pub registrations: BTreeSet<(String, String)>,
    pub vtable_targets: BTreeSet<String>,
    pub mono_targets: BTreeSet<String>,
    pub unresolved_targets: BTreeSet<String>,
    pub ambiguous_debug_map: usize,
    pub indirect_ssa_calls: usize,
    pub ir_bytes: u64,
    pub parse_ms: f64,
    pub contract_ms: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_definitions: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unmapped_workspace_definitions: Option<usize>,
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

    pub fn contains_pair(&self, from: &str, to: &str) -> bool {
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

#[derive(Debug)]
pub struct Pair {
    pub from: String,
    pub to: String,
    pub sample_ir_chain: Vec<Step>,
    pub direct: bool,
    lang: Lang,
}

impl Serialize for Pair {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let cpp = self.lang == Lang::Cpp;
        let mut s = serializer.serialize_struct("Pair", 3 + usize::from(cpp))?;
        s.serialize_field("from", &self.from)?;
        s.serialize_field("to", &self.to)?;
        s.serialize_field("sampleIrChain", &self.sample_ir_chain)?;
        if cpp {
            s.serialize_field("direct", &self.direct)?;
        }
        s.end()
    }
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
    Closure(usize),
    Boundary,
    Drop,
}

/// Parsed call and debug evidence, independent of a checkout's merged Atlas IDs.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnitIr {
    file: PathBuf,
    definitions: Vec<RawDefinition>,
    vtable: HashSet<String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    rust_tables: HashMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    table_args: HashMap<usize, Vec<String>>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    generic_subprograms: HashMap<u32, u32>,
    metadata: Metadata,
    ssa: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct RawDefinition {
    symbol: String,
    local: bool,
    debug: Option<u32>,
    calls: Vec<RawCall>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct RawCall {
    symbol: Option<String>,
    debug: Option<u32>,
    line: usize,
}

#[derive(Default)]
struct Module<'a> {
    /// External generic body, forwarding callee, and concrete vtable slot in this unit.
    forwarded: Vec<(&'a str, &'a str, &'a str)>,
    definitions: Vec<Definition<'a>>,
    mono: HashSet<usize>,
    unresolved: HashSet<usize>,
    ambiguous: usize,
    workspace_definitions: usize,
    unmapped_workspace_definitions: usize,
}

struct Definition<'a> {
    raw: &'a RawDefinition,
    frame: Frame,
    calls: Vec<Call<'a>>,
}

struct Call<'a> {
    raw: &'a RawCall,
    boundary: Frame,
    inline_closure: Option<usize>,
    inlined_external: bool,
    trait_line: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Location {
    scope: u32,
    parent: Option<u32>,
    line: u32,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
struct Metadata {
    files: HashMap<u32, String>,
    unit: Option<u32>,
    subprograms: Vec<(u32, Option<u32>, u32, String)>,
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

fn cpp_short_name(name: &str) -> &str {
    let short = name.split(['(', '<']).next().unwrap();
    let scope = if short.starts_with("operator") {
        0
    } else {
        short
            .find("::operator")
            .or_else(|| short.rfind("::"))
            .map_or(0, |i| i + 2)
    };
    let name = &name[scope..];
    if let Some(op) = name.strip_prefix("operator") {
        let token = ["()", "<=>", "<<=", "<<", "<=", "<"]
            .into_iter()
            .find(|token| op.starts_with(token));
        if let Some(token) = token {
            return &name[.."operator".len() + token.len()];
        }
    }
    name.split(['(', '<']).next().unwrap().trim_end()
}

fn vtable_slots(line: &str) -> impl Iterator<Item = &str> {
    line.split("ptr @")
        .skip(1)
        .filter_map(|slot| ident(slot).map(|(symbol, _)| symbol))
}

fn cpp_vtable_method(symbol: &str) -> bool {
    !["_ZTI", "_ZTS", "??_R", "alloc_"]
        .iter()
        .any(|prefix| symbol.starts_with(prefix))
        && !matches!(symbol, "__cxa_pure_virtual" | "_purecall")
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

fn strip_verbatim(path: &str) -> &str {
    path.strip_prefix("//?/")
        .filter(|rest| rest.as_bytes().get(1) == Some(&b':'))
        .unwrap_or(path)
}

fn relative_file(fields: &str, root: &str) -> Option<String> {
    let file = text(fields, "filename: ")?.replace('\\', "/");
    let file = strip_verbatim(&file);
    let directory = text(fields, ", directory: ")
        .unwrap_or_default()
        .replace('\\', "/");
    let directory = strip_verbatim(&directory);
    let absolute = if file.starts_with('/') || file.as_bytes().get(1) == Some(&b':') {
        file.to_owned()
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

// Pending invokes always use the text parser: only a valid UTF-8 line clears pending.
fn possible_call(bytes: &[u8]) -> bool {
    let line = bytes.trim_ascii_start();
    let op = if let Some(local) = line.strip_prefix(b"%") {
        // The text parser uses the first literal " = ", even inside a quoted name.
        let Some(eq) = memchr::memchr(b'=', local) else {
            return false;
        };
        if eq == 0 || local[eq - 1] != b' ' || local.get(eq + 1) != Some(&b' ') {
            return true;
        }
        &local[eq + 2..]
    } else {
        line
    };
    match op.first() {
        Some(b'c') => op.starts_with(b"call "),
        Some(b'i') => op.starts_with(b"invoke "),
        Some(b't') => op.starts_with(b"tail "),
        Some(b'm') => op.starts_with(b"musttail "),
        Some(b'n') => op.starts_with(b"notail "),
        // str::trim_start also recognizes vertical tab and Unicode whitespace.
        Some(b) => *b == 0x0b || !b.is_ascii(),
        None => false,
    }
}

fn scan_lines(mut reader: impl BufRead, mut visit: impl FnMut(&[u8])) -> io::Result<()> {
    let mut partial = Vec::new();
    loop {
        let buf = match reader.fill_buf() {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if buf.is_empty() {
            if !partial.is_empty() {
                visit(&partial);
            }
            return Ok(());
        }
        let mut start = 0;
        for end in memchr::memchr_iter(b'\n', buf) {
            let line = &buf[start..=end];
            if partial.is_empty() {
                visit(line);
            } else {
                partial.extend_from_slice(line);
                visit(&partial);
                partial.clear();
            }
            start = end + 1;
        }
        partial.extend_from_slice(&buf[start..]);
        let consumed = buf.len();
        reader.consume(consumed);
    }
}

/// Reads one LLVM IR stream and stores workspace debug paths relative to root.
pub fn parse_unit_ir<R: BufRead>(reader: R, root: &Path, lang: Lang) -> io::Result<UnitIr> {
    let root = std::path::absolute(root)?
        .to_string_lossy()
        .replace('\\', "/");
    let root = format!("{}/", strip_verbatim(&root).trim_end_matches('/'));
    let mut unit = UnitIr::default();
    let meta = &mut unit.metadata;
    let cpp = lang == Lang::Cpp;
    let mut vtable_storage = HashMap::new();
    let mut vtable_aliases = Vec::new();
    let (mut body, mut pending) = (false, false);
    let mut line_no = 0;
    scan_lines(reader, |bytes| {
        line_no += 1;
        if bytes.starts_with(b"define ") {
            if let Ok(line) = str::from_utf8(bytes)
                && let Some((prefix, decl)) = line.split_once('@')
                && let Some((symbol, rest)) = ident(decl)
            {
                unit.definitions.push(RawDefinition {
                    local: prefix
                        .split_ascii_whitespace()
                        .any(|word| matches!(word, "private" | "internal")),
                    symbol: symbol.into(),
                    debug: debug(rest),
                    calls: Vec::new(),
                });
                body = true;
            }
        } else if body {
            if bytes.starts_with(b"}") {
                body = false;
            } else if (pending
                || (bytes.starts_with(b"  ") || bytes.starts_with(b"\t")) && possible_call(bytes))
                && let Ok(line) = str::from_utf8(bytes)
            {
                let calls = &mut unit.definitions.last_mut().unwrap().calls;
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
                    unit.ssa += usize::from(sigil == b'%');
                    let loc = debug(line);
                    pending = op == "invoke" && loc.is_none();
                    if !cpp && args.contains(" @vtable.") {
                        let operands = args.split(';').next().unwrap();
                        for (i, _) in operands.match_indices(" @vtable.") {
                            if let Some((table, rest)) = ident(&operands[i + 2..])
                                && rest.starts_with([',', ')'])
                            {
                                let tables = unit.table_args.entry(line_no).or_default();
                                tables.push(table.into());
                            }
                        }
                    }
                    calls.push(RawCall {
                        symbol: (sigil == b'@').then(|| symbol.into()),
                        debug: loc,
                        line: line_no,
                    });
                }
            }
        } else if (bytes.starts_with(b"@vtable.") || cpp && bytes.starts_with(b"@"))
            && let Ok(line) = str::from_utf8(bytes)
        {
            if !cpp && line.starts_with("@vtable.") {
                if let Some((name, rhs)) = line[1..].split_once(" = ") {
                    let slots =
                        vtable_slots(rhs).filter(|s| !s.starts_with("alloc_") && !drop_glue(s));
                    unit.rust_tables
                        .insert(name.into(), slots.map(str::to_owned).collect());
                }
            } else if cpp && let Some((symbol, rhs)) = line[1..].split_once(" = ") {
                let symbol = symbol.trim_matches('"');
                if symbol.starts_with("??_7") || symbol.starts_with("_ZTV") {
                    if rhs.contains("alias ") {
                        vtable_aliases.extend(vtable_slots(rhs).take(1).map(str::to_owned));
                    } else {
                        unit.vtable.extend(
                            vtable_slots(rhs)
                                .filter(|s| cpp_vtable_method(s))
                                .map(str::to_owned),
                        );
                    }
                } else if rhs.contains("ptr @\"??_R4") {
                    // With MSVC RTTI the named vftable is an alias past the RTTI pointer.
                    vtable_storage.insert(
                        symbol.to_owned(),
                        vtable_slots(rhs)
                            .filter(|s| cpp_vtable_method(s))
                            .map(str::to_owned)
                            .collect::<Vec<_>>(),
                    );
                }
            }
        } else if bytes.starts_with(b"!")
            && let Ok(line) = str::from_utf8(bytes)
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
                    if let Some(file) = relative_file(fields, &root) {
                        meta.files.insert(id, file);
                    }
                }
                "!DICompileUnit" => meta.unit = file_id(),
                "!DISubprogram" => {
                    let name = text(fields, "name: ").unwrap_or_default();
                    if !cpp
                        && name.contains('<')
                        && let Some(file) = file_id()
                    {
                        unit.generic_subprograms.insert(id, file);
                    }
                    let name = if cpp {
                        cpp_short_name(&name)
                    } else {
                        name.split('<')
                            .next()
                            .unwrap_or(&name)
                            .trim_end_matches("::")
                    };
                    let line = field(fields, ", line: ").and_then(number).unwrap_or(0);
                    meta.subprograms.push((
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
    })?;
    for alias in vtable_aliases {
        if let Some(slots) = vtable_storage.remove(&alias) {
            unit.vtable.extend(slots);
        }
    }

    // A linked dependency can be present in a reused Cargo tree. Use its compile unit,
    // not a workspace filename in one of its inlined frames, to select modules.
    if meta
        .unit
        .is_some_and(|unit| !meta.files.contains_key(&unit))
    {
        return Ok(UnitIr::default());
    }
    unit.file = meta
        .unit
        .and_then(|id| meta.files.get(&id))
        .map_or_else(PathBuf::new, PathBuf::from);
    Ok(unit)
}

fn project_unit<'a>(unit: &'a UnitIr, index: &DebugIndex, lang: Lang) -> Module<'a> {
    let mut module = Module::default();
    let meta = &unit.metadata;
    let cpp = lang == Lang::Cpp;
    let mut subprograms = HashMap::new();
    let mut workspace_debug = HashSet::new();
    let symbols: HashMap<_, _> = unit
        .definitions
        .iter()
        .filter_map(|d| d.debug.map(|id| (id, d.symbol.as_str())))
        .collect();
    for (id, file, line, name) in &meta.subprograms {
        let file = file.and_then(|file| meta.files.get(&file));
        if cpp && file.is_some() {
            workspace_debug.insert(*id);
        }
        let frame = if !cpp && drop_glue(name) {
            Frame::Drop
        } else if let Some(ids) = file
            .and_then(|file| index.files.get(file))
            .and_then(|keys| {
                keys.get(&(*line, name.clone())).or_else(|| {
                    // C debug names can retain the source spelling after macro renaming.
                    let symbol = symbols.get(id).filter(|_| cpp)?;
                    keys.get(&(*line, (*symbol).into()))
                })
            })
        {
            if let [only] = ids.as_slice() {
                module.mono.insert(*only);
                Frame::Workspace(*only)
            } else {
                module.ambiguous += 1;
                module.unresolved.extend(ids);
                Frame::Boundary
            }
        } else if !cpp
            && (rust_closure_name(name) || symbols.get(id).is_some_and(|s| s.starts_with("_RNC")))
            && let Some(&(_, _, owner)) =
                file.and_then(|f| index.ranges.get(f)).and_then(|ranges| {
                    ranges
                        .iter()
                        .filter(|&&(start, end, _)| start <= *line && *line <= end)
                        .min_by_key(|&&(start, end, _)| end - start)
                })
        {
            Frame::Closure(owner)
        } else {
            Frame::External
        };
        subprograms.insert(*id, frame);
    }

    let mut frames = Vec::new();
    for raw in &unit.definitions {
        let frame = if !cpp && drop_glue(&raw.symbol) {
            Frame::Drop
        } else {
            raw.debug
                .and_then(|id| subprograms.get(&id))
                .copied()
                .unwrap_or_default()
        };
        if raw.debug.is_some_and(|id| workspace_debug.contains(&id)) {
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
                    frames.push(subprograms.get(&scope).copied().unwrap_or_default());
                } else if let Frame::Workspace(from) | Frame::Closure(from) = definition.frame
                    && index.trait_lines.contains(&(from, line))
                {
                    call.trait_line = Some(line);
                }
                location = parent;
            }
            for frame in frames.drain(..).rev() {
                match frame {
                    Frame::Workspace(_)
                        if frame == definition.frame && call.inline_closure.is_none() => {}
                    Frame::Closure(owner) => call.inline_closure = Some(owner),
                    Frame::External => call.inlined_external = true,
                    _ => {
                        call.boundary = frame;
                        break;
                    }
                }
            }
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
    units: &'a [UnitIr],
    modules: &[Module<'a>],
    lang: Lang,
    trait_calls: &mut HashMap<CallLine, TraitCalls>,
    registrations: &mut BTreeSet<(usize, usize)>,
) -> (Vec<Node<'a>>, HashSet<usize>) {
    let mut keys = HashMap::new();
    let mut nodes: Vec<Node<'_>> = Vec::new();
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
    let locals: Vec<HashSet<&str>> = modules
        .iter()
        .map(|m| {
            m.definitions
                .iter()
                .filter(|d| d.raw.local || distinct.contains(d.raw.symbol.as_str()))
                .map(|d| d.raw.symbol.as_str())
                .collect()
        })
        .collect();
    let key = |m: usize, symbol: &'a str| (locals[m].contains(symbol).then_some(m), symbol);
    for (m, module) in modules.iter().enumerate() {
        for def in &module.definitions {
            let i = *keys
                .entry(key(m, def.raw.symbol.as_str()))
                .or_insert_with(|| {
                    nodes.push(Node {
                        symbol: &def.raw.symbol,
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
    let mut inline_closures = HashMap::new();
    for (m, module) in modules.iter().enumerate() {
        let unit = &units[m];
        let mut forwarded = HashMap::<&str, HashSet<usize>>::new();
        let frame = |s| {
            keys.get(&key(m, s))
                .map(|&i| nodes[i].frame)
                .unwrap_or_default()
        };
        for &(body, callee, slot) in &module.forwarded {
            if frame(callee) == Frame::External
                && let Frame::Workspace(to) = frame(slot)
            {
                forwarded.entry(body).or_default().insert(to);
            }
        }
        let rust_slots = unit.rust_tables.values().flatten();
        for symbol in unit.vtable.iter().chain(rust_slots) {
            if let Frame::Workspace(id) = frame(symbol) {
                vtable.insert(id);
            }
        }
        for def in &module.definitions {
            let i = keys[&key(m, def.raw.symbol.as_str())];
            let mut seen = HashSet::new();
            for call in &def.calls {
                if let Frame::Workspace(owner) | Frame::Closure(owner) = def.frame
                    && call.boundary == Frame::External
                    && let Some(targets) = call.raw.symbol.as_deref().and_then(|s| forwarded.get(s))
                {
                    let from = call.inline_closure.unwrap_or(owner);
                    for &to in targets {
                        if from != to {
                            registrations.insert((from, to));
                        }
                    }
                }
                if call.inline_closure.is_none()
                    && let Frame::Workspace(from) | Frame::Closure(from) = def.frame
                    && let Some(line) = call.trait_line
                {
                    let calls = trait_calls.entry((from, line)).or_default();
                    let target = call
                        .raw
                        .symbol
                        .as_deref()
                        .and_then(|s| keys.get(&key(m, s)));
                    let frame = if call.boundary == Frame::External {
                        target.map(|&i| nodes[i].frame)
                    } else {
                        Some(call.boundary)
                    };
                    if let Some(Frame::Workspace(to)) = frame {
                        calls.targets.insert(to);
                    }
                    calls.dynamic |= call.raw.symbol.is_none();
                }
                let to = match call.boundary {
                    Frame::Workspace(id) => Target::Boundary(id),
                    Frame::Drop | Frame::Boundary | Frame::Closure(_) => continue,
                    Frame::External => {
                        let Some(&target) = call
                            .raw
                            .symbol
                            .as_deref()
                            .and_then(|s| keys.get(&key(m, s)))
                        else {
                            continue;
                        };
                        if matches!(nodes[target].frame, Frame::Drop | Frame::Boundary) {
                            continue;
                        }
                        Target::Node(target)
                    }
                };
                // An inlined closure may have no standalone definition in this module.
                let source = call.inline_closure.map_or(i, |owner| {
                    *inline_closures.entry(owner).or_insert_with(|| {
                        nodes.push(Node {
                            symbol: &def.raw.symbol,
                            frame: Frame::Closure(owner),
                            calls: Vec::new(),
                        });
                        nodes.len() - 1
                    })
                });
                if seen.insert((source, to, call.inlined_external)) {
                    nodes[source].calls.push(Arc {
                        to,
                        mediated: call.inlined_external,
                        module: m,
                        line: call.raw.line,
                    });
                }
            }
        }
    }
    (nodes, vtable)
}

fn contract(nodes: &[Node<'_>], lang: Lang) -> BTreeMap<(usize, usize, bool), Vec<Arc>> {
    let mut pairs = BTreeMap::new();
    for (start, node) in nodes.iter().enumerate() {
        let (Frame::Workspace(from) | Frame::Closure(from)) = node.frame else {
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
                        Frame::Closure(owner) if owner != from => continue,
                        Frame::External | Frame::Closure(_) => {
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
                let direct =
                    current == start && !arc.mediated && matches!(node.frame, Frame::Workspace(_));
                if from == to || (lang == Lang::Rust && direct) {
                    continue;
                }
                pairs.entry((from, to, direct)).or_insert_with(|| {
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
    let sizes = files
        .iter()
        .map(|file| fs::metadata(file).map(|meta| meta.len()))
        .collect::<io::Result<Vec<_>>>()?;
    let units = crate::par::map(
        files.len(),
        |i| sizes[i] as usize,
        |i| {
            let file = &files[i];
            let read = || {
                let reader = BufReader::with_capacity(256 * 1024, File::open(file)?);
                let mut unit = parse_unit_ir(reader, workspace, index.lang)?;
                unit.file = file.clone();
                Ok::<_, io::Error>(unit)
            };
            read().map_err(|err| io::Error::new(err.kind(), format!("{}: {err}", file.display())))
        },
    )
    .into_iter()
    .collect::<io::Result<Vec<_>>>()?;
    let parse_ms = start.elapsed().as_secs_f64() * 1000.0;
    let mut scan = contract_units(&units, index, index.lang);
    scan.ir_bytes = sizes.iter().sum();
    scan.parse_ms = parse_ms;
    Ok(scan)
}

/// Projects each unit onto the merged Atlas function index and contracts the combined call graph.
pub fn contract_units(units: &[UnitIr], index: &DebugIndex, lang: Lang) -> Scan {
    let start = Instant::now();
    let modules: Vec<_> = units
        .iter()
        .map(|unit| project_unit(unit, index, lang))
        .collect();
    let mut trait_calls = HashMap::new();
    let mut registrations = BTreeSet::new();
    let (nodes, vtable) = graph(units, &modules, lang, &mut trait_calls, &mut registrations);
    let id = |i: usize| index.ids[i].clone();
    let mut pairs: Vec<_> = contract(&nodes, lang)
        .into_iter()
        .map(|((from, to, direct), chain)| Pair {
            from: id(from),
            to: id(to),
            direct,
            lang,
            sample_ir_chain: chain
                .into_iter()
                .map(|arc| Step {
                    file: units[arc.module].file.clone(),
                    line: arc.line,
                    symbol: match arc.to {
                        Target::Node(i) => nodes[i].symbol.into(),
                        Target::Boundary(i) => id(i),
                    },
                })
                .collect(),
        })
        .collect();
    pairs.sort_unstable_by(|a, b| (&a.from, &a.to, a.direct).cmp(&(&b.from, &b.to, b.direct)));
    Scan {
        pairs,
        registrations: registrations
            .into_iter()
            .map(|(from, to)| (id(from), id(to)))
            .collect(),
        defined_ids: modules
            .iter()
            .flat_map(|m| &m.definitions)
            .filter_map(|d| match d.frame {
                Frame::Workspace(i) => Some(id(i)),
                _ => None,
            })
            .collect(),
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
        indirect_ssa_calls: units.iter().map(|u| u.ssa).sum(),
        ir_bytes: 0,
        parse_ms: 0.0,
        contract_ms: start.elapsed().as_secs_f64() * 1000.0,
        workspace_definitions: (lang == Lang::Cpp)
            .then(|| modules.iter().map(|m| m.workspace_definitions).sum()),
        unmapped_workspace_definitions: (lang == Lang::Cpp).then(|| {
            modules
                .iter()
                .map(|m| m.unmapped_workspace_definitions)
                .sum()
        }),
        mapped_units: units.iter().filter(|u| u.metadata.unit.is_some()).count(),
        trait_calls,
    }
}
