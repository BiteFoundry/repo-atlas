use crate::parse::At;
use crate::tables::{Table, Use};
use serde::{Deserialize, Serialize};

/// A function definition by what merges it across units: USR, file and the line it starts on.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct FnRef {
    pub usr: String,
    pub file: String,
    pub line: u32,
}

impl FnRef {
    pub fn of(d: &crate::parse::Def) -> Self {
        Self {
            usr: d.usr.clone(),
            file: d.file.clone(),
            line: d.start.line,
        }
    }
}

/// Where a compared string comes from.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Word {
    /// `main`'s first word: `argv[1]`, `argv[optind]`
    Argv,
    /// `main`'s word at a later place: `argv[2]`, `argv[3]` (C3-5)
    #[serde(rename = "argvat")]
    ArgvAt(u32),
    /// the name `main` runs as: `argv[0]`, or a call made with it (`basename(argv[0])`)
    Argv0,
    /// a parameter of the function (by index), what its callers pass
    Param(u32),
    /// `optarg` under a getopt `case`: the option as written (`-t`, `--color`)
    Optarg(String),
    /// a cxxopts positional value, with the program name `cxxopts::Options` gives
    Positional(Option<String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StmtKind {
    /// `return`
    Value,
    /// an expression whose value is dropped (`f(x);`, `rc = f(x);`)
    Dropped,
    /// a declaration (`int r = f(x);`)
    Let,
    /// `if`, loops, blocks
    Other,
}

/// A statement of a branch body, for picking its handler as BUILD-GUIDE 2.2 does for Rust arms.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stmt {
    pub kind: StmtKind,
    /// USRs of the repository functions it calls, in order
    pub calls: Vec<String>,
    /// it has a `return` inside
    pub returns: bool,
    /// variables it reads
    pub uses: Vec<String>,
    /// variables it declares
    pub binds: Vec<String>,
}

/// An `if` whose condition compares a word with whole strings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Branch {
    pub func: FnRef,
    pub word: Word,
    /// the strings it compares the word with (`||` gives several)
    pub literals: Vec<String>,
    /// the `if`
    pub at: At,
    /// the block holding the chain (the first `if` of an `else if` chain sits in it)
    pub block: At,
    /// where the chain's first `if` ends
    pub top_end: At,
    pub body: Vec<Stmt>,
    /// every way through the body returns or exits
    pub ends: bool,
    /// inside an `if` that checks how many words there are (`if (argc >= 1)`, `!args.empty()`)
    pub guarded: bool,
    /// for `argv[n]`: the words compared at `argv[1]` … `argv[n-1]` around it or in the same `&&`
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prefix: Vec<String>,
}

/// A call of a repository function with a word as an argument.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WordCall {
    pub func: FnRef,
    pub callee: String,
    pub arg: u32,
    pub word: Word,
    /// the word branch the call is in (its `if`)
    pub branch: Option<At>,
}

/// A loop over a table that compares an element's string with a word.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lookup {
    #[serde(default)]
    pub(super) external: bool,
    pub func: FnRef,
    pub table: String,
    pub word: Word,
    pub at: At,
    pub guarded: bool,
}

/// Where a CLI11 subcommand's path starts: the function's own `CLI::App` (with the name it is
/// given), or a parameter that gets an app or a subcommand from the callers (C3-5).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppRoot {
    Program(Option<String>),
    Param(u32),
}

/// A part of a CLI11 subcommand's path below its root.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Step {
    /// `add_subcommand("name")`
    Name(String),
    /// what a repository function returns when given this node as argument `arg`
    /// (`CLI::App *remote = add_remote(&app);`)
    Ret { callee: String, arg: u32 },
}

/// A CLI11 subcommand with a place that picks it (a `callback`, or an `if` after parsing).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cli11 {
    pub func: FnRef,
    pub root: AppRoot,
    /// the subcommand names below the root
    pub path: Vec<Step>,
    pub desc: Option<String>,
    /// a function given to `callback`
    pub handler: Option<String>,
    /// the lambda's or the `if`'s body
    pub body: Vec<Stmt>,
    pub ends: bool,
    pub at: At,
}

/// A CLI11 app or subcommand given to a repository function (`add_store_commands(app)`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppPass {
    pub func: FnRef,
    pub callee: String,
    pub arg: u32,
    pub root: AppRoot,
    pub path: Vec<Step>,
}

/// A CLI11 subcommand a function returns, below one of its parameters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppRet {
    pub func: FnRef,
    pub param: u32,
    pub path: Vec<Step>,
}

/// The repository calls of a function with word branches, for what follows a chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FnCalls {
    pub func: FnRef,
    pub calls: Vec<(At, String)>,
}

/// What one translation unit gives for the CLI.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Facts {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub branches: Vec<Branch>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calls: Vec<WordCall>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tables: Vec<Table>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uses: Vec<Use>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lookups: Vec<Lookup>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) dispatches: Vec<(FnRef, String)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cli11: Vec<Cli11>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fn_calls: Vec<FnCalls>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub app_passes: Vec<AppPass>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub app_rets: Vec<AppRet>,
}

impl Facts {
    pub(crate) fn shrink(&mut self) {
        self.branches.shrink_to_fit();
        self.calls.shrink_to_fit();
        self.tables.shrink_to_fit();
        self.uses.shrink_to_fit();
        self.lookups.shrink_to_fit();
        self.dispatches.shrink_to_fit();
        self.cli11.shrink_to_fit();
        self.fn_calls.shrink_to_fit();
        self.app_passes.shrink_to_fit();
        self.app_rets.shrink_to_fit();
    }
}

impl Facts {
    pub fn is_empty(&self) -> bool {
        self.branches.is_empty()
            && self.calls.is_empty()
            && self.tables.is_empty()
            && self.uses.is_empty()
            && self.lookups.is_empty()
            && self.dispatches.is_empty()
            && self.cli11.is_empty()
            && self.app_passes.is_empty()
            && self.app_rets.is_empty()
    }

    pub fn append(&mut self, mut o: Facts) {
        self.branches.append(&mut o.branches);
        self.calls.append(&mut o.calls);
        for t in o.tables {
            if !self.tables.iter().any(|x| x.usr == t.usr) {
                self.tables.push(t);
            }
        }
        self.uses.append(&mut o.uses);
        self.lookups.append(&mut o.lookups);
        self.dispatches.append(&mut o.dispatches);
        self.cli11.append(&mut o.cli11);
        self.fn_calls.append(&mut o.fn_calls);
        self.app_passes.append(&mut o.app_passes);
        self.app_rets.append(&mut o.app_rets);
    }
}
