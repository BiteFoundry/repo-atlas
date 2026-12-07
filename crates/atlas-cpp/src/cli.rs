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
//! Each worker reads the shapes in the functions it parses ([`scan`], into [`Facts`]); [`commands`]
//! puts the translation units together against the graph's functions.
use crate::parse::{At, Tu, is_function as is_fn, origin};
use crate::tables::{self, Table, Use};
use atlas_model::schema::Command;
use clang::{Entity, EntityKind, EvaluationResult};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};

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
    external: bool,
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
    dispatches: Vec<(FnRef, String)>,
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

// ---------------------------------------------------------------------------------------------
// the parse step

const COMPARE_FNS: [&str; 4] = ["strcmp", "strcasecmp", "_stricmp", "stricmp"];
const EXIT_FNS: [&str; 6] = ["exit", "_exit", "_Exit", "abort", "quick_exit", "errx"];

fn pos(e: &Entity) -> At {
    e.get_location()
        .map(|l| l.get_expansion_location())
        .map_or(At { line: 0, col: 0 }, |l| At {
            line: l.line,
            col: l.column,
        })
}

fn end_of(e: &Entity) -> At {
    e.get_range()
        .map(|r| r.get_end().get_expansion_location())
        .map_or(At { line: 0, col: 0 }, |l| At {
            line: l.line,
            col: l.column,
        })
}

fn start_of(e: &Entity) -> At {
    e.get_range()
        .map(|r| r.get_start().get_expansion_location())
        .map_or(pos(e), |l| At {
            line: l.line,
            col: l.column,
        })
}

/// The range of an expression written in one place (not across a macro); none for a long or
/// split range, so that reading its tokens stays cheap.
fn short_range<'tu>(e: &Entity<'tu>) -> Option<clang::source::SourceRange<'tu>> {
    const LONGEST: u32 = 2000;
    let r = e.get_range()?;
    let (a, b) = (
        r.get_start().get_file_location(),
        r.get_end().get_file_location(),
    );
    let same = match (a.file, b.file) {
        (Some(x), Some(y)) => x.get_path() == y.get_path(),
        _ => false,
    };
    (same && b.offset >= a.offset && b.offset - a.offset <= LONGEST).then_some(r)
}

/// The tokens of [`short_range`] with their offsets.
fn tokens(e: &Entity) -> Vec<(u32, String)> {
    let Some(r) = short_range(e) else {
        return Vec::new();
    };
    r.tokenize()
        .into_iter()
        .map(|t| {
            (
                t.get_range().get_start().get_file_location().offset,
                t.get_spelling(),
            )
        })
        .collect()
}

/// The binary operator's spelling: the first operator token after its left side.
fn op_of(e: &Entity) -> Option<String> {
    let kids = e.get_children();
    let lhs = kids.first()?;
    let lhs_end = lhs.get_range()?.get_end().get_file_location().offset;
    let ops = [
        "==", "!=", "&&", "||", "<", ">", "<=", ">=", "=", "+", "-", "*", "/", "%", "&", "|", "^",
        "<<", ">>",
    ];
    // Spell only the tokens after the left side: in a macro the range is lexed from its definition.
    let toks = short_range(e)?.tokenize();
    let i = toks.partition_point(|t| t.get_location().get_file_location().offset < lhs_end);
    toks[i..]
        .iter()
        .map(|t| t.get_spelling())
        .find(|s| ops.contains(&s.as_str()))
}

fn first_token(e: &Entity) -> Option<String> {
    tokens(e).into_iter().next().map(|(_, s)| s)
}

fn is_zero(e: &Entity) -> bool {
    let e = tables::strip(*e);
    e.get_kind() == EntityKind::IntegerLiteral
        && matches!(
            e.evaluate(),
            Some(EvaluationResult::SignedInteger(0) | EvaluationResult::UnsignedInteger(0))
        )
}

fn int_value(e: &Entity) -> Option<i64> {
    match e.evaluate()? {
        EvaluationResult::SignedInteger(v) => Some(v),
        EvaluationResult::UnsignedInteger(v) => i64::try_from(v).ok(),
        _ => None,
    }
}

fn called<'tu>(e: &Entity<'tu>) -> Option<Entity<'tu>> {
    (e.get_kind() == EntityKind::CallExpr)
        .then(|| e.get_reference())
        .flatten()
}

fn name_of(e: &Entity) -> String {
    e.get_name().unwrap_or_default()
}

/// A method of `ns::class` (by the names of its parents).
fn member_of(r: &Entity, ns: &str, class: &str) -> bool {
    let Some(p) = r.get_semantic_parent() else {
        return false;
    };
    p.get_name().as_deref() == Some(class)
        && p.get_semantic_parent()
            .and_then(|n| n.get_name())
            .as_deref()
            == Some(ns)
}

/// The object a member call is made on (`x` in `x.f()`, `x->f()`).
fn receiver<'tu>(call: &Entity<'tu>) -> Option<Entity<'tu>> {
    let m = call.get_children().into_iter().next()?;
    let m = tables::strip(m);
    if m.get_kind() != EntityKind::MemberRefExpr {
        return None;
    }
    m.get_children().into_iter().next()
}

/// The arguments of a call (`get_arguments`, else the children after the callee).
fn args_of<'tu>(call: &Entity<'tu>) -> Vec<Entity<'tu>> {
    call.get_arguments()
        .unwrap_or_else(|| call.get_children().into_iter().skip(1).collect())
}

/// What a value is, conversions taken off: implicit casts, a string made from a `char *`
/// (`std::string(x)`, `std::string_view{x}`), `x.c_str()`.
fn unwrap(e: Entity<'_>) -> Entity<'_> {
    let mut e = tables::strip(e);
    for _ in 0..8 {
        let Some(r) = called(&e) else { break };
        let next = match r.get_kind() {
            EntityKind::Constructor => e.get_children().into_iter().next(),
            EntityKind::Method if matches!(name_of(&r).as_str(), "c_str" | "data") => receiver(&e),
            EntityKind::ConversionFunction => {
                receiver(&e).or_else(|| e.get_children().into_iter().next())
            }
            _ => None,
        };
        match next {
            Some(n) => e = tables::strip(n),
            None => break,
        }
    }
    e
}

/// The string of a literal, conversions taken off.
fn literal(e: &Entity) -> Option<String> {
    tables::string_value(&unwrap(*e))
}

/// The other side of a whole-word comparison.
enum Other<'tu> {
    Lit(String),
    /// a member (`t->name`, `kApplets[i].name`): a table's string when in a loop over a table
    Field(Entity<'tu>),
}

/// `a` and `b` compared: the word side and the other.
fn sides<'tu>(a: Entity<'tu>, b: Entity<'tu>) -> Option<(Entity<'tu>, Other<'tu>)> {
    if let Some(s) = literal(&a) {
        return Some((b, Other::Lit(s)));
    }
    if let Some(s) = literal(&b) {
        return Some((a, Other::Lit(s)));
    }
    let field = |e: &Entity| unwrap(*e).get_kind() == EntityKind::MemberRefExpr;
    if field(&a) {
        return Some((b, Other::Field(unwrap(a))));
    }
    if field(&b) {
        return Some((a, Other::Field(unwrap(b))));
    }
    None
}

/// `strcmp(a, b)` and the like: its two arguments. `strncmp(a, "x", n)` too when it compares the
/// whole word: `n` counts the literal's NUL (`sizeof("x")`), or `rest` (the other side of the
/// `&&`) checks that the word ends at `n`; a prefix (`"--file="`, `"no-"`) is not a word.
fn compare_call<'tu>(
    e: &Entity<'tu>,
    rest: Option<Entity<'tu>>,
) -> Option<(Entity<'tu>, Entity<'tu>)> {
    let e = tables::strip(*e);
    let r = called(&e)?;
    let name = name_of(&r);
    let a = args_of(&e);
    if COMPARE_FNS.contains(&name.as_str()) {
        return (a.len() == 2).then(|| (a[0], a[1]));
    }
    let ([x, y, n], "strncmp" | "strncasecmp") = (a.as_slice(), name.as_str()) else {
        return None;
    };
    let (word, lit) = match (literal(x), literal(y)) {
        (Some(s), _) => (*y, s),
        (_, Some(s)) => (*x, s),
        _ => return None,
    };
    let n = int_value(&tables::strip(*n)).or_else(|| int_value(n))?;
    let len = i64::try_from(lit.len()).ok()?;
    let whole = n > len || (n == len && rest.is_some_and(|c| ends_at(c, word, n)));
    whole.then_some((*x, *y))
}

/// `w[n] == '\0'`, `!w[n]` or `strlen(w) == n`: the word `w` ends at `n`.
fn ends_at(check: Entity, word: Entity, n: i64) -> bool {
    let spelled = |e: &Entity| tokens(e).into_iter().map(|t| t.1).collect::<Vec<_>>();
    let is_word = |e: &Entity| spelled(e) == spelled(&word);
    let value = |e: &Entity| int_value(&tables::strip(*e));
    let char_at_n = |e: &Entity| {
        let e = tables::strip(*e);
        let k = e.get_children();
        e.get_kind() == EntityKind::ArraySubscriptExpr
            && k.len() == 2
            && is_word(&k[0])
            && value(&k[1]) == Some(n)
    };
    let strlen = |e: &Entity| {
        let e = tables::strip(*e);
        called(&e).is_some_and(|r| name_of(&r) == "strlen")
            && args_of(&e).first().is_some_and(is_word)
    };
    let c = tables::strip(check);
    match (c.get_kind(), c.get_children().as_slice()) {
        (EntityKind::UnaryOperator, [x]) => first_token(&c).as_deref() == Some("!") && char_at_n(x),
        (EntityKind::BinaryOperator, [x, y]) if op_of(&c).as_deref() == Some("==") => {
            (char_at_n(x) && value(y) == Some(0)) || (strlen(x) && value(y) == Some(n))
        }
        _ => false,
    }
}

