use super::navigation::{down, up};
use super::state::Hit;
use super::{Action, App, Focus, Mode, Scroll};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

impl<'a> App<'a> {
    pub fn key(&mut self, k: KeyEvent) -> Action {
        if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
            return Action::Quit;
        }
        self.status = None;
        match std::mem::replace(&mut self.mode, Mode::Normal) {
            Mode::Normal => return self.normal(k),
            Mode::Help => {}
            Mode::Filter => self.filter_key(k.code),
            Mode::Search(q) => self.search_key(k.code, q),
            Mode::Results { q, hits, sc } => self.results_key(k.code, q, hits, sc),
            Mode::History { sc } => self.history_key(k.code, sc),
            Mode::Chart { sc } => self.chart_key(k.code, sc),
            Mode::Code { offset } => self.code_key(k.code, offset),
        }
        Action::None
    }

    fn filter_key(&mut self, code: KeyCode) {
        match code {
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
        }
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

    fn search_key(&mut self, code: KeyCode, mut q: String) {
        match code {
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
        }
    }

    fn results_key(&mut self, code: KeyCode, q: String, hits: Vec<Hit<'a>>, mut sc: Scroll) {
        match code {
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
        }
    }

    fn history_key(&mut self, code: KeyCode, mut sc: Scroll) {
        let n = self.engine.history().len();
        match code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('r') => return,
            KeyCode::Enter => return self.choose_commit(sc.cursor),
            KeyCode::Char('b') => return self.choose_base(sc.cursor),
            KeyCode::Char('h') => return self.choose_head(sc.cursor),
            c if up(c) => sc.cursor = sc.cursor.saturating_sub(1),
            c if down(c) => sc.cursor = (sc.cursor + 1).min(n - 1),
            KeyCode::Home | KeyCode::Char('g') => sc.cursor = 0,
            KeyCode::End | KeyCode::Char('G') => sc.cursor = n - 1,
            _ => {}
        }
        sc.follow = true;
        self.mode = Mode::History { sc };
    }

    fn chart_key(&mut self, code: KeyCode, mut sc: Scroll) {
        let picks = self.chart_picks();
        let (n, page) = (picks.len(), usize::from(self.page.max(2)) / 2);
        match code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('s') => return,
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => {
                if let Some(&p) = picks.get(sc.cursor)
                    && self.chart_go(p)
                {
                    return;
                }
            }
            KeyCode::Char('x') => self.chart_mark = None,
            KeyCode::Char(' ') => sc.move_cursor(KeyCode::PageDown, n, page),
            c => sc.move_cursor(c, n, page),
        }
        sc.follow = true;
        self.mode = Mode::Chart { sc };
    }

    fn code_key(&mut self, code: KeyCode, offset: usize) {
        let page = usize::from(self.page.max(2)) - 1;
        let offset = match code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('c') => return,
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
