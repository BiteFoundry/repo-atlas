//! The app's state and what each key does. Nothing here touches the terminal.

use atlas_engine::{Change, Diff, Engine, Kin, Merged, SearchIndex, Verdict, View};
use atlas_model::schema::{Command, Edge, Function};
use atlas_model::{Atlas, Lang};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::cell::{Cell, OnceCell};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};

/// Rows past this many are not drawn; the tree says so at its end.
pub const MAX_ROWS: usize = 5000;
/// Levels the tree opens by itself (the handler is level 1), as the web viewer's default.
const AUTO_DEPTH: u32 = 3;
/// Functions [`App::idle`] adds to the search index at a time: a few milliseconds on a large atlas,
/// so a key pressed meanwhile waits no longer than that.
const IDLE_STEP: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Commands,
    Tree,
    Detail,
}

impl Focus {
    pub const ALL: [Focus; 3] = [Focus::Commands, Focus::Tree, Focus::Detail];
    fn step(self, by: isize) -> Self {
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

/// A comparison to show: `seq` counts the requests, so a result for an older one is dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request<'a> {
    pub seq: u64,
    pub on: bool,
    pub base: usize,
    pub head: usize,
    /// The command on screen when it was asked for: its shortest paths are made with the rest
    pub command: Option<&'a str>,
}

/// What showing a comparison needs that takes long on a large atlas: the merged snapshot and the
/// diff, the command list's numbers and the crate numbers. Made by [`compute`],
/// on any thread, and put on screen by [`App::apply`].
pub struct Ready<'a> {
    pub req: Request<'a>,
    cur: Cur<'a>,
    stats: Vec<(u32, u32)>,
    node_crate: Vec<u32>,
    crate_count: usize,
}

/// The threads that make what can wait (see [`crate::helpers`]): the search index of each
/// snapshot put on screen, sent there as (the view's number, [`SearchIndex::empty`]) and sent back
/// with its functions in ([`SearchIndex::add_functions`]), and the history's verdicts.
pub struct Helpers<'a> {
    pub index: Sender<(u64, SearchIndex<'a>)>,
    pub indexed: Receiver<(u64, SearchIndex<'a>)>,
    pub verdicts: Receiver<Vec<Option<Verdict>>>,
    /// Set by whoever starts making the verdicts, the helpers or the app (which makes them itself
    /// when the history is asked for before the helpers have started)
    pub verdicts_started: Arc<AtomicBool>,
}

/// Work for the worker thread (see [`crate::worker`]).
pub enum Job<'a> {
    Compute(Request<'a>),
    /// The comparison that was on screen: freeing a large one takes tens of milliseconds
    Free(Cur<'a>),
}

/// The slow part of changing the comparison.
pub fn compute<'a>(engine: &Engine<'a>, req: Request<'a>) -> Ready<'a> {
    compute_until(engine, req, &|| false).expect("not stopped")
}

/// [`compute`] in steps (the merged snapshot, the diff, the command list's numbers, the search
/// index, the crate numbers, the shortest paths), asking `stop` between them: when it says so, what
/// is made so far is dropped and nothing comes back. A step itself is not cut short.
pub fn compute_until<'a>(
    engine: &Engine<'a>,
    req: Request<'a>,
    stop: &dyn Fn() -> bool,
) -> Option<Ready<'a>> {
    let cur = if req.on {
        let merged = Box::new(engine.merged(req.base, req.head));
        if stop() {
            return None;
        }
        let diff = Box::new(engine.diff(req.base, req.head));
        Cur::Compare { merged, diff }
    } else {
        Cur::Plain(Box::new(engine.view(req.head)))
    };
    if stop() {
        return None;
    }
    let view = match &cur {
        Cur::Plain(v) => v,
        Cur::Compare { merged, .. } => &merged.view,
    };
    let stats = view.reach_counts();
    if stop() {
        return None;
    }
    // the search index is not built here: with BM25 (11-4) it took 200-300 ms of every change on
    // 56k functions. The first search after a change builds it instead
    let (node_crate, crate_count) = node_crates(view);
    if let Some(c) = req.command {
        if stop() {
            return None;
        }
        view.shortest(c);
    }
    Some(Ready {
        req,
        cur,
        stats,
        node_crate,
        crate_count,
    })
}

/// Where the cursors were when a comparison was asked for, to tell at [`App::apply`] which ones
/// the user moved while it was being made.
#[derive(Clone)]
struct Marks<'a> {
    /// The command under the command list's cursor
    list: Option<&'a str>,
    cmd: &'a str,
    /// The tree row under the cursor, and the rows opened or closed by hand
    tree: Option<Vec<u32>>,
    open: HashMap<Vec<u32>, bool>,
    inspected: &'a str,
    detail: usize,
    impact: usize,
}

