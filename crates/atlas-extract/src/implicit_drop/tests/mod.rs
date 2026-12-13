use super::*;

mod aliases;
mod direct;
mod liveness;
mod parse;
mod unwind;
mod vec;

use crate::conditions::BuildEnv;
use crate::index::{Def as ScipDef, Document, Index, Info, Range, Ref as ScipRef};
use crate::workspace::{Package, Target, Workspace};
use atlas_common::config::Config;
use atlas_model::schema::{BaseCommit, Confidence, Repo};

fn pos_of(src: &str, needle: &str) -> Pos {
    let byte = src
        .find(needle)
        .unwrap_or_else(|| panic!("needle not found: {needle:?}"));
    let line = src[..byte].bytes().filter(|&b| b == b'\n').count() as u32;
    let line_start = src[..byte].rfind('\n').map_or(0, |i| i + 1);
    Pos {
        line,
        col: (byte - line_start) as u32,
    }
}

fn pos_of_nth(src: &str, needle: &str, nth: usize) -> Pos {
    let mut start = 0;
    for _ in 0..=nth {
        let rel = src[start..]
            .find(needle)
            .unwrap_or_else(|| panic!("needle #{nth} not found: {needle:?}"));
        start += rel + needle.len();
    }
    let byte = start - needle.len();
    let line = src[..byte].bytes().filter(|&b| b == b'\n').count() as u32;
    let line_start = src[..byte].rfind('\n').map_or(0, |i| i + 1);
    Pos {
        line,
        col: (byte - line_start) as u32,
    }
}

fn item_range(src: &str, header_needle: &str) -> Range {
    let byte = src
        .find(header_needle)
        .unwrap_or_else(|| panic!("item not found: {header_needle:?}"));
    let start = pos_of(src, header_needle);
    // Walk from `byte` until balanced `{ ... }` closes (or `;` for unit structs).
    let bytes = src.as_bytes();
    let mut i = byte;
    let mut depth = 0i32;
    let mut seen_brace = false;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => {
                depth += 1;
                seen_brace = true;
            }
            b'}' => {
                depth -= 1;
                if seen_brace && depth == 0 {
                    i += 1;
                    break;
                }
            }
            b';' if !seen_brace => {
                i += 1;
                break;
            }
            _ => {}
        }
        i += 1;
    }
    let line = src[..i].bytes().filter(|&b| b == b'\n').count() as u32;
    let line_start = src[..i].rfind('\n').map_or(0, |p| p + 1);
    Range {
        start,
        end: Pos {
            line,
            col: (i - line_start) as u32,
        },
    }
}

fn add_sym(ix: &mut Index, sym: &str, kind: Kind) {
    ix.symbols.insert(
        Sym::from(sym),
        Info {
            kind,
            doc: None,
            sig: None,
        },
    );
}

fn make_doc(path: &str, defs: Vec<ScipDef>, mut refs: Vec<ScipRef>) -> Document {
    refs.sort_by_key(|r| r.at);
    Document {
        path: path.to_string(),
        defs,
        refs,
        locals: Vec::new(),
        local_occ: Vec::new(),
        local_info: HashMap::new(),
    }
}

fn dummy_repo() -> (Repo, BaseCommit, Config) {
    (
        Repo {
            name: "demo".into(),
            badge: None,
            version: None,
            example: None,
            lang: None,
            library: None,
        },
        BaseCommit {
            sha: "0000000".into(),
            title: Some("test".into()),
            pr: None,
            merged_at: None,
        },
        Config::default(),
    )
}
