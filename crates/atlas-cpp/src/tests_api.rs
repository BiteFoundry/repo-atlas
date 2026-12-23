//! C2-2: tests, the public API (FFI group) and signal handlers (docs/result-cpp2/C2-2.md).
//!
//! - tests: gtest (`TEST`, `TEST_F`, `TEST_P` with `INSTANTIATE_TEST_SUITE_P`, `TYPED_TEST`,
//!   `TYPED_TEST_P` with `INSTANTIATE_TYPED_TEST_SUITE_P`), Catch2 (`TEST_CASE`,
//!   `TEST_CASE_METHOD`), doctest (`TEST_CASE`), atlas.toml's `[cpp] test_macros`, and ctest's
//!   `add_test`. Found by what the macros expand to (the registration call and the function it
//!   registers), not by their names. Like Rust's `#[test]` functions, test bodies and the code
//!   only tests use leave the graph; a test's `entry` is the graph functions it reaches first
//! - API: a repository function with external linkage declared with C linkage in a public header,
//!   declared with `visibility("default")` or `dllexport`, or a public member of a class marked
//!   so (an attribute or an export macro) in a public header. One FFI command each
//! - signal handlers: a function given to `signal()` or put in a `struct sigaction` given to
//!   `sigaction()`. One `SIGNAL` command each, in the group "내부 트리거" (like Rust's TIMER: code
//!   that starts without a caller in the repository)
//!
//! `scan_children` runs in the parsing process on each translation unit; [`Found`] works on the
//! merged functions in [`crate::assemble`].

use crate::{Merged, Targets};
use atlas_model::fx::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

mod api;
mod cases;
mod cmake;
mod registration;
mod roles;
mod scanner;

use api::{find_api, signal_handlers};
pub use cmake::{CTest, Project, ProjectTarget};
use registration::{Lookup, macro_cases, registered};
use roles::{ctest_cases, find_roles};
pub(crate) use scanner::scan_children;

// ---------------------------------------------------------------------------------------------
// what one translation unit shows

/// A call to a test framework's registration function, written in a repository file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reg {
    /// the called function's name (a constructor's is its class's)
    pub name: String,
    /// the class it is a member of, without template arguments
    pub class: String,
    /// USRs of the declarations of that class's type template arguments
    pub targs: Vec<String>,
    /// the string literals of each argument (`__FILE__` left out)
    pub args: Vec<Vec<String>>,
    /// functions the arguments name
    pub refs: Vec<String>,
    /// the class of the variable or function the call is in
    pub holder: Option<String>,
    pub file: String,
    pub line: u32,
}

/// A namespace-scope variable written by a macro whose initializer names a function: a test
/// registered by a test macro of the repository's own (`[cpp] test_macros`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacroVar {
    pub macro_name: String,
    pub refs: Vec<String>,
    pub strings: Vec<String>,
    pub file: String,
    pub line: u32,
}

/// A class defined in a repository file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Class {
    pub usr: String,
    pub file: String,
    pub line: u32,
    /// marked `visibility("default")` or `dllexport`, or an export macro between `class` and the
    /// name (`class LEVELDB_EXPORT DB`, empty in a static build)
    pub exported: bool,
    pub bases: Vec<String>,
    /// public member functions declared in it: (USR, line of the declaration)
    pub public: Vec<(String, u32)>,
}

/// A function declaration (or definition) with C language linkage or an explicit visibility.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decl {
    pub usr: String,
    pub file: String,
    pub line: u32,
    /// C language linkage: in `extern "C"`, or in a C unit
    pub c: bool,
    /// `default`, `hidden`, `protected` or `dllexport` when written on it
    pub vis: Option<String>,
}

/// A call to the C library's `signal()` (or `bsd_signal`, `sigset`) or `sigaction()`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SigCall {
    pub func: String,
    /// USR of the function it is in
    pub caller: String,
    pub file: String,
    pub line: u32,
    /// the first argument as written
    pub signal: String,
    /// `signal()`: the handler function's USR
    pub handler: Option<String>,
    /// `sigaction()`: the USR of the variable whose address is the second argument
    pub act: Option<String>,
}

