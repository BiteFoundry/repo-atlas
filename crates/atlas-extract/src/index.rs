//! A SCIP index (`rust-analyzer scip`) reduced to what extraction uses: per file, the
//! definitions with their item ranges, the references, and the symbols' kinds and docs.
use scip::types::symbol_information::Kind as ScipKind;
use std::collections::HashMap;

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
    Other,
}

impl Kind {
    pub fn is_function(self) -> bool {
        matches!(
            self,
            Self::Function | Self::Method | Self::StaticMethod | Self::TraitMethod
        )
    }
}

#[derive(Debug, Clone)]
pub struct Def {
    pub symbol: String,
    /// where the name is written
    pub at: Pos,
    /// the whole item, doc comments and attributes included
    pub range: Range,
}

#[derive(Debug, Clone)]
pub struct Ref {
    pub symbol: String,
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
    pub local_occ: Vec<(Pos, String, bool)>,
    /// local symbols of this document (`local 12`)
    pub local_info: HashMap<String, LocalInfo>,
}

#[derive(Debug, Default)]
pub struct Index {
    /// sorted by path
    pub documents: Vec<Document>,
    pub symbols: HashMap<String, Info>,
}

#[derive(Debug, thiserror::Error)]
pub enum IndexError {
    #[error("SCIP 색인을 읽지 못함: {0}")]
    Decode(#[from] protobuf::Error),
    #[error("SCIP 위치 형식이 아님: {path} {range:?}")]
    Range { path: String, range: Vec<i32> },
}

impl Index {
    /// Reads a SCIP index one document at a time: each is converted and dropped as soon as it is
    /// read, so the whole decoded protobuf never sits in memory next to the result. The fields
    /// and checks are those of `scip::types::Index::parse_from_bytes` (metadata, documents, the
    /// external symbols and unknown fields are all decoded), so the same input gives the same
    /// index or the same error: a decoding error anywhere comes before a position error.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, IndexError> {
        let mut is = protobuf::CodedInputStream::from_bytes(bytes);
        let mut out = Index::default();
        let mut bad: Option<IndexError> = None;
        let mut unknown = protobuf::UnknownFields::new();
        while let Some(tag) = is.read_raw_tag_or_eof()? {
            match tag {
                10 => {
                    let mut metadata = protobuf::MessageField::<scip::types::Metadata>::none();
                    protobuf::rt::read_singular_message_into_field(&mut is, &mut metadata)?;
                }
                18 => {
                    let d: scip::types::Document = is.read_message()?;
                    if bad.is_none()
                        && let Err(e) = out.add(d)
                    {
                        bad = Some(e);
                    }
                }
                26 => {
                    is.read_message::<scip::types::SymbolInformation>()?;
                }
                tag => {
                    protobuf::rt::read_unknown_or_skip_group(tag, &mut is, &mut unknown)?;
                    unknown.clear();
                }
            }
        }
        is.check_eof()?;
        if let Some(e) = bad {
            return Err(e);
        }
        out.documents.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(out)
    }