/// A comparison of a whole string: `strcmp(w, "x") == 0`, `!strcmp(w, "x")`, `w == "x"` on
/// `std::string` or `std::string_view`, `w.compare("x") == 0`.
fn comparison<'tu>(e: Entity<'tu>, rest: Option<Entity<'tu>>) -> Option<(Entity<'tu>, Other<'tu>)> {
    let e = tables::strip(e);
    match e.get_kind() {
        EntityKind::BinaryOperator => {
            // the shape first; the operator (from the tokens) only for what fits
            let k = e.get_children();
            if k.len() != 2 {
                return None;
            }
            let call = if is_zero(&k[1]) {
                k[0]
            } else if is_zero(&k[0]) {
                k[1]
            } else {
                return None;
            };
            let found = match compare_call(&call, rest) {
                Some((a, b)) => sides(a, b),
                None => {
                    let call = tables::strip(call);
                    let r = called(&call)?;
                    if name_of(&r) != "compare" || r.get_kind() != EntityKind::Method {
                        return None;
                    }
                    let a = args_of(&call);
                    let obj = receiver(&call)?;
                    (a.len() == 1).then(|| sides(obj, a[0])).flatten()
                }
            }?;
            (op_of(&e).as_deref() == Some("==")).then_some(found)
        }
        EntityKind::UnaryOperator => {
            let inner = e.get_children().into_iter().next()?;
            let (a, b) = compare_call(&inner, rest)?;
            let found = sides(a, b)?;
            (first_token(&e).as_deref() == Some("!")).then_some(found)
        }
        EntityKind::CallExpr => {
            let r = e.get_reference()?;
            if name_of(&r) != "operator==" {
                return None;
            }
            let k: Vec<Entity> = e
                .get_children()
                .into_iter()
                .filter(|c| {
                    let callee = tables::strip(*c)
                        .get_reference()
                        .is_some_and(|f| name_of(&f) == "operator==");
                    let t = if callee { Vec::new() } else { tokens(c) };
                    !callee && !(t.len() == 1 && t[0].1 == "==")
                })
                .collect();
            (k.len() == 2).then(|| sides(k[0], k[1])).flatten()
        }
        _ => None,
    }
}

/// The comparisons in a condition, through `&&`, `||` and parentheses.
/// `rest`: the other side of the operator around `cond` (an `&&` can bound a `strncmp`).
fn comparisons<'tu>(
    cond: Entity<'tu>,
    rest: Option<Entity<'tu>>,
    out: &mut Vec<(Entity<'tu>, Other<'tu>)>,
) {
    let c = tables::strip(cond);
    if let Some(x) = comparison(c, rest) {
        out.push(x);
        return;
    }
    if c.get_kind() == EntityKind::BinaryOperator {
        let mut inner = Vec::new();
        if let [a, b] = c.get_children()[..] {
            comparisons(a, Some(b), &mut inner);
            comparisons(b, Some(a), &mut inner);
        }
        if !inner.is_empty() && matches!(op_of(&c).as_deref(), Some("&&" | "||")) {
            out.extend(inner);
        }
    }
}

/// A function declared not to return (C3-5): `__attribute__((noreturn))` shows in its type;
/// `[[noreturn]]` and `_Noreturn` are attributes of a declaration (written there, or as a macro
/// whose name says it, `NORETURN`); the C library's exits.
fn is_noreturn(r: &Entity) -> bool {
    if EXIT_FNS.contains(&name_of(r).as_str()) {
        return true;
    }
    let decls = [Some(*r), Some(r.get_canonical_entity()), r.get_definition()];
    decls.into_iter().flatten().any(|d| {
        d.get_type()
            .is_some_and(|t| t.get_display_name().contains("noreturn"))
            || d.get_children().iter().any(|c| {
                c.get_kind() == EntityKind::UnexposedAttr
                    && tokens(c)
                        .iter()
                        .any(|(_, t)| t.to_ascii_lowercase().replace('_', "").contains("noreturn"))
            })
    })
}

/// Every way through `s` returns or exits.
fn ends(s: &Entity) -> bool {
    match s.get_kind() {
        EntityKind::ReturnStmt => true,
        EntityKind::CompoundStmt => s
            .get_children()
            .iter()
            .rev()
            .find(|c| c.get_kind() != EntityKind::NullStmt)
            .is_some_and(ends),
        EntityKind::IfStmt => {
            let (_, then, other) = if_parts(s);
            match (then, other) {
                (Some(t), Some(o)) => ends(&t) && ends(&o),
                _ => false,
            }
        }
        _ => {
            let e = tables::strip(*s);
            e.get_kind() == EntityKind::ThrowExpr || called(&e).is_some_and(|r| is_noreturn(&r))
        }
    }
}

/// An `if`'s condition, body and `else` (the C++17 `if (init; cond)` form has more children).
fn if_parts<'tu>(
    s: &Entity<'tu>,
) -> (
    Option<Entity<'tu>>,
    Option<Entity<'tu>>,
    Option<Entity<'tu>>,
) {
    let k = s.get_children();
    match k.len() {
        0 | 1 => (k.first().copied(), None, None),
        2 => (Some(k[0]), Some(k[1]), None),
        3 => (Some(k[0]), Some(k[1]), Some(k[2])),
        n => (Some(k[n - 3]), Some(k[n - 2]), Some(k[n - 1])),
    }
}

/// A condition that checks how many words there are: `argc >= 1`, `!args.empty()`.
fn is_count_check(cond: &Entity, params: &[Entity]) -> bool {
    // the names first; the tokens only for a condition that reads a parameter or calls `empty`
    let mut named = false;
    cond.visit_children(|c, _| {
        let hit = match c.get_kind() {
            EntityKind::DeclRefExpr => c
                .get_reference()
                .is_some_and(|r| params.contains(&r) || r.get_name().as_deref() == Some("argc")),
            EntityKind::MemberRefExpr => {
                matches!(c.get_name().as_deref(), Some("empty" | "size"))
            }
            _ => false,
        };
        named |= hit;
        if hit {
            clang::EntityVisitResult::Break
        } else {
            clang::EntityVisitResult::Recurse
        }
    });
    if !named {
        return false;
    }
    let tokens: Vec<String> = tokens(cond).into_iter().map(|(_, s)| s).collect();
    if tokens.iter().any(|t| t == "empty" || t == "size") {
        return true;
    }
    let relational = tokens
        .iter()
        .any(|t| matches!(t.as_str(), "<" | ">" | "<=" | ">="));
    let names: Vec<String> = params.iter().filter_map(|p| p.get_name()).collect();
    relational && tokens.iter().any(|t| t == "argc" || names.contains(t))
}

/// The type of a `CLI::App &` or `CLI::App *` variable or parameter.
fn app_ref_type(t: &str) -> bool {
    let bare = t.trim_start_matches("const ").trim();
    bare.starts_with("CLI::App") && (bare.ends_with('*') || bare.ends_with('&'))
}

fn is_app_ref(e: &Entity) -> bool {
    e.get_type()
        .is_some_and(|t| app_ref_type(&t.get_display_name()))
}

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
    seen_tables: HashSet<String>,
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

/// The CLI shapes in the function `e` (a definition with a body), known by `func`.
pub(crate) fn scan(
    e: Entity,
    func: FnRef,
    file_of: &mut dyn FnMut(&Entity) -> Option<String>,
) -> Facts {
    let params = e.get_arguments().unwrap_or_default();
    let main = e.get_name().as_deref() == Some("main")
        && e.get_kind() == EntityKind::FunctionDecl
        && !e.get_semantic_parent().is_some_and(|p| {
            matches!(
                p.get_kind(),
                EntityKind::Namespace | EntityKind::ClassDecl | EntityKind::StructDecl
            )
        })
        && params.len() >= 2;
    let Some(body) = e
        .get_children()
        .into_iter()
        .find(|c| c.get_kind() == EntityKind::CompoundStmt)
    else {
        return Facts::default();
    };
    let mut s = Scan {
        func,
        params,
        main,
        file_of,
        out: Facts::default(),
        locals: HashMap::new(),
        long_opts: HashMap::new(),
        case: None,
        loops: Vec::new(),
        branch: None,
        guarded: false,
        block: start_of(&body),
        seen_tables: HashSet::new(),
        row_sources: HashMap::new(),
        returned_tables: HashSet::new(),
        program: None,
        positional: Vec::new(),
        nodes: Vec::new(),
        apps: HashMap::new(),
        made: HashMap::new(),
        argv_ctx: Vec::new(),
    };
    // a parameter that gets a CLI11 app or subcommand (`void add_x(CLI::App &app)`)
    for (i, p) in s.params.clone().into_iter().enumerate() {
        if is_app_ref(&p) {
            let n = s.nodes.len();
            s.nodes.push(Node {
                parent: None,
                name: None,
                desc: None,
                picks: Vec::new(),
                root: Some(AppRoot::Param(u32::try_from(i).unwrap_or(u32::MAX))),
                ret: None,
            });
            s.apps.insert(p, n);
        }
    }
    s.node(body);
    s.out
        .lookups
        .retain(|l| !l.external || s.returned_tables.contains(&l.table));
    s.finish_cli11();
    if !s.out.branches.is_empty() {
        let calls = s.repo_calls(body);
        s.out.fn_calls.push(FnCalls {
            func: s.func.clone(),
            calls,
        });
    }
    s.out
}

