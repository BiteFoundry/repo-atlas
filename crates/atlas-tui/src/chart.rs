//! The state chart (DATA-SCHEMA 11장) in the terminal, for data that has one: the states, each
//! transition with its action's functions, the actions no function implements, the bug path, the
//! rules and the state variables. Enter on a transition or a function shows it in the call tree
//! (as the web viewer's chart tab marks it on the graph map), and the tree tags the functions of the
//! chosen transition until another is chosen or `x` clears it.

use crate::app::{App, Focus, Middle, Mode, Scroll};
use crate::draw::{Row, blank, clear, dim, label, overlay, pane, wrapped};
use crate::text::width;
use atlas_engine::{ChartReport, Reached, View, chart_report};
use atlas_model::schema::Statechart;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use std::collections::HashMap;

/// What a selectable row of the chart leads to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChartPick<'a> {
    /// A transition by its index: its functions
    Transition(usize),
    Function(&'a str),
}

fn act_style() -> Style {
    Style::new().fg(Color::Magenta).add_modifier(Modifier::BOLD)
}
fn bug_style() -> Style {
    Style::new().fg(Color::LightRed)
}
fn warn_style() -> Style {
    Style::new().fg(Color::Yellow)
}

/// A state's label on one line.
fn short(sc: &Statechart, id: &str) -> String {
    sc.states
        .iter()
        .find(|s| s.id == id)
        .map_or(id.to_string(), |s| {
            s.label.split('\n').collect::<Vec<_>>().join(", ")
        })
}

/// The steps of the bug path as transition indexes (None where the chart has no such transition).
pub(crate) fn bug_steps(sc: &Statechart) -> Vec<Option<usize>> {
    let Some(b) = &sc.bug else {
        return Vec::new();
    };
    (b.actions.iter().enumerate())
        .map(|(i, a)| {
            sc.transitions.iter().position(|t| {
                Some(&t.from) == b.states.get(i)
                    && Some(&t.to) == b.states.get(i + 1)
                    && &t.action == a
            })
        })
        .collect()
}

impl<'a> App<'a> {
    pub fn chart(&self) -> Option<&'a Statechart> {
        self.atlas.statechart.as_ref()
    }

    /// The functions of a transition's action, as written in the chart.
    fn transition_functions(&self, i: usize) -> Vec<&'a str> {
        let Some(sc) = self.chart() else {
            return Vec::new();
        };
        let Some(t) = sc.transitions.get(i) else {
            return Vec::new();
        };
        (sc.actions.iter())
            .filter(|a| a.name == t.action)
            .flat_map(|a| a.functions.iter().map(String::as_str))
            .collect()
    }

    /// The action of the transition chosen in the chart when it names `id`: the call tree tags it.
    pub fn chart_tag(&self, id: &str) -> Option<&'a str> {
        let i = self.chart_mark?;
        let t = self.chart()?.transitions.get(i)?;
        self.transition_functions(i)
            .contains(&id)
            .then_some(t.action.as_str())
    }

    /// The transitions whose action names `id`, by index.
    pub fn transitions_of(&self, id: &str) -> Vec<usize> {
        let Some(sc) = self.chart() else {
            return Vec::new();
        };
        (0..sc.transitions.len())
            .filter(|&i| self.transition_functions(i).contains(&id))
            .collect()
    }

    /// The chart's selectable rows in order.
    pub fn chart_picks(&self) -> Vec<ChartPick<'a>> {
        rows(self, 80).1
    }

    /// Opens the chart.
    pub fn open_chart(&mut self) {
        if self.chart().is_some() {
            self.mode = Mode::Chart {
                sc: Scroll {
                    follow: true,
                    ..Scroll::default()
                },
            };
        }
    }

    /// Shows a chart row's functions in the call tree: under the command that reaches most of them,
    /// at the first it reaches; in the function pane when no command reaches any. False (with a
    /// line for the key line) when the snapshot has none of them, and the chart stays open.
    pub fn chart_go(&mut self, pick: ChartPick<'a>) -> bool {
        let Some(sc) = self.chart() else {
            return false;
        };
        let (fns, what) = match pick {
            ChartPick::Transition(i) => {
                self.chart_mark = Some(i);
                (
                    self.transition_functions(i),
                    sc.transitions[i].action.clone(),
                )
            }
            ChartPick::Function(id) => (vec![id], String::new()),
        };
        let v = self.view();
        let have: Vec<&'a str> = (fns.iter().copied())
            .filter(|f| v.snapshot.functions.contains_key(f))
            .collect();
        if have.is_empty() {
            self.status = Some(if fns.is_empty() {
                format!("{what}: trace.json에 이 action을 구현하는 함수가 없습니다")
            } else {
                format!("{what}: 구현 함수가 이 스냅샷에 없습니다")
            });
            return false;
        }
        if let ChartPick::Transition(i) = pick {
            self.chart_mark = Some(i);
        }
        let v = self.view();
        let mut score: HashMap<&str, usize> = HashMap::new();
        for f in &have {
            for k in v.kinship(f) {
                *score.entry(k.command.id.as_str()).or_default() += 1;
            }
        }
        let best = (v.snapshot.commands.iter())
            .map(|c| (c, score.get(c.id.as_str()).copied().unwrap_or(0)))
            .fold(None, |b: Option<(&_, usize)>, (c, n)| match b {
                Some((_, m)) if m >= n => b,
                _ if n > 0 => Some((c, n)),
                _ => b,
            });
        match best {
            Some((c, n)) => {
                let target = (have.iter().copied())
                    .find(|f| v.path_to(&c.id, f).is_some())
                    .unwrap_or(have[0]);
                let ci = self.command_index(&c.id).unwrap_or(0);
                if !what.is_empty() {
                    self.status = Some(format!(
                        "{what}: 구현 함수 {}개 중 {n}개가 {} {}에서 닿음. 트리에 [{what}] 표시",
                        have.len(),
                        c.verb,
                        c.label
                    ));
                }
                self.reveal(ci, target);
                self.middle = Middle::Tree;
                self.focus = Focus::Tree;
            }
            None => {
                let by_library = have.iter().all(|f| {
                    matches!(v.reached(f), Some(Reached::Library | Reached::UnderLibrary))
                });
                self.status = Some(format!(
                    "{}어느 커맨드에서도 닿지 않는 함수입니다{}",
                    if what.is_empty() {
                        String::new()
                    } else {
                        format!("{what}: ")
                    },
                    if by_library {
                        ". 라이브러리 코드가 부름"
                    } else {
                        ""
                    }
                ));
                self.inspect(have[0]);
                self.focus = Focus::Detail;
            }
        }
        true
    }
}

