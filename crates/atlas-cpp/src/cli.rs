//! CLI commands of C and C++ programs (C2-3, docs/result-cpp2/C2-3-design.md): words compared in
//! `if` chains (`strcmp(argv[1], "add") == 0`, `cmd == "init"`, `word.compare("log") == 0`), words
//! looked up in `{"name", function}` tables (`tables.rs`), the name a program runs as
//! (`argv[0]`), getopt options whose value is looked up in a table (`ninja -t browse`), CLI11
//! subcommands and the positional word of cxxopts. They become commands of the group `CLI` the way
//! clap subcommands do in Rust: the path of words is the id and the label, the function the branch
//! hands its work to is the root, the branch is the registration.
//!
//! C3-5 adds: tables in `std::map` and `std::unordered_map` looked up with `find`, `at`, `count`,
//! `contains` or `[]` (`tables.rs`), tables a macro writes, `argv[2]` and later words (their path
//! is the words compared at the places before them, around or in the same `&&`), a word variable
//! assigned after its declaration (`cmd = argv[1];`), branches that end in a call of a function
//! declared noreturn (`[[noreturn]]`, `__attribute__((noreturn))`, `_Noreturn`) or in a `throw`,
//! CLI11 subcommands defined in functions that get the app (`void add_x(CLI::App &app)`) or return
//! a subcommand, and a CLI11 or cxxopts copy kept in the repository (`vendored.rs`: its functions
//! are not repository functions here, so never a handler).
//!
//! Each worker reads the shapes in the functions it parses ([`scan()`], into [`Facts`]); [`commands`]
//! puts the translation units together against the graph's functions.

use crate::parse::At;
use atlas_model::schema::Command;
use clang::Entity;
use serde::Serialize;
use std::collections::{BTreeSet, HashMap, HashSet};

mod branches;
mod candidates;
mod comparisons;
mod emit;
mod facts;
mod scan;
mod words;

pub(crate) use candidates::commands;
pub use facts::*;
pub(crate) use scan::scan;

struct Node {
    parent: Option<usize>,
    name: Option<String>,
    desc: Option<String>,
    picks: Vec<Pick>,
    /// a top node: where its path starts
    root: Option<AppRoot>,
    /// a node a repository function returns: (its USR, the argument given the parent)
    ret: Option<(String, u32)>,
}

struct Pick {
    handler: Option<String>,
    body: Vec<Stmt>,
    ends: bool,
    at: At,
}

/// Walks one function body.
struct Scan<'a, 'tu> {
    func: FnRef,
    params: Vec<Entity<'tu>>,
    main: bool,
    file_of: &'a mut dyn FnMut(&Entity) -> Option<String>,
    out: Facts,
    locals: HashMap<Entity<'tu>, Word>,
    long_opts: HashMap<i64, String>,
    case: Option<String>,
    /// tables named in each loop around
    loops: Vec<Vec<String>>,
    branch: Option<At>,
    guarded: bool,
    /// the block the statement being walked sits in
    block: At,
    /// the unit's tables by variable ([`scan()`])
    tables: &'a mut HashMap<Entity<'tu>, Option<crate::tables::Table>>,
    row_sources: HashMap<Entity<'tu>, Entity<'tu>>,
    returned_tables: HashSet<String>,
    // cxxopts
    program: Option<String>,
    positional: Vec<String>,
    // CLI11
    nodes: Vec<Node>,
    apps: HashMap<Entity<'tu>, usize>,
    made: HashMap<At, usize>,
    /// the `argv[n]` branches around the statement being walked: (n, the string)
    argv_ctx: Vec<(u32, String)>,
}

// ---------------------------------------------------------------------------------------------
// putting the units together

/// The graph's functions, as `commands` needs them.
pub(crate) struct Graph<'a> {
    pub ids: &'a [String],
    /// per function: its key, units and target
    pub keys: Vec<FnRef>,
    pub units: Vec<&'a [usize]>,
    pub target_of: &'a [usize],
    /// per target: the targets it links (CMake)
    pub linked: &'a [BTreeSet<usize>],
    /// (index of a `main`, its executable's name)
    pub bins: &'a [(usize, String)],
    /// per function: the first sentence of its doc comment
    pub summaries: &'a dyn Fn(usize) -> Option<String>,
    /// per function: false for tests and the code only tests use (C2-2), whose comparisons
    /// are not commands
    pub graph: Vec<bool>,
}

/// The report's CLI part, named as Rust's (`adapters` in the report).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Adapters {
    /// CLI commands made
    pub subcommands: usize,
    /// branches with no handler function that end in place: `path file:line`
    pub inline_handlers: Vec<String>,
    /// one path given by different branches: the path and where each is
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub command_collisions: Vec<String>,
}

pub(crate) struct Out {
    pub commands: Vec<Command>,
    pub report: Adapters,
}

#[derive(Debug, Clone)]
struct Cand {
    words: Vec<String>,
    root: Option<usize>,
    file: String,
    line: u32,
    desc: Option<String>,
    guarded: bool,
}

/// A branch with no handler function that ends in place: (path, file, line, guarded).
type Inline = (Vec<String>, String, u32, bool);
#[cfg(test)]
mod tests {
    use super::candidates::Index;
    use super::comparisons::op_of;
    use super::*;
    use clang::{EntityKind, EntityVisitResult};

    #[test]
    fn a_shared_usr_resolves_near_its_user_else_to_the_first() {
        let key = |usr: &str, file: &str| FnRef {
            usr: usr.into(),
            file: file.into(),
            line: 1,
        };
        // targets: 0 the program, which links 2; 1 and 2 two libraries defining `run`
        let linked = [
            BTreeSet::from([0, 2]),
            BTreeSet::from([1]),
            BTreeSet::from([2]),
        ];
        let g = Graph {
            ids: &[],
            keys: vec![
                key("c:@F@run", "a/run.c"),
                key("c:@F@run", "b/run.c"),
                key("c:@F@main", "app/main.c"),
            ],
            units: vec![&[0], &[1], &[2]],
            target_of: &[1, 2, 0],
            linked: &linked,
            bins: &[],
            summaries: &|_| None,
            graph: vec![true; 3],
        };
        let ix = Index::new(&g);
        assert_eq!(ix.resolve("c:@F@run", Some(2)), Some(1));
        // a table no function names keeps the first definition
        assert_eq!(ix.resolve("c:@F@run", None), Some(0));
    }

    #[test]
    fn operators_in_and_around_macros() {
        let _guard = crate::lock();
        let clang = clang::Clang::new().unwrap();
        let index = clang::Index::new(&clang, false, false);
        let src = "#define SAME(x, y) ((x) == (y))\n#define LT(x, y) x < y\n\
                   int f(int a, int b) { return SAME(a, b) == 0 || LT(a, b) || a + 1 < b; }\n";
        // the operator is read from the file on disk, as the units' sources are
        let dir = std::env::temp_dir().join(format!("atlas-cpp-ops-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ops.c");
        std::fs::write(&path, src).unwrap();
        let tu = index.parser(&path).parse().unwrap();
        let mut ops = Vec::new();
        tu.get_entity().visit_children(|e, _| {
            if e.get_kind() == EntityKind::BinaryOperator {
                ops.push(op_of(&e));
            }
            EntityVisitResult::Recurse
        });
        let _ = std::fs::remove_dir_all(&dir);
        let some = |s: &str| Some(s.to_string());
        // Inside a macro body the operator is spelled before the left side ends: none.
        assert_eq!(
            ops,
            [
                some("||"),
                some("||"),
                some("=="),
                None,
                None,
                some("<"),
                some("+")
            ]
        );
    }
}
