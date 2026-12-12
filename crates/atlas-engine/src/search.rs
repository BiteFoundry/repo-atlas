//! Search over the functions of one snapshot: BM25F over identifier parts, summaries, doc
//! comments and keywords, then a rank correction by entry-point reachability and by graph distance
//! among the top candidates (docs/BUILD-GUIDE.md 2.5).
//!
//! Terms ([`tokens`]):
//!
//! - ASCII words are split at `_` and at CamelCase boundaries (`BlockCache` → `block`, `cache`;
//!   `SSTable` → `ss`, `table`), and a word that splits also gives its whole lowercase form
//!   (`blockcache`, `wal_append`). Parts shorter than two characters and a few English stop words
//!   are dropped; a plural `s` is cut (`chapters` → `chapter`)
//! - Hangul runs lose one particle or ending (`삭제하면` → `삭제`) and become character bigrams
//!   (`디스크` → `디스`, `스크`); a run of one syllable stays as it is. So a Korean question meets a
//!   Korean summary without a dictionary
//! - other characters separate terms
//!
//! Scores are computed with + - * / only (the logarithm is [`rank::ln`]), so the native engine and
//! the WebAssembly one give the same bits, and the golden files hold them as integers (× 100).

use crate::graph::{Graph, Node};
use atlas_model::Snapshot;
use atlas_model::fx::FxHashMap;
use atlas_model::schema::Function;

mod index;
mod rank;
mod terms;
#[cfg(test)]
mod tests;

use terms::runs;
pub use terms::tokens;

/// Fields of a function, with their weights and length normalization.
const FIELDS: usize = 5; // name, keywords, summary, doc, path (id and file)
const WEIGHT: [f64; FIELDS] = [3.0, 2.0, 1.0, 0.7, 0.5];
const B: [f64; FIELDS] = [0.5, 0.5, 0.75, 0.75, 0.5];
const K1: f64 = 1.2;
/// A query word also finds the longer index terms it begins (`replay` → `replayed`), at this share.
const PREFIX: f64 = 0.5;
const PREFIX_MIN: usize = 3;
const PREFIX_MAX: usize = 64;
/// Score factor of a function no command reaches (when the snapshot has commands).
const UNREACHED: f64 = 0.75;
/// Candidates the graph correction looks at, and what a candidate gains from the best other
/// candidate one step away, or two steps away through a function that is not a hub.
const TOP: usize = 12;
const NEAR1: f64 = 0.2;
const NEAR2: f64 = 0.1;
const SHOWN: usize = 6;

#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit<'s> {
    pub function: &'s Function,
    /// the corrected score × 100, rounded
    pub score: u32,
}

/// One function's count of a term in each field.
type Posting = (u32, [u8; FIELDS]);

/// What the rank correction needs from the graph, found when the last function is indexed.
struct Graphed {
    /// graph node of each function
    nodes: Vec<Option<Node>>,
    /// function of each graph node, for the nodes that are functions of the snapshot
    of_node: Vec<Option<u32>>,
    /// graph nodes that are hubs (a two-step distance does not go through them)
    hub: Vec<bool>,
    /// whether some command reaches the function
    reached: Vec<bool>,
}

/// The terms of the functions added so far and their postings, numbered in the order they are
/// first seen, function by function.
#[derive(Default)]
#[cfg_attr(test, derive(PartialEq))]
struct Terms {
    ids: FxHashMap<Box<str>, u32>,
    /// term of each number
    terms: Vec<Box<str>>,
    /// numbers of the lowercase ASCII terms by their first three letters, for prefix matches
    prefix: FxHashMap<[u8; 3], Vec<u32>>,
    postings: Vec<Vec<Posting>>,
    lens: Vec<[u16; FIELDS]>,
    total: [f64; FIELDS],
}

/// What [`Seen::add`] makes of functions: numbers of terms, their counts, the fields' lengths.
trait Book {
    /// The number of a term, given on first sight.
    fn number(&mut self, t: &str) -> u32;
    /// One more count of term `id` in `field` of function `d`; functions come in order.
    fn count(&mut self, id: u32, d: u32, field: usize);
    /// The field lengths of the function counted last.
    fn lengths(&mut self, len: [u16; FIELDS]);
}

/// The term numbers of texts seen so far while functions are added, as ranges of `terms`.
#[derive(Default)]
struct Seen<'s> {
    /// of each file (many functions share a file)
    files: FxHashMap<&'s str, (u32, u32)>,
    /// of each id prefix, up to the id's last `::` (the functions of a module or a type share it)
    prefixes: FxHashMap<&'s str, (u32, u32)>,
    /// of each run ([`runs`]): a word comes back many times over the functions, and its terms are
    /// the same each time
    words: FxHashMap<&'s str, (u32, u32)>,
    terms: Vec<u32>,
}

/// The terms of every function of one snapshot, and what the rank correction needs from the graph.
/// Built once (at once with [`SearchIndex::new`], or a few functions at a time with
/// [`SearchIndex::build_some`]), it serves any number of queries.
pub struct SearchIndex<'s> {
    functions: Vec<&'s Function>,
    /// functions indexed so far, in snapshot order
    done: usize,
    t: Terms,
    seen: Seen<'s>,
    graphed: Option<Graphed>,
}

/// A search over a snapshot, for one query (builds a view and its index).
pub fn search<'s>(snapshot: Snapshot<'s>, query: &str) -> Vec<SearchHit<'s>> {
    crate::view::View::new(snapshot).search(query)
}