impl<'tu> Scan<'_, 'tu> {
    fn in_repo(&mut self, e: &Entity) -> bool {
        (self.file_of)(e).is_some()
    }

    /// The repository functions called under `e`, in order.
    fn repo_calls(&mut self, e: Entity<'tu>) -> Vec<(At, String)> {
        let mut found = Vec::new();
        if e.get_kind() == EntityKind::CallExpr {
            found.push(e);
        }
        e.visit_children(|c, _| {
            if c.get_kind() == EntityKind::CallExpr {
                found.push(c);
            }
            clang::EntityVisitResult::Recurse
        });
        let mut out = Vec::new();
        for c in found {
            let Some(r) = c.get_reference() else { continue };
            if !is_fn(r.get_kind()) || r.is_copy_constructor() || r.is_move_constructor() {
                continue;
            }
            let r = origin(r);
            // a function that does not return ends the branch like `exit`; it is not its work
            if !self.in_repo(&r) || is_noreturn(&r) {
                continue;
            }
            if let Some(u) = r.get_usr() {
                out.push((pos(&c), u.0));
            }
        }
        out
    }

    fn stmt_of(&mut self, s: Entity<'tu>) -> Option<Stmt> {
        let kind = match s.get_kind() {
            EntityKind::NullStmt => return None,
            EntityKind::ReturnStmt => StmtKind::Value,
            EntityKind::DeclStmt => StmtKind::Let,
            EntityKind::IfStmt
            | EntityKind::ForStmt
            | EntityKind::WhileStmt
            | EntityKind::DoStmt
            | EntityKind::ForRangeStmt
            | EntityKind::SwitchStmt
            | EntityKind::CompoundStmt
            | EntityKind::TryStmt => StmtKind::Other,
            _ => StmtKind::Dropped,
        };
        let mut calls: Vec<String> = Vec::new();
        for (_, u) in self.repo_calls(s) {
            if !calls.contains(&u) {
                calls.push(u);
            }
        }
        let mut returns = kind == StmtKind::Value;
        let mut uses = Vec::new();
        s.visit_children(|c, _| {
            match c.get_kind() {
                EntityKind::ReturnStmt => returns = true,
                EntityKind::DeclRefExpr => {
                    if let Some(n) = c.get_name()
                        && !uses.contains(&n)
                    {
                        uses.push(n);
                    }
                }
                _ => {}
            }
            clang::EntityVisitResult::Recurse
        });
        let binds = if kind == StmtKind::Let {
            s.get_children()
                .iter()
                .filter(|c| c.get_kind() == EntityKind::VarDecl)
                .filter_map(|c| c.get_name())
                .collect()
        } else {
            Vec::new()
        };
        Some(Stmt {
            kind,
            calls,
            returns,
            uses,
            binds,
        })
    }

    fn body_of(&mut self, s: Entity<'tu>) -> Vec<Stmt> {
        let list = if s.get_kind() == EntityKind::CompoundStmt {
            s.get_children()
        } else {
            vec![s]
        };
        list.into_iter().filter_map(|x| self.stmt_of(x)).collect()
    }

    fn param_index(&self, r: &Entity) -> Option<u32> {
        self.params
            .iter()
            .position(|p| p == r)
            .and_then(|i| u32::try_from(i).ok())
    }

    /// The word a value is, when it is one.
    fn word_of(&mut self, e: Entity<'tu>) -> Option<Word> {
        let e = unwrap(e);
        match e.get_kind() {
            EntityKind::DeclRefExpr => {
                let r = e.get_reference()?;
                match r.get_kind() {
                    EntityKind::ParmDecl => {
                        let i = self.param_index(&r)?;
                        (!self.main).then_some(Word::Param(i))
                    }
                    EntityKind::VarDecl => {
                        if let Some(w) = self.locals.get(&r) {
                            return Some(w.clone());
                        }
                        if r.get_name().as_deref() == Some("optarg") && !self.in_repo(&r) {
                            return self.case.clone().map(Word::Optarg);
                        }
                        None
                    }
                    _ => None,
                }
            }
            EntityKind::ArraySubscriptExpr => {
                let k = e.get_children();
                if k.len() != 2 {
                    return None;
                }
                let base = unwrap(k[0]);
                if base.get_kind() != EntityKind::DeclRefExpr {
                    return None;
                }
                let r = base.get_reference()?;
                let i = self.param_index(&r)?;
                let index = tables::strip(k[1]);
                let optind = index.get_kind() == EntityKind::DeclRefExpr
                    && index.get_name().as_deref() == Some("optind");
                let n = if index.get_kind() == EntityKind::IntegerLiteral {
                    int_value(&index)
                } else {
                    None
                };
                // `argv[i]` in a loop over the words (`for (int i = 1; i < argc; i++)`)
                let counter = index.get_kind() == EntityKind::DeclRefExpr
                    && !self.loops.is_empty()
                    && index
                        .get_reference()
                        .is_some_and(|v| v.get_kind() == EntityKind::VarDecl);
                if self.main {
                    if i != 1 {
                        return None;
                    }
                    return match (n, optind || counter) {
                        (Some(0), _) => Some(Word::Argv0),
                        (Some(1), _) | (_, true) => Some(Word::Argv),
                        (Some(k), _) if (2..=8).contains(&k) => {
                            Some(Word::ArgvAt(u32::try_from(k).unwrap_or(u32::MAX)))
                        }
                        _ => None,
                    };
                }
                (n.is_some() || optind).then_some(Word::Param(i))
            }
            EntityKind::CallExpr => {
                let r = e.get_reference()?;
                let n = name_of(&r);
                if n == "operator[]" {
                    let k = e.get_children();
                    let base = unwrap(*k.first()?);
                    let index = tables::strip(*k.last()?);
                    if base.get_kind() != EntityKind::DeclRefExpr
                        || index.get_kind() != EntityKind::IntegerLiteral
                    {
                        return None;
                    }
                    let i = self.param_index(&base.get_reference()?)?;
                    return (!self.main).then_some(Word::Param(i));
                }
                if n == "as" && member_of(&r, "cxxopts", "OptionValue") {
                    let sub = tables::strip(receiver(&e)?);
                    let s = called(&sub)?;
                    if name_of(&s) != "operator[]" {
                        return None;
                    }
                    let key = sub.get_children().last().and_then(literal)?;
                    return self
                        .positional
                        .contains(&key)
                        .then(|| Word::Positional(self.program.clone()));
                }
                None
            }
            _ => None,
        }
    }

    /// A local made from a word, or from a call given `argv[0]` (`cli_base_name(argv[0])`).
    fn local_word(&mut self, init: Entity<'tu>) -> Option<Word> {
        if let Some(w) = self.word_of(init) {
            return Some(w);
        }
        let e = unwrap(init);
        if e.get_kind() == EntityKind::CallExpr {
            for a in args_of(&e) {
                if self.word_of(a) == Some(Word::Argv0) {
                    return Some(Word::Argv0);
                }
            }
        }
        None
    }

    fn node(&mut self, e: Entity<'tu>) {
        match e.get_kind() {
            EntityKind::CompoundStmt => {
                let saved = self.block;
                self.block = start_of(&e);
                for c in e.get_children() {
                    self.node(c);
                }
                self.block = saved;
            }
            EntityKind::IfStmt => self.if_stmt(e, None),
            EntityKind::SwitchStmt => {
                let saved = self.case.take();
                for c in e.get_children() {
                    self.node(c);
                }
                self.case = saved;
            }
            EntityKind::CaseStmt => {
                let k = e.get_children();
                self.case = k.first().and_then(|v| self.case_option(v));
                for c in k.into_iter().skip(1) {
                    self.node(c);
                }
            }
            EntityKind::DefaultStmt => {
                self.case = None;
                for c in e.get_children() {
                    self.node(c);
                }
            }
            EntityKind::ForStmt
            | EntityKind::WhileStmt
            | EntityKind::DoStmt
            | EntityKind::ForRangeStmt => {
                self.loops.push(Vec::new());
                for c in e.get_children() {
                    self.node(c);
                }
                self.loops.pop();
            }
            EntityKind::VarDecl => self.var(e),
            EntityKind::DeclRefExpr => self.reference(e),
            EntityKind::ReturnStmt => {
                if let Some(src) = e.get_children().first().and_then(|x| self.row_source(*x))
                    && src.get_kind() == EntityKind::VarDecl
                    && let Some(usr) = src.get_canonical_entity().get_usr()
                {
                    self.returned_tables.insert(usr.0);
                }
                self.app_return(e);
                for c in e.get_children() {
                    self.node(c);
                }
            }
            EntityKind::BinaryOperator => {
                let k = e.get_children();
                if k.len() == 2 {
                    self.assignment(k[0], k[1], &e);
                }
                for c in k {
                    self.node(c);
                }
            }
            EntityKind::CallExpr => {
                self.call(e);
                for c in e.get_children() {
                    self.node(c);
                }
            }
            _ => {
                for c in e.get_children() {
                    self.node(c);
                }
            }
        }
    }

    /// `case 't':` as the option `-t`; a number as the long option with that value.
    fn case_option(&self, v: &Entity) -> Option<String> {
        let n = int_value(&tables::strip(*v)).or_else(|| int_value(v))?;
        if (33..=126).contains(&n) {
            return Some(format!("-{}", n as u8 as char));
        }
        self.long_opts.get(&n).map(|l| format!("--{l}"))
    }

    fn var(&mut self, e: Entity<'tu>) {
        let ty = e
            .get_type()
            .map(|t| t.get_display_name())
            .unwrap_or_default();
        let init = e.get_children().into_iter().rfind(|c| {
            c.get_kind() != EntityKind::TypeRef && c.get_kind() != EntityKind::NamespaceRef
        });
        if let Some(src) = init.and_then(|i| self.row_source(i)) {
            self.row_sources.insert(e, src);
        }
        let bare = ty.trim_start_matches("const ").trim();
        if bare == "CLI::App" {
            let mut strings = Vec::new();
            e.visit_children(|c, _| {
                if let Some(s) = tables::string_value(&c) {
                    strings.push(s);
                }
                clang::EntityVisitResult::Recurse
            });
            self.apps.insert(e, self.nodes.len());
            self.nodes.push(Node {
                parent: None,
                name: strings.get(1).cloned(),
                desc: strings.first().cloned(),
                picks: Vec::new(),
                root: Some(AppRoot::Program(strings.get(1).cloned())),
                ret: None,
            });
        } else if bare == "cxxopts::Options" {
            let mut first = None;
            e.visit_children(|c, _| {
                if first.is_none() {
                    first = tables::string_value(&c);
                }
                clang::EntityVisitResult::Recurse
            });
            self.program = first;
        } else if app_ref_type(bare) {
            if let Some(i) = init
                && let Some(n) = self.app_node(i)
            {
                self.apps.insert(e, n);
            }
        } else if let Some(i) = init
            && let Some(w) = self.local_word(i)
        {
            self.locals.insert(e, w);
        }
        for c in e.get_children() {
            self.node(c);
        }
    }

    fn reference(&mut self, e: Entity<'tu>) {
        let Some(r) = e.get_reference() else { return };
        if r.get_kind() != EntityKind::VarDecl {
            return;
        }
        // An arithmetic or enum variable is neither a table nor a record array.
        if r.get_type().is_some_and(|t| {
            use clang::TypeKind::{Double, Enum, Float, LongDouble};
            let t = t.get_canonical_type();
            t.is_integer() || matches!(t.get_kind(), Float | Double | LongDouble | Enum)
        }) {
            return;
        }
        let Some(usr) = r.get_canonical_entity().get_usr().map(|u| u.0) else {
            return;
        };
        if !self.seen_tables.contains(&usr) {
            self.seen_tables.insert(usr.clone());
            if let Some(t) = tables::table_of(r, &mut *self.file_of) {
                self.out.tables.push(t);
            }
        }
        if !self.out.tables.iter().any(|t| t.usr == usr)
            && !(tables::record_array(r) && r.get_definition().is_none() && self.in_repo(&r))
        {
            return;
        }
        let iterates = !self.loops.is_empty();
        if let Some(l) = self.loops.last_mut()
            && !l.contains(&usr)
        {
            l.push(usr.clone());
        }
        let u = Use {
            table: usr,
            func: self.func.clone(),
            iterates,
        };
        if !self.out.uses.contains(&u) {
            self.out.uses.push(u);
        }
    }

    /// Peel address-taking, subscripts and pointer offsets to find the array or parameter.
    fn base(mut e: Entity<'tu>) -> Option<Entity<'tu>> {
        loop {
            e = tables::strip(e);
            match e.get_kind() {
                EntityKind::UnaryOperator | EntityKind::ArraySubscriptExpr => (),
                EntityKind::BinaryOperator if matches!(op_of(&e).as_deref(), Some("+" | "-")) => (),
                _ => return e.get_reference(),
            }
            e = *e.get_children().first()?;
        }
    }

    fn row_source(&self, e: Entity<'tu>) -> Option<Entity<'tu>> {
        let r = Self::base(e)?;
        self.row_sources
            .get(&r)
            .copied()
            .or_else(|| (is_fn(r.get_kind()) || tables::record_array(r)).then_some(r))
    }

    /// A handler invoked on the result of a lookup with the command arguments.
    fn dispatch_lookup(&self, call: Entity<'tu>) -> Option<String> {
        use clang::TypeKind::{CharS, CharU, Int};
        let args = args_of(&call);
        let [count, words, ..] = args.as_slice() else {
            return None;
        };
        let param_type = |e| {
            Self::base(e)
                .filter(|r| r.get_kind() == EntityKind::ParmDecl)?
                .get_type()
                .map(|t| t.get_canonical_type())
        };
        let words = param_type(*words)?;
        let word = words
            .get_pointee_type()
            .or_else(|| words.get_element_type())?;
        if param_type(*count)?.get_kind() != Int
            || !matches!(word.get_pointee_type()?.get_kind(), CharS | CharU)
        {
            return None;
        }
        self.row_source(receiver(&call)?)?.get_usr().map(|u| u.0)
    }

    fn call(&mut self, e: Entity<'tu>) {
        let Some(r) = e.get_reference() else { return };
        if r.get_kind() == EntityKind::FieldDecl {
            if let Some(lookup) = self.dispatch_lookup(e) {
                self.out.dispatches.push((self.func.clone(), lookup));
            }
            return;
        }
        let n = name_of(&r);
        if matches!(n.as_str(), "getopt_long" | "getopt_long_only") {
            self.long_options(&e);
            return;
        }
        if member_of(&r, "CLI", "App") {
            match n.as_str() {
                "add_subcommand" => {
                    self.app_node(e);
                }
                "callback" => self.callback(e),
                _ => {}
            }
            return;
        }
        if n == "operator=" {
            let k = e.get_children();
            if let (Some(a), Some(b)) = (k.first(), k.last())
                && k.len() >= 2
            {
                self.assignment(*a, *b, &e);
            }
        }
        if matches!(
            n.as_str(),
            "find" | "at" | "count" | "contains" | "operator[]"
        ) {
            self.map_lookup(e, &n);
        }
        if n == "parse_positional" && member_of(&r, "cxxopts", "Options") {
            e.visit_children(|c, _| {
                if let Some(s) = tables::string_value(&c) {
                    self.positional.push(s);
                }
                clang::EntityVisitResult::Recurse
            });
            return;
        }
        if !is_fn(r.get_kind()) {
            return;
        }
        let r = origin(r);
        if !self.in_repo(&r) {
            return;
        }
        let Some(callee) = r.get_usr().map(|u| u.0) else {
            return;
        };
        for (i, a) in args_of(&e).into_iter().enumerate() {
            if let Some(n) = self.app_node(a)
                && let Some((root, path)) = self.chain(n)
            {
                let p = AppPass {
                    func: self.func.clone(),
                    callee: callee.clone(),
                    arg: u32::try_from(i).unwrap_or(u32::MAX),
                    root,
                    path,
                };
                if !self.out.app_passes.contains(&p) {
                    self.out.app_passes.push(p);
                }
                continue;
            }
            if let Some(w) = self.word_of(a) {
                self.out.calls.push(WordCall {
                    func: self.func.clone(),
                    callee: callee.clone(),
                    arg: u32::try_from(i).unwrap_or(u32::MAX),
                    word: w,
                    branch: self.branch,
                });
            }
        }
    }

    /// `struct option` values to long names, from getopt_long's fourth argument.
    fn long_options(&mut self, call: &Entity<'tu>) {
        let Some(a) = args_of(call).get(3).copied() else {
            return;
        };
        let a = tables::strip(a);
        let Some(var) = a.get_reference() else { return };
        let def = var.get_definition().unwrap_or(var);
        let Some(init) = def
            .get_children()
            .into_iter()
            .find(|c| c.get_kind() == EntityKind::InitListExpr)
        else {
            return;
        };
        for el in init.get_children() {
            let k = el.get_children();
            if k.len() < 4 {
                continue;
            }
            let (Some(name), Some(v)) = (literal(&k[0]), int_value(&tables::strip(k[3]))) else {
                continue;
            };
            self.long_opts.entry(v).or_insert(name);
        }
    }

    /// The CLI11 subcommand an expression names: an app variable, a `CLI::App *` variable, an
    /// `add_subcommand` call (made into a node the first time).
    fn app_node(&mut self, e: Entity<'tu>) -> Option<usize> {
        let mut e = tables::strip(e);
        for _ in 0..4 {
            if e.get_kind() == EntityKind::UnaryOperator {
                e = tables::strip(e.get_children().into_iter().next()?);
            }
        }
        match e.get_kind() {
            EntityKind::DeclRefExpr => self.apps.get(&e.get_reference()?).copied(),
            EntityKind::CallExpr => {
                let r = e.get_reference()?;
                if !member_of(&r, "CLI", "App") {
                    return self.app_from_call(e, r);
                }
                match name_of(&r).as_str() {
                    "add_subcommand" => {
                        let at = pos(&e);
                        if let Some(&n) = self.made.get(&at) {
                            return Some(n);
                        }
                        let parent = self.app_node(receiver(&e)?)?;
                        let a = args_of(&e);
                        let name = a.first().and_then(literal);
                        let desc = a.get(1).and_then(literal);
                        let n = self.nodes.len();
                        self.nodes.push(Node {
                            parent: Some(parent),
                            name,
                            desc,
                            picks: Vec::new(),
                            root: None,
                            ret: None,
                        });
                        self.made.insert(at, n);
                        Some(n)
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// A repository function that returns a subcommand of the app it is given
    /// (`CLI::App *add_remote(CLI::App *app)`): a node below the one given, whose path is what
    /// that function returns.
    fn app_from_call(&mut self, e: Entity<'tu>, r: Entity<'tu>) -> Option<usize> {
        let at = pos(&e);
        if let Some(&n) = self.made.get(&at) {
            return Some(n);
        }
        let returns_app = r
            .get_result_type()
            .is_some_and(|t| app_ref_type(&t.get_display_name()));
        if !returns_app || !is_fn(r.get_kind()) {
            return None;
        }
        let r = origin(r);
        if !self.in_repo(&r) {
            return None;
        }
        let usr = r.get_usr()?.0;
        let (i, parent) = args_of(&e)
            .into_iter()
            .enumerate()
            .find_map(|(i, a)| self.app_node(a).map(|n| (i, n)))?;
        let n = self.nodes.len();
        self.nodes.push(Node {
            parent: Some(parent),
            name: None,
            desc: None,
            picks: Vec::new(),
            root: None,
            ret: Some((usr, u32::try_from(i).unwrap_or(u32::MAX))),
        });
        self.made.insert(at, n);
        Some(n)
    }

    /// A node's root and its path below it.
    fn chain(&self, n: usize) -> Option<(AppRoot, Vec<Step>)> {
        let mut path = Vec::new();
        let mut at = Some(n);
        for _ in 0..64 {
            let x = &self.nodes[at?];
            if let Some(r) = &x.root {
                path.reverse();
                return Some((r.clone(), path));
            }
            match &x.ret {
                Some((callee, arg)) => path.push(Step::Ret {
                    callee: callee.clone(),
                    arg: *arg,
                }),
                None => path.push(Step::Name(x.name.clone().unwrap_or_default())),
            }
            at = x.parent;
        }
        None
    }

    /// `return sub;` of a subcommand below a parameter.
    fn app_return(&mut self, e: Entity<'tu>) {
        if !self
            .nodes
            .iter()
            .any(|n| matches!(n.root, Some(AppRoot::Param(_))))
        {
            return;
        }
        let Some(v) = e.get_children().into_iter().next() else {
            return;
        };
        let Some(n) = self.app_node(v) else { return };
        if let Some((AppRoot::Param(param), path)) = self.chain(n) {
            let r = AppRet {
                func: self.func.clone(),
                param,
                path,
            };
            if !self.out.app_rets.contains(&r) {
                self.out.app_rets.push(r);
            }
        }
    }

    /// `w = argv[1];` (C) or `w = argv[1]` on a `std::string` (`operator=`): a local variable
    /// declared before gets a word.
    fn assignment(&mut self, lhs: Entity<'tu>, rhs: Entity<'tu>, at: &Entity<'tu>) {
        let l = tables::strip(lhs);
        if l.get_kind() != EntityKind::DeclRefExpr {
            return;
        }
        let Some(var) = l.get_reference() else { return };
        if var.get_kind() != EntityKind::VarDecl
            || !var
                .get_semantic_parent()
                .is_some_and(|p| is_fn(p.get_kind()))
        {
            return;
        }
        if at.get_kind() == EntityKind::CallExpr || op_of(at).as_deref() == Some("=") {
            if let Some(src) = self.row_source(rhs) {
                self.row_sources.insert(var, src);
            } else {
                self.row_sources.remove(&var);
            }
            if let Some(w) = self.local_word(rhs) {
                self.locals.insert(var, w);
            }
        }
    }

    /// `t.find(w)`, `t.at(w)`, `t.count(w)`, `t.contains(w)`, `t[w]` on a table variable
    /// (`std::map` of functions): the word looked up in the table.
    fn map_lookup(&mut self, e: Entity<'tu>, n: &str) {
        let k = e.get_children();
        let (obj, key) = if n == "operator[]" {
            match (k.first(), k.last()) {
                (Some(a), Some(b)) if k.len() >= 3 => (Some(*a), Some(*b)),
                _ => (None, None),
            }
        } else {
            (receiver(&e), args_of(&e).into_iter().next())
        };
        let (Some(obj), Some(key)) = (obj, key) else {
            return;
        };
        let obj = unwrap(obj);
        if obj.get_kind() != EntityKind::DeclRefExpr {
            return;
        }
        let Some(usr) = obj
            .get_reference()
            .filter(|r| r.get_kind() == EntityKind::VarDecl)
            .and_then(|r| r.get_usr())
            .map(|u| u.0)
        else {
            return;
        };
        self.reference(obj);
        if !self.out.tables.iter().any(|t| t.usr == usr) {
            return;
        }
        let Some(w) = self.word_of(key) else { return };
        let l = Lookup {
            external: false,
            func: self.func.clone(),
            table: usr,
            word: w,
            at: pos(&e),
            guarded: self.guarded,
        };
        if !self.out.lookups.contains(&l) {
            self.out.lookups.push(l);
        }
    }

    fn callback(&mut self, e: Entity<'tu>) {
        let Some(n) = receiver(&e).and_then(|r| self.app_node(r)) else {
            return;
        };
        let Some(arg) = args_of(&e).into_iter().next() else {
            return;
        };
        let mut lambda = None;
        let mut func = None;
        arg.visit_children(|c, _| match c.get_kind() {
            EntityKind::LambdaExpr => {
                lambda = Some(c);
                clang::EntityVisitResult::Break
            }
            EntityKind::DeclRefExpr => {
                if let Some(r) = c.get_reference()
                    && is_fn(r.get_kind())
                {
                    func = r.get_usr().map(|u| u.0);
                    return clang::EntityVisitResult::Break;
                }
                clang::EntityVisitResult::Recurse
            }
            _ => clang::EntityVisitResult::Recurse,
        });
        let body = lambda
            .and_then(|l| {
                l.get_children()
                    .into_iter()
                    .find(|c| c.get_kind() == EntityKind::CompoundStmt)
            })
            .map(|b| self.body_of(b))
            .unwrap_or_default();
        self.nodes[n].picks.push(Pick {
            handler: func,
            body,
            ends: true,
            at: pos(&e),
        });
    }

    /// An `if` after parsing that asks whether a subcommand ran: `*sub`, `sub->parsed()`,
    /// `app.got_subcommand("name")`.
    fn cli11_pick(&mut self, cond: Entity<'tu>) -> Option<usize> {
        let c = tables::strip(cond);
        let r = called(&c)?;
        if !member_of(&r, "CLI", "App") {
            return None;
        }
        match name_of(&r).as_str() {
            "operator bool" => {
                let inner = receiver(&c).or_else(|| c.get_children().into_iter().next())?;
                self.app_node(inner)
            }
            "parsed" => self.app_node(receiver(&c)?),
            "got_subcommand" => {
                let parent = self.app_node(receiver(&c)?)?;
                let name = args_of(&c).first().and_then(literal)?;
                self.nodes
                    .iter()
                    .position(|x| x.parent == Some(parent) && x.name.as_deref() == Some(&name))
            }
            _ => None,
        }
    }

    fn finish_cli11(&mut self) {
        let has_children: HashSet<usize> = self.nodes.iter().filter_map(|n| n.parent).collect();
        for (i, n) in self.nodes.iter().enumerate() {
            if has_children.contains(&i) || n.root.is_some() || n.picks.is_empty() {
                continue;
            }
            let Some((root, path)) = self.chain(i) else {
                continue;
            };
            for p in &n.picks {
                self.out.cli11.push(Cli11 {
                    func: self.func.clone(),
                    root: root.clone(),
                    path: path.clone(),
                    desc: n.desc.clone(),
                    handler: p.handler.clone(),
                    body: p.body.clone(),
                    ends: p.ends,
                    at: p.at,
                });
            }
        }
    }

    /// An `if`: a word branch when its condition compares a word with strings, a lookup when it
    /// compares a word with a table's string in a loop over the table.
    fn if_stmt(&mut self, e: Entity<'tu>, top: Option<(At, At)>) {
        let (cond, then, other) = if_parts(&e);
        let Some(cond) = cond else { return };
        let (block, top_end) = top.unwrap_or((self.block, end_of(&e)));
        let mut found = Vec::new();
        self.node(cond);
        comparisons(cond, None, &mut found);
        let mut word: Option<Word> = None;
        let mut literals = Vec::new();
        // `main`'s words by place, for `argv[2]` and later: (place, string)
        let mut places: Vec<(u32, String)> = Vec::new();
        for (side, other) in found {
            let Some(w) = self.word_of(side) else {
                continue;
            };
            match other {
                Other::Lit(s) => {
                    if let Some(k) = argv_place(&w) {
                        places.push((k, s.clone()));
                    }
                    let later = match (&word, argv_place(&w)) {
                        (Some(x), Some(k)) => argv_place(x).is_some_and(|j| k > j),
                        _ => false,
                    };
                    if later {
                        word = Some(w);
                        literals.clear();
                        literals.push(s);
                    } else if word.as_ref().is_none_or(|x| *x == w) {
                        word = Some(w);
                        if !literals.contains(&s) {
                            literals.push(s);
                        }
                    }
                }
                Other::Field(field) => {
                    let source = field
                        .get_children()
                        .first()
                        .and_then(|obj| self.row_source(*obj))
                        .and_then(|r| r.get_canonical_entity().get_usr());
                    if let Some(t) = self.loops.iter().rev().find(|l| !l.is_empty()) {
                        for table in t.clone() {
                            let external = !self.out.tables.iter().any(|t| t.usr == table);
                            if external && source.as_ref().is_none_or(|u| u.0 != table) {
                                continue;
                            }
                            // with `main`'s own word, another unit's table is looked up in place
                            let l = Lookup {
                                external: external && argv_place(&w).is_none(),
                                func: self.func.clone(),
                                table,
                                word: w.clone(),
                                at: pos(&e),
                                guarded: self.guarded,
                            };
                            if !self.out.lookups.contains(&l) {
                                self.out.lookups.push(l);
                            }
                        }
                    }
                }
            }
        }
        // the words before an `argv[n]`: compared in this condition or around it
        let place = word.as_ref().and_then(argv_place);
        let mut prefix = Vec::new();
        if let Some(n) = place {
            for k in 1..n {
                let here = places.iter().find(|(j, _)| *j == k).map(|x| x.1.clone());
                let around = self
                    .argv_ctx
                    .iter()
                    .rev()
                    .find(|(j, _)| *j == k)
                    .map(|x| x.1.clone());
                match here.or(around) {
                    Some(s) => prefix.push(s),
                    None => {
                        prefix.clear();
                        break;
                    }
                }
            }
        }
        let pick = self.cli11_pick(cond);
        let saved = (self.branch, self.guarded);
        let ctx_len = self.argv_ctx.len();
        if let Some(then) = then {
            if let Some(w) = word.clone() {
                let body = self.body_of(then);
                if let (Some(n), [one]) = (place, literals.as_slice()) {
                    for (k, s) in prefix.iter().enumerate() {
                        self.argv_ctx
                            .push((u32::try_from(k).unwrap_or(0) + 1, s.clone()));
                    }
                    self.argv_ctx.push((n, one.clone()));
                }
                self.out.branches.push(Branch {
                    func: self.func.clone(),
                    word: w,
                    literals,
                    at: pos(&e),
                    block,
                    top_end,
                    body,
                    ends: ends(&then),
                    guarded: self.guarded,
                    prefix,
                });
                self.branch = Some(pos(&e));
            } else if let Some(n) = pick {
                let body = self.body_of(then);
                self.nodes[n].picks.push(Pick {
                    handler: None,
                    body,
                    ends: ends(&then),
                    at: pos(&e),
                });
            } else if other.is_none() && is_count_check(&cond, &self.params) {
                self.guarded = true;
            }
            self.node(then);
        }
        self.argv_ctx.truncate(ctx_len);
        (self.branch, self.guarded) = saved;
        if let Some(o) = other {
            if o.get_kind() == EntityKind::IfStmt && word.is_some() {
                self.if_stmt(o, Some((block, top_end)));
            } else {
                self.node(o);
            }
        }
    }
}

/// The place of a word of `main`: 1 for `argv[1]`, `n` for `argv[n]`.
fn argv_place(w: &Word) -> Option<u32> {
    match w {
        Word::Argv => Some(1),
        Word::ArgvAt(n) => Some(*n),
        _ => None,
    }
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
    pub summaries: Vec<Option<String>>,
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

/// A path of words leading to a word site.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct Path {
    words: Vec<String>,
    /// an option's value (`ninja -t`): only a table makes commands below it
    option: bool,
    /// the word of `main` itself (one string is enough to make a command)
    direct: bool,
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

const PATH_WORDS: usize = 8;
const PATHS_MAX: usize = 64;
const ROUNDS: usize = 16;

/// A branch's chain: the function, the block, and the word compared.
type ChainKey = (usize, At, Word);
/// A branch with no handler function that ends in place: (path, file, line, guarded).
type Inline = (Vec<String>, String, u32, bool);

/// The graph's functions by key and by USR.
struct Index<'a> {
    g: &'a Graph<'a>,
    by_key: HashMap<&'a FnRef, Vec<usize>>,
    by_usr: HashMap<&'a str, Vec<usize>>,
}

impl<'a> Index<'a> {
    fn new(g: &'a Graph<'a>) -> Self {
        let mut by_key: HashMap<&FnRef, Vec<usize>> = HashMap::new();
        let mut by_usr: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, k) in g.keys.iter().enumerate() {
            by_key.entry(k).or_default().push(i);
            by_usr.entry(k.usr.as_str()).or_default().push(i);
        }
        Self { g, by_key, by_usr }
    }

    /// The function with this key in `unit`, if it is in the graph.
    fn function(&self, f: &FnRef, unit: usize) -> Option<usize> {
        let list = self.by_key.get(f)?;
        let picked = match list.as_slice() {
            [one] => *one,
            many => many
                .iter()
                .copied()
                .find(|&i| self.g.units.get(i).is_some_and(|u| u.contains(&unit)))
                .unwrap_or(many[0]),
        };
        self.g.graph[picked].then_some(picked)
    }

    /// The definition of a USR nearest a function (`crate::pick_definition`), else the first.
    fn resolve(&self, usr: &str, near: Option<usize>) -> Option<usize> {
        let g = self.g;
        let list = self.by_usr.get(usr)?;
        let Some(near) = near else {
            return list.first().copied();
        };
        let near = crate::Near {
            file: Some(&g.keys[near].file),
            unit: None,
            target: Some(g.target_of[near]),
        };
        let (file, owners) = (|i: usize| g.keys[i].file.as_str(), |i| vec![g.target_of[i]]);
        crate::pick_definition(list, &near, g.linked, file, |_| &[], owners)
    }

    /// The executable's name for function `f`: its own `main`'s, the only one in its target or
    /// its file, or the only one there is.
    fn bin_of(&self, f: usize) -> Option<String> {
        let g = self.g;
        if let Some((_, l)) = g.bins.iter().find(|(m, _)| *m == f) {
            return Some(l.clone());
        }
        let same: Vec<&(usize, String)> = g
            .bins
            .iter()
            .filter(|(m, _)| g.target_of[*m] == g.target_of[f])
            .collect();
        if let [one] = same.as_slice() {
            return Some(one.1.clone());
        }
        if let Some((_, l)) = g
            .bins
            .iter()
            .find(|(m, _)| g.keys[*m].file == g.keys[f].file)
        {
            return Some(l.clone());
        }
        match g.bins {
            [one] => Some(one.1.clone()),
            _ => None,
        }
    }

    /// The handler of a body, by the graph's functions.
    fn handler_of(&self, body: &[Stmt], near: usize) -> Option<usize> {
        let fns: Vec<Option<usize>> = body
            .iter()
            .map(|s| s.calls.iter().find_map(|u| self.resolve(u, Some(near))))
            .collect();
        pick_handler(body, &fns)
    }
}

/// The units' CLI facts once each (a function in a header is seen by every unit that includes
/// it), with the graph function each is in.
struct Seen<'a> {
    branches: Vec<(&'a Branch, usize)>,
    calls: Vec<(&'a WordCall, usize)>,
    lookups: Vec<(&'a Lookup, usize, usize)>,
    cli11: Vec<(&'a Cli11, usize)>,
    fn_calls: HashMap<usize, &'a FnCalls>,
    dispatched_by: HashMap<usize, BTreeSet<String>>,
}

impl<'a> Seen<'a> {
    fn gather(tus: &'a [Tu], ix: &Index) -> Self {
        let mut branches: Vec<(&Branch, usize)> = Vec::new();
        let mut calls: Vec<(&WordCall, usize)> = Vec::new();
        let mut lookups: Vec<(&Lookup, usize, usize)> = Vec::new();
        let mut cli11: Vec<(&Cli11, usize)> = Vec::new();
        let mut fn_calls: HashMap<usize, &FnCalls> = HashMap::new();
        let mut seen_b = HashSet::new();
        let mut seen_c = HashSet::new();
        let mut seen_l = HashSet::new();
        let mut seen_x = HashSet::new();
        for (ui, tu) in tus.iter().enumerate() {
            let f = &tu.cli;
            for b in &f.branches {
                if let Some(i) = ix.function(&b.func, ui)
                    && seen_b.insert((i, b.at))
                {
                    branches.push((b, i));
                }
            }
            for c in &f.calls {
                if let Some(i) = ix.function(&c.func, ui)
                    && seen_c.insert((i, c.callee.as_str(), c.arg, &c.word, c.branch))
                {
                    calls.push((c, i));
                }
            }
            for l in &f.lookups {
                if let Some(i) = ix.function(&l.func, ui)
                    && seen_l.insert((i, l.table.clone(), l.at))
                {
                    lookups.push((l, i, ui));
                }
            }
            for x in &f.cli11 {
                if let Some(i) = ix.function(&x.func, ui)
                    && seen_x.insert((i, x.at, x.path.clone()))
                {
                    cli11.push((x, i));
                }
            }
            for fc in &f.fn_calls {
                if let Some(i) = ix.function(&fc.func, ui) {
                    fn_calls.entry(i).or_insert(fc);
                }
            }
        }
        let mut dispatched_by = HashMap::<usize, BTreeSet<String>>::new();
        if lookups.iter().any(|(l, _, _)| l.external) {
            let mut calls_from = HashMap::<usize, Vec<usize>>::new();
            let mut dispatches = HashMap::<usize, Vec<usize>>::new();
            for (ui, tu) in tus.iter().enumerate() {
                for (owner, lookup) in &tu.cli.dispatches {
                    if let Some(f) = ix.function(owner, ui)
                        && let Some(to) = ix.resolve(lookup, Some(f))
                    {
                        dispatches.entry(f).or_default().push(to);
                    }
                }
                for c in &tu.indirect.calls {
                    if let Some(f) = ix.function(&c.owner, ui)
                        && let Some(to) = ix.resolve(&c.usr, Some(f))
                    {
                        calls_from.entry(f).or_default().push(to);
                    }
                }
            }
            for (main, bin) in ix.g.bins {
                let mut work = vec![*main];
                let mut seen = HashSet::new();
                while let Some(f) = work.pop() {
                    if seen.insert(f) {
                        work.extend(calls_from.get(&f).into_iter().flatten());
                        for lookup in dispatches.get(&f).into_iter().flatten() {
                            dispatched_by
                                .entry(*lookup)
                                .or_default()
                                .insert(bin.clone());
                        }
                    }
                }
            }
        }
        Self {
            dispatched_by,
            branches,
            calls,
            lookups,
            cli11,
            fn_calls,
        }
    }

    /// Whether function `i` calls a repository function after `end`.
    fn after_calls(&self, ix: &Index, i: usize, end: At) -> bool {
        self.fn_calls.get(&i).is_some_and(|fc| {
            fc.calls
                .iter()
                .any(|(at, u)| *at > end && ix.resolve(u, Some(i)).is_some())
        })
    }

    /// Chains: the branches of one function comparing one word in one block, with their words
    /// and the end of the chain's last statement.
    fn chains(&self) -> HashMap<ChainKey, (BTreeSet<String>, At)> {
        let mut chains: HashMap<ChainKey, (BTreeSet<String>, At)> = HashMap::new();
        for (b, i) in &self.branches {
            let c = chains
                .entry((*i, b.block, b.word.clone()))
                .or_insert_with(|| (BTreeSet::new(), b.top_end));
            c.0.extend(b.literals.iter().filter(|l| !is_option(l)).cloned());
            if b.top_end > c.1 {
                c.1 = b.top_end;
            }
        }
        chains
    }
}

/// The paths found so far: of each handler, and of each function parameter given a word.
#[derive(Default)]
struct Known {
    handler: HashMap<usize, BTreeSet<Path>>,
    param: HashMap<(usize, u32), BTreeSet<Path>>,
}

impl Known {
    /// The paths that lead to word `w` in function `f`.
    fn word_paths(&self, ix: &Index, f: usize, w: &Word) -> Vec<Path> {
        let top = |words: Vec<String>, option: bool| Path {
            words,
            option,
            direct: true,
        };
        match w {
            Word::Argv => ix
                .bin_of(f)
                .map(|b| top(vec![b], false))
                .into_iter()
                .collect(),
            // its path comes with the branch (the words before it)
            Word::ArgvAt(_) => Vec::new(),
            Word::Argv0 => vec![top(Vec::new(), false)],
            Word::Positional(p) => p
                .clone()
                .or_else(|| ix.bin_of(f))
                .map(|b| top(vec![b], false))
                .into_iter()
                .collect(),
            Word::Optarg(o) => ix
                .bin_of(f)
                .map(|b| top(vec![b, o.clone()], true))
                .into_iter()
                .collect(),
            Word::Param(k) => {
                let mut out: BTreeSet<Path> = BTreeSet::new();
                for p in self.param.get(&(f, *k)).into_iter().flatten() {
                    out.insert(Path {
                        direct: false,
                        ..p.clone()
                    });
                }
                for p in self.handler.get(&f).into_iter().flatten() {
                    out.insert(p.clone());
                }
                out.into_iter().collect()
            }
        }
    }

    /// Words passed down: a call gives its callee's parameter the paths of the word it passes.
    /// Returns whether a parameter got a new path.
    fn pass_words(&mut self, ix: &Index, seen: &Seen) -> bool {
        let mut grew = false;
        for (c, f) in &seen.calls {
            if c.branch.is_some() {
                continue;
            }
            let Some(to) = ix.resolve(&c.callee, Some(*f)) else {
                continue;
            };
            for p in self.word_paths(ix, *f, &c.word) {
                let set = self.param.entry((to, c.arg)).or_default();
                if set.len() < PATHS_MAX && set.insert(p) {
                    grew = true;
                }
            }
        }
        grew
    }

    /// The candidates' paths become their handlers' paths. Returns whether a handler got a
    /// new path.
    fn add_handlers(&mut self, cands: &[Cand]) -> bool {
        let mut grew = false;
        for c in cands {
            if let Some(r) = c.root {
                let set = self.handler.entry(r).or_default();
                let p = Path {
                    words: c.words.clone(),
                    option: false,
                    direct: false,
                };
                if set.len() < PATHS_MAX && set.insert(p) {
                    grew = true;
                }
            }
        }
        grew
    }
}

/// Commands of the branches comparing a word with string literals.
fn branch_cands(
    ix: &Index,
    seen: &Seen,
    chains: &HashMap<ChainKey, (BTreeSet<String>, At)>,
    known: &Known,
    cands: &mut Vec<Cand>,
    inline: &mut Vec<Inline>,
) {
    for (b, f) in &seen.branches {
        let (lits, end) = &chains[&(*f, b.block, b.word.clone())];
        let h = ix.handler_of(&b.body, *f);
        let falls = !b.ends && seen.after_calls(ix, *f, *end);
        let paths = match b.word {
            Word::ArgvAt(n) if b.prefix.len() + 1 == n as usize => ix
                .bin_of(*f)
                .map(|bin| Path {
                    words: std::iter::once(bin)
                        .chain(b.prefix.iter().cloned())
                        .collect(),
                    option: false,
                    direct: true,
                })
                .into_iter()
                .collect(),
            Word::ArgvAt(_) => Vec::new(),
            _ => known.word_paths(ix, *f, &b.word),
        };
        for p in paths {
            if p.option || (!p.direct && lits.len() < 2) || p.words.len() >= PATH_WORDS {
                continue;
            }
            for l in b.literals.iter().filter(|l| !is_option(l)) {
                let mut words = p.words.clone();
                words.push(l.clone());
                match h {
                    Some(h) if !falls => cands.push(Cand {
                        words,
                        root: Some(h),
                        file: b.func.file.clone(),
                        line: b.at.line,
                        desc: None,
                        guarded: b.guarded,
                    }),
                    None if b.ends => {
                        inline.push((words, b.func.file.clone(), b.at.line, b.guarded))
                    }
                    _ => {}
                }
            }
        }
    }
}

/// Commands of the tables a word is looked up in: one per entry.
fn table_cands(
    ix: &Index,
    seen: &Seen,
    tables: &[tables::TableInfo],
    known: &Known,
    cands: &mut Vec<Cand>,
) {
    let g = ix.g;
    for (l, f, unit) in &seen.lookups {
        // tables sharing the USR (a C global's name): the one in the unit, the lookup's target or
        // one it links (by the entries' functions), then one the function names
        let mut same: Vec<usize> = (0..tables.len())
            .filter(|&i| tables[i].usr == l.table)
            .collect();
        same.sort_by_key(|&i| !tables[i].used_by.contains(f));
        let near = crate::Near {
            file: None,
            unit: Some(*unit),
            target: Some(g.target_of[*f]),
        };
        let owners = |i: usize| -> Vec<usize> {
            tables[i]
                .entries
                .iter()
                .map(|e| g.target_of[e.func])
                .collect()
        };
        let file = |i: usize| tables[i].file.as_str();
        let units = |i: usize| tables[i].units.as_slice();
        let picked = crate::pick_definition(&same, &near, g.linked, file, units, owners);
        let Some(t) = picked.map(|i| &tables[i]) else {
            continue;
        };
        let paths = if l.external {
            seen.dispatched_by
                .get(f)
                .into_iter()
                .flatten()
                .map(|bin| Path {
                    words: vec![bin.clone()],
                    option: false,
                    direct: true,
                })
                .collect()
        } else {
            known.word_paths(ix, *f, &l.word)
        };
        for p in paths {
            if p.words.len() >= PATH_WORDS {
                continue;
            }
            for e in &t.entries {
                let mut words = p.words.clone();
                words.push(e.name.clone());
                cands.push(Cand {
                    words,
                    root: Some(e.func),
                    file: e.file.clone(),
                    line: e.line,
                    desc: e.desc.clone(),
                    guarded: l.guarded,
                });
            }
        }
    }
}

/// Commands of CLI11's subcommands.
fn cli11_cands(
    ix: &Index,
    seen: &Seen,
    apps: &AppPaths,
    cands: &mut Vec<Cand>,
    inline: &mut Vec<Inline>,
) {
    let resolve = |usr: &str, near: Option<usize>| ix.resolve(usr, near);
    let bin_of = |f: usize| ix.bin_of(f);
    for (x, f) in &seen.cli11 {
        let h = x
            .handler
            .as_deref()
            .and_then(|u| ix.resolve(u, Some(*f)))
            .or_else(|| ix.handler_of(&x.body, *f));
        for words in apps.expand(*f, &x.root, &x.path, &resolve, &bin_of) {
            if words.len() > PATH_WORDS {
                continue;
            }
            match h {
                Some(h) => cands.push(Cand {
                    words,
                    root: Some(h),
                    file: x.func.file.clone(),
                    line: x.at.line,
                    desc: x.desc.clone(),
                    guarded: false,
                }),
                None if x.ends => inline.push((words, x.func.file.clone(), x.at.line, false)),
                None => {}
            }
        }
    }
}

/// The candidate commands and inline handlers of the last round: each round passes words down
/// and adds the paths of the commands found to their handlers, until no path is new.
fn find_cands(
    ix: &Index,
    seen: &Seen,
    tables: &[tables::TableInfo],
    apps: &AppPaths,
) -> (Vec<Cand>, Vec<Inline>) {
    let chains = seen.chains();
    let mut known = Known::default();
    let mut cands: Vec<Cand> = Vec::new();
    let mut inline: Vec<Inline> = Vec::new();
    for _ in 0..ROUNDS {
        cands.clear();
        inline.clear();
        let mut grew = known.pass_words(ix, seen);
        branch_cands(ix, seen, &chains, &known, &mut cands, &mut inline);
        table_cands(ix, seen, tables, &known, &mut cands);
        cli11_cands(ix, seen, apps, &mut cands, &mut inline);
        if known.add_handlers(&cands) {
            grew = true;
        }
        if !grew {
            break;
        }
    }
    (cands, inline)
}

/// The commands and the report of the candidates: a command with commands below it is a group,
/// unless the words below are looked at only when there are some (the function does its own
/// work without one).
fn emit(g: &Graph, cands: &[Cand], inline: &[Inline]) -> Out {
    let n = g.keys.len();
    let below = |words: &Vec<String>| {
        cands
            .iter()
            .map(|c| (&c.words, c.guarded))
            .chain(inline.iter().map(|x| (&x.0, x.3)))
            .any(|(w, guarded)| !guarded && w.len() > words.len() && w.starts_with(words))
    };
    let mut kept: Vec<&Cand> = cands
        .iter()
        .filter(|c| c.root.is_some() && !c.words.is_empty() && !below(&c.words))
        .collect();
    kept.sort_by(|a, b| {
        (a.words.join(" "), &a.file, a.line, a.root).cmp(&(
            b.words.join(" "),
            &b.file,
            b.line,
            b.root,
        ))
    });
    kept.dedup_by(|a, b| {
        a.words == b.words && a.root == b.root && a.file == b.file && a.line == b.line
    });

    let mut report = Adapters::default();
    let mut commands: Vec<Command> = Vec::new();
    let mut count: HashMap<String, usize> = HashMap::new();
    let mut places: HashMap<String, Vec<String>> = HashMap::new();
    for c in &kept {
        let Some(root) = c.root.filter(|&r| r < n) else {
            continue;
        };
        let path = c.words.join(" ");
        let k = count.entry(path.clone()).or_default();
        *k += 1;
        let reg = format!("{}:{}", c.file, c.line);
        places.entry(path.clone()).or_default().push(reg.clone());
        let label = if *k == 1 {
            path.clone()
        } else {
            format!("{path} #{k}")
        };
        commands.push(Command {
            id: label.clone(),
            group: "CLI".into(),
            verb: "CLI".into(),
            label,
            root: g.ids[root].clone(),
            desc: c.desc.clone().or_else(|| g.summaries[root].clone()),
            reg: Some(reg),
        });
    }
    let mut paths: Vec<&String> = places.keys().collect();
    paths.sort();
    for p in paths {
        if places[p].len() > 1 {
            report
                .command_collisions
                .push(format!("{p}: {}", places[p].join(", ")));
        }
    }
    let mut inl: Vec<String> = inline
        .iter()
        .filter(|x| !x.0.is_empty() && !below(&x.0))
        .map(|(w, f, l, _)| format!("{} {f}:{l}", w.join(" ")))
        .collect();
    inl.sort();
    inl.dedup();
    report.inline_handlers = inl;
    report.subcommands = commands.len();
    Out { commands, report }
}

/// The CLI commands of the units' facts.
pub(crate) fn commands(g: &Graph, tus: &[Tu]) -> Out {
    let ix = Index::new(g);
    let function = |f: &FnRef, unit: usize| ix.function(f, unit);
    let resolve = |usr: &str, near: Option<usize>| ix.resolve(usr, near);
    let bin_of = |f: usize| ix.bin_of(f);
    let seen = Seen::gather(tus, &ix);
    let tables = tables::resolve(tus, &function, &resolve);
    let apps = AppPaths::new(tus, &function, &resolve, &bin_of);
    let (cands, inline) = find_cands(&ix, &seen, &tables, &apps);
    emit(g, &cands, &inline)
}

/// CLI11 paths across functions (C3-5): the paths each app parameter gets from its callers and
/// the subcommands functions return below a parameter.
struct AppPaths {
    params: HashMap<(usize, u32), BTreeSet<Vec<String>>>,
    rets: HashMap<usize, Vec<(u32, Vec<Step>)>>,
}

type Resolve<'a> = dyn Fn(&str, Option<usize>) -> Option<usize> + 'a;
type BinOf<'a> = dyn Fn(usize) -> Option<String> + 'a;

impl AppPaths {
    fn new(
        tus: &[Tu],
        function: &dyn Fn(&FnRef, usize) -> Option<usize>,
        resolve: &Resolve,
        bin_of: &BinOf,
    ) -> Self {
        let mut a = Self {
            params: HashMap::new(),
            rets: HashMap::new(),
        };
        let mut passes: Vec<(&AppPass, usize)> = Vec::new();
        for (ui, tu) in tus.iter().enumerate() {
            for r in &tu.cli.app_rets {
                if let Some(f) = function(&r.func, ui) {
                    let list = a.rets.entry(f).or_default();
                    if !list.iter().any(|x| x.0 == r.param && x.1 == r.path) {
                        list.push((r.param, r.path.clone()));
                    }
                }
            }
            for p in &tu.cli.app_passes {
                if let Some(f) = function(&p.func, ui)
                    && !passes.iter().any(|(q, g)| *g == f && *q == p)
                {
                    passes.push((p, f));
                }
            }
        }
        for _ in 0..ROUNDS {
            let mut grew = false;
            for (p, f) in &passes {
                let Some(to) = resolve(&p.callee, Some(*f)) else {
                    continue;
                };
                for path in a.expand(*f, &p.root, &p.path, resolve, bin_of) {
                    let set = a.params.entry((to, p.arg)).or_default();
                    if set.len() < PATHS_MAX && path.len() <= PATH_WORDS && set.insert(path) {
                        grew = true;
                    }
                }
            }
            if !grew {
                break;
            }
        }
        a
    }

    /// The whole paths (program name first) of a node of function `f`.
    fn expand(
        &self,
        f: usize,
        root: &AppRoot,
        path: &[Step],
        resolve: &Resolve,
        bin_of: &BinOf,
    ) -> Vec<Vec<String>> {
        let bases: Vec<Vec<String>> = match root {
            AppRoot::Program(p) => p
                .clone()
                .or_else(|| bin_of(f))
                .map(|b| vec![b])
                .into_iter()
                .collect(),
            AppRoot::Param(k) => self
                .params
                .get(&(f, *k))
                .map(|s| s.iter().cloned().collect())
                .unwrap_or_default(),
        };
        self.below(f, bases, path, resolve, 0)
    }

    fn below(
        &self,
        f: usize,
        mut paths: Vec<Vec<String>>,
        steps: &[Step],
        resolve: &Resolve,
        depth: usize,
    ) -> Vec<Vec<String>> {
        if depth > 8 {
            return Vec::new();
        }
        for s in steps {
            match s {
                Step::Name(n) => {
                    for p in &mut paths {
                        p.push(n.clone());
                    }
                }
                Step::Ret { callee, arg } => {
                    let Some(c) = resolve(callee, Some(f)) else {
                        return Vec::new();
                    };
                    let mut next = Vec::new();
                    for (param, tail) in self.rets.get(&c).into_iter().flatten() {
                        if param == arg {
                            next.extend(self.below(c, paths.clone(), tail, resolve, depth + 1));
                        }
                    }
                    paths = next;
                }
            }
            paths.truncate(PATHS_MAX);
        }
        paths
    }
}

fn is_option(s: &str) -> bool {
    s.starts_with('-')
}

/// The function a branch body hands its work to, by the rules of BUILD-GUIDE 2.2 for a Rust arm:
/// one statement gives its first repository function; else the returned value's call (directly or
/// through a declaration it reads); else the one function of the statements whose value is
/// dropped; else the one declaration's, when nothing else calls the repository. A last statement
/// that chooses among calls of its own (`if (x) return a(); else return b();`) is in place.
fn pick_handler(body: &[Stmt], fns: &[Option<usize>]) -> Option<usize> {
    let last = body.len().checked_sub(1)?;
    if body.len() == 1 && body[0].kind != StmtKind::Other {
        return fns[0];
    }
    let s = &body[last];
    if s.kind == StmtKind::Value {
        if fns[last].is_some() {
            return fns[last];
        }
        let from: HashSet<usize> = (0..last)
            .filter(|&k| {
                body[k].kind == StmtKind::Let && body[k].binds.iter().any(|b| s.uses.contains(b))
            })
            .filter_map(|k| fns[k])
            .collect();
        if from.len() == 1 {
            return from.into_iter().next();
        }
    }
    if s.kind == StmtKind::Other && s.returns && fns[last].is_some() {
        return None;
    }
    let dropped: HashSet<usize> = (0..body.len())
        .filter(|&k| body[k].kind == StmtKind::Dropped)
        .filter_map(|k| fns[k])
        .collect();
    if !dropped.is_empty() {
        return (dropped.len() == 1)
            .then(|| dropped.into_iter().next())
            .flatten();
    }
    let lets: Vec<usize> = (0..body.len())
        .filter(|&k| body[k].kind == StmtKind::Let)
        .filter_map(|k| fns[k])
        .collect();
    let others = (0..body.len()).any(|k| body[k].kind != StmtKind::Let && fns[k].is_some());
    match lets.as_slice() {
        [one] if !others => Some(*one),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clang::EntityVisitResult;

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
            summaries: vec![None; 3],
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
        let tu = index
            .parser("ops.c")
            .unsaved(&[clang::Unsaved::new("ops.c", src)])
            .parse()
            .unwrap();
        let mut ops = Vec::new();
        tu.get_entity().visit_children(|e, _| {
            if e.get_kind() == EntityKind::BinaryOperator {
                ops.push(op_of(&e));
            }
            EntityVisitResult::Recurse
        });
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
