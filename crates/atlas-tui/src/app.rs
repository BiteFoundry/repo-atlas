//! The app's state and what each key does. Nothing here touches the terminal.

use atlas_engine::{Engine, Kin, View};
use atlas_model::Atlas;
use atlas_model::schema::{Command, Edge, Function};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::collections::{HashMap, HashSet};

/// Rows past this many are not drawn; the tree says so at its end.
pub const MAX_ROWS: usize = 5000;
/// Levels the tree opens by itself (the handler is level 1), as the web viewer's default.
const AUTO_DEPTH: u32 = 3;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    None,
    Quit,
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
}

/// What a selectable row of the function panel leads to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link<'a> {
    Command(usize),
    Function(&'a str),
}

pub struct App<'a> {
    pub atlas: &'a Atlas,
    pub engine: Engine<'a>,
    pub crate_names: HashMap<&'a str, &'a str>,
    pub head: usize,
    pub view: View<'a>,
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
}

/// Each graph node's crate as a number, so a pass over many nodes needs no string lookups.
fn node_crates(view: &View<'_>) -> (Vec<u32>, usize) {
    let mut out = vec![u32::MAX; view.graph.len()];
    let mut numbers: HashMap<&str, u32> = HashMap::new();
    for (&id, f) in &view.snapshot.functions {
        if let Some(n) = view.graph.node(id) {
            let next = numbers.len() as u32;
            out[n as usize] = *numbers.entry(f.krate.as_str()).or_insert(next);
        }
    }
    (out, numbers.len())
}

fn up(c: KeyCode) -> bool {
    matches!(c, KeyCode::Up | KeyCode::Char('k'))
}
fn down(c: KeyCode) -> bool {
    matches!(c, KeyCode::Down | KeyCode::Char('j'))
}

impl<'a> App<'a> {
    pub fn new(atlas: &'a Atlas) -> Result<Self, String> {
        let engine = Engine::new(atlas).map_err(|e| format!("policy 정규식: {e}"))?;
        let head = engine.history().len() - 1;
        let view = engine.view(head);
        if view.snapshot.commands.is_empty() {
            return Err("커맨드가 없는 데이터".into());
        }
        let stats = view.reach_counts();
        view.search(""); // builds the search index now rather than on the first query
        let crate_names = atlas
            .crates
            .iter()
            .map(|c| (c.id.as_str(), c.name.as_str()))
            .collect();
        let (node_crate, crate_count) = node_crates(&view);
        let mut app = Self {
            node_crate,
            crate_count,
            atlas,
            engine,
            crate_names,
            head,
            view,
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
        };
        let start = atlas.ui.as_ref().and_then(|u| u.start.as_ref());
        let c0 = start
            .and_then(|s| s.command.as_deref())
            .and_then(|id| app.command_index(id))
            .unwrap_or(0);
        app.set_command(c0);
        let f0 = start
            .and_then(|s| s.function.as_deref())
            .and_then(|id| app.view.snapshot.functions.get_key_value(id))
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

    pub fn command(&self) -> &'a Command {
        self.view.snapshot.commands[self.cmd]
    }

    pub fn function(&self, id: &str) -> Option<&'a Function> {
        self.view.snapshot.functions.get(id).copied()
    }

    pub fn crate_name(&self, id: &str) -> &'a str {
        self.crate_names.get(id).copied().unwrap_or("")
    }

    pub fn command_index(&self, id: &str) -> Option<usize> {
        self.view.snapshot.commands.iter().position(|c| c.id == id)
    }

    fn index_of(&self, c: &Command) -> usize {
        self.view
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
        for (i, c) in self.view.snapshot.commands.iter().enumerate() {
            let text = format!("{} {} {}", c.verb, c.label, c.desc.as_deref().unwrap_or(""));
            if !f.is_empty() && !text.to_lowercase().contains(&f) {
                continue;
            }
            match groups.iter_mut().find(|(g, _)| *g == c.group) {
                Some((_, v)) => v.push(i),
                None => groups.push((c.group.as_str(), vec![i])),
            }
        }
        groups.into_iter().flat_map(|(_, v)| v).collect()
    }

    /// The function the tree's cursor is on changed: the function panel shows it from the top.
    fn inspect(&mut self, id: &'a str) {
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
        let s = &self.view.snapshot;
        if let Some((&root, _)) = s.functions.get_key_value(self.command().root.as_str()) {
            let mut walk = Walk {
                app: self,
                seen: HashSet::new(),
                anc: Vec::new(),
                key: Vec::new(),
                rows: &mut rows,
                cut: &mut cut,
            };
            walk.visit(root, 1, None);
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
        if let Some((ids, edges)) = self.view.path_to(cmd, id) {
            let mut key = Vec::new();
            for (i, e) in edges.iter().enumerate() {
                self.open.insert(key.clone(), true);
                let kids = self
                    .view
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
        if self.view.path_to(self.command().id.as_str(), id).is_some() {
            self.reveal(self.cmd, id);
        } else if let Some(k) = self.view.nearest_command(id) {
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
            .view
            .kinship(id)
            .iter()
            .map(|k| Link::Command(self.index_of(k.command)))
            .collect();
        out.extend(
            self.view
                .callers(id)
                .into_iter()
                .map(|(from, _, _)| Link::Function(from)),
        );
        out.extend(
            self.view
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
                    let hits = self
                        .view
                        .search(&q)
                        .into_iter()
                        .map(|h| Hit {
                            f: h.function,
                            score: h.score,
                            near: self.view.nearest_command(&h.function.id),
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
            c => match self.focus {
                Focus::Commands => {
                    let n = self.visible_commands().len();
                    let cur = &mut self.cmds.cursor;
                    match c {
                        KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => {
                            if let Some(&i) = self.visible_commands().get(self.cmds.cursor) {
                                self.set_command(i);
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
    seen: HashSet<&'a str>,
    anc: Vec<&'a str>,
    key: Vec<u32>,
    rows: &'w mut Vec<TreeRow<'a>>,
    cut: &'w mut bool,
}

impl<'a> Walk<'_, 'a> {
    /// Rows in reading order: a function, then its callees when it is open. A function opens by
    /// itself above level 3 when it has callees, is not its own ancestor and has no row above.
    fn visit(&mut self, id: &'a str, depth: u32, edge: Option<&'a Edge>) {
        if self.rows.len() >= MAX_ROWS {
            *self.cut = true;
            return;
        }
        let s = &self.app.view.snapshot;
        let kids: &[&'a Edge] = s.edges.get(id).map(Vec::as_slice).unwrap_or(&[]);
        let cyc = self.anc.contains(&id);
        let dup = !self.seen.insert(id);
        let can_open = !kids.is_empty() && !cyc;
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
        self.anc.push(id);
        for (i, &e) in kids.iter().enumerate() {
            if let Some((&to, _)) = s.functions.get_key_value(e.to.as_str()) {
                self.key.push(i as u32);
                self.visit(to, depth + 1, Some(e));
                self.key.pop();
            }
        }
        self.anc.pop();
    }
}