    /// Adds one SCIP document. Its strings are copied, not taken: the copies of one document sit
    /// together in memory, and extraction, which looks them up many times, runs measurably faster
    /// than on the decoder's strings, which lie between its freed buffers.
    fn add(&mut self, d: scip::types::Document) -> Result<(), IndexError> {
        let path = d.relative_path.replace('\\', "/");
        let mut doc = Document {
            path,
            defs: Vec::new(),
            refs: Vec::new(),
            locals: Vec::new(),
            local_occ: Vec::new(),
            local_info: HashMap::new(),
        };
        for s in d.symbols {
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
                    .insert(s.symbol.clone(), LocalInfo { kind, sig });
                continue;
            }
            let kind = match s.kind.enum_value() {
                Ok(ScipKind::Function) => Kind::Function,
                Ok(ScipKind::Method) => Kind::Method,
                Ok(ScipKind::StaticMethod) => Kind::StaticMethod,
                Ok(ScipKind::TraitMethod) => Kind::TraitMethod,
                Ok(ScipKind::Trait) => Kind::Trait,
                Ok(ScipKind::Module) => Kind::Module,
                Ok(ScipKind::Field) => Kind::Field,
                Ok(ScipKind::Struct | ScipKind::Enum | ScipKind::Union | ScipKind::TypeAlias) => {
                    Kind::Type
                }
                Ok(ScipKind::EnumMember) => Kind::Variant,
                _ => Kind::Other,
            };
            let doc = s
                .documentation
                .first()
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty());
            self.symbols
                .insert(s.symbol.clone(), Info { kind, doc, sig });
        }
        for o in d.occurrences {
            let is_def = o.symbol_roles & scip::types::SymbolRole::Definition as i32 != 0;
            if o.symbol.starts_with("local ") {
                if let Some(r) = Range::from_scip(&o.range) {
                    doc.locals.push(r.start);
                    doc.local_occ.push((r.start, o.symbol.clone(), is_def));
                }
                continue;
            }
            let Some(at) = Range::from_scip(&o.range).map(|r| r.start) else {
                return Err(IndexError::Range {
                    path: doc.path,
                    range: o.range,
                });
            };
            if is_def {
                let range =
                    Range::from_scip(&o.enclosing_range).unwrap_or(Range { start: at, end: at });
                doc.defs.push(Def {
                    symbol: o.symbol.clone(),
                    at,
                    range,
                });
            } else {
                doc.refs.push(Ref {
                    symbol: o.symbol.clone(),
                    at,
                });
            }
        }
        doc.defs.sort_by_key(|d| (d.range.start, d.at));
        doc.refs.sort_by_key(|r| r.at);
        doc.locals.sort_unstable();
        doc.local_occ.sort();
        self.documents.push(doc);
        Ok(())
    }

    pub fn kind(&self, symbol: &str) -> Kind {
        self.symbols.get(symbol).map_or(Kind::Other, |i| i.kind)
    }

    /// Whether `symbol` is a method or associated function declared on a trait (with or without a
    /// default body). rust-analyzer marks defaulted trait methods `Kind::Method` instead of
    /// `Kind::TraitMethod`, so we check the owning `…/Trait#` symbol's kind.
    pub fn is_trait_method(&self, symbol: &str) -> bool {
        if !self.kind(symbol).is_function() {
            return false;
        }
        let Some(i) = symbol.rfind('#') else {
            return false;
        };
        let rest = &symbol[i + 1..];
        if !rest.ends_with(").") || rest[..rest.len() - 2].contains(").") {
            return false;
        }
        self.kind(&symbol[..=i]) == Kind::Trait
    }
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
    fn documents_are_read_one_by_one() {
        use protobuf::Message;
        let ix = Index::from_bytes(&sample().write_to_bytes().unwrap()).unwrap();
        let paths: Vec<&str> = ix.documents.iter().map(|d| d.path.as_str()).collect();
        assert_eq!(paths, ["src/a.rs", "src/b.rs"]);
        let a = &ix.documents[0];
        assert_eq!(a.defs.len(), 1);
        assert_eq!(a.defs[0].range.end, Pos { line: 5, col: 1 });
        assert_eq!(a.refs[0].symbol, "rust-analyzer cargo std 1.0.0 x().");
        assert_eq!(a.locals, [Pos { line: 4, col: 8 }]);
        assert_eq!(a.local_info["local 1"].kind, LocalKind::Variable);
        let info = &ix.symbols["rust-analyzer cargo pkg 0.1.0 a()."];
        assert_eq!(
            (info.kind, info.doc.as_deref()),
            (Kind::Function, Some("doc"))
        );
        assert!(!ix.symbols.contains_key("local 1"));
    }

    #[test]
    fn errors_are_those_of_the_whole_parse() {
        use protobuf::Message;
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
            ix.symbols.insert(s.to_string(), info(k));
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
}
