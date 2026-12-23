use super::Lang;
use super::debug::cpp_short_name;
use super::nrvo::ReturnSlot;
use atlas_model::fx::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};
use std::io::{self, BufRead};
use std::path::{Path, PathBuf};

/// Parsed call and debug evidence, independent of a checkout's merged Atlas IDs.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnitIr {
    pub(super) file: PathBuf,
    pub(super) definitions: Vec<RawDefinition>,
    pub(super) vtable: FxHashSet<String>,
    #[serde(default)]
    pub(super) cpp_tables: FxHashMap<String, Vec<String>>,
    #[serde(default)]
    pub(super) dead_cleanups: FxHashSet<usize>,
    #[serde(default)]
    pub(super) rust_tables: FxHashMap<String, Vec<String>>,
    #[serde(default)]
    pub(super) table_args: FxHashMap<usize, Vec<String>>,
    #[serde(default)]
    pub(super) generic_subprograms: FxHashMap<u32, u32>,
    pub(super) metadata: Metadata,
    pub(super) ssa: usize,
}

impl UnitIr {
    /// A body without its subprogram can be an unaccounted-for specialization.
    pub fn has_body_debug(&self) -> bool {
        let subprograms: FxHashSet<_> = self.metadata.subprograms.iter().map(|s| s.0).collect();
        !self.metadata.files.is_empty()
            && self
                .definitions
                .iter()
                .all(|d| d.debug.is_some_and(|sp| subprograms.contains(&sp)))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct RawDefinition {
    pub(super) symbol: String,
    pub(super) local: bool,
    pub(super) debug: Option<u32>,
    pub(super) calls: Vec<RawCall>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct RawCall {
    pub(super) symbol: Option<String>,
    pub(super) debug: Option<u32>,
    pub(super) line: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Location {
    pub(super) scope: u32,
    pub(super) parent: Option<u32>,
    pub(super) line: u32,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Metadata {
    pub(super) files: FxHashMap<u32, String>,
    pub(super) unit: Option<u32>,
    pub(super) subprograms: Vec<(u32, Option<u32>, u32, String)>,
    pub(super) scopes: FxHashMap<u32, u32>,
    #[serde(default)]
    pub(super) scope_files: FxHashMap<u32, u32>,
    pub(super) locations: FxHashMap<u32, Location>,
}

/// A subprogram's id, file, line and name.
type Subprogram = (u32, Option<u32>, u32, String);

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

pub(super) fn drop_glue(symbol: &str) -> bool {
    symbol.contains("4core3ptr13drop_in_place")
        || symbol.contains("4core3ptr9drop_glue")
        || matches!(symbol, "drop_in_place" | "drop_glue")
        || symbol.starts_with("core::ptr::drop_in_place")
        || symbol.starts_with("core::ptr::drop_glue")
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

pub(super) fn callee(mut args: &str) -> Option<(u8, &str)> {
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

pub(super) fn operation(line: &str) -> Option<(&str, &str)> {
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

fn relative_file_parts(filename: &str, directory: &str, root: &str) -> Option<String> {
    let file = filename.replace('\\', "/");
    let file = strip_verbatim(&file);
    let directory = directory.replace('\\', "/");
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

fn relative_file(fields: &str, root: &str) -> Option<String> {
    let filename = text(fields, "filename: ")?;
    let directory = text(fields, ", directory: ").unwrap_or_default();
    relative_file_parts(&filename, &directory, root)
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

#[derive(Default)]
struct Parser {
    unit: UnitIr,
    cpp: bool,
    vtable_storage: FxHashMap<String, Vec<String>>,
    vtable_aliases: Vec<(String, String)>,
    in_body: bool,
    pending: bool,
    return_slot: ReturnSlot,
    line_no: usize,
}

impl Parser {
    fn consume(&mut self, bytes: &[u8], root: &str) {
        self.line_no += 1;
        if bytes.starts_with(b"define ") {
            self.definition(bytes);
        } else if self.in_body {
            self.body_line(bytes);
        } else if (bytes.starts_with(b"@vtable.") || self.cpp && bytes.starts_with(b"@"))
            && let Ok(line) = str::from_utf8(bytes)
        {
            self.vtable(line);
        } else if bytes.starts_with(b"!")
            && let Ok(line) = str::from_utf8(bytes)
        {
            self.metadata(line, root);
        }
    }

    fn definition(&mut self, bytes: &[u8]) {
        if let Ok(line) = str::from_utf8(bytes)
            && let Some((prefix, decl)) = line.split_once('@')
            && let Some((symbol, rest)) = ident(decl)
        {
            self.unit.definitions.push(RawDefinition {
                local: prefix
                    .split_ascii_whitespace()
                    .any(|word| matches!(word, "private" | "internal")),
                symbol: symbol.into(),
                debug: debug(rest),
                calls: Vec::new(),
            });
            if self.cpp {
                self.return_slot.begin(rest, self.line_no + 1);
            }
            self.in_body = true;
        }
    }

    fn body_line(&mut self, bytes: &[u8]) {
        if bytes.starts_with(b"}") {
            if let Some(dead) = self.return_slot.finish() {
                self.unit.dead_cleanups.insert(dead);
            }
            self.in_body = false;
            return;
        }
        if self.cpp {
            self.return_slot.consume(bytes, self.line_no);
        }
        if (self.pending
            || (bytes.starts_with(b"  ") || bytes.starts_with(b"\t")) && possible_call(bytes))
            && let Ok(line) = str::from_utf8(bytes)
        {
            self.call(line);
        }
    }

    fn call(&mut self, line: &str) {
        let unit = &mut self.unit;
        let line_no = self.line_no;
        let calls = &mut unit.definitions.last_mut().unwrap().calls;
        if self.pending && line.trim_start().starts_with("to label ") {
            calls.last_mut().unwrap().debug = debug(line);
        }
        self.pending = false;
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
            self.pending = op == "invoke" && loc.is_none();
            if !self.cpp && args.contains(" @vtable.") {
                table_args(&mut unit.table_args, line_no, args);
            }
            calls.push(RawCall {
                symbol: (sigil == b'@').then(|| symbol.into()),
                debug: loc,
                line: line_no,
            });
        }
    }

    fn vtable(&mut self, line: &str) {
        let Some((symbol, rhs)) = line[1..].split_once(" = ") else {
            return;
        };
        if !self.cpp {
            let slots = vtable_slots(rhs).filter(|s| !s.starts_with("alloc_") && !drop_glue(s));
            self.unit
                .rust_tables
                .insert(symbol.into(), slots.map(str::to_owned).collect());
            return;
        }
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
                    self.vtable_aliases
                        .push((symbol.to_owned(), storage.to_owned()));
                }
            } else {
                self.unit.cpp_tables.insert(symbol.into(), slots());
            }
        } else if rhs.contains("ptr @\"??_R4") {
            // With MSVC RTTI the named vftable is an alias past the RTTI pointer.
            self.vtable_storage.insert(symbol.into(), slots());
        }
    }

    fn metadata(&mut self, line: &str, root: &str) {
        if let Some(id) = number(&line[1..])
            && let Some((_, metadata)) = line.split_once(" = ")
            && let Some((kind, fields)) = metadata.trim_start_matches("distinct ").split_once('(')
        {
            let meta = &mut self.unit.metadata;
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
                "!DISubprogram" => self.subprogram(id, fields, file_id()),
                "!DILexicalBlock" | "!DILexicalBlockFile" => {
                    if let Some(parent) = scope() {
                        meta.scopes.insert(id, parent);
                        if self.cpp
                            && let Some(file) = file_id()
                        {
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
    }

    fn subprogram(&mut self, id: u32, fields: &str, file: Option<u32>) {
        let name = text(fields, "name: ").unwrap_or_default();
        let line = field(fields, ", line: ").and_then(number).unwrap_or(0);
        push_subprogram(&mut self.unit, self.cpp, (id, file, line, name));
    }

    fn finish(self) -> UnitIr {
        let mut unit = self.unit;
        for (alias, storage) in self.vtable_aliases {
            if let Some(slots) = self.vtable_storage.get(&storage) {
                unit.cpp_tables.insert(alias, slots.clone());
            }
        }
        unit.vtable
            .extend(unit.cpp_tables.values().flatten().cloned());

        let meta = &unit.metadata;
        // A linked dependency can be present in a reused Cargo tree. Use its compile unit,
        // not a workspace filename in one of its inlined frames, to select modules.
        if meta
            .unit
            .is_some_and(|unit| !meta.files.contains_key(&unit))
        {
            return UnitIr::default();
        }
        unit.file = meta
            .unit
            .and_then(|id| meta.files.get(&id))
            .map_or_else(PathBuf::new, PathBuf::from);
        unit
    }
}

fn table_args(tables: &mut FxHashMap<usize, Vec<String>>, line_no: usize, args: &str) {
    let operands = args.split(';').next().unwrap();
    for (i, _) in operands.match_indices(" @vtable.") {
        if let Some((table, rest)) = ident(&operands[i + 2..])
            && rest.starts_with([',', ')'])
        {
            let tables = tables.entry(line_no).or_default();
            tables.push(table.into());
        }
    }
}

/// Adds a subprogram under the short name the debug index looks up.
fn push_subprogram(unit: &mut UnitIr, cpp: bool, (id, file, line, name): Subprogram) {
    if !cpp
        && name.contains('<')
        && let Some(file) = file
    {
        unit.generic_subprograms.insert(id, file);
    }
    let short = if cpp {
        cpp_short_name(&name)
    } else {
        name.split('<')
            .next()
            .unwrap_or(&name)
            .trim_end_matches("::")
    };
    let short = short.trim_start_matches("r#").to_owned();
    unit.metadata.subprograms.push((id, file, line, short));
}

fn normalized_root(root: &Path) -> io::Result<String> {
    let root = std::path::absolute(root)?
        .to_string_lossy()
        .replace('\\', "/");
    Ok(format!("{}/", strip_verbatim(&root).trim_end_matches('/')))
}

/// Reads one LLVM IR stream and stores workspace debug paths relative to root.
pub fn parse_unit_ir<R: BufRead>(reader: R, root: &Path, lang: Lang) -> io::Result<UnitIr> {
    let root = normalized_root(root)?;
    let mut parser = Parser {
        cpp: lang == Lang::Cpp,
        ..Parser::default()
    };
    scan_lines(reader, |bytes| parser.consume(bytes, &root))?;
    Ok(parser.finish())
}

#[derive(Deserialize)]
struct RawJsonFile {
    id: u32,
    filename: String,
    directory: String,
}

#[derive(Deserialize)]
struct RawJsonMeta {
    files: Vec<RawJsonFile>,
    unit: Option<u32>,
    subprograms: Vec<(u32, Option<u32>, u32, String)>,
    scopes: FxHashMap<u32, u32>,
    #[serde(default)]
    scope_files: FxHashMap<u32, u32>,
    locations: FxHashMap<u32, Location>,
}

#[derive(Deserialize)]
struct RawJsonUnitIr {
    definitions: Vec<RawDefinition>,
    #[serde(default)]
    vtable: FxHashSet<String>,
    #[serde(default)]
    cpp_tables: FxHashMap<String, Vec<String>>,
    #[serde(default)]
    dead_cleanups: FxHashSet<usize>,
    metadata: RawJsonMeta,
    #[serde(default)]
    ssa: usize,
}

/// Parses raw C++ `UnitIr` JSON emitted in-memory by `libatlas_clang` and normalizes debug file
/// paths and C++ short subprogram names using the exact same rules as [`parse_unit_ir`].
pub fn parse_unit_ir_json(json: &str, root: &Path) -> io::Result<UnitIr> {
    let root = normalized_root(root)?;
    let raw: RawJsonUnitIr = serde_json::from_str(json)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("unit ir json: {e}")))?;
    Ok(normalize_raw(raw, &root, Lang::Cpp))
}

/// Parses `AIR1`, the binary `UnitIr` of `libatlas_clang` (`atlas_clang_emit_active_ir_bin`),
/// into what [`parse_unit_ir_json`] makes of the same unit's JSON.
pub fn parse_air1(bytes: &[u8], root: &Path, lang: Lang) -> io::Result<UnitIr> {
    let root = normalized_root(root)?;
    Ok(normalize_raw(read_air1(bytes)?, &root, lang))
}

fn invalid_air1(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("AIR1: {what}"))
}

/// A little-endian `AIR1` payload after its magic; strings are indexes into `strings`.
struct Air1<'a> {
    bytes: &'a [u8],
    strings: Vec<String>,
}

impl<'a> Air1<'a> {
    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        let Some((head, rest)) = self.bytes.split_at_checked(n) else {
            return Err(invalid_air1("truncated"));
        };
        self.bytes = rest;
        Ok(head)
    }

    fn u32(&mut self) -> io::Result<u32> {
        let mut le = [0; 4];
        le.copy_from_slice(self.take(4)?);
        Ok(u32::from_le_bytes(le))
    }

    fn index(&mut self) -> io::Result<usize> {
        Ok(self.u32()? as usize)
    }

    /// u32::MAX is absent.
    fn opt(&mut self) -> io::Result<Option<u32>> {
        Ok(Some(self.u32()?).filter(|v| *v != u32::MAX))
    }

    fn string(&mut self) -> io::Result<String> {
        let i = self.index()?;
        self.strings
            .get(i)
            .cloned()
            .ok_or_else(|| invalid_air1("string index out of range"))
    }

    fn opt_string(&mut self) -> io::Result<Option<String>> {
        match self.opt()? {
            Some(i) => self
                .strings
                .get(i as usize)
                .cloned()
                .map(Some)
                .ok_or_else(|| invalid_air1("string index out of range")),
            None => Ok(None),
        }
    }

    /// A u32 count, then that many items; read one by one, so a bad count ends as truncated.
    fn list<T>(&mut self, mut item: impl FnMut(&mut Self) -> io::Result<T>) -> io::Result<Vec<T>> {
        let n = self.index()?;
        let mut out = Vec::new();
        for _ in 0..n {
            out.push(item(self)?);
        }
        Ok(out)
    }

    fn pairs(&mut self) -> io::Result<FxHashMap<u32, u32>> {
        Ok(self
            .list(|r| Ok((r.u32()?, r.u32()?)))?
            .into_iter()
            .collect())
    }
}

impl Air1<'_> {
    fn call(&mut self) -> io::Result<RawCall> {
        Ok(RawCall {
            symbol: self.opt_string()?,
            debug: self.opt()?,
            line: self.index()?,
        })
    }

    fn definition(&mut self) -> io::Result<RawDefinition> {
        Ok(RawDefinition {
            symbol: self.string()?,
            local: self.take(1)?[0] != 0,
            debug: self.opt()?,
            calls: self.list(Self::call)?,
        })
    }

    fn table(&mut self) -> io::Result<(String, Vec<String>)> {
        Ok((self.string()?, self.list(Self::string)?))
    }

    fn file(&mut self) -> io::Result<RawJsonFile> {
        Ok(RawJsonFile {
            id: self.u32()?,
            filename: self.string()?,
            directory: self.string()?,
        })
    }

    fn subprogram(&mut self) -> io::Result<Subprogram> {
        Ok((self.u32()?, self.opt()?, self.u32()?, self.string()?))
    }

    fn location(&mut self) -> io::Result<(u32, Location)> {
        let id = self.u32()?;
        let location = Location {
            scope: self.u32()?,
            parent: self.opt()?,
            line: self.u32()?,
        };
        Ok((id, location))
    }

    fn metadata(&mut self) -> io::Result<RawJsonMeta> {
        Ok(RawJsonMeta {
            files: self.list(Self::file)?,
            unit: self.opt()?,
            subprograms: self.list(Self::subprogram)?,
            scopes: self.pairs()?,
            scope_files: self.pairs()?,
            locations: self.list(Self::location)?.into_iter().collect(),
        })
    }
}

/// `[4B "AIR1"][u32 str_count][(u32 len, bytes)...][definitions][cpp_tables][dead_cleanups]
/// [metadata][u64 ssa]`, laid out as `UnitIrEmitter.cpp` writes it.
fn read_air1(bytes: &[u8]) -> io::Result<RawJsonUnitIr> {
    let mut r = Air1 {
        bytes: bytes
            .strip_prefix(b"AIR1")
            .ok_or_else(|| invalid_air1("bad magic"))?,
        strings: Vec::new(),
    };
    r.strings = r.list(|r| {
        let len = r.index()?;
        Ok(String::from_utf8_lossy(r.take(len)?).into_owned())
    })?;
    let definitions = r.list(Air1::definition)?;
    let cpp_tables = r.list(Air1::table)?.into_iter().collect();
    let dead_cleanups = r.list(Air1::index)?.into_iter().collect();
    let metadata = r.metadata()?;
    let mut ssa = [0; 8];
    ssa.copy_from_slice(r.take(8)?);
    if !r.bytes.is_empty() {
        return Err(invalid_air1("trailing bytes"));
    }
    Ok(RawJsonUnitIr {
        definitions,
        vtable: FxHashSet::default(),
        cpp_tables,
        dead_cleanups,
        metadata,
        ssa: u64::from_le_bytes(ssa) as usize,
    })
}

/// Debug paths relative to root, short subprogram names and, for C++, the table slots among
/// the vtable methods, as [`parse_unit_ir`] makes them.
fn normalize_raw(raw: RawJsonUnitIr, root: &str, lang: Lang) -> UnitIr {
    let cpp = lang == Lang::Cpp;
    let mut files =
        FxHashMap::with_capacity_and_hasher(raw.metadata.files.len(), Default::default());
    for f in raw.metadata.files {
        if let Some(rel) = relative_file_parts(&f.filename, &f.directory, root) {
            files.insert(f.id, rel);
        }
    }
    let mut vtable = raw.vtable;
    if cpp {
        vtable.extend(raw.cpp_tables.values().flatten().cloned());
    }
    let mut unit = UnitIr {
        file: PathBuf::new(),
        definitions: raw.definitions,
        vtable,
        cpp_tables: raw.cpp_tables,
        dead_cleanups: raw.dead_cleanups,
        rust_tables: FxHashMap::default(),
        table_args: FxHashMap::default(),
        generic_subprograms: FxHashMap::default(),
        metadata: Metadata {
            files,
            unit: raw.metadata.unit,
            subprograms: Vec::with_capacity(raw.metadata.subprograms.len()),
            scopes: raw.metadata.scopes,
            scope_files: raw.metadata.scope_files,
            locations: raw.metadata.locations,
        },
        ssa: raw.ssa,
    };
    for subprogram in raw.metadata.subprograms {
        push_subprogram(&mut unit, cpp, subprogram);
    }
    if unit
        .metadata
        .unit
        .is_some_and(|u| !unit.metadata.files.contains_key(&u))
    {
        return UnitIr::default();
    }
    unit.file = unit
        .metadata
        .unit
        .and_then(|id| unit.metadata.files.get(&id))
        .map_or_else(PathBuf::new, PathBuf::from);
    unit
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_root() -> (PathBuf, String) {
        let root = std::env::temp_dir().join("atlas-mono-ir-json-test");
        let root_str = std::path::absolute(&root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        (root, root_str)
    }

    fn fixture_json(root_str: &str) -> String {
        serde_json::json!({
            "definitions": [{
                "symbol": "_ZN3app3runEv",
                "local": false,
                "debug": 2,
                "calls": [
                    {"symbol": "_ZN3app4leafEv", "debug": 4, "line": 1},
                    {"symbol": null, "debug": 4, "line": 2}
                ]
            }],
            "vtable": [],
            "cpp_tables": {"_ZTVN3app4ImplE": ["_ZN3app4Impl3runEi"]},
            "dead_cleanups": [1],
            "metadata": {
                "files": [
                    {"id": 1, "filename": "src/main.cc", "directory": root_str},
                    {"id": 9, "filename": "/usr/include/vector", "directory": ""}
                ],
                "unit": 1,
                "subprograms": [
                    [2, 1, 10, "operator()<double>"],
                    [3, 9, 42, "std::sort"]
                ],
                "scopes": {"5": 2},
                "scope_files": {"5": 1},
                "locations": {
                    "4": {"scope": 5, "parent": null, "line": 12},
                    "6": {"scope": 5, "parent": 4, "line": 13}
                }
            },
            "ssa": 1
        })
        .to_string()
    }

    #[test]
    fn parse_unit_ir_json_normalizes_paths_and_cpp_short_names() {
        let (root, root_str) = fixture_root();
        let json = fixture_json(&root_str);
        let ir = parse_unit_ir_json(&json, &root).unwrap();
        assert_eq!(ir.file, PathBuf::from("src/main.cc"));
        assert_eq!(ir.ssa, 1);
        assert!(ir.vtable.contains("_ZN3app4Impl3runEi"));
        assert!(ir.dead_cleanups.contains(&1));
        assert_eq!(
            ir.metadata.files.get(&1).map(String::as_str),
            Some("src/main.cc")
        );
        assert!(!ir.metadata.files.contains_key(&9));
        assert_eq!(ir.metadata.subprograms[0].3, "operator()");
        assert_eq!(ir.metadata.subprograms[1].3, "sort");
    }

    /// The `AIR1` of the JSON fixture, written as `UnitIrEmitter.cpp` writes it.
    #[derive(Default)]
    struct Air1Writer {
        strings: Vec<String>,
        body: Vec<u8>,
    }

    impl Air1Writer {
        fn u32(&mut self, v: u32) -> &mut Self {
            self.body.extend(v.to_le_bytes());
            self
        }

        fn str(&mut self, s: &str) -> &mut Self {
            let i = match self.strings.iter().position(|t| t == s) {
                Some(i) => i,
                None => {
                    self.strings.push(s.to_owned());
                    self.strings.len() - 1
                }
            };
            self.u32(i as u32)
        }

        fn finish(&self, ssa: u64) -> Vec<u8> {
            let mut out = b"AIR1".to_vec();
            out.extend((self.strings.len() as u32).to_le_bytes());
            for s in &self.strings {
                out.extend((s.len() as u32).to_le_bytes());
                out.extend(s.as_bytes());
            }
            out.extend(&self.body);
            out.extend(ssa.to_le_bytes());
            out
        }
    }

    fn fixture_air1(root_str: &str) -> Vec<u8> {
        const NONE: u32 = u32::MAX;
        let mut w = Air1Writer::default();
        w.u32(1).str("_ZN3app3runEv");
        w.body.push(0);
        w.u32(2).u32(2);
        w.str("_ZN3app4leafEv").u32(4).u32(1);
        w.u32(NONE).u32(4).u32(2);
        w.u32(1)
            .str("_ZTVN3app4ImplE")
            .u32(1)
            .str("_ZN3app4Impl3runEi");
        w.u32(1).u32(1);
        w.u32(2).u32(1).str("src/main.cc").str(root_str);
        w.u32(9).str("/usr/include/vector").str("");
        w.u32(1);
        w.u32(2).u32(2).u32(1).u32(10).str("operator()<double>");
        w.u32(3).u32(9).u32(42).str("std::sort");
        w.u32(1).u32(5).u32(2);
        w.u32(1).u32(5).u32(1);
        w.u32(2).u32(4).u32(5).u32(NONE).u32(12);
        w.u32(6).u32(5).u32(4).u32(13);
        w.finish(1)
    }

    #[test]
    fn parse_air1_matches_the_json_of_the_same_unit() {
        let (root, root_str) = fixture_root();
        let from_json = parse_unit_ir_json(&fixture_json(&root_str), &root).unwrap();
        let bytes = fixture_air1(&root_str);
        assert_eq!(parse_air1(&bytes, &root, Lang::Cpp).unwrap(), from_json);

        let rust = parse_air1(&bytes, &root, Lang::Rust).unwrap();
        assert!(rust.vtable.is_empty());
        assert_eq!(rust.metadata.subprograms[0].3, "operator()");
        assert_eq!(rust.metadata.subprograms[1].3, "std::sort");
        assert_eq!(rust.generic_subprograms, FxHashMap::from_iter([(2, 1)]));
    }

    #[test]
    fn parse_air1_rejects_malformed_payloads() {
        let (root, root_str) = fixture_root();
        let bytes = fixture_air1(&root_str);
        // one definition whose symbol is past the empty string table
        let bad_index = Air1Writer::default().u32(1).u32(99).finish(0);
        let cases = [
            (
                b"AIR0".iter().chain(&bytes[4..]).copied().collect(),
                "bad magic",
            ),
            (bytes[..bytes.len() - 1].to_vec(), "truncated"),
            ([&bytes[..], &[0]].concat(), "trailing bytes"),
            (bad_index, "string index out of range"),
        ];
        for (payload, what) in cases {
            let err = parse_air1(&payload, &root, Lang::Cpp).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
            assert_eq!(err.to_string(), format!("AIR1: {what}"));
        }
    }
}
