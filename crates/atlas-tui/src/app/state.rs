use super::jobs::{Helpers, Job, Marks, Request};
use atlas_engine::{Change, Diff, Engine, Kin, Merged, Verdict, View};
use atlas_model::schema::{Edge, Function};
use atlas_model::{Atlas, Lang};
use std::cell::{Cell, OnceCell};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::Sender;

/// Rows past this many are not drawn; the tree says so at its end.
pub const MAX_ROWS: usize = 5000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Commands,
    Tree,
    Detail,
}

impl Focus {
    pub const ALL: [Focus; 3] = [Focus::Commands, Focus::Tree, Focus::Detail];
    pub(super) fn step(self, by: isize) -> Self {
        let i = Self::ALL.iter().position(|&f| f == self).unwrap_or(0) as isize;
        Self::ALL[(i + by).rem_euclid(3) as usize]
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    None,
    Quit,
    /// Open the web viewer at this state (the part after `#`)
    Open(String),
    /// Put this text on the clipboard
    Copy(String),
}

/// What the middle pane shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Middle {
    Tree,
    Impact,
}

/// The snapshot on screen: one commit, or a comparison shown on the merged snapshot (removed
/// functions and edges put back and marked), with the engine's diff.
pub enum Cur<'a> {
    Plain(Box<View<'a>>),
    Compare {
        merged: Box<Merged<'a>>,
        diff: Box<Diff<'a>>,
    },
}

impl<'a> Cur<'a> {
    pub fn new(engine: &Engine<'a>, on: bool, base: usize, head: usize) -> Self {
        if on {
            Cur::Compare {
                merged: Box::new(engine.merged(base, head)),
                diff: Box::new(engine.diff(base, head)),
            }
        } else {
            Cur::Plain(Box::new(engine.view(head)))
        }
    }
}

/// A cursor over a pane's selectable rows and the first line shown.
#[derive(Debug, Default, Clone, Copy)]
pub struct Scroll {
    pub cursor: usize,
    pub offset: usize,
    /// Keep the cursor's row in sight on the next draw (off after paging)
    pub follow: bool,
}

/// One row of the call tree as drawn: `key` is the child positions from the handler.
#[derive(Debug, Clone)]
pub struct TreeRow<'a> {
    pub key: Vec<u32>,
    pub id: &'a str,
    pub depth: u32,
    pub edge: Option<&'a Edge>,
    pub can_open: bool,
    pub open: bool,
    /// The function has a row above this one
    pub dup: bool,
    /// The function is its own ancestor here
    pub cyc: bool,
}

pub struct Hit<'a> {
    pub f: &'a Function,
    pub score: u32,
    pub near: Option<Kin<'a>>,
}

pub enum Mode<'a> {
    Normal,
    Filter,
    Search(String),
    Results {
        q: String,
        hits: Vec<Hit<'a>>,
        sc: Scroll,
    },
    Code {
        offset: usize,
    },
    Help,
    History {
        sc: Scroll,
    },
    /// The state chart (only for data that has one)
    Chart {
        sc: Scroll,
    },
}

