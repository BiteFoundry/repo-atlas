use atlas_common::config::Config;
use atlas_extract::Input;
use atlas_extract::index::{Def, Index, Pos, Range, Sym};
use atlas_extract::workspace::Workspace;
use atlas_model::schema::{Atlas, BaseCommit, Repo};
use std::collections::HashMap;

/// The atlas as a packed bundle keeps it: without the end lines and the call places, which the
/// page does not use.
pub(super) fn as_packed(atlas: &Atlas) -> Atlas {
    fn strip(v: &mut serde_json::Value) {
        if let Some(record) = v.as_object_mut() {
            record.remove("endLine");
            record.remove("sites");
            record.values_mut().for_each(strip);
        } else if let Some(list) = v.as_array_mut() {
            list.iter_mut().for_each(strip);
        }
    }
    let mut v = serde_json::to_value(atlas).unwrap();
    strip(&mut v);
    Atlas::from_value(v).unwrap()
}

pub(super) fn sym(pkg: &str, desc: &str) -> Sym {
    format!("rust-analyzer cargo {pkg} 0.1.0 {desc}").into()
}

pub(super) fn pos_of(src: &str, needle: &str, nth: usize, skip: u32) -> Pos {
    let i = src
        .match_indices(needle)
        .nth(nth)
        .unwrap_or_else(|| panic!("missing {needle:?} #{nth} in:\n{src}"))
        .0;
    let line = src[..i].matches('\n').count() as u32;
    let col = (i - src[..i].rfind('\n').map_or(0, |j| j + 1)) as u32 + skip;
    Pos { line, col }
}

pub(super) fn item_range(src: &str, start_needle: &str, end_needle: &str) -> Range {
    let from = src
        .find(start_needle)
        .unwrap_or_else(|| panic!("missing start {start_needle:?}"));
    let end_rel = src[from..]
        .find(end_needle)
        .unwrap_or_else(|| panic!("missing end {end_needle:?} after {start_needle:?}"));
    let end_idx = from + end_rel + end_needle.len();
    let start_line = src[..from].matches('\n').count() as u32;
    let start_col = (from - src[..from].rfind('\n').map_or(0, |j| j + 1)) as u32;
    let end_line = src[..end_idx].matches('\n').count() as u32;
    let end_col = (end_idx - src[..end_idx].rfind('\n').map_or(0, |j| j + 1)) as u32;
    Range {
        start: Pos {
            line: start_line,
            col: start_col,
        },
        end: Pos {
            line: end_line,
            col: end_col,
        },
    }
}

pub(super) fn fn_def(
    src: &str,
    pkg: &str,
    prefix: &str,
    name: &str,
    start_marker: Option<&str>,
) -> Def {
    let needle = format!("fn {name}(");
    let fn_pos = pos_of(src, &needle, 0, 0);
    let fn_idx = src.find(&needle).unwrap_or_else(|| panic!("fn {name}"));
    let start_idx = match start_marker {
        Some(m) => src[..fn_idx]
            .rfind(m)
            .unwrap_or_else(|| panic!("marker {m:?} before {name}")),
        None => src[..fn_idx].rfind('\n').map_or(0, |i| i + 1),
    };
    let close = fn_idx + src[fn_idx..].find("}\n").expect("closing brace");
    let start_line = src[..start_idx].matches('\n').count() as u32;
    let end_line = src[..close].matches('\n').count() as u32;
    let end_col = (close - src[..close].rfind('\n').map_or(0, |j| j + 1)) as u32 + 1;
    Def {
        symbol: sym(pkg, &format!("{prefix}{name}().")),
        at: Pos {
            line: fn_pos.line,
            col: fn_pos.col + 3,
        },
        range: Range {
            start: Pos {
                line: start_line,
                col: 0,
            },
            end: Pos {
                line: end_line,
                col: end_col,
            },
        },
    }
}

pub(super) fn commit_meta(sha: &str, title: &str) -> BaseCommit {
    BaseCommit {
        sha: sha.into(),
        title: Some(title.into()),
        pr: None,
        merged_at: None,
    }
}

pub(super) fn extract_from(
    ws: &Workspace,
    index: &Index,
    files: &HashMap<&str, String>,
    sha: &str,
) -> Atlas {
    let cfg = Config::default();
    let read = |p: &str| files.get(p).cloned();
    atlas_extract::extract(&Input {
        index,
        workspace: ws,
        read: &read,
        repo: Repo {
            name: "fixture".into(),
            badge: None,
            example: None,
            version: None,
            lang: None,
            library: None,
        },
        commit: commit_meta(sha, sha),
        config: &cfg,
    })
    .0
}