/// Whether library code calls a function no command reaches (`libTrait`, or under one of them).
fn library_calls(v: &View<'_>, id: &str) -> bool {
    matches!(
        v.reached(id),
        Some(Reached::Library | Reached::UnderLibrary)
    )
}

/// The chart's rows at `w` columns, and what each selectable one leads to.
pub(crate) fn rows<'a>(app: &App<'a>, w: usize) -> (Vec<Row>, Vec<ChartPick<'a>>) {
    let (mut rows, mut picks) = (Vec::new(), Vec::new());
    let Some(sc) = app.chart() else {
        return (rows, picks);
    };
    let report = chart_report(app.view(), sc);
    let steps = bug_steps(sc);
    rows.push(wrapped(
        "Enter: 전이나 함수를 호출 트리에서 봅니다(구현 함수를 가장 많이 품은 커맨드). 전이를 고르면 트리에서 그 구현 함수에 [action] 표시가 붙습니다.",
        w,
        dim(),
    ));
    rows.push(blank());
    state_rows(sc, &mut rows);
    transition_rows(app, sc, &report, &steps, &mut rows, &mut picks);
    action_rows(app, sc, &report, w, &mut rows);
    bug_rows(sc, &steps, &mut rows, &mut picks);
    invariant_rows(app, sc, w, &mut rows);
    variable_rows(sc, w, &mut rows);
    (rows, picks)
}

/// The states, the start marked, those on the bug path in its color and its last with the broken
/// rule.
fn state_rows(sc: &Statechart, rows: &mut Vec<Row>) {
    let bug_states: Vec<&str> = sc
        .bug
        .iter()
        .flat_map(|b| b.states.iter().map(String::as_str))
        .collect();
    let last = sc
        .bug
        .as_ref()
        .and_then(|b| b.states.last())
        .map(String::as_str);
    rows.push(Row::text(vec![label(format!("상태 {}", sc.states.len()))]));
    for s in &sc.states {
        let init = s.init == Some(true);
        let mut spans = vec![Span::raw(if init { "  ● " } else { "  ○ " })];
        let text = short(sc, &s.id);
        spans.push(if bug_states.contains(&s.id.as_str()) {
            Span::styled(text, bug_style())
        } else {
            Span::raw(text)
        });
        if init {
            spans.push(Span::styled("  시작", dim()));
        }
        if last == Some(s.id.as_str()) {
            let inv = sc.bug.as_ref().and_then(|b| b.invariant.as_deref());
            spans.push(Span::styled(
                match inv {
                    Some(i) => format!("  [{i} 위반]"),
                    None => "  [버그 경로 끝]".to_string(),
                },
                bug_style().add_modifier(Modifier::BOLD),
            ));
        }
        rows.push(Row::text(vec![Line::from(spans)]));
    }
    rows.push(blank());
}

