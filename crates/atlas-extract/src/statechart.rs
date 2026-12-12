//! The statechart skill's output and trace.json (BUILD-GUIDE 4장) → the data's `statechart`
//! (DATA-SCHEMA 11장). The join key is the TLA+ action name: graph.dot labels its edges with it and
//! SPEC.tla defines it.
//!
//! - `SPEC.tla`: the MODULE name, VARIABLES, the actions (definitions at the start of a line whose
//!   body primes a variable or says UNCHANGED, in source order) and the invariants (`INVARIANT`
//!   lines, also inside `\*` comments; `SPEC.cfg` beside it is read too when there is one)
//! - `graph.dot`: the state graph as TLC dumps it (`-dump dot,actionlabels`). Nodes are states,
//!   with the TLA+ assignments as label; a node drawn `style=filled` is an initial state; an edge
//!   is a transition labelled with its action. The `cluster_legend` subgraph is skipped
//! - `report.md` (optional): the bug path, as a TLC error trace (`State 1: <Initial predicate>`
//!   …) or a line `버그 경로: A -> B -> C` walked from the initial state
//! - `trace.json`: what implements each action, what holds each variable, what checks each
//!   invariant (format in BUILD-GUIDE 4장)
//!
//! chart.mmd and view.mjs are not read: their labels are for readers, and graph.dot already has the
//! action names. Every problem has a fixed code; the same files give the same chart and problems.

mod dot_lexer;
mod dot_parser;
mod link;
mod spec;
mod trace;

use atlas_model::schema::{Atlas, Statechart};
pub use dot_parser::{Attrs, Dot, parse_dot};
pub use link::{build, label_lines};
pub use spec::{Spec, parse_spec};
use std::path::Path;

/// Something in the files that keeps the chart from being made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub code: &'static str,
    pub message: String,
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}  {}", self.code, self.message)
    }
}

fn problem(code: &'static str, message: impl Into<String>) -> Problem {
    Problem {
        code,
        message: message.into(),
    }
}

/// The files of one statechart folder.
#[derive(Debug, Clone, Default)]
pub struct Files {
    pub spec: String,
    /// SPEC.cfg, when there is one
    pub cfg: Option<String>,
    pub dot: String,
    /// report.md, when there is one
    pub report: Option<String>,
    pub trace: String,
}

impl Files {
    /// Reads SPEC.tla, graph.dot and trace.json (needed), SPEC.cfg and report.md (when there).
    pub fn read(dir: &Path) -> Result<Self, Vec<Problem>> {
        let mut problems = Vec::new();
        let mut need = |name: &str| match std::fs::read_to_string(dir.join(name)) {
            Ok(t) => t,
            Err(e) => {
                problems.push(problem(
                    "sc_file_missing",
                    format!("{} 읽기 실패: {e}", dir.join(name).display()),
                ));
                String::new()
            }
        };
        let (spec, dot, trace) = (need("SPEC.tla"), need("graph.dot"), need("trace.json"));
        if !problems.is_empty() {
            return Err(problems);
        }
        let maybe = |name: &str| std::fs::read_to_string(dir.join(name)).ok();
        Ok(Self {
            spec,
            cfg: maybe("SPEC.cfg"),
            dot,
            report: maybe("report.md"),
            trace,
        })
    }
}

/// Reads the folder and makes the chart against the last snapshot of `atlas`.
pub fn read_dir(dir: &Path, atlas: &Atlas) -> Result<Statechart, Vec<Problem>> {
    build(&Files::read(dir)?, atlas)
}
