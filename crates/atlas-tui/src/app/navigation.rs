use super::{App, Focus, Link, Middle, Scroll};
use ratatui::crossterm::event::KeyCode;

pub(super) fn up(c: KeyCode) -> bool {
    matches!(c, KeyCode::Up | KeyCode::Char('k'))
}

pub(super) fn down(c: KeyCode) -> bool {
    matches!(c, KeyCode::Down | KeyCode::Char('j'))
}

impl Scroll {
    pub(super) fn move_cursor(&mut self, code: KeyCode, n: usize, page: usize) {
        match code {
            c if up(c) => self.cursor = self.cursor.saturating_sub(1),
            c if down(c) => self.cursor = (self.cursor + 1).min(n.saturating_sub(1)),
            KeyCode::PageUp => self.cursor = self.cursor.saturating_sub(page),
            KeyCode::PageDown => self.cursor = (self.cursor + page).min(n.saturating_sub(1)),
            KeyCode::Home | KeyCode::Char('g') => self.cursor = 0,
            KeyCode::End | KeyCode::Char('G') => self.cursor = n.saturating_sub(1),
            _ => {}
        }
    }

    fn scroll_links(&mut self, code: KeyCode, n: usize, page: usize) {
        match code {
            c if up(c) => {
                self.cursor = self.cursor.saturating_sub(1);
                self.follow = true;
            }
            c if down(c) => {
                self.cursor = (self.cursor + 1).min(n.saturating_sub(1));
                self.follow = true;
            }
            KeyCode::PageUp => {
                self.offset = self.offset.saturating_sub(page);
                self.follow = false;
            }
            KeyCode::PageDown | KeyCode::Char(' ') => {
                self.offset += page;
                self.follow = false;
            }
            KeyCode::Home | KeyCode::Char('g') => {
                *self = Scroll {
                    follow: true,
                    ..Scroll::default()
                };
            }
            _ => {}
        }
    }
}

impl<'a> App<'a> {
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

    pub(super) fn navigate(&mut self, code: KeyCode) {
        let page = usize::from(self.page.max(2)) - 1;
        match self.focus {
            Focus::Tree if self.middle == Middle::Impact => self.impact_key(code, page),
            Focus::Commands => self.command_key(code, page),
            Focus::Tree => self.tree_key(code, page),
            Focus::Detail => self.detail_key(code, page),
        }
    }

    fn impact_key(&mut self, code: KeyCode, page: usize) {
        let links = self.impact_links();
        match code {
            KeyCode::End | KeyCode::Char('G') => {
                self.impact.cursor = links.len().saturating_sub(1);
                self.impact.follow = true;
            }
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => {
                if let Some(&l) = links.get(self.impact.cursor) {
                    self.follow(l);
                }
            }
            c => self.impact.scroll_links(c, links.len(), page),
        }
    }

    fn detail_key(&mut self, code: KeyCode, page: usize) {
        let links = self.links();
        match code {
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => {
                if let Some(&l) = links.get(self.detail.cursor) {
                    self.follow(l);
                }
            }
            KeyCode::Left | KeyCode::Char('h') => self.focus = Focus::Tree,
            c => self.detail.scroll_links(c, links.len(), page),
        }
    }

    fn command_key(&mut self, code: KeyCode, page: usize) {
        let visible = self.visible_commands();
        match code {
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => {
                if let Some(&i) = visible.get(self.cmds.cursor) {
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
            c => self.cmds.move_cursor(c, visible.len(), page / 2),
        }
        self.cmds.follow = true;
    }

    fn tree_key(&mut self, c: KeyCode, page: usize) {
        let at = self.tree.cursor;
        match c {
            c if up(c) => self.move_tree(at.saturating_sub(1)),
            c if down(c) => self.move_tree(at + 1),
            KeyCode::PageUp => self.move_tree(at.saturating_sub(page)),
            KeyCode::PageDown => self.move_tree(at + page),
            KeyCode::Home | KeyCode::Char('g') => self.move_tree(0),
            KeyCode::End | KeyCode::Char('G') => self.move_tree(usize::MAX),
            _ if self.rows.is_empty() => {}
            c => self.branch_key(c, at),
        }
    }

    fn branch_key(&mut self, c: KeyCode, at: usize) {
        match c {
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
}