/// Each transition with the functions of its action (`steps`: the bug path's transitions), the
/// transition and the functions selectable.
fn transition_rows<'a>(
    app: &App<'a>,
    sc: &'a Statechart,
    report: &ChartReport,
    steps: &[Option<usize>],
    rows: &mut Vec<Row>,
    picks: &mut Vec<ChartPick<'a>>,
) {
    // action names padded to one width, so the states line up
    let pad = (sc.transitions.iter())
        .map(|t| width(&t.action))
        .max()
        .unwrap_or(0);
    let step_of = |i: usize| steps.iter().position(|&s| s == Some(i));
    // the functions no command reaches: library code calls some (libTrait, or under one of them)
    let by_library = |id: &str| library_calls(app.view(), id);
    let (lib, off): (Vec<&str>, Vec<&str>) = (report.off_path.iter())
        .flat_map(|o| o.functions.iter().map(String::as_str))
        .partition(|id| by_library(id));
    rows.push(Row::text(vec![label(format!(
        "전이와 구현 함수 {}",
        sc.transitions.len()
    ))]));
    for (i, t) in sc.transitions.iter().enumerate() {
        let mut spans = vec![
            Span::raw(" "),
            Span::styled(format!("{:<pad$}", t.action), act_style()),
            Span::raw(format!(" {} → {}", short(sc, &t.from), short(sc, &t.to))),
        ];
        if let Some(k) = step_of(i) {
            spans.push(Span::styled(
                format!("  [버그 경로 {}단계]", k + 1),
                bug_style(),
            ));
        }
        if app.chart_mark == Some(i) {
            spans.push(Span::styled(
                "  트리에 표시 중",
                Style::new().fg(Color::Cyan),
            ));
        }
        rows.push(Row::pick(vec![Line::from(spans)]));
        picks.push(ChartPick::Transition(i));
        let fns = app.transition_functions(i);
        if fns.is_empty() {
            rows.push(Row::text(vec![Line::styled(
                "      구현 함수 없음 (trace.json에 없음)",
                warn_style(),
            )]));
        }
        for id in fns {
            match app.function(id) {
                Some(f) => {
                    let mut spans = vec![
                        Span::raw("    "),
                        Span::raw(f.name.clone()),
                        Span::styled(format!(" {}", app.crate_name(&f.krate)), dim()),
                    ];
                    if off.contains(&id) {
                        spans.push(Span::styled(" 경로 밖", warn_style()));
                    } else if lib.contains(&id) {
                        spans.push(Span::styled(" 라이브러리가 부름", dim()));
                    }
                    rows.push(Row::pick(vec![Line::from(spans)]));
                    picks.push(ChartPick::Function(id));
                }
                None => rows.push(Row::text(vec![Line::styled(
                    format!("      {id} (이 스냅샷에 없음)"),
                    dim(),
                )])),
            }
        }
    }
}

/// What the chart's actions lack (functions, transitions, a path from a command), the functions
/// library code calls, and the actions' notes, when there is any of it.
fn action_rows(
    app: &App<'_>,
    sc: &Statechart,
    report: &ChartReport,
    w: usize,
    rows: &mut Vec<Row>,
) {
    let by_library = |id: &str| library_calls(app.view(), id);
    let mut warns = Vec::new();
    if !report.unmapped.is_empty() {
        warns.push(format!(
            "구현 함수가 없는 action {}: {}",
            report.unmapped.len(),
            report.unmapped.join(", ")
        ));
    }
    let listed = |library: bool| -> Vec<String> {
        (report.off_path.iter())
            .filter_map(|o| {
                let names: Vec<&str> = (o.functions.iter())
                    .filter(|id| by_library(id) == library)
                    .map(|id| app.function(id).map_or(id.as_str(), |f| f.name.as_str()))
                    .collect();
                (!names.is_empty()).then(|| format!("{} ({})", o.action, names.join(", ")))
            })
            .collect()
    };
    let reach = listed(false);
    let by_lib = listed(true);
    if !reach.is_empty() {
        warns.push(format!(
            "어느 커맨드에서도 닿지 않는 함수가 있는 action {}: {}",
            reach.len(),
            reach.join(", ")
        ));
    }
    let mut lib_lines = Vec::new();
    if !by_lib.is_empty() {
        lib_lines.push(format!(
            "어느 커맨드에서도 닿지 않고 라이브러리 코드가 부르는 함수가 있는 action {}: {}",
            by_lib.len(),
            by_lib.join(", ")
        ));
    }
    let missing: Vec<&str> = (report.off_path.iter())
        .filter(|o| !o.missing.is_empty())
        .map(|o| o.action.as_str())
        .collect();
    if !missing.is_empty() {
        warns.push(format!(
            "이 스냅샷에 없는 함수가 있는 action {}: {}",
            missing.len(),
            missing.join(", ")
        ));
    }
    if !report.unused.is_empty() {
        warns.push(format!(
            "전이가 없는 action {}: {}",
            report.unused.len(),
            report.unused.join(", ")
        ));
    }
    let notes: Vec<_> = sc.actions.iter().filter(|a| a.note.is_some()).collect();
    if !warns.is_empty() || !lib_lines.is_empty() || !notes.is_empty() {
        rows.push(blank());
        rows.push(Row::text(vec![label(format!(
            "action {}",
            sc.actions.len()
        ))]));
        for s in warns {
            rows.push(wrapped(&s, w, warn_style()));
        }
        for s in lib_lines {
            rows.push(wrapped(&s, w, dim()));
        }
        for a in notes {
            rows.push(wrapped(
                &format!("{}: {}", a.name, a.note.as_deref().unwrap_or("")),
                w,
                Style::new(),
            ));
        }
    }
}

