//! Workspace LLVM IR evidence for calls and vtable entries.

use atlas_model::fx::{FxHashMap, FxHashSet};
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
            let end = line + code.lines().count().saturating_sub(1) as u32;
            index
                .ranges
                .entry(file.clone())
                .or_default()
                .push((line, end, i));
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

    /// Track source calls by the ordinal of their function in this debug index.
    pub fn track_trait_lines(&mut self, lines: impl IntoIterator<Item = CallLine>) {
        self.trait_lines.extend(lines);
    }

    /// Register AST body start lines (`CompoundStmt` / `TryStmt`) for C++ functions so header
    /// aliases cover leading `requires` clauses or brace initializers without string scanning.
    pub fn register_cpp_body_lines<'a>(
        &mut self,
        entries: impl IntoIterator<Item = (&'a str, u32, u32, &'a str, usize)>,
    ) {
        let mut headers = HashMap::<String, HashMap<DebugKey, Vec<usize>>>::new();
        for (file, start_line, body_line, name, id) in entries {
            if body_line <= start_line {
                continue;
            }
            let name = cpp_short_name(name);
            let keys = headers.entry(file.replace('\\', "/")).or_default();
            for line in (start_line + 1)..=body_line {
                insert_key(keys, (line, name.into()), id);
            }
        }
        for (file, aliases) in headers {
            let exact = self.files.entry(file).or_default();
            for (key, ids) in aliases {
                exact.entry(key).or_insert(ids);
            }
        }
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
    /// ABI vtable symbol (including MSVC aliases) to its projected method IDs.
    #[serde(skip)]
    pub vtable_owners: BTreeMap<String, BTreeSet<String>>,
    #[serde(skip)]
    pub dead_nrvo: HashMap<String, HashSet<String>>,
    /// Mapped targets and remaining uncertainty for each requested C++ call line.
    #[serde(skip)]
    pub call_sites: HashMap<String, HashMap<u32, CppCallSite>>,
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
    cpp_tables: HashMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    dead_cleanups: HashSet<usize>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    rust_tables: HashMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    table_args: HashMap<usize, Vec<String>>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    generic_subprograms: HashMap<u32, u32>,
    metadata: Metadata,
    ssa: usize,
}

