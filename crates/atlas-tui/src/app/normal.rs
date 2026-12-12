use super::{Action, App, Focus, Middle, Mode, Scroll};
use ratatui::crossterm::event::{KeyCode, KeyEvent};

impl App<'_> {
    pub(super) fn normal(&mut self, k: KeyEvent) -> Action {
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
            c => return self.view_key(c),
        }
        Action::None
    }

    fn view_key(&mut self, code: KeyCode) -> Action {
        match code {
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
            c => return self.comparison_key(c),
        }
        Action::None
    }

    fn comparison_key(&mut self, code: KeyCode) -> Action {
        match code {
            KeyCode::Char('[') if self.target().2 > 0 => self.choose_commit(self.target().2 - 1),
            KeyCode::Char(']') if self.target().2 + 1 < self.engine.history().len() => {
                self.choose_commit(self.target().2 + 1)
            }
            KeyCode::Char('o') => return Action::Open(self.web_hash()),
            KeyCode::Char('y') => match self.diff() {
                Some(d) => return Action::Copy(crate::impact::test_command(self, d)),
                None => self.status = Some("비교가 꺼져 있어 복사할 테스트 명령이 없습니다".into()),
            },
            c => self.navigate(c),
        }
        Action::None
    }
}