/// A link by what it leads to rather than by index, so it can be found in another snapshot; the
/// number counts the same link earlier in the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LinkId<'a> {
    Command(&'a str),
    Function(&'a str),
    Impact(&'a str, &'a str),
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
    views: u64,
    /// The helpers are making the search index of the view on screen
    indexing: Cell<bool>,
    /// The comparison asked for and not shown yet
    pub pending: Option<Request<'a>>,
    requests: u64,
    /// The cursors when the pending comparison was asked for
    marks: Option<Marks<'a>>,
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
    verdicts: OnceCell<Vec<Option<Verdict>>>,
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

/// Each graph node's crate as a number, so a pass over many nodes needs no string lookups.
fn node_crates(view: &View<'_>) -> (Vec<u32>, usize) {
    let g = &view.graph;
    let mut out = vec![u32::MAX; g.len()];
    let mut numbers: HashMap<&str, u32> = HashMap::new();
    // functions of one crate mostly come one after another: the last crate's number is reused
    // without hashing its name
    let mut last: Option<(&str, u32)> = None;
    for (i, (&id, f)) in view.snapshot.functions.iter().enumerate() {
        // the graph numbers the snapshot's functions first, in snapshot order
        let at = i as u32;
        let n = if g.is_function(at) && g.id(at) == id {
            Some(at)
        } else {
            g.node(id)
        };
        let Some(n) = n else { continue };
        let k = f.krate.as_str();
        let c = match last {
            Some((lk, c)) if lk == k => c,
            _ => {
                let next = numbers.len() as u32;
                let c = *numbers.entry(k).or_insert(next);
                last = Some((k, c));
                c
            }
        };
        out[n as usize] = c;
    }
    (out, numbers.len())
}

/// Percent-encoding for the address part after `#` (read with URLSearchParams).
fn enc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// One line of a code comparison: `' '`, `'-'` or `'+'`, the text, and its line in the old and
/// the new body.
pub type Op<'s> = (char, &'s str, Option<usize>, Option<usize>);

/// Line diff of two code bodies for display, as the web viewer's `lineDiff` (longest common
/// subsequence; at a tie the old line goes first).
pub fn line_diff<'s>(a: &'s str, b: &'s str) -> Vec<Op<'s>> {
    let (x, y): (Vec<&str>, Vec<&str>) = (a.split('\n').collect(), b.split('\n').collect());
    let (n, m) = (x.len(), y.len());
    let mut l = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            l[i][j] = if x[i] == y[j] {
                l[i + 1][j + 1] + 1
            } else {
                l[i + 1][j].max(l[i][j + 1])
            };
        }
    }
    let (mut out, mut i, mut j) = (Vec::new(), 0, 0);
    while i < n && j < m {
        if x[i] == y[j] {
            out.push((' ', x[i], Some(i), Some(j)));
            i += 1;
            j += 1;
        } else if l[i + 1][j] >= l[i][j + 1] {
            out.push(('-', x[i], Some(i), None));
            i += 1;
        } else {
            out.push(('+', y[j], None, Some(j)));
            j += 1;
        }
    }
    out.extend(
        x[i..]
            .iter()
            .enumerate()
            .map(|(k, s)| ('-', *s, Some(i + k), None)),
    );
    out.extend(
        y[j..]
            .iter()
            .enumerate()
            .map(|(k, s)| ('+', *s, None, Some(j + k))),
    );
    out
}

fn up(c: KeyCode) -> bool {
    matches!(c, KeyCode::Up | KeyCode::Char('k'))
}
fn down(c: KeyCode) -> bool {
    matches!(c, KeyCode::Down | KeyCode::Char('j'))
}

