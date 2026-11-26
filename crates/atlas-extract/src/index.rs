//! A SCIP index (`rust-analyzer scip`) reduced to what extraction uses: per file, the
//! definitions with their item ranges, the references, and the symbols' kinds and docs.
use protobuf::Message;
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
}

#[derive(Debug, Clone)]
pub struct Document {
    pub path: String,
    pub defs: Vec<Def>,
    pub refs: Vec<Ref>,
    /// where a local symbol (a variable, a closure, a parameter) is written, sorted
    pub locals: Vec<Pos>,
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
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, IndexError> {
        let idx = scip::types::Index::parse_from_bytes(bytes)?;
        let mut out = Index::default();
        for d in &idx.documents {
            let mut doc = Document {
                path: d.relative_path.clone(),
                defs: Vec::new(),
                refs: Vec::new(),
                locals: Vec::new(),
            };
            for s in &d.symbols {
                let kind = match s.kind.enum_value() {
                    Ok(ScipKind::Function) => Kind::Function,
                    Ok(ScipKind::Method) => Kind::Method,
                    Ok(ScipKind::StaticMethod) => Kind::StaticMethod,
                    Ok(ScipKind::TraitMethod) => Kind::TraitMethod,
                    Ok(ScipKind::Trait) => Kind::Trait,
                    Ok(ScipKind::Module) => Kind::Module,
                    _ => Kind::Other,
                };
                let doc = s
                    .documentation
                    .first()
                    .map(|t| t.trim().to_string())
                    .filter(|t| !t.is_empty());
                out.symbols.insert(s.symbol.clone(), Info { kind, doc });
            }
            for o in &d.occurrences {
                if o.symbol.starts_with("local ") {
                    if let Some(r) = Range::from_scip(&o.range) {
                        doc.locals.push(r.start);
                    }
                    continue;
                }
                let bad = || IndexError::Range {
                    path: d.relative_path.clone(),
                    range: o.range.clone(),
                };
                let at = Range::from_scip(&o.range).ok_or_else(bad)?.start;
                if o.symbol_roles & scip::types::SymbolRole::Definition as i32 != 0 {
                    let range = Range::from_scip(&o.enclosing_range)
                        .unwrap_or(Range { start: at, end: at });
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
            out.documents.push(doc);
        }
        out.documents.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(out)
    }

    pub fn kind(&self, symbol: &str) -> Kind {
        self.symbols.get(symbol).map_or(Kind::Other, |i| i.kind)
    }
}