/// `v.sa_handler = f` or `v.sa_sigaction = f`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SigAssign {
    pub caller: String,
    pub var: String,
    pub handler: String,
    pub file: String,
    pub line: u32,
}

/// What [`scan`] finds in one translation unit.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Facts {
    pub regs: Vec<Reg>,
    pub macro_vars: Vec<MacroVar>,
    pub classes: Vec<Class>,
    pub decls: Vec<Decl>,
    pub signals: Vec<SigCall>,
    pub assigns: Vec<SigAssign>,
}

impl Facts {
    pub(crate) fn shrink(&mut self) {
        self.regs.shrink_to_fit();
        self.macro_vars.shrink_to_fit();
        self.classes.shrink_to_fit();
        self.decls.shrink_to_fit();
        self.signals.shrink_to_fit();
        self.assigns.shrink_to_fit();
    }
}

/// Registration functions of gtest, Catch2 and doctest, as their macros call them.
// ---------------------------------------------------------------------------------------------
// the rules, on the merged functions

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Graph,
    /// a test body
    Test,
    /// code only tests use
    TestOnly,
}

/// Numbers for the build report.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    /// tests per framework
    pub tests: BTreeMap<String, usize>,
    pub tests_without_entry: usize,
    /// test bodies and code only tests use, left out of the graph
    pub test_functions: usize,
    pub test_only_functions: usize,
    /// targets taken as test programs
    pub test_targets: Vec<String>,
    pub api: usize,
    pub signal_handlers: usize,
    /// test registrations whose function was not found
    pub unmatched: Vec<String>,
}

struct Api {
    def: usize,
    verb: &'static str,
    label: String,
    reg: String,
}

struct Case {
    name: String,
    framework: String,
    /// where the walk for `entry` starts: the body, the fixture's set-up and tear-down
    starts: Vec<usize>,
    /// a ctest of a program that is not a test: its `main` is the entry itself
    direct: Option<usize>,
}

pub(crate) struct Input<'a> {
    pub config: &'a atlas_common::config::Config,
    pub project: &'a crate::tests_api::Project,
    pub targets: &'a Targets,
    pub unit_owners: &'a [Vec<usize>],
    pub tus: &'a [crate::parse::Tu],
    pub merged: &'a [Merged],
    pub target_of: &'a [usize],
}

/// Roles of the merged functions, the tests, and what the commands need.
pub(crate) struct Found {
    pub roles: Vec<Role>,
    test_units: Vec<bool>,
    cases: Vec<Case>,
    crate_of_case: Vec<usize>,
    api: Vec<Api>,
    /// handler → (signals, first registration)
    signals: Vec<(usize, Vec<String>, String)>,
    pub report: Report,
}

/// The facts of every unit, each once, sorted the way [`Found::new`] reads them.
struct Gathered<'a> {
    regs: Vec<&'a Reg>,
    macro_vars: Vec<&'a MacroVar>,
    classes: FxHashMap<&'a str, Class>,
    decls: Vec<&'a Decl>,
    sigs: Vec<&'a SigCall>,
    assigns: Vec<&'a SigAssign>,
}

