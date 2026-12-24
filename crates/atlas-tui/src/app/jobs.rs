use super::{App, Cur, Link, Scroll};
use atlas_engine::{Engine, SearchIndex, Verdict, View};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};

/// Functions [`App::idle`] adds to the search index at a time: a few milliseconds on a large atlas,
/// so a key pressed meanwhile waits no longer than that.
const IDLE_STEP: usize = 256;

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

impl<'a> Cur<'a> {
    fn view(&self) -> &View<'a> {
        match self {
            Cur::Plain(v) => v,
            Cur::Compare { merged, .. } => &merged.view,
        }
    }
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
    let view = cur.view();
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
pub(super) struct Marks<'a> {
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

/// Each graph node's crate as a number, so a pass over many nodes needs no string lookups.
pub(super) fn node_crates(view: &View<'_>) -> (Vec<u32>, usize) {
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

impl<'a> App<'a> {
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
    pub(super) fn index_in(&self, wait: bool) {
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
    /// whether the screen has to be drawn again: a snapshot without commands is not shown, and the
    /// status line says so.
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
        // every pane needs a command: a commit without any keeps the comparison on screen
        if ready.cur.view().snapshot.commands.is_empty() {
            self.marks = None;
            if let Some(w) = &self.worker {
                let _ = w.send(Job::Free(ready.cur));
            }
            self.status = Some("커맨드가 없는 커밋이라 화면을 바꾸지 않음".into());
            return true;
        }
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
        let link_at = |all: Vec<Link<'a>>, at: usize| {
            let l = self.link_id(*all.get(at)?);
            let nth = all[..at].iter().filter(|&&x| self.link_id(x) == l).count();
            Some((l, nth))
        };
        let keep_detail = ((was.inspected, was.detail) != (now.inspected, now.detail))
            .then(|| link_at(self.links(), self.detail.cursor))
            .flatten()
            .map(|l| (l, self.detail.offset));
        let keep_impact = (was.impact != now.impact)
            .then(|| link_at(self.impact_links(), self.impact.cursor))
            .flatten();
        let cmd_id = now.cmd;
        self.install_comparison(ready, keep_list);
        if self.command().id != cmd_id {
            return true;
        }
        if let Some((path, open)) = keep_tree {
            self.keep_tree(&path, &open);
        }
        self.restore_links(keep_detail, keep_impact);
        true
    }

    fn restore_links(
        &mut self,
        keep_detail: Option<((LinkId<'a>, usize), usize)>,
        keep_impact: Option<(LinkId<'a>, usize)>,
    ) {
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
    }

    fn install_comparison(&mut self, ready: Ready<'a>, keep_list: Option<&str>) {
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use atlas_model::Atlas;
    use pretty_assertions::assert_eq;
    use serde_json::{Value, json};

    /// Three commits with 12, 0 and 12 commands.
    fn history() -> Atlas {
        let commands: Vec<Value> = (0..12)
            .map(|i| {
                json!({"id": format!("bin:c{i}"), "group": "bin", "verb": "RUN",
                       "label": format!("c{i}"), "root": "f"})
            })
            .collect();
        let ids: Vec<&Value> = commands.iter().map(|c| &c["id"]).collect();
        Atlas::from_value(json!({
            "schema": atlas_model::SCHEMA, "repo": {"name": "t"},
            "crates": [{"id": "app", "name": "app"}],
            "base": {
                "commit": {"sha": "s0"},
                "functions": [{"id": "f", "crate": "app", "name": "f", "file": "src/a.rs",
                               "line": 1, "code": "fn f() {}", "hash": "h"}],
                "edges": [], "commands": commands,
            },
            "commits": [
                {"sha": "s1", "title": "drop", "delta": {"commands": {"removed": ids}}},
                {"sha": "s2", "title": "back", "delta": {"commands": {"added": commands}}},
            ],
        }))
        .expect("atlas")
    }

    #[test]
    fn a_commit_without_commands_keeps_the_view_and_says_so() {
        let atlas = history();
        let mut app = App::new(&atlas).expect("app");
        let before = crate::screen(&mut app, 140, 40);
        // made at once, against the commit before it and alone
        app.choose_commit(1);
        let status = app.status.take().expect("status");
        assert!(status.contains("커맨드가 없는 커밋"), "{status}");
        assert_eq!((app.diff_on, app.base, app.head), (true, 1, 2));
        assert_eq!(app.view().snapshot.commands.len(), 12);
        assert!(app.pending.is_none() && app.marks.is_none());
        assert_eq!(crate::screen(&mut app, 140, 40), before);
        app.set_range(false, 1, 1);
        assert!(app.status.take().is_some());

        // made by the worker: the result is freed there and the status line is drawn again
        let (tx, jobs) = std::sync::mpsc::channel();
        app.worker = Some(tx);
        app.choose_commit(1);
        let Ok(Job::Compute(req)) = jobs.try_recv() else {
            panic!("no request");
        };
        assert!(app.apply(compute(&app.engine, req)));
        assert!(matches!(jobs.try_recv(), Ok(Job::Free(_))));
        assert!(app.status.is_some() && app.pending.is_none());
        app.worker = None;

        // the other commits still open
        app.choose_commit(0);
        assert_eq!((app.diff_on, app.head), (false, 0));
        app.choose_commit(2);
        assert_eq!((app.diff_on, app.base, app.head), (true, 1, 2));
        assert_eq!(app.view().snapshot.commands.len(), 12);
    }
}