impl<'a> App<'a> {
    pub fn new(atlas: &'a Atlas) -> Result<Self, String> {
        Self::start(atlas, None::<fn(&Arc<Engine<'a>>) -> Helpers<'a>>)
    }

    /// As [`App::new`], with helpers (see [`crate::helpers`]) made from the engine as soon as it
    /// is: the history's verdicts are made there from then on, and the first snapshot's search index
    /// as soon as that snapshot is, while the rest of the app and the first screen are made here. A
    /// search or the history that comes before them waits for them.
    pub fn with_helpers(
        atlas: &'a Atlas,
        helpers: impl FnOnce(&Arc<Engine<'a>>) -> Helpers<'a>,
    ) -> Result<Self, String> {
        Self::start(atlas, Some(helpers))
    }

    fn start(
        atlas: &'a Atlas,
        helpers: Option<impl FnOnce(&Arc<Engine<'a>>) -> Helpers<'a>>,
    ) -> Result<Self, String> {
        let engine = Arc::new(Engine::new(atlas).map_err(|e| format!("policy 정규식: {e}"))?);
        let helpers = helpers.map(|make| make(&engine));
        let head = engine.history().len() - 1;
        // as the web viewer opens: the latest commit compared with the one before it
        let (diff_on, base) = (head > 0, head.saturating_sub(1));
        let cur = Cur::new(&engine, diff_on, base, head);
        let view = match &cur {
            Cur::Plain(v) => v,
            Cur::Compare { merged, .. } => &merged.view,
        };
        if view.snapshot.commands.is_empty() {
            return Err("커맨드가 없는 데이터".into());
        }
        // the search index (hundreds of milliseconds on a large atlas) and the history's verdicts
        // are made by the helpers from here, or else after the first screen while no key waits
        // (see `App::idle`)
        let indexing = (helpers.as_ref()).is_some_and(|h| {
            h.index
                .send((0, SearchIndex::empty(&view.snapshot)))
                .is_ok()
        });
        let stats = view.reach_counts();
        let crate_names = atlas
            .crates
            .iter()
            .map(|c| (c.id.as_str(), c.name.as_str()))
            .collect();
        let (node_crate, crate_count) = node_crates(view);
        let mut app = Self {
            node_crate,
            crate_count,
            atlas,
            engine,
            worker: None,
            helpers,
            views: 0,
            indexing: Cell::new(indexing),
            pending: None,
            requests: 0,
            marks: None,
            crate_names,
            lang: atlas.repo.lang(),
            diff_on,
            base,
            head,
            cur,
            verdicts: OnceCell::new(),
            middle: if diff_on {
                Middle::Impact
            } else {
                Middle::Tree
            },
            impact: Scroll::default(),
            status: None,
            stats,
            focus: Focus::Commands,
            mode: Mode::Normal,
            filter: String::new(),
            cmd: 0,
            cmds: Scroll::default(),
            open: HashMap::new(),
            rows: Vec::new(),
            rows_cut: false,
            tree: Scroll::default(),
            inspected: "",
            detail: Scroll::default(),
            page: 10,
            summary: None,
            chart_mark: None,
        };
        let start = atlas.ui.as_ref().and_then(|u| u.start.as_ref());
        let c0 = start
            .and_then(|s| s.command.as_deref())
            .and_then(|id| app.command_index(id))
            .unwrap_or(0);
        app.set_command(c0);
        let f0 = start
            .and_then(|s| s.function.as_deref())
            .and_then(|id| app.view().snapshot.functions.get_key_value(id))
            .map(|(&k, _)| k);
        if let Some(id) = f0 {
            app.reveal(c0, id);
        }
        app.cmds.cursor = app
            .visible_commands()
            .iter()
            .position(|&i| i == c0)
            .unwrap_or(0);
        app.cmds.follow = true;
        Ok(app)
    }

    /// Each commit's verdict against the one before it (`None` for the first). With helpers that
    /// are still making them, this waits for them.
    pub fn verdicts(&self) -> &[Option<Verdict>] {
        self.verdicts.get_or_init(|| {
            (self.helpers.as_ref())
                .filter(|h| h.verdicts_started.swap(true, Ordering::SeqCst))
                .and_then(|h| h.verdicts.recv().ok())
                .unwrap_or_else(|| self.engine.verdicts())
        })
    }

    /// The view on screen's search index, to be made by the helpers.
    fn send_index(&self) {
        let Some(h) = &self.helpers else {
            return;
        };
        let empty = SearchIndex::empty(&self.view().snapshot);
        self.indexing.set(h.index.send((self.views, empty)).is_ok());
    }

    /// Puts in the search index the helpers made for the view on screen once it has come; with
    /// `wait`, waits for it. When they are gone, the index is made here instead.
    fn index_in(&self, wait: bool) {
        let Some(h) = self.helpers.as_ref().filter(|_| self.indexing.get()) else {
            return;
        };
        loop {
            let got = if wait {
                h.indexed.recv().map_err(|_| TryRecvError::Disconnected)
            } else {
                h.indexed.try_recv()
            };
            match got {
                Ok((n, index)) if n == self.views => {
                    self.view().set_search_index(index);
                    break;
                }
                // made for a view no longer on screen
                Ok(_) => {}
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => break,
            }
        }
        self.indexing.set(false);
    }

    /// Work done while no key waits, a little at a time: the search index of the snapshot on
    /// screen (as the web viewer builds it while the page is idle), then the history's verdicts.
    /// With helpers, they make these and this puts them in as they come (see [`App::waiting`]).
    /// True when there is none left. A search or the history before that makes (or waits for)
    /// what it needs at once; the results are the same however and wherever the work is done.
    pub fn idle(&self) -> bool {
        self.index_in(false);
        if !self.indexing.get() && !self.view().prepare_search(IDLE_STEP) {
            return false;
        }
        if self.verdicts.get().is_none() {
            match self.helpers.as_ref().map(|h| h.verdicts.try_recv()) {
                Some(Ok(v)) => {
                    let _ = self.verdicts.set(v);
                }
                Some(Err(TryRecvError::Empty)) => return false,
                _ => {
                    self.verdicts();
                }
            }
        }
        !self.indexing.get()
    }

    /// Whether what [`App::idle`] waits for is being made by the helpers, so that calling it again
    /// at once would only look for it.
    pub fn waiting(&self) -> bool {
        self.indexing.get() || (self.helpers.is_some() && self.verdicts.get().is_none())
    }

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

    /// Shows another comparison (or one snapshot when `on` is false), keeping the command and the
    /// function when the new snapshot has them. With a worker the screen changes when the result
    /// comes back (see [`App::apply`]).
    pub fn set_range(&mut self, on: bool, base: usize, head: usize) {
        let last = self.engine.history().len() - 1;
        let head = head.min(last);
        let on = on && head > 0;
        let base = if on {
            base.min(head - 1)
        } else {
            base.min(head)
        };
        self.requests += 1;
        if self.pending.is_none() {
            self.marks = Some(self.marks());
        }
        let req = Request {
            seq: self.requests,
            on,
            base,
            head,
            command: Some(self.command().id.as_str()),
        };
        if let Some(w) = &self.worker
            && w.send(Job::Compute(req)).is_ok()
        {
            self.pending = Some(req);
            return;
        }
        self.pending = Some(req);
        let ready = compute(&self.engine, req);
        self.apply(ready);
    }

    /// Puts a computed comparison on screen, unless a newer one was asked for since. Returns
    /// whether it did.
    ///
    /// The command and the function stay as before. A cursor the user moved while the comparison
    /// was being made (in the command list, the tree, the function panel or the impact pane) stays
    /// on the same command, tree path or link when the new snapshot has it.
    pub fn apply(&mut self, ready: Ready<'a>) -> bool {
        if self.pending != Some(ready.req) {
            if let Some(w) = &self.worker {
                let _ = w.send(Job::Free(ready.cur));
            }
            return false;
        }
        self.pending = None;
        let now = self.marks();
        let was = self.marks.take().unwrap_or_else(|| now.clone());
        let keep_list = now.list.filter(|_| was.list != now.list);
        let keep_tree = (was.cmd != now.cmd
            || was.tree != now.tree
            || was.open != now.open
            || was.inspected != now.inspected)
            .then(|| {
                let path = self.ids_along(now.tree.as_deref()?)?;
                let open: Vec<_> = (self.open.iter())
                    .filter_map(|(k, &v)| Some((self.ids_along(k)?, v)))
                    .collect();
                Some((path, open))
            })
            .flatten();
        let links = |a: &Self, at: usize, impact: bool| {
            let all = if impact { a.impact_links() } else { a.links() };
            let l = a.link_id(*all.get(at)?);
            let nth = all[..at].iter().filter(|&&x| a.link_id(x) == l).count();
            Some((l, nth))
        };
        let keep_detail = ((was.inspected, was.detail) != (now.inspected, now.detail))
            .then(|| links(self, self.detail.cursor, false))
            .flatten()
            .map(|l| (l, self.detail.offset));
        let keep_impact = (was.impact != now.impact)
            .then(|| links(self, self.impact.cursor, true))
            .flatten();
        let Request { on, base, head, .. } = ready.req;
        let cmd_id = self.command().id.as_str();
        let insp = self.inspected;
        self.diff_on = on;
        self.base = base;
        self.head = head;
        let old = std::mem::replace(&mut self.cur, ready.cur);
        self.views += 1;
        self.send_index();
        if let Some(w) = &self.worker {
            // sending gives it back when the worker has ended; then it is freed here
            let _ = w.send(Job::Free(old));
        }
        self.stats = ready.stats;
        (self.node_crate, self.crate_count) = (ready.node_crate, ready.crate_count);
        self.impact = Scroll::default();
        let ci = self.command_index(cmd_id).unwrap_or(0);
        self.set_command(ci);
        if let Some((&id, _)) = self.view().snapshot.functions.get_key_value(insp) {
            self.reveal(ci, id);
        }
        let visible = self.visible_commands();
        let commands = &self.view().snapshot.commands;
        let list = keep_list.and_then(|id| visible.iter().position(|&i| commands[i].id == id));
        self.cmds.cursor = list
            .or_else(|| visible.iter().position(|&i| i == ci))
            .unwrap_or(0);
        self.cmds.follow = true;
        if self.command().id != cmd_id {
            return true;
        }
        if let Some((path, open)) = keep_tree {
            self.keep_tree(&path, &open);
        }
        let find = |a: &Self, (l, nth): (LinkId<'a>, usize), all: Vec<Link<'a>>| {
            (all.iter().enumerate())
                .filter(|&(_, &x)| a.link_id(x) == l)
                .nth(nth)
                .map(|(i, _)| i)
        };
        if let Some((l, offset)) = keep_detail
            && let Some(i) = find(self, l, self.links())
        {
            self.detail = Scroll {
                cursor: i,
                offset,
                follow: true,
            };
        }
        if let Some(l) = keep_impact
            && let Some(i) = find(self, l, self.impact_links())
        {
            self.impact.cursor = i;
            self.impact.follow = true;
        }
        true
    }

    fn marks(&self) -> Marks<'a> {
        let commands = &self.view().snapshot.commands;
        Marks {
            list: (self.visible_commands().get(self.cmds.cursor)).map(|&i| commands[i].id.as_str()),
            cmd: self.command().id.as_str(),
            tree: self.rows.get(self.tree.cursor).map(|r| r.key.clone()),
            open: self.open.clone(),
            inspected: self.inspected,
            detail: self.detail.cursor,
            impact: self.impact.cursor,
        }
    }

    fn link_id(&self, l: Link<'a>) -> LinkId<'a> {
        let commands = &self.view().snapshot.commands;
        match l {
            Link::Command(ci) => LinkId::Command(commands[ci].id.as_str()),
            Link::Function(id) => LinkId::Function(id),
            Link::Impact(ci, via) => LinkId::Impact(commands[ci].id.as_str(), via),
        }
    }

    /// The functions a tree key goes through from the current command's handler, each with the
    /// count of the same callee earlier among its caller's edges.
    fn ids_along(&self, key: &[u32]) -> Option<Vec<(&'a str, usize)>> {
        let s = &self.view().snapshot;
        let (mut id, _) = s.functions.get_key_value(self.command().root.as_str())?;
        let mut out = Vec::new();
        for &i in key {
            let kids = s.edges.get(*id)?;
            let to = kids.get(i as usize)?.to.as_str();
            let nth = kids[..i as usize].iter().filter(|e| e.to == to).count();
            (id, _) = s.functions.get_key_value(to)?;
            out.push((*id, nth));
        }
        Some(out)
    }

    /// The tree key of such a path in the snapshot on screen.
    fn key_along(&self, path: &[(&str, usize)]) -> Option<Vec<u32>> {
        let s = &self.view().snapshot;
        let mut id = self.command().root.as_str();
        let mut key = Vec::new();
        for &(to, nth) in path {
            let kids = s.edges.get(id)?;
            let (at, _) = (kids.iter().enumerate())
                .filter(|(_, e)| e.to == to)
                .nth(nth)?;
            key.push(at as u32);
            id = to;
        }
        Some(key)
    }

    /// Puts the tree's cursor back on the row the user chose, with the rows they opened or closed,
    /// when the snapshot on screen has that path.
    fn keep_tree(&mut self, path: &[(&'a str, usize)], open: &[(Vec<(&'a str, usize)>, bool)]) {
        let Some(key) = self.key_along(path) else {
            return;
        };
        let mut map: HashMap<Vec<u32>, bool> = (open.iter())
            .filter_map(|(p, v)| Some((self.key_along(p)?, *v)))
            .collect();
        for n in 0..key.len() {
            map.insert(key[..n].to_vec(), true);
        }
        let (old_open, old_tree) = (std::mem::replace(&mut self.open, map), self.tree);
        self.rebuild();
        match self.rows.iter().position(|r| r.key == key) {
            Some(p) => {
                self.tree.cursor = p;
                self.tree.follow = true;
            }
            None => {
                // cut off at MAX_ROWS: the tree as the comparison showed it
                self.open = old_open;
                self.rebuild();
                self.tree = old_tree;
            }
        }
    }

    /// The web viewer's commit click: the commit against the one before it (the base alone).
    pub fn choose_commit(&mut self, i: usize) {
        if i == 0 {
            self.set_range(false, 0, 0);
        } else {
            self.set_range(true, i - 1, i);
        }
    }

    pub fn choose_base(&mut self, b: usize) {
        let last = self.engine.history().len() - 1;
        let b = b.min(last.saturating_sub(1));
        let (_, _, head) = self.target();
        let h = if b >= head { b + 1 } else { head };
        self.set_range(true, b, h);
    }

    pub fn choose_head(&mut self, h: usize) {
        if h == 0 {
            return self.choose_commit(0);
        }
        let (_, base, _) = self.target();
        let b = if base >= h { h - 1 } else { base };
        self.set_range(true, b, h);
    }

    pub fn toggle_diff(&mut self) {
        let (on, base, head) = self.target();
        if on {
            self.set_range(false, base, head);
        } else {
            let h = head.max(1);
            self.set_range(true, base.min(h - 1), h);
        }
    }

    /// The state as the web viewer's address part after `#`: map view, command, function, and the
    /// compared commits (`h` alone when the comparison is off).
    pub fn web_hash(&self) -> String {
        let h = self.engine.history();
        let mut s = format!(
            "v=graph&c={}&f={}",
            enc(&self.command().id),
            enc(self.inspected)
        );
        if self.diff_on {
            s.push_str(&format!("&b={}", enc(h.sha(self.base))));
        }
        s.push_str(&format!("&h={}", enc(h.sha(self.head))));
        s
    }

    /// The selectable rows of the impact pane: affected commands, then changed functions.
    pub fn impact_links(&self) -> Vec<Link<'a>> {
        let (Some(d), Some(m)) = (self.diff(), self.merged()) else {
            return Vec::new();
        };
        let s = &self.view().snapshot;
        let mut out: Vec<Link<'a>> = d
            .impact
            .iter()
            .filter_map(|x| {
                let ci = self.command_index(&x.command)?;
                let (&via, _) = s.functions.get_key_value(x.via.as_str())?;
                Some(Link::Impact(ci, via))
            })
            .collect();
        out.extend(m.changes.keys().map(|&id| Link::Function(id)));
        out
    }

    pub fn command(&self) -> &'a Command {
        self.view().snapshot.commands[self.cmd]
    }

    pub fn function(&self, id: &str) -> Option<&'a Function> {
        self.view().snapshot.functions.get(id).copied()
    }

