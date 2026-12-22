use crate::defs::{Def, Role};
use crate::index::Index;
use atlas_model::fx::FxHashMap;
use std::collections::HashMap;

/// Gives each function its id: the symbol's path; a path several files define in the graph gets the
/// file appended.
pub(super) fn assign_ids(ix: &Index, defs: &[Def]) -> Vec<String> {
    let mut by_path: HashMap<String, usize> = HashMap::new();
    for d in defs.iter().filter(|d| d.role == Role::Graph) {
        *by_path.entry(d.sym.path()).or_default() += 1;
    }
    let mut ids: Vec<String> = defs
        .iter()
        .map(|d| {
            let p = d.sym.path();
            if by_path.get(&p).is_some_and(|&n| n > 1) {
                format!("{p}@{}", ix.documents[d.doc].path)
            } else {
                p
            }
        })
        .collect();
    // still the same in one file (a local `struct Visitor` in two functions, two impls rust-analyzer
    // writes with the same symbol): the second and later get `#2`, `#3` in the order they are written
    let mut seen: HashMap<String, usize> = HashMap::new();
    for (i, d) in defs.iter().enumerate() {
        if d.role != Role::Graph {
            continue;
        }
        let n = seen.entry(ids[i].clone()).or_default();
        *n += 1;
        if *n > 1 {
            ids[i] = format!("{}#{n}", ids[i]);
        }
    }
    ids
}

/// Indexes (of definitions, say) by symbol.
pub(crate) type BySymbol<'a> = FxHashMap<&'a str, Vec<usize>>;

/// Definition indexes by symbol.
pub(super) fn index_by_symbol<'a>(symbols: impl Iterator<Item = &'a str>) -> BySymbol<'a> {
    let mut by_symbol = BySymbol::default();
    for (i, symbol) in symbols.enumerate() {
        by_symbol.entry(symbol).or_default().push(i);
    }
    by_symbol
}