/// What a selectable row of the function panel leads to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link<'a> {
    Command(usize),
    Function(&'a str),
    /// An affected command and the changed function its path ends at
    Impact(usize, &'a str),
}

pub struct App<'a> {
    pub atlas: &'a Atlas,
    pub engine: Arc<Engine<'a>>,
    /// With a worker, a new comparison is sent there and the screen keeps the old one until
    /// [`App::apply`] gets the result; without one it is made at once
    pub worker: Option<Sender<Job<'a>>>,
    /// With helpers, the search index of each snapshot put on screen and the history's verdicts
    /// are made there (see [`App::with_helpers`]); like `worker`, they end when this is dropped
    pub helpers: Option<Helpers<'a>>,
    /// Views put on screen before the one on screen: its number for the helpers
    pub(super) views: u64,
    /// The helpers are making the search index of the view on screen
    pub(super) indexing: Cell<bool>,
    /// The comparison asked for and not shown yet
    pub pending: Option<Request<'a>>,
    pub(super) requests: u64,
    /// The cursors when the pending comparison was asked for
    pub(super) marks: Option<Marks<'a>>,
    pub crate_names: HashMap<&'a str, &'a str>,
    /// `repo.lang`: C and C++ data call crates targets and highlight code as C/C++
    pub lang: Lang,
    /// The comparison: on or off, and its base and head snapshots (head alone when off)
    pub diff_on: bool,
    pub base: usize,
    pub head: usize,
    pub cur: Cur<'a>,
    /// Each commit's verdict against the one before it, made when first asked for (see
    /// [`App::verdicts`])
    pub(super) verdicts: OnceCell<Vec<Option<Verdict>>>,
    pub middle: Middle,
    pub impact: Scroll,
    /// A message for the key line, until the next key
    pub status: Option<String>,
    /// Functions reached and most steps, per command of `view`
    pub stats: Vec<(u32, u32)>,
    pub focus: Focus,
    pub mode: Mode<'a>,
    pub filter: String,
    /// Index of the current command in `view.snapshot.commands`
    pub cmd: usize,
    pub cmds: Scroll,
    pub open: HashMap<Vec<u32>, bool>,
    pub rows: Vec<TreeRow<'a>>,
    pub rows_cut: bool,
    pub tree: Scroll,
    pub inspected: &'a str,
    pub detail: Scroll,
    /// Lines the last draw gave each pane, for paging
    pub page: u16,
    /// Crates and indirect boundaries along the current command's shortest paths
    pub summary: Option<(usize, usize, usize)>,
    /// Crate number of each graph node of `view` (u32::MAX for nodes that are not functions)
    pub node_crate: Vec<u32>,
    pub crate_count: usize,
    /// The state chart's transition chosen last (its index): the call tree tags its functions
    pub chart_mark: Option<usize>,
}

impl<'a> App<'a> {
    pub fn view(&self) -> &View<'a> {
        match &self.cur {
            Cur::Plain(v) => v,
            Cur::Compare { merged, .. } => &merged.view,
        }
    }

    pub fn merged(&self) -> Option<&Merged<'a>> {
        match &self.cur {
            Cur::Compare { merged, .. } => Some(merged),
            Cur::Plain(_) => None,
        }
    }

    pub fn diff(&self) -> Option<&Diff<'a>> {
        match &self.cur {
            Cur::Compare { diff, .. } => Some(diff),
            Cur::Plain(_) => None,
        }
    }

    /// How the comparison changed a function, if it did.
    pub fn change(&self, id: &str) -> Option<Change> {
        self.merged().and_then(|m| m.changes.get(id).copied())
    }

    /// The comparison's mark for an edge of the merged snapshot: "add" or "del".
    pub fn edge_mark(&self, e: &Edge) -> Option<&'static str> {
        self.merged().and_then(|m| m.edge_mark(e))
    }

    /// The commits after the base, up to the head, that added or changed `id` (wasm `touched`).
    pub fn touched(&self, id: &str) -> Vec<usize> {
        if !self.diff_on {
            return Vec::new();
        }
        let commits = self.atlas.commits();
        (self.base + 1..=self.head)
            .filter(|&k| {
                let fx = commits[k - 1]
                    .delta
                    .as_ref()
                    .and_then(|d| d.functions.as_ref());
                fx.is_some_and(|fx| {
                    fx.added
                        .iter()
                        .flatten()
                        .chain(fx.modified.iter().flatten())
                        .any(|f| f.id == id)
                })
            })
            .collect()
    }

    /// The comparison the next key works from: the one asked for when it is not shown yet.
    pub fn target(&self) -> (bool, usize, usize) {
        match self.pending {
            Some(r) => (r.on, r.base, r.head),
            None => (self.diff_on, self.base, self.head),
        }
    }
}
