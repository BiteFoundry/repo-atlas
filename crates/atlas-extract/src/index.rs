//! A SCIP index (`rust-analyzer scip`) reduced to what extraction uses: per file, the
//! definitions with their item ranges, the references, and the symbols' kinds and docs.
use atlas_model::fx::FxHashSet;
use protobuf::Message;
use scip::types::symbol_information::Kind as ScipKind;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

/// A SCIP symbol string, stored once however many places name it: the definitions, the
/// references, the local occurrences and the tables of an [`Index`] share it.
pub type Sym = Arc<str>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Pos {
    /// 0-based line and UTF-8 byte offset in it
    pub line: u32,
    pub col: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Range {
    pub start: Pos,
    pub end: Pos,
}

impl Range {
    fn from_scip(r: &[i32]) -> Option<Self> {
        let u = |i: usize| r.get(i).and_then(|&v| u32::try_from(v).ok());
        match r.len() {
            3 => Some(Self {
                start: Pos {
                    line: u(0)?,
                    col: u(1)?,
                },
                end: Pos {
                    line: u(0)?,
                    col: u(2)?,
                },
            }),
            4 => Some(Self {
                start: Pos {
                    line: u(0)?,
                    col: u(1)?,
                },
                end: Pos {
                    line: u(2)?,
                    col: u(3)?,
                },
            }),
            _ => None,
        }
    }

    pub fn contains(&self, p: Pos) -> bool {
        self.start <= p && p < self.end
    }

    /// Lines and columns spanned, for picking the innermost of nested ranges.
    pub fn size(&self) -> (u32, u32) {
        (
            self.end.line - self.start.line,
            self.end.col.wrapping_sub(self.start.col),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Function,
    Method,
    StaticMethod,
    TraitMethod,
    Trait,
    Module,
    Field,
    /// a struct, enum, union or type alias
    Type,
    /// an enum variant
    Variant,
    /// a `const` item or associated constant
    Constant,
    /// a `static` item
    Static,
    Other,
}

impl Kind {
    pub fn is_function(self) -> bool {
        matches!(
            self,
            Self::Function | Self::Method | Self::StaticMethod | Self::TraitMethod
        )
    }

    pub fn is_const_or_static(self) -> bool {
        matches!(self, Self::Constant | Self::Static)
    }
}

#[derive(Debug, Clone)]
pub struct Def {
    pub symbol: Sym,
    /// where the name is written
    pub at: Pos,
    /// the whole item, doc comments and attributes included
    pub range: Range,
}

#[derive(Debug, Clone)]
pub struct Ref {
    pub symbol: Sym,
    pub at: Pos,
}

#[derive(Debug, Clone)]
pub struct Info {
    pub kind: Kind,
    pub doc: Option<String>,
    /// the signature rust-analyzer shows (`tasks: IdData<Task>`, `fn new() -> Self`)
    pub sig: Option<String>,
}

/// What a local symbol is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalKind {
    TypeParam,
    SelfParam,
    Param,
    Variable,
    Other,
}

#[derive(Debug, Clone)]
pub struct LocalInfo {
    pub kind: LocalKind,
    /// `let x: Foo`, `d: &mut T`, `self: &IdData<T>`
    pub sig: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Document {
    pub path: String,
    pub defs: Vec<Def>,
    pub refs: Vec<Ref>,
    /// where a local symbol (a variable, a closure, a parameter) is written, sorted
    pub locals: Vec<Pos>,
    /// the same places with the local symbol and whether it is defined there, sorted
    pub local_occ: Vec<(Pos, Sym, bool)>,
    /// local symbols of this document (`local 12`)
    pub local_info: HashMap<Sym, LocalInfo>,
}

#[derive(Debug, Default)]
pub struct Index {
    /// sorted by path
    pub documents: Vec<Document>,
    pub symbols: HashMap<Sym, Info>,
}

#[derive(Debug, thiserror::Error)]
pub enum IndexError {
    #[error("SCIP 색인을 읽지 못함: {0}")]
    Decode(#[from] protobuf::Error),
    #[error("SCIP 위치 형식이 아님: {path} {range:?}")]
    Range { path: String, range: Vec<i32> },
}

impl Index {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, IndexError> {
        match Self::from_documents(bytes) {
            Some(out) => Ok(out),
            None => Self::from_whole(bytes),
        }
    }

    /// The index decoded in one piece, one document after another: what [`Index::from_bytes`] falls
    /// back to when [`Index::from_documents`] does not take the bytes, and where its errors come
    /// from.
    fn from_whole(bytes: &[u8]) -> Result<Self, IndexError> {
        let idx = scip::types::Index::parse_from_bytes(bytes)?;
        let strings = Interner::new();
        let mut out = Index::default();
        for d in idx.documents {
            let (doc, symbols) = convert_document(d, &strings)?;
            out.symbols.extend(symbols);
            out.documents.push(doc);
        }
        out.documents.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(out)
    }

    /// The index with its documents decoded and converted on several threads, each document's
    /// protobuf let go as soon as it is converted. The same as [`Index::from_whole`]; `None` when
    /// the bytes have anything that one would fail on or that this does not split the same way, so
    /// that the error is the one decoding the whole gives.
    fn from_documents(bytes: &[u8]) -> Option<Self> {
        let (docs, rest) = split_documents(bytes)?;
        // the fields besides the documents, checked as the whole would read them
        scip::types::Index::parse_from_bytes(&rest).ok()?;
        let strings = Interner::new();
        let converted = atlas_common::par::map(
            docs.len(),
            |i| docs[i].len(),
            |i| {
                let mut is = protobuf::CodedInputStream::from_bytes(docs[i]);
                // inside the whole index a document is one message deeper
                is.set_recursion_limit(RECURSION_LIMIT - 1);
                let d = scip::types::Document::parse_from(&mut is).ok()?;
                is.check_eof().ok()?;
                convert_document(d, &strings).ok()
            },
        );
        let mut out = Index::default();
        for c in converted {
            let (doc, symbols) = c?;
            out.symbols.extend(symbols);
            out.documents.push(doc);
        }
        out.documents.sort_by(|a, b| a.path.cmp(&b.path));
        Some(out)
    }

    pub fn kind(&self, symbol: &str) -> Kind {
        self.symbols.get(symbol).map_or(Kind::Other, |i| i.kind)
    }

    /// Whether `symbol` is a method or associated function declared on a trait (with or without a
    /// default body). rust-analyzer marks defaulted trait methods `Kind::Method` instead of
    /// `Kind::TraitMethod`, so we check the owning `…/Trait#` symbol's kind.
    pub fn is_trait_method(&self, symbol: &str) -> bool {
        // looking a symbol up costs more than reading it, and few owners are traits
        let Some(i) = symbol.rfind('#') else {
            return false;
        };
        let rest = &symbol[i + 1..];
        if !rest.ends_with(").") || rest[..rest.len() - 2].contains(").") {
            return false;
        }
        self.kind(&symbol[..=i]) == Kind::Trait && self.kind(symbol).is_function()
    }
}

/// protobuf's default limit of nested messages
const RECURSION_LIMIT: u32 = 100;

/// The bytes of each `documents` field (tag 18, as the generated decoder matches it) of an
/// encoded `Index`, in order, and the other fields together. `None` on anything unusual: a
/// truncated or overlong varint, a tag that is no field, a group.
fn split_documents(bytes: &[u8]) -> Option<(Vec<&[u8]>, Vec<u8>)> {
    // varints as protobuf reads them: at most `max` bytes, the last one at most `last`
    fn read(b: &[u8], at: &mut usize, max: usize, last: u8) -> Option<u64> {
        let mut v = 0u64;
        for i in 0..max {
            let byte = *b.get(*at)?;
            *at += 1;
            if i == max - 1 && byte > last {
                return None;
            }
            v |= u64::from(byte & 0x7f) << (7 * i);
            if byte < 0x80 {
                return Some(v);
            }
        }
        None
    }
    let varint = |b: &[u8], at: &mut usize| read(b, at, 10, 0x01);
    fn skip(b: &[u8], at: &mut usize, n: u64) -> Option<()> {
        let end = at.checked_add(usize::try_from(n).ok()?)?;
        (end <= b.len()).then(|| *at = end)
    }
    let mut docs = Vec::new();
    let mut rest = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let start = at;
        let tag = u32::try_from(read(bytes, &mut at, 5, 0x0f)?).ok()?;
        if tag >> 3 == 0 {
            return None;
        }
        match tag & 7 {
            0 => {
                varint(bytes, &mut at)?;
            }
            1 => skip(bytes, &mut at, 8)?,
            2 => {
                let len = varint(bytes, &mut at)?;
                let body = at;
                skip(bytes, &mut at, len)?;
                if tag == 18 {
                    docs.push(&bytes[body..at]);
                    continue;
                }
            }
            5 => skip(bytes, &mut at, 4)?,
            _ => return None,
        }
        rest.extend_from_slice(&bytes[start..at]);
    }
    Some((docs, rest))
}

/// The symbol strings read so far, each as the one [`Sym`] every place that names it gets. Split
/// in shards by a cheap hash so that the threads converting documents seldom wait on each other.
struct Interner {
    shards: Vec<Mutex<FxHashSet<Sym>>>,
}

impl Interner {
    const SHARDS: usize = 64;

    fn new() -> Self {
        Self {
            shards: (0..Self::SHARDS).map(|_| Mutex::default()).collect(),
        }
    }

    fn get(&self, s: &str) -> Sym {
        // symbols of a package share a long prefix: the shard is told by the end
        let b = s.as_bytes();
        let h = b[b.len().saturating_sub(8)..]
            .iter()
            .fold(b.len(), |h, &c| {
                h.wrapping_mul(31).wrapping_add(usize::from(c))
            });
        let mut set = self.shards[h % Self::SHARDS]
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(sym) = set.get(s) {
            return sym.clone();
        }
        let sym: Sym = Arc::from(s);
        set.insert(sym.clone());
        sym
    }
}

/// One SCIP document in our terms, with the symbols it describes (to go into
/// [`Index::symbols`] in document order).
fn convert_document(
    d: scip::types::Document,
    strings: &Interner,
) -> Result<(Document, Vec<(Sym, Info)>), IndexError> {
    let path = d.relative_path.replace('\\', "/");
    let mut doc = Document {
        path,
        defs: Vec::new(),
        refs: Vec::new(),
        locals: Vec::new(),
        local_occ: Vec::new(),
        local_info: HashMap::new(),
    };
    let symbols = convert_symbols(d.symbols, strings, &mut doc);
    for o in d.occurrences {
        add_occurrence(&mut doc, o, strings)?;
    }
    doc.defs.sort_by_key(|d| (d.range.start, d.at));
    doc.refs.sort_by_key(|r| r.at);
    doc.locals.sort_unstable();
    doc.local_occ.sort();
    Ok((doc, symbols))
}

fn convert_symbols(
    input: Vec<scip::types::SymbolInformation>,
    strings: &Interner,
    doc: &mut Document,
) -> Vec<(Sym, Info)> {
    let mut symbols = Vec::new();
    for s in input {
        let sig = s
            .signature_documentation
            .as_ref()
            .map(|t| t.text.trim().to_string())
            .filter(|t| !t.is_empty());
        if s.symbol.starts_with("local ") {
            let kind = match s.kind.enum_value() {
                Ok(ScipKind::TypeParameter) => LocalKind::TypeParam,
                Ok(ScipKind::SelfParameter) => LocalKind::SelfParam,
                Ok(ScipKind::Parameter) => LocalKind::Param,
                Ok(ScipKind::Variable) => LocalKind::Variable,
                _ => LocalKind::Other,
            };
            doc.local_info
                .insert(strings.get(&s.symbol), LocalInfo { kind, sig });
            continue;
        }
        let kind = symbol_kind(s.kind.enum_value().ok());
        let docs = s
            .documentation
            .first()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty());
        symbols.push((
            strings.get(&s.symbol),
            Info {
                kind,
                doc: docs,
                sig,
            },
        ));
    }
    symbols
}

fn symbol_kind(kind: Option<ScipKind>) -> Kind {
    match kind {
        Some(ScipKind::Function) => Kind::Function,
        Some(ScipKind::Method) => Kind::Method,
        Some(ScipKind::StaticMethod) => Kind::StaticMethod,
        Some(ScipKind::TraitMethod) => Kind::TraitMethod,
        Some(ScipKind::Trait) => Kind::Trait,
        Some(ScipKind::Module) => Kind::Module,
        Some(ScipKind::Field) => Kind::Field,
        Some(ScipKind::Struct | ScipKind::Enum | ScipKind::Union | ScipKind::TypeAlias) => {
            Kind::Type
        }
        Some(ScipKind::EnumMember) => Kind::Variant,
        Some(ScipKind::Constant) => Kind::Constant,
        Some(ScipKind::StaticVariable | ScipKind::StaticDataMember | ScipKind::StaticField) => {
            Kind::Static
        }
        _ => Kind::Other,
    }
}

fn add_occurrence(
    doc: &mut Document,
    o: scip::types::Occurrence,
    strings: &Interner,
) -> Result<(), IndexError> {
    if o.symbol.starts_with("local ") {
        if let Some(r) = Range::from_scip(&o.range) {
            doc.locals.push(r.start);
            let is_def = o.symbol_roles & scip::types::SymbolRole::Definition as i32 != 0;
            doc.local_occ
                .push((r.start, strings.get(&o.symbol), is_def));
        }
        return Ok(());
    }
    let Some(at) = Range::from_scip(&o.range).map(|r| r.start) else {
        return Err(IndexError::Range {
            path: doc.path.clone(),
            range: o.range,
        });
    };
    if o.symbol_roles & scip::types::SymbolRole::Definition as i32 != 0 {
        let range = Range::from_scip(&o.enclosing_range).unwrap_or(Range { start: at, end: at });
        doc.defs.push(Def {
            symbol: strings.get(&o.symbol),
            at,
            range,
        });
    } else {
        doc.refs.push(Ref {
            symbol: strings.get(&o.symbol),
            at,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(kind: Kind) -> Info {
        Info {
            kind,
            doc: None,
            sig: None,
        }
    }

    fn encoded(bad_range: bool) -> Vec<u8> {
        use scip::types::{Document as ScipDoc, Metadata, Occurrence, SymbolInformation};
        let mut idx = scip::types::Index::new();
        idx.metadata = protobuf::MessageField::some(Metadata::new());
        for (path, name) in [("src/b.rs", "b"), ("src/a.rs", "a"), ("src/a.rs", "a2")] {
            let mut d = ScipDoc::new();
            d.relative_path = path.into();
            let sym = format!("rust-analyzer cargo pkg 0.1.0 m/{name}().");
            let mut s = SymbolInformation::new();
            s.symbol = sym.clone();
            s.documentation = vec![format!(" {name} ")];
            d.symbols.push(s);
            let mut l = SymbolInformation::new();
            l.symbol = "local 1".into();
            d.symbols.push(l);
            for (range, roles, symbol) in [
                (vec![3, 4, 5], 1, sym.clone()),
                (vec![1, 0, 2, 1], 0, sym.clone()),
                (vec![2, 1, 3], 1, "local 1".to_string()),
            ] {
                let mut o = Occurrence::new();
                o.range = if bad_range && roles == 0 {
                    vec![1]
                } else {
                    range
                };
                o.symbol_roles = roles;
                o.symbol = symbol;
                d.occurrences.push(o);
            }
            idx.documents.push(d);
        }
        idx.write_to_bytes().expect("encode")
    }

    #[test]
    fn documents_decoded_apart_are_the_whole() {
        let bytes = encoded(false);
        let (a, b) = (
            Index::from_documents(&bytes).expect("split"),
            Index::from_whole(&bytes).expect("whole"),
        );
        let docs = |ix: &Index| {
            ix.documents
                .iter()
                .map(|d| {
                    let mut info: Vec<String> =
                        d.local_info.iter().map(|x| format!("{x:?}")).collect();
                    info.sort();
                    format!(
                        "{} {:?} {:?} {:?} {:?} {info:?}",
                        d.path, d.defs, d.refs, d.locals, d.local_occ
                    )
                })
                .collect::<Vec<_>>()
        };
        let symbols = |ix: &Index| {
            let mut v: Vec<String> = ix.symbols.iter().map(|x| format!("{x:?}")).collect();
            v.sort();
            v
        };
        assert_eq!(docs(&a), docs(&b));
        assert_eq!(symbols(&a), symbols(&b));
        assert_eq!(a.documents[0].path, "src/a.rs");

        // what the whole decode fails on is left to it, for its error
        let bad = encoded(true);
        assert!(Index::from_documents(&bad).is_none());
        let err = Index::from_bytes(&bad).expect_err("bad range").to_string();
        assert_eq!(
            err,
            Index::from_whole(&bad).expect_err("bad range").to_string()
        );
        assert!(Index::from_documents(&bytes[..bytes.len() - 1]).is_none());
    }

    /// An index with metadata, two documents (symbols, a local, a definition, a reference) and
    /// an external symbol, as rust-analyzer writes them.
    fn sample() -> scip::types::Index {
        use scip::types::{Document, Occurrence, SymbolInformation};
        let mut idx = scip::types::Index::new();
        idx.metadata.mut_or_insert_default().project_root = "file:///x".into();
        for (path, name) in [("src/b.rs", "b"), ("src\\a.rs", "a")] {
            let mut d = Document::new();
            d.relative_path = path.into();
            let mut s = SymbolInformation::new();
            s.symbol = format!("rust-analyzer cargo pkg 0.1.0 {name}().");
            s.kind = ScipKind::Function.into();
            s.documentation = vec!["  doc  ".into()];
            d.symbols.push(s);
            let mut l = SymbolInformation::new();
            l.symbol = "local 1".into();
            l.kind = ScipKind::Variable.into();
            d.symbols.push(l);
            let mut def = Occurrence::new();
            def.symbol = format!("rust-analyzer cargo pkg 0.1.0 {name}().");
            def.symbol_roles = scip::types::SymbolRole::Definition as i32;
            def.range = vec![3, 3, 4];
            def.enclosing_range = vec![2, 0, 5, 1];
            let mut r = Occurrence::new();
            r.symbol = "rust-analyzer cargo std 1.0.0 x().".into();
            r.range = vec![1, 2, 3];
            let mut loc = Occurrence::new();
            loc.symbol = "local 1".into();
            loc.range = vec![4, 8, 9];
            d.occurrences = vec![r, def, loc];
            idx.documents.push(d);
        }
        let mut ext = SymbolInformation::new();
        ext.symbol = "rust-analyzer cargo std 1.0.0 x().".into();
        idx.external_symbols.push(ext);
        idx
    }

    #[test]
    fn errors_are_those_of_the_whole_parse() {
        let mut bad = sample();
        bad.documents[0].occurrences[0].range = vec![1];
        let bytes = bad.write_to_bytes().unwrap();
        let whole = |b: &[u8]| {
            scip::types::Index::parse_from_bytes(b)
                .map(|_| ())
                .map_err(|e| IndexError::from(e).to_string())
        };
        let streamed = |b: &[u8]| Index::from_bytes(b).map(|_| ()).map_err(|e| e.to_string());
        // a position error, unless the input does not decode
        assert_eq!(
            streamed(&bytes).unwrap_err(),
            "SCIP 위치 형식이 아님: src/b.rs [1]"
        );
        let mut decode_errors = 0;
        for cut in 0..bytes.len() {
            let b = &bytes[..cut];
            match whole(b) {
                Err(e) => {
                    decode_errors += 1;
                    assert_eq!(streamed(b), Err(e), "cut at {cut}");
                }
                Ok(()) => assert!(streamed(b).is_ok() || streamed(b).unwrap_err().contains("위치")),
            }
        }
        assert!(decode_errors > 0);
        let mut garbage = bytes.clone();
        garbage.extend_from_slice(&[0xff, 0xff]);
        assert_eq!(streamed(&garbage), whole(&garbage));
    }

    #[test]
    fn is_trait_method_checks_trait_owner() {
        let mut ix = Index::default();
        let tr = "rust-analyzer cargo pkg 0.1.0 m/Host#";
        let req = "rust-analyzer cargo pkg 0.1.0 m/Host#req().";
        let def = "rust-analyzer cargo pkg 0.1.0 m/Host#def().";
        let assoc = "rust-analyzer cargo pkg 0.1.0 m/Host#assoc().";
        let nested = "rust-analyzer cargo pkg 0.1.0 m/Host#def().helper().";
        let assoc_const = "rust-analyzer cargo pkg 0.1.0 m/Host#MAX.";
        let assoc_type = "rust-analyzer cargo pkg 0.1.0 m/Host#Item#";
        let ov = "rust-analyzer cargo pkg 0.1.0 m/impl#[Foo][Host]def().";
        let inh = "rust-analyzer cargo pkg 0.1.0 m/impl#[Foo]bar().";
        let ty = "rust-analyzer cargo pkg 0.1.0 m/Foo#";
        let ty_m = "rust-analyzer cargo pkg 0.1.0 m/Foo#bar().";
        for (s, k) in [
            (tr, Kind::Trait),
            (req, Kind::TraitMethod),
            (def, Kind::Method),
            (assoc, Kind::StaticMethod),
            (nested, Kind::Function),
            (assoc_const, Kind::Other),
            (assoc_type, Kind::Type),
            (ov, Kind::Method),
            (inh, Kind::Method),
            (ty, Kind::Type),
            (ty_m, Kind::Method),
        ] {
            ix.symbols.insert(s.into(), info(k));
        }

        assert!(ix.is_trait_method(req));
        assert!(ix.is_trait_method(def));
        assert!(ix.is_trait_method(assoc));
        assert!(!ix.is_trait_method(tr));
        assert!(!ix.is_trait_method(nested));
        assert!(!ix.is_trait_method(assoc_const));
        assert!(!ix.is_trait_method(assoc_type));
        assert!(!ix.is_trait_method(ov));
        assert!(!ix.is_trait_method(inh));
        assert!(!ix.is_trait_method(ty_m));
    }

    #[test]
    fn decodes_constant_and_static_kinds() {
        use scip::types::{Document as ScipDoc, SymbolInformation};
        let mut idx = scip::types::Index::new();
        let mut d = ScipDoc::new();
        d.relative_path = "src/lib.rs".into();
        for (sym, kind) in [
            ("rust-analyzer cargo pkg 0.1.0 TABLE.", ScipKind::Constant),
            (
                "rust-analyzer cargo pkg 0.1.0 HOOKS.",
                ScipKind::StaticVariable,
            ),
        ] {
            let mut s = SymbolInformation::new();
            s.symbol = sym.into();
            s.kind = kind.into();
            d.symbols.push(s);
        }
        idx.documents.push(d);
        let bytes = idx.write_to_bytes().expect("encode");
        let parsed = Index::from_bytes(&bytes).expect("decode");
        assert_eq!(
            parsed.kind("rust-analyzer cargo pkg 0.1.0 TABLE."),
            Kind::Constant
        );
        assert_eq!(
            parsed.kind("rust-analyzer cargo pkg 0.1.0 HOOKS."),
            Kind::Static
        );
    }
}