    /// What the data's `crates` are: crates in Rust data, targets in C/C++, modules in Tcl/Python.
    pub fn unit(&self) -> &'static str {
        match self.lang {
            Lang::Rust => "crate",
            Lang::C | Lang::Cpp => "타깃",
            Lang::Python | Lang::Tcl | Lang::TypeScript | Lang::JavaScript => "모듈",
            Lang::Go => "패키지",
        }
    }

    /// The language in a sentence ("바뀐 Rust 함수").
    pub fn lang_word(&self) -> &'static str {
        match self.lang {
            Lang::Rust => "Rust",
            Lang::C => "C",
            Lang::Cpp => "C++",
            Lang::Python => "Python",
            Lang::Tcl => "Tcl",
            Lang::TypeScript => "TypeScript",
            Lang::JavaScript => "JavaScript",
            Lang::Go => "Go",
        }
    }

    /// A function name for `w` columns: as it is in Rust data (the pane cuts it), shortened where
    /// it is least missed in C and C++ data (`text::short_name`).
    pub fn name_in(&self, name: &str, w: usize) -> String {
        if self.lang.is_c_family() {
            crate::text::short_name(name, w.max(8))
        } else {
            name.to_string()
        }
    }

    pub fn crate_name(&self, id: &str) -> &'a str {
        self.crate_names.get(id).copied().unwrap_or("")
    }

    /// In C and C++ data, the target of a command's handler when another command of the snapshot
    /// has the same verb and label (programs of one repository serving `GET /orders` each), else
    /// `None`. Rust data is drawn as before, though a commit there can add a second command of the
    /// same verb and path (the viewer has the same rule).
    pub fn command_target(&self, c: &Command) -> Option<&'a str> {
        if !self.lang.is_c_family() {
            return None;
        }
        let s = &self.view().snapshot;
        let same = s
            .commands
            .iter()
            .any(|o| o.id != c.id && o.verb == c.verb && o.label == c.label);
        if !same {
            return None;
        }
        let f = s.functions.get(c.root.as_str())?;
        Some(self.crate_name(&f.krate)).filter(|n| !n.is_empty())
    }

    pub fn command_index(&self, id: &str) -> Option<usize> {
        self.view()
            .snapshot
            .commands
            .iter()
            .position(|c| c.id == id)
    }

    fn index_of(&self, c: &Command) -> usize {
        self.view()
            .snapshot
            .commands
            .iter()
            .position(|&x| std::ptr::eq(x, c))
            .unwrap_or(0)
    }

    /// Command indices in list order: groups in order of first appearance, commands in data order
    /// within each, keeping those whose verb, label or description contain the filter.
    pub fn visible_commands(&self) -> Vec<usize> {
        let f = self.filter.trim().to_lowercase();
        let mut groups: Vec<(&str, Vec<usize>)> = Vec::new();
        for (i, c) in self.view().snapshot.commands.iter().enumerate() {
            if !f.is_empty() {
                let text = format!("{} {} {}", c.verb, c.label, c.desc.as_deref().unwrap_or(""));
                if !text.to_lowercase().contains(&f) {
                    continue;
                }
            }
            match groups.iter_mut().find(|(g, _)| *g == c.group) {
                Some((_, v)) => v.push(i),
                None => groups.push((c.group.as_str(), vec![i])),
            }
        }
        groups.into_iter().flat_map(|(_, v)| v).collect()
    }

    /// The function the tree's cursor is on changed: the function panel shows it from the top.
    pub(crate) fn inspect(&mut self, id: &'a str) {
        self.inspected = id;
        self.detail = Scroll {
            follow: true,
            ..Scroll::default()
        };
    }

    pub fn set_command(&mut self, i: usize) {
        self.cmd = i;
        self.open.clear();
        self.summary = None;
        self.rebuild();
        self.tree = Scroll {
            follow: true,
            ..Scroll::default()
        };
        let root = self.command().root.as_str();
        self.inspect(root);
    }

    pub fn rebuild(&mut self) {
        let mut rows = Vec::new();
        let mut cut = false;
        let s = &self.view().snapshot;
        if let Some((&root, _)) = s.functions.get_key_value(self.command().root.as_str()) {
            let mut walk = Walk {
                app: self,
                seen: HashSet::new(),
                anc: Vec::new(),
                key: Vec::new(),
                rows: &mut rows,
                cut: &mut cut,
            };
            walk.visit(root, 1, None, vec![None]);
        }
        self.rows = rows;
        self.rows_cut = cut;
        self.tree.cursor = self.tree.cursor.min(self.rows.len().saturating_sub(1));
    }

    /// Shows `id` under command `ci`: the tree opens along the shortest path and selects it.
    pub fn reveal(&mut self, ci: usize, id: &'a str) {
        if ci != self.cmd {
            self.set_command(ci);
            self.cmds.cursor = self
                .visible_commands()
                .iter()
                .position(|&i| i == ci)
                .unwrap_or(0);
            self.cmds.follow = true;
        }
        let cmd = self.command().id.as_str();
        if let Some((ids, edges)) = self.view().path_to(cmd, id) {
            let mut key = Vec::new();
            for (i, e) in edges.iter().enumerate() {
                self.open.insert(key.clone(), true);
                let kids = self
                    .view()
                    .snapshot
                    .edges
                    .get(ids[i])
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let at = kids
                    .iter()
                    .position(|&k| std::ptr::eq(k, *e))
                    .or_else(|| kids.iter().position(|k| k.to == ids[i + 1]))
                    .unwrap_or(0);
                key.push(at as u32);
            }
            self.rebuild();
            if let Some(p) = self.rows.iter().position(|r| r.key == key) {
                self.tree.cursor = p;
                self.tree.follow = true;
            }
        }
        self.inspect(id);
    }

    /// A function link: under the current command when it reaches it, else under the nearest
    /// command, else only shown in the function panel.
    pub fn inspect_link(&mut self, id: &'a str) {
        if self
            .view()
            .path_to(self.command().id.as_str(), id)
            .is_some()
        {
            self.reveal(self.cmd, id);
        } else if let Some(k) = self.view().nearest_command(id) {
            let ci = self.index_of(k.command);
            self.reveal(ci, id);
        } else {
            self.inspect(id);
        }
    }

    /// The selectable rows of the function panel, in order: kinship, callers, callees.
    pub fn links(&self) -> Vec<Link<'a>> {
        let id = self.inspected;
        let mut out: Vec<Link<'a>> = self
            .view()
            .kinship(id)
            .iter()
            .map(|k| Link::Command(self.index_of(k.command)))
            .collect();
        out.extend(
            self.view()
                .callers(id)
                .into_iter()
                .map(|(from, _, _)| Link::Function(from)),
        );
        out.extend(
            self.view()
                .snapshot
                .edges
                .get(id)
                .into_iter()
                .flatten()
                .map(|e| Link::Function(e.to.as_str())),
        );
        out
    }

    fn follow(&mut self, link: Link<'a>) {
        match link {
            Link::Command(ci) => {
                let id = self.inspected;
                self.reveal(ci, id);
            }
            Link::Function(x) => self.inspect_link(x),
            Link::Impact(ci, via) => {
                self.reveal(ci, via);
                self.middle = Middle::Tree;
            }
        }
    }

    fn move_tree(&mut self, to: usize) {
        if self.rows.is_empty() {
            return;
        }
        self.tree.cursor = to.min(self.rows.len() - 1);
        self.tree.follow = true;
        let id = self.rows[self.tree.cursor].id;
        self.inspect(id);
    }

    fn set_open(&mut self, row: usize, open: bool) {
        let r = &self.rows[row];
        if r.can_open && r.open != open {
            self.open.insert(r.key.clone(), open);
            self.rebuild();
        }
    }

    pub fn key(&mut self, k: KeyEvent) -> Action {
        if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
            return Action::Quit;
        }
        self.status = None;
        match std::mem::replace(&mut self.mode, Mode::Normal) {
            Mode::Normal => return self.normal(k),
            Mode::Help => {}
            Mode::Filter => match k.code {
                KeyCode::Enter => {}
                KeyCode::Esc => self.set_filter(String::new()),
                KeyCode::Backspace => {
                    let mut f = self.filter.clone();
                    f.pop();
                    self.set_filter(f);
                    self.mode = Mode::Filter;
                }
                KeyCode::Char(c) => {
                    let f = format!("{}{c}", self.filter);
                    self.set_filter(f);
                    self.mode = Mode::Filter;
                }
                _ => self.mode = Mode::Filter,
            },
            Mode::Search(mut q) => match k.code {
                KeyCode::Esc => {}
                KeyCode::Enter if !q.trim().is_empty() => {
                    self.index_in(true);
                    let hits = self
                        .view()
                        .search(&q)
                        .into_iter()
                        .map(|h| Hit {
                            f: h.function,
                            score: h.score,
                            near: self.view().nearest_command(&h.function.id),
                        })
                        .collect();
                    self.mode = Mode::Results {
                        q,
                        hits,
                        sc: Scroll::default(),
                    };
                }
                KeyCode::Backspace => {
                    q.pop();
                    self.mode = Mode::Search(q);
                }
                KeyCode::Char(c) => {
                    q.push(c);
                    self.mode = Mode::Search(q);
                }
                _ => self.mode = Mode::Search(q),
            },
            Mode::Results { q, hits, mut sc } => match k.code {
                KeyCode::Esc | KeyCode::Char('q') => {}
                KeyCode::Char('/') => self.mode = Mode::Search(q),
                KeyCode::Enter => {
                    if let Some(h) = hits.get(sc.cursor) {
                        let id = h.f.id.as_str();
                        match &h.near {
                            Some(n) => {
                                let ci = self.index_of(n.command);
                                self.reveal(ci, id);
                            }
                            None => self.inspect(id),
                        }
                        self.focus = Focus::Tree;
                    }
                }
                c => {
                    if up(c) {
                        sc.cursor = sc.cursor.saturating_sub(1);
                    } else if down(c) {
                        sc.cursor = (sc.cursor + 1).min(hits.len().saturating_sub(1));
                    }
                    sc.follow = true;
                    self.mode = Mode::Results { q, hits, sc };
                }
            },
            Mode::History { mut sc } => {
                let n = self.engine.history().len();
                match k.code {
                    KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('r') => return Action::None,
                    KeyCode::Enter => return self.after(|a| a.choose_commit(sc.cursor)),
                    KeyCode::Char('b') => return self.after(|a| a.choose_base(sc.cursor)),
                    KeyCode::Char('h') => return self.after(|a| a.choose_head(sc.cursor)),
                    c if up(c) => sc.cursor = sc.cursor.saturating_sub(1),
                    c if down(c) => sc.cursor = (sc.cursor + 1).min(n - 1),
                    KeyCode::Home | KeyCode::Char('g') => sc.cursor = 0,
                    KeyCode::End | KeyCode::Char('G') => sc.cursor = n - 1,
                    _ => {}
                }
                sc.follow = true;
                self.mode = Mode::History { sc };
            }
            Mode::Chart { mut sc } => {
                let picks = self.chart_picks();
                let (n, page) = (picks.len(), usize::from(self.page.max(2)) / 2);
                match k.code {
                    KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('s') => return Action::None,
                    KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => {
                        if let Some(&p) = picks.get(sc.cursor)
                            && self.chart_go(p)
                        {
                            return Action::None;
                        }
                    }
                    KeyCode::Char('x') => self.chart_mark = None,
                    c if up(c) => sc.cursor = sc.cursor.saturating_sub(1),
                    c if down(c) => sc.cursor = (sc.cursor + 1).min(n.saturating_sub(1)),
                    KeyCode::PageUp => sc.cursor = sc.cursor.saturating_sub(page),
                    KeyCode::PageDown | KeyCode::Char(' ') => {
                        sc.cursor = (sc.cursor + page).min(n.saturating_sub(1))
                    }
                    KeyCode::Home | KeyCode::Char('g') => sc.cursor = 0,
                    KeyCode::End | KeyCode::Char('G') => sc.cursor = n.saturating_sub(1),
                    _ => {}
                }
                sc.follow = true;
                self.mode = Mode::Chart { sc };
            }
            Mode::Code { offset } => {
                let page = usize::from(self.page.max(2)) - 1;
                let offset = match k.code {
                    KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('c') => return Action::None,
                    c if up(c) => offset.saturating_sub(1),
                    c if down(c) => offset + 1,
                    KeyCode::PageUp => offset.saturating_sub(page),
                    KeyCode::PageDown | KeyCode::Char(' ') => offset + page,
                    KeyCode::Home | KeyCode::Char('g') => 0,
                    KeyCode::End | KeyCode::Char('G') => usize::MAX / 2,
                    _ => offset,
                };
                self.mode = Mode::Code { offset };
            }
        }
        Action::None
    }

    fn after(&mut self, f: impl FnOnce(&mut Self)) -> Action {
        f(self);
        Action::None
    }

    fn set_filter(&mut self, f: String) {
        self.filter = f;
        self.cmds = Scroll {
            follow: true,
            ..Scroll::default()
        };
        if let Some(p) = self.visible_commands().iter().position(|&i| i == self.cmd) {
            self.cmds.cursor = p;
        }
    }

    fn normal(&mut self, k: KeyEvent) -> Action {
        let page = usize::from(self.page.max(2)) - 1;
        match k.code {
            KeyCode::Char('q') => return Action::Quit,
            KeyCode::Tab => self.focus = self.focus.step(1),
            KeyCode::BackTab => self.focus = self.focus.step(-1),
            KeyCode::Char('1') => self.focus = Focus::Commands,
            KeyCode::Char('2') => self.focus = Focus::Tree,
            KeyCode::Char('3') => self.focus = Focus::Detail,
            KeyCode::Char('?') => self.mode = Mode::Help,
            KeyCode::Char('/') => self.mode = Mode::Search(String::new()),
            KeyCode::Char('c') => self.mode = Mode::Code { offset: 0 },
            KeyCode::Char('f') => {
                self.focus = Focus::Commands;
                self.mode = Mode::Filter;
            }
            KeyCode::Char('i') => {
                self.middle = Middle::Impact;
                self.focus = Focus::Tree;
            }
            KeyCode::Char('t') => {
                self.middle = Middle::Tree;
                self.focus = Focus::Tree;
            }
            KeyCode::Char('r') => {
                self.mode = Mode::History {
                    sc: Scroll {
                        cursor: self.target().2,
                        offset: 0,
                        follow: true,
                    },
                }
            }
            KeyCode::Char('d') => self.toggle_diff(),
            KeyCode::Char('s') if self.chart().is_some() => self.open_chart(),
            KeyCode::Char('[') if self.target().2 > 0 => self.choose_commit(self.target().2 - 1),
            KeyCode::Char(']') if self.target().2 + 1 < self.engine.history().len() => {
                self.choose_commit(self.target().2 + 1)
            }
            KeyCode::Char('o') => return Action::Open(self.web_hash()),
            KeyCode::Char('y') => match self.diff() {
                Some(d) => return Action::Copy(crate::impact::test_command(self, d)),
                None => self.status = Some("비교가 꺼져 있어 복사할 테스트 명령이 없습니다".into()),
            },
            c if self.focus == Focus::Tree && self.middle == Middle::Impact => {
                let n = self.impact_links().len();
                match c {
                    c if up(c) => {
                        self.impact.cursor = self.impact.cursor.saturating_sub(1);
                        self.impact.follow = true;
                    }
                    c if down(c) => {
                        self.impact.cursor = (self.impact.cursor + 1).min(n.saturating_sub(1));
                        self.impact.follow = true;
                    }
                    KeyCode::PageUp => {
                        self.impact.offset = self.impact.offset.saturating_sub(page);
                        self.impact.follow = false;
                    }
                    KeyCode::PageDown | KeyCode::Char(' ') => {
                        self.impact.offset += page;
                        self.impact.follow = false;
                    }
                    KeyCode::Home | KeyCode::Char('g') => {
                        self.impact = Scroll {
                            follow: true,
                            ..Scroll::default()
                        };
                    }
                    KeyCode::End | KeyCode::Char('G') => {
                        self.impact.cursor = n.saturating_sub(1);
                        self.impact.follow = true;
                    }
                    KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => {
                        if let Some(&l) = self.impact_links().get(self.impact.cursor) {
                            self.follow(l);
                        }
                    }
                    _ => {}
                }
            }
            c => match self.focus {
                Focus::Commands => {
                    let n = self.visible_commands().len();
                    let cur = &mut self.cmds.cursor;
                    match c {
                        KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => {
                            if let Some(&i) = self.visible_commands().get(self.cmds.cursor) {
                                // the web viewer keeps the function when the new command reaches it
                                let keep = self.inspected;
                                self.set_command(i);
                                if self.view().path_to(&self.command().id, keep).is_some() {
                                    self.reveal(i, keep);
                                }
                                self.middle = Middle::Tree;
                                self.focus = Focus::Tree;
                            }
                        }
                        c if up(c) => *cur = cur.saturating_sub(1),
                        c if down(c) => *cur = (*cur + 1).min(n.saturating_sub(1)),
                        KeyCode::PageUp => *cur = cur.saturating_sub(page / 2),
                        KeyCode::PageDown => *cur = (*cur + page / 2).min(n.saturating_sub(1)),
                        KeyCode::Home | KeyCode::Char('g') => *cur = 0,
                        KeyCode::End | KeyCode::Char('G') => *cur = n.saturating_sub(1),
                        _ => {}
                    }
                    self.cmds.follow = true;
                }
                Focus::Tree => {
                    let at = self.tree.cursor;
                    match c {
                        c if up(c) => self.move_tree(at.saturating_sub(1)),
                        c if down(c) => self.move_tree(at + 1),
                        KeyCode::PageUp => self.move_tree(at.saturating_sub(page)),
                        KeyCode::PageDown => self.move_tree(at + page),
                        KeyCode::Home | KeyCode::Char('g') => self.move_tree(0),
                        KeyCode::End | KeyCode::Char('G') => self.move_tree(usize::MAX),
                        _ if self.rows.is_empty() => {}
                        KeyCode::Enter | KeyCode::Char(' ') => {
                            let open = self.rows[at].open;
                            self.set_open(at, !open);
                        }
                        KeyCode::Right | KeyCode::Char('l') => {
                            if self.rows[at].can_open && !self.rows[at].open {
                                self.set_open(at, true);
                            } else if self.rows[at].open {
                                self.move_tree(at + 1);
                            }
                        }
                        KeyCode::Left | KeyCode::Char('h') => {
                            if self.rows[at].open {
                                self.set_open(at, false);
                            } else {
                                let d = self.rows[at].depth;
                                if let Some(p) = self.rows[..at].iter().rposition(|r| r.depth < d) {
                                    self.move_tree(p);
                                }
                            }
                        }
                        _ => {}
                    }
                }
                Focus::Detail => {
                    let n = self.links().len();
                    match c {
                        c if up(c) => {
                            self.detail.cursor = self.detail.cursor.saturating_sub(1);
                            self.detail.follow = true;
                        }
                        c if down(c) => {
                            self.detail.cursor = (self.detail.cursor + 1).min(n.saturating_sub(1));
                            self.detail.follow = true;
                        }
                        KeyCode::PageUp => {
                            self.detail.offset = self.detail.offset.saturating_sub(page);
                            self.detail.follow = false;
                        }
                        KeyCode::PageDown | KeyCode::Char(' ') => {
                            self.detail.offset += page;
                            self.detail.follow = false;
                        }
                        KeyCode::Home | KeyCode::Char('g') => {
                            self.detail = Scroll {
                                follow: true,
                                ..Scroll::default()
                            };
                        }
                        KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => {
                            if let Some(&l) = self.links().get(self.detail.cursor) {
                                self.follow(l);
                            }
                        }
                        KeyCode::Left | KeyCode::Char('h') => self.focus = Focus::Tree,
                        _ => {}
                    }
                }
            },
        }
        Action::None
    }
}