impl<'a> Gathered<'a> {
    /// Gathers the facts of every unit, leaving out the ones an earlier unit showed; a class's
    /// public members are those of all its units.
    fn gather(tus: &'a [crate::parse::Tu]) -> Self {
        let mut regs: Vec<&Reg> = Vec::new();
        let mut macro_vars: Vec<&MacroVar> = Vec::new();
        let mut classes: FxHashMap<&str, Class> = FxHashMap::default();
        let mut decls: Vec<&Decl> = Vec::new();
        let mut sigs: Vec<&SigCall> = Vec::new();
        let mut assigns: Vec<&SigAssign> = Vec::new();
        let mut seen = FxHashSet::default();
        let mut seen_decls = FxHashSet::default();
        for tu in tus {
            let f = &tu.tests_api;
            for r in &f.regs {
                if seen.insert(("r", r.file.as_str(), r.line, r.name.as_str())) {
                    regs.push(r);
                }
            }
            for v in &f.macro_vars {
                if seen.insert(("v", v.file.as_str(), v.line, v.macro_name.as_str())) {
                    macro_vars.push(v);
                }
            }
            merge_classes(&mut classes, &f.classes);
            for d in &f.decls {
                if seen_decls.insert((
                    d.file.as_str(),
                    d.line,
                    d.usr.as_str(),
                    d.c,
                    d.vis.as_deref(),
                )) {
                    decls.push(d);
                }
            }
            for s in &f.signals {
                if seen.insert(("s", s.file.as_str(), s.line, s.func.as_str())) {
                    sigs.push(s);
                }
            }
            for a in &f.assigns {
                if seen.insert(("a", a.file.as_str(), a.line, a.var.as_str())) {
                    assigns.push(a);
                }
            }
        }
        // the patterns of parameterized tests first: an instantiation may come before them
        let rank =
            |r: &Reg| usize::from(!matches!(r.name.as_str(), "AddTestPattern" | "AddTestName"));
        regs.sort_by(|a, b| (rank(a), &a.file, a.line).cmp(&(rank(b), &b.file, b.line)));
        sigs.sort_by(|a, b| (&a.file, a.line).cmp(&(&b.file, b.line)));
        Self {
            regs,
            macro_vars,
            classes,
            decls,
            sigs,
            assigns,
        }
    }
}

fn merge_classes<'a>(classes: &mut FxHashMap<&'a str, Class>, incoming: &'a [Class]) {
    for c in incoming {
        let e = classes.entry(c.usr.as_str()).or_insert_with(|| c.clone());
        e.exported |= c.exported;
        // 17-2: the same class from another unit mostly has the same members
        if e.public == c.public {
            continue;
        }
        for p in &c.public {
            if !e.public.contains(p) {
                e.public.push(p.clone());
            }
        }
    }
}

impl Found {
    pub fn new(i: &Input) -> Self {
        let mut report = Report::default();
        let facts = Gathered::gather(i.tus);
        let l = Lookup::new(i.merged, &facts.classes);
        let (mut cases, mut bodies) = registered(&facts.regs, &l, &mut report);
        let own: &[String] = i
            .config
            .cpp
            .as_ref()
            .map_or(&[], |c| c.test_macros.as_slice());
        macro_cases(&facts.macro_vars, own, &l, &mut cases, &mut bodies);
        let mut seen_case = FxHashSet::default();
        cases.retain(|c| seen_case.insert((c.name.clone(), c.starts[0])));

        let (roles, has_cases, test_units) = find_roles(i, &cases, &bodies, &mut report);
        ctest_cases(i, &has_cases, &roles, &mut cases);
        let crate_of_case = cases.iter().map(|c| i.target_of[c.starts[0]]).collect();
        for c in &cases {
            *report.tests.entry(c.framework.clone()).or_default() += 1;
        }
        report.test_functions = roles.iter().filter(|r| **r == Role::Test).count();
        report.test_only_functions = roles.iter().filter(|r| **r == Role::TestOnly).count();

        let api = find_api(i, &facts, &roles);
        report.api = api.len();
        let handlers = signal_handlers(&facts, &l, &roles);
        report.signal_handlers = handlers.len();
        Self {
            roles,
            test_units,
            cases,
            crate_of_case,
            api,
            signals: handlers,
            report,
        }
    }

    pub fn graph(&self, k: usize) -> bool {
        self.roles[k] == Role::Graph
    }

    pub fn test_units(&self) -> &[bool] {
        &self.test_units
    }
}
