use super::{App, Link, MAX_ROWS, Scroll, TreeRow};
use atlas_model::Lang;
use atlas_model::schema::{Command, Edge, Function};
use std::collections::HashSet;

/// Levels the tree opens by itself (the handler is level 1), as the web viewer's default.
const AUTO_DEPTH: u32 = 3;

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

impl<'a> App<'a> {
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

    pub(super) fn index_of(&self, c: &Command) -> usize {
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