struct Walk<'w, 'a> {
    app: &'w App<'a>,
    seen: HashSet<(&'a str, Vec<Option<&'a str>>)>,
    anc: Vec<(&'a str, Vec<Option<&'a str>>)>,
    key: Vec<u32>,
    rows: &'w mut Vec<TreeRow<'a>>,
    cut: &'w mut bool,
}

impl<'a> Walk<'_, 'a> {
    /// Rows in reading order: a function, then its callees when it is open. A function opens by
    /// itself above level 3 when it has callees, is not its own ancestor and has no row above.
    fn visit(
        &mut self,
        id: &'a str,
        depth: u32,
        edge: Option<&'a Edge>,
        contexts: Vec<Option<&'a str>>,
    ) {
        if self.rows.len() >= MAX_ROWS {
            *self.cut = true;
            return;
        }
        let s = &self.app.view().snapshot;
        let kids: &[&'a Edge] = s.edges.get(id).map(Vec::as_slice).unwrap_or(&[]);
        let active: Vec<_> = kids
            .iter()
            .enumerate()
            .filter_map(|(i, &e)| {
                // A row has one key per edge. Carry all valid receiver contexts
                // on it so opening the row cannot admit an unrelated receiver.
                let mut next: Vec<_> = contexts.iter().flat_map(|&ctx| e.step_ctx(ctx)).collect();
                next.sort_unstable();
                next.dedup();
                (!next.is_empty()).then_some((i, e, next))
            })
            .collect();
        let state = (id, contexts);
        let cyc = self.anc.contains(&state);
        let dup = !self.seen.insert(state.clone());
        let can_open = !active.is_empty() && !cyc;
        let auto = can_open && !dup && depth < AUTO_DEPTH;
        let open = can_open && self.app.open.get(&self.key).copied().unwrap_or(auto);
        self.rows.push(TreeRow {
            key: self.key.clone(),
            id,
            depth,
            edge,
            can_open,
            open,
            dup,
            cyc,
        });
        if !open {
            return;
        }
        self.anc.push(state);
        for (i, e, next_ctx) in active {
            if let Some((&to, _)) = s.functions.get_key_value(e.to.as_str()) {
                self.key.push(i as u32);
                self.visit(to, depth + 1, Some(e), next_ctx);
                self.key.pop();
            }
        }
        self.anc.pop();
    }
}