/// The bug path's steps: those the chart has a transition for are selectable.
fn bug_rows(
    sc: &Statechart,
    steps: &[Option<usize>],
    rows: &mut Vec<Row>,
    picks: &mut Vec<ChartPick<'_>>,
) {
    if let Some(b) = &sc.bug {
        rows.push(blank());
        rows.push(Row::text(vec![label(match &b.invariant {
            Some(i) => format!("버그 경로: {i} 위반까지 {}단계", b.actions.len()),
            None => format!("버그 경로 {}단계", b.actions.len()),
        })]));
        for (k, a) in b.actions.iter().enumerate() {
            let (from, to) = (
                b.states.get(k).map_or(String::new(), |s| short(sc, s)),
                b.states.get(k + 1).map_or(String::new(), |s| short(sc, s)),
            );
            let line = Line::from(vec![
                Span::styled(format!(" {}. ", k + 1), bug_style()),
                Span::styled(a.clone(), act_style()),
                Span::raw(format!(" {from} → {to}")),
            ]);
            match steps.get(k).copied().flatten() {
                Some(i) => {
                    rows.push(Row::pick(vec![line]));
                    picks.push(ChartPick::Transition(i));
                }
                None => rows.push(Row::text(vec![line])),
            }
        }
    }
}

/// The rules (INVARIANT) with the functions and tests that check them.
fn invariant_rows(app: &App<'_>, sc: &Statechart, w: usize, rows: &mut Vec<Row>) {
    let invariants = sc.invariants.as_deref().unwrap_or_default();
    if !invariants.is_empty() {
        rows.push(blank());
        rows.push(Row::text(vec![label(format!(
            "규칙(INVARIANT) {}",
            invariants.len()
        ))]));
        for inv in invariants {
            let fns: Vec<&str> = (inv.functions.iter().flatten())
                .map(|id| app.function(id).map_or(id.as_str(), |f| f.name.as_str()))
                .collect();
            let tests = inv.tests.as_deref().unwrap_or_default();
            let mut what = Vec::new();
            if !fns.is_empty() {
                what.push(format!("함수 {}", fns.join(", ")));
            }
            if !tests.is_empty() {
                what.push(format!("테스트 {}", tests.join(", ")));
            }
            if what.is_empty() {
                what.push("검사 함수나 테스트 없음".into());
            }
            rows.push(wrapped(
                &format!("{}  {}", inv.name, what.join(" · ")),
                w,
                Style::new(),
            ));
        }
    }
}

/// The state variables with what they map to in the code.
fn variable_rows(sc: &Statechart, w: usize, rows: &mut Vec<Row>) {
    let vars = sc.variables.as_deref().unwrap_or_default();
    if !vars.is_empty() {
        rows.push(blank());
        rows.push(Row::text(vec![label("상태 변수")]));
        for var in vars {
            let maps = var.maps.as_deref().unwrap_or_default();
            let m = if maps.is_empty() {
                "trace.json에 없음".to_string()
            } else {
                maps.join(", ")
            };
            rows.push(wrapped(&format!("{}  {m}", var.name), w, dim()));
        }
    }
}

/// The chart over the panes.
pub(crate) fn chart_view(f: &mut Frame, area: Rect, app: &mut App) {
    let Some(sc) = app.chart() else {
        return;
    };
    let box_ = overlay(
        area,
        (area.width * 9 / 10).max(60),
        area.height.saturating_sub(2),
    );
    let w = usize::from(box_.width.saturating_sub(3));
    let (rows, _) = rows(app, w);
    let title = format!(
        "상태 차트 {} · 상태 {} · 전이 {}",
        sc.name,
        sc.states.len(),
        sc.transitions.len()
    );
    let Mode::Chart { sc } = &mut app.mode else {
        return;
    };
    clear(f, box_);
    pane(f, box_, title, &rows, sc, true);
}
