//! Tracks executable origins, command construction and execution across workspace calls.
use crate::adapters::CliSubcommand;
use crate::index::{Kind, Pos, Range};
use crate::symbol::{Desc, Symbol};
use crate::syntax::spans::Spanned;
use crate::{Ctx, EdgeKind, Role, Site};
use atlas_common::config::CommandConfig;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use syn::visit::{self, Visit};
use syn::{Expr, Pat, Stmt};

mod eval;
mod expr;
mod facts;
mod lower;
mod targets;

use eval::test_summaries;
use expr::{bin_passthrough, transparent_ctor};
use facts::{
    EXECS, ProcessSymbol, cargo_bin, collect_facts, literal_str, macro_args, peeled, words,
};
use lower::{lower_bodies, merge_locals, restore, root_ident};

const ARGV_MAX: usize = 16;
const CALL_DEPTH: usize = 8;
// None means the executable is known independently of its dynamic argv.
type Argvs = Option<Vec<Vec<String>>>;
type Flows = Vec<Flow>;
type Locals = HashMap<String, Local>;
type Args = Vec<Input>;

#[derive(Debug, Default)]
pub(crate) struct ProcessResult {
    pub test_edges: Vec<(usize, Site)>,
    pub product_edges: Vec<(usize, Site)>,
    pub exec_sites: HashSet<(usize, usize)>,
    test_dispatch: HashMap<(usize, usize), BTreeSet<usize>>,
    pub unresolved: BTreeSet<(usize, Pos)>,
    pub unresolved_tests: HashSet<usize>,
}

impl ProcessResult {
    pub fn entries(&self, test: usize, site: &Site) -> impl Iterator<Item = usize> {
        let dispatch = self.test_dispatch.get(&(test, site.to)).filter(|_| {
            site.kind == EdgeKind::Spawn && site.via.as_ref().is_some_and(|v| v.starts_with("bin:"))
        });
        dispatch
            .into_iter()
            .flatten()
            .copied()
            .chain(dispatch.is_none().then_some(site.to))
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
enum Rule {
    #[default]
    CargoBinExe,
    CurrentExe,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Origin {
    CargoBinExe(String, String),
    CurrentExe(usize),
    External,
    Param(usize, bool),
    Dynamic,
}

/// Operations on an executable, command, or command factory. A call result is evaluated with
/// the same arguments used by the caller, including the literal argv inputs.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Flow {
    Exe(Origin),
    Param(usize),
    Return(usize),
    Command(Flows),
    Arg(Flows, Step, bool), // In-place writes also preserve non-command local values.
    Factory(Flows),
    Invoke(Flows),
    Record(Vec<(String, Flows)>),
    Field(Flows, String),
    Filter(Flows, bool),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Value {
    Exe(Origin),
    Command(Origin, Argvs, bool),
    Factory(Origin, Argvs),
    Record(Vec<(String, Vec<Value>)>),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Literal<T> {
    Known(Vec<T>),
    Param(usize),
    #[default]
    Dynamic,
}

impl<T: Clone + PartialEq> Literal<T> {
    fn merge(&mut self, other: Self) {
        match (&mut *self, other) {
            (Self::Known(a), Self::Known(b)) => {
                extend(a, b);
                if a.len() > ARGV_MAX {
                    *self = Self::Dynamic;
                }
            }
            (a, b) if *a == b => {}
            _ => *self = Self::Dynamic,
        }
    }
}

#[derive(Clone, Default)]
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
struct Local {
    flow: Flows,
    arg: Literal<String>,
    args: Literal<Vec<String>>,
    mutable: bool,
}

#[derive(Clone, Default)]
struct Input {
    values: Vec<Value>,
    arg: Option<Vec<String>>,
    args: Argvs,
}

#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
struct Call {
    callee: usize,
    args: Vec<Local>,
}

#[derive(Default)]
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
struct Body {
    calls: Vec<Call>,
    returns: Flows,
    execs: Vec<(Pos, Flows, bool)>,
    rule: Rule,
    arity: usize,
}

fn extend<T: PartialEq>(dest: &mut Vec<T>, values: impl IntoIterator<Item = T>) {
    for value in values {
        if !dest.contains(&value) {
            dest.push(value);
        }
    }
}

fn append_args(base: Argvs, args: Argvs) -> Argvs {
    let (base, args) = (base?, args?);
    let mut result = Vec::new();
    for prefix in base {
        for suffix in &args {
            if result.len() >= ARGV_MAX {
                return None;
            }
            extend(
                &mut result,
                [prefix.iter().chain(suffix).cloned().collect()],
            );
        }
    }
    (!result.is_empty()).then_some(result)
}

fn strings_as_args(strings: Option<Vec<String>>) -> Argvs {
    Some(strings?.into_iter().map(|arg| vec![arg]).collect())
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Step {
    Arg(Literal<String>),
    Args(Literal<Vec<String>>),
    Pass,
}

fn resolve_literal<T: Clone>(
    lit: &Literal<T>,
    env: &[Input],
    get: impl Fn(&Input) -> &Option<Vec<T>>,
) -> Option<Vec<T>> {
    match lit {
        Literal::Known(v) => Some(v.clone()),
        Literal::Param(i) => get(env.get(*i)?).clone(),
        Literal::Dynamic => None,
    }
}

struct Facts<'a, 'b> {
    ctx: &'b Ctx<'a>,
    members: &'b HashSet<&'b str>,
    funcs: HashSet<usize>,
    strings: HashMap<&'a str, String>,
    bins: HashMap<&'a str, Origin>,
}

struct Lower<'a, 'b> {
    facts: &'b Facts<'a, 'b>,
    lines: &'b [&'b str],
    doc: usize,
    function: usize,
    locals: Locals,
    body: Body,
}

#[derive(Default, Clone)]
struct Summary {
    returns: Vec<Value>,
    execs: Vec<Value>,
}

struct Eval<'a> {
    bodies: &'a HashMap<usize, Body>,
    summaries: Option<&'a HashMap<usize, Summary>>,
}

pub(crate) fn boundaries(
    input: &crate::SiteInputs<'_, '_>,
    out: &[Vec<Site>],
    auto: &[CliSubcommand],
    commands: &[CommandConfig],
) -> ProcessResult {
    let facts = collect_facts(input, out);
    let resolve = |bodies: &HashMap<usize, Body>| {
        let mut sorted: Vec<_> = bodies.keys().copied().collect();
        sorted.sort_unstable();
        targets::resolve(input.ctx, bodies, &sorted, out, auto, commands)
    };
    let result = resolve(&lower_bodies(&facts));
    #[cfg(test)]
    tests::assert_same(&result, &resolve(&lower::lower_all(&facts)));
    result
}

#[cfg(test)]
mod tests;