impl UnitIr {
    /// A body without its subprogram can be an unaccounted-for specialization.
    pub fn has_body_debug(&self) -> bool {
        let subprograms: HashSet<_> = self.metadata.subprograms.iter().map(|s| s.0).collect();
        !self.metadata.files.is_empty()
            && self
                .definitions
                .iter()
                .all(|d| d.debug.is_some_and(|sp| subprograms.contains(&sp)))
    }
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
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    scope_files: HashMap<u32, u32>,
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

/// For a register return, follow the final load back to Clang's named return
/// alloca, optionally through the GEP used to coerce a small aggregate.
fn returns_named_alloca(body: &str) -> Option<bool> {
    let mut tail = body.lines().rev().map(str::trim).filter(|s| !s.is_empty());
    let value = tail
        .next()?
        .strip_prefix("ret ")?
        .split(',')
        .next()?
        .split_whitespace()
        .last()?;
    let (result, load) = tail.next()?.split_once(" = load ")?;
    let ptr = load.split_once(", ptr ")?.1.split(',').next()?;
    Some(
        value == result
            && (ptr == "%retval"
                || tail
                    .next()?
                    .split_once(" = getelementptr ")
                    .is_some_and(|(p, g)| p == ptr && g.contains(", ptr %retval,"))),
    )
}

/// Clang -O0 writes true immediately before loading its NRVO flag. The false
/// successor must have no other entry, and the cleanup must use the return slot.
fn nrvo_cleanup(header: &str, body: &str, first: usize) -> Option<usize> {
    let slot = if header.is_empty() {
        returns_named_alloca(body)?.then_some("%retval")?
    } else {
        let param = header.split_once(" sret(")?.1.split_once(')')?.1;
        param.split([',', ')']).next()?.split_whitespace().last()?
    };
    // Match adjacent instructions in the guard block. The store therefore
    // dominates the load for every incoming path, even after an invoke.
    static GUARD: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"(?m)^\s*store i1 true, ptr (%[-.$\w]+),[^\n]*\n",
            r"\s*(%[-.$\w]+) = load i1, ptr (%[-.$\w]+),[^\n]*\n",
            r"\s*br i1 (%[-.$\w]+), label (%[-.$\w]+), label %([-.$\w]+)[^\n]*\n",
            r"\s*([-.$\w]+):[^\n]*\n\s*([^\r\n]+)",
        ))
        .unwrap()
    });
    for c in GUARD.captures_iter(body) {
        let (flag, cleanup) = (&c[1], &c[6]);
        if flag != &c[3] || c[2] != c[4] || c[5][1..] == *cleanup || cleanup != &c[7] {
            continue;
        }
        let instruction = c.get(8)?;
        let (_, args) = operation(instruction.as_str())?;
        let (b'@', symbol) = callee(args)? else {
            continue;
        };
        let (_, arg) = args.split_once(symbol)?;
        if !(symbol.starts_with("??1")
            || symbol.starts_with("_Z") && (symbol.contains("D1E") || symbol.contains("D2E")))
            || !arg.split(',').next()?.contains(&format!(" {slot})"))
        {
            continue;
        }
        let cleanup = format!("%{cleanup}");
        // Exactly four uses of the address: allocation, initialization, store and load.
        let operands = body
            .lines()
            .map(|l| l.split(';').next().unwrap())
            .flat_map(|l| l.split(|c: char| !c.is_ascii_alphanumeric() && !"%$._-".contains(c)));
        if body
            .lines()
            .any(|l| l.trim_start().starts_with(&format!("{flag} = alloca i1,")))
            && body.lines().any(|l| {
                l.trim_start()
                    .starts_with(&format!("store i1 false, ptr {flag},"))
            })
            && operands.clone().filter(|&word| word == flag).count() == 4
            && operands.filter(|&word| word == cleanup).count() == 1
        {
            return Some(
                first + memchr::memchr_iter(b'\n', &body.as_bytes()[..instruction.start()]).count(),
            );
        }
    }
    None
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
    let mut vtable_storage = HashMap::<String, _>::new();
    let mut vtable_aliases = Vec::new();
    let (mut body, mut pending) = (false, false);
    let mut return_slot = None;
    let mut entry = 0;
    let mut cleanup_body = String::new();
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
                return_slot =
                    (cpp && rest.contains(" sret(")).then(|| (rest.to_owned(), line_no + 1));
                entry = line_no + 1;
                cleanup_body.clear();
                body = true;
            }
        } else if body {
            if cpp && line_no == entry && return_slot.is_none() {
                if bytes.starts_with(b"entry:") {
                    entry += 1;
                } else if bytes.trim_ascii_start().starts_with(b"%retval = alloca ") {
                    return_slot = Some((String::new(), line_no));
                }
            }
            if return_slot.is_some() && !bytes.starts_with(b"}") {
                cleanup_body.push_str(&String::from_utf8_lossy(bytes));
            }
            if bytes.starts_with(b"}") {
                if let Some((header, first)) = return_slot.take()
                    && cleanup_body.contains("store i1 true,")
                    && let Some(dead) = nrvo_cleanup(&header, &cleanup_body, first)
                {
                    unit.dead_cleanups.insert(dead);
                }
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
                let slots = || {
                    vtable_slots(rhs)
                        .filter(|s| cpp_vtable_method(s))
                        .map(str::to_owned)
                        .collect::<Vec<_>>()
                };
                if symbol.starts_with("??_7") || symbol.starts_with("_ZTV") {
                    if rhs.contains("alias ") {
                        if let Some(storage) = vtable_slots(rhs).next() {
                            vtable_aliases.push((symbol.to_owned(), storage.to_owned()));
                        }
                    } else {
                        unit.cpp_tables.insert(symbol.into(), slots());
                    }
                } else if rhs.contains("ptr @\"??_R4") {
                    // With MSVC RTTI the named vftable is an alias past the RTTI pointer.
                    vtable_storage.insert(symbol.into(), slots());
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
                        if cpp && let Some(file) = file_id() {
                            meta.scope_files.insert(id, file);
                        }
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
    for (alias, storage) in vtable_aliases {
        if let Some(slots) = vtable_storage.get(&storage) {
            unit.cpp_tables.insert(alias, slots.clone());
        }
    }
    unit.vtable
        .extend(unit.cpp_tables.values().flatten().cloned());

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
    project_unit_with(unit, index, lang, |_| true)
}

fn project_unit_with<'a>(
    unit: &'a UnitIr,
    index: &DebugIndex,
    lang: Lang,
    allow: impl Fn(usize) -> bool,
) -> Module<'a> {
    enum Matched {
        One(usize),
        Many(Vec<usize>),
    }
    let mut module = Module::default();
    let meta = &unit.metadata;
    let cpp = lang == Lang::Cpp;
    let mut subprograms = HashMap::new();
    let mut workspace_debug = HashSet::new();
    let mut unmatched = HashMap::<&str, HashSet<&str>>::new();
    let mut cpp_files = HashMap::new();
    let symbols: HashMap<_, _> = unit
        .definitions
        .iter()
        .filter_map(|d| d.debug.map(|id| (id, d.symbol.as_str())))
        .collect();
    for (id, file, line, name) in &meta.subprograms {
        if cpp && let Some(file) = file {
            cpp_files.insert(*id, *file);
        }
        let file = file.and_then(|file| meta.files.get(&file));
        if cpp && file.is_some() {
            workspace_debug.insert(*id);
        }
        // A lambda's call operator can share its line and name with a named functor's.
        let lambda = symbols.get(id).filter(|_| cpp).and_then(|s| cpp_lambda(s));
        let frame = if !cpp && drop_glue(name) {
            Frame::Drop
        } else if lambda.is_none()
            && let Some(matched) = file
                .and_then(|file| index.files.get(file))
                .and_then(|keys| {
                    keys.get(&(*line, name.clone())).or_else(|| {
                        // C debug names can retain the source spelling after macro renaming.
                        let symbol = symbols.get(id).filter(|_| cpp)?;
                        keys.get(&(*line, (*symbol).into()))
                    })
                })
                .and_then(|ids| {
                    let mut kept = ids.iter().copied().filter(|&x| allow(x));
                    let first = kept.next()?;
                    Some(match kept.next() {
                        None => Matched::One(first),
                        Some(second) => {
                            let mut all = vec![first, second];
                            all.extend(kept);
                            Matched::Many(all)
                        }
                    })
                })
        {
            match matched {
                Matched::One(only) => {
                    module.mono.insert(only);
                    Frame::Workspace(only)
                }
                Matched::Many(ids) => {
                    module.ambiguous += 1;
                    module.unresolved.extend(ids);
                    Frame::Boundary
                }
            }
        } else if !cpp
            && (rust_closure_name(name) || symbols.get(id).is_some_and(|s| s.starts_with("_RNC")))
            && let Some(&(_, _, owner)) =
                file.and_then(|f| index.ranges.get(f)).and_then(|ranges| {
                    ranges
                        .iter()
                        .filter(|&&(start, end, id)| start <= *line && *line <= end && allow(id))
                        .min_by_key(|&&(start, end, _)| end - start)
                })
        {
            Frame::Closure(owner)
        } else if cpp
            // a lambda a function encloses, or one inlined everywhere (`always_inline`)
            && lambda.unwrap_or(!symbols.contains_key(id) && name.starts_with("operator()"))
            && let Some(owner) = file
                .and_then(|f| index.ranges.get(f))
                .and_then(|ranges| enclosing(ranges, *line, &allow))
        {
            Frame::Closure(owner)
        } else {
            Frame::External
        };
        if cpp
            && frame == Frame::External
            && lambda.is_none()
            && symbols.contains_key(id)
            && let Some(file) = file.filter(|f| index.files.contains_key(*f))
        {
            unmatched.entry(file).or_default().insert(name);
        }
        subprograms.insert(*id, frame);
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

    let mut frames = Vec::new();
    for raw in &unit.definitions {
        let body_file = raw.debug.and_then(|id| cpp_files.get(&id));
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
                } else if let Frame::Workspace(from) | Frame::Closure(from) = definition.frame {
                    if cpp {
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
                        if line != 0 && Some(scope) == definition.raw.debug {
                            call.trait_line = Some(line);
                        }
                    } else if index.trait_lines.contains(&(from, line)) {
                        call.trait_line = Some(line);
                    }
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
    incomplete: bool,
}

#[derive(Debug, Default)]
pub struct CppCallSite {
    pub targets: HashSet<String>,
    pub indirect_ssa: bool,
    pub incomplete: bool,
    bodies: usize,
}

#[derive(Default)]
struct CppEvidence {
    owners: BTreeMap<String, BTreeSet<String>>,
    sites: HashMap<usize, HashMap<u32, CppCallSite>>,
    bodies: HashMap<usize, usize>,
    dead: HashMap<usize, HashSet<usize>>,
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

fn graph<'a>(
    units: &'a [UnitIr],
    modules: &[Module<'a>],
    index: &DebugIndex,
    lang: Lang,
    trait_calls: &mut HashMap<CallLine, TraitCalls>,
    registrations: &mut BTreeSet<(usize, usize)>,
) -> (Vec<Node<'a>>, HashSet<usize>, CppEvidence) {
    let mut cpp = CppEvidence::default();
    let mut keys = FxHashMap::default();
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
    let locals: Vec<FxHashSet<&str>> = modules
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
                        incomplete: false,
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
    let mut seen = FxHashSet::default();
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
        for def in &module.definitions {
            let i = keys[&key(m, def.raw.symbol.as_str())];
            seen.clear();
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
                if lang == Lang::Rust
                    && call.inline_closure.is_none()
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
                    Frame::Drop | Frame::Boundary | Frame::Closure(_) => {
                        nodes[i].incomplete = true;
                        continue;
                    }
                    Frame::External => {
                        let Some(&target) = call
                            .raw
                            .symbol
                            .as_deref()
                            .and_then(|s| keys.get(&key(m, s)))
                        else {
                            nodes[i].incomplete = true;
                            continue;
                        };
                        if matches!(nodes[target].frame, Frame::Drop | Frame::Boundary) {
                            nodes[i].incomplete = true;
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
                            incomplete: false,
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
    if lang == Lang::Cpp {
        // Each module's evidence on its own thread, folded in module order as one pass would.
        let evidence = crate::par::map(
            modules.len(),
            |m| modules[m].definitions.len(),
            |m| {
                let mut local = CppEvidence::default();
                for def in &modules[m].definitions {
                    let Frame::Workspace(from) = nodes[keys[&key(m, &def.raw.symbol)]].frame else {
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
                        let target = call
                            .raw
                            .symbol
                            .as_deref()
                            .and_then(|s| keys.get(&key(m, s)))
                            .copied();
                        if let Frame::Workspace(id) = call.boundary {
                            live.insert(id);
                        }
                        if let Some(Frame::Workspace(id)) = target.map(|i| nodes[i].frame) {
                            if units[m].dead_cleanups.contains(&call.raw.line) {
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
                        site.indirect_ssa |= call.raw.symbol.is_none();
                        match call.boundary {
                            Frame::Workspace(id) => {
                                site.targets.insert(index.ids[id].clone());
                            }
                            Frame::External => {
                                site.incomplete |= !target.is_some_and(|i| {
                                    site_targets(i, &nodes, index, &mut site.targets)
                                })
                            }
                            _ => site.incomplete = true,
                        }
                    }
                    dead.retain(|id| !live.contains(id));
                    local
                        .dead
                        .entry(from)
                        .and_modify(|old| old.retain(|id| dead.contains(id)))
                        .or_insert(dead);
                }
                local
            },
        );
        for local in evidence {
            for (from, bodies) in local.bodies {
                *cpp.bodies.entry(from).or_default() += bodies;
            }
            for (from, sites) in local.sites {
                let all = cpp.sites.entry(from).or_default();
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
                cpp.dead
                    .entry(from)
                    .and_modify(|old| old.retain(|id| dead.contains(id)))
                    .or_insert(dead);
            }
        }
    }
    (nodes, vtable, cpp)
}

fn contract(nodes: &[Node<'_>], lang: Lang) -> BTreeMap<(usize, usize, bool), Vec<Arc>> {
    let starts: Vec<(usize, usize)> = nodes
        .iter()
        .enumerate()
        .filter_map(|(start, node)| match node.frame {
            Frame::Workspace(from) | Frame::Closure(from) => Some((start, from)),
            _ => None,
        })
        .collect();
    let found = crate::par::map(
        starts.len(),
        |k| nodes[starts[k].0].calls.len(),
        |k| {
            let (start, from) = starts[k];
            let node = &nodes[start];
            let mut pairs = BTreeMap::new();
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
                    let direct = current == start
                        && !arc.mediated
                        && matches!(node.frame, Frame::Workspace(_));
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
            pairs
        },
    );
    // The first start to reach a pair supplies its sample chain, as in one pass over the nodes.
    let mut pairs = BTreeMap::new();
    for local in found {
        for (key, chain) in local {
            pairs.entry(key).or_insert(chain);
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
    let modules = crate::par::map(
        units.len(),
        |i| units[i].definitions.len(),
        |i| project_unit(&units[i], index, lang),
    );
    finish_scan(units, modules, index, lang, start)
}

/// Projects and contracts each unit independently in parallel against one shared [`DebugIndex`],
/// keeping only functions for which `allow(unit_idx, fn_ord)` holds. Returns results in `units` order.
pub fn contract_units_filtered(
    units: &[UnitIr],
    index: &DebugIndex,
    lang: Lang,
    allow: impl Fn(usize, usize) -> bool + Sync,
) -> Vec<Scan> {
    crate::par::map(
        units.len(),
        |i| units[i].definitions.len(),
        |i| {
            let start = Instant::now();
            let unit = std::slice::from_ref(&units[i]);
            let module = project_unit_with(&units[i], index, lang, |id| allow(i, id));
            finish_scan(unit, vec![module], index, lang, start)
        },
    )
}

fn finish_scan(
    units: &[UnitIr],
    modules: Vec<Module<'_>>,
    index: &DebugIndex,
    lang: Lang,
    start: Instant,
) -> Scan {
    let mut trait_calls = HashMap::new();
    let mut registrations = BTreeSet::new();
    let (nodes, vtable, mut cpp) = graph(
        units,
        &modules,
        index,
        lang,
        &mut trait_calls,
        &mut registrations,
    );
    let id = |i: usize| index.ids[i].clone();
    let unresolved: HashSet<_> = modules
        .iter()
        .flat_map(|m| m.unresolved.iter().copied())
        .collect();
    for (from, sites) in &mut cpp.sites {
        for site in sites.values_mut() {
            site.incomplete |= site.indirect_ssa
                || site.targets.is_empty()
                || site.bodies != cpp.bodies[from]
                || unresolved.contains(from);
        }
    }
    let paths = contract(&nodes, lang);
    for (&from, dead) in &mut cpp.dead {
        dead.retain(|&to| !unresolved.contains(&from) && !paths.contains_key(&(from, to, false)));
    }
    let mut pairs: Vec<_> = paths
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
        vtable_owners: cpp.owners,
        call_sites: cpp
            .sites
            .into_iter()
            .filter(|(_, s)| !s.is_empty())
            .map(|(from, s)| (id(from), s))
            .collect(),
        dead_nrvo: cpp
            .dead
            .into_iter()
            .filter(|(_, targets)| !targets.is_empty())
            .map(|(from, targets)| (id(from), targets.into_iter().map(id).collect()))
            .collect(),
        vtable_targets: vtable.into_iter().map(id).collect(),
        unresolved_targets: unresolved.into_iter().map(id).collect(),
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
