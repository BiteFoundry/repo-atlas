use super::channel_types::{RECV_NAMES, is_channel, is_watch_receiver};
use super::scan::Scan;
use crate::Ctx;
use crate::index::{Pos, Range};
use crate::symbol::Symbol;
use atlas_model::schema::Command;
use std::collections::HashSet;

/// Crates whose `sleep` a periodic job waits on (`tokio::time`, `std::thread`, `async_std::task`).
const SLEEP_CRATES: [&str; 3] = ["tokio", "std", "async-std"];

/// What a loop waits on.
enum Wait {
    /// `Interval::tick`: the period is the `interval(…)` the function makes
    Tick,
    /// `sleep(…)` called at this position
    Sleep(Pos),
}

/// A `sleep(d)` whose duration is a variable the loop assigns again (`d = (d * 2).min(max)`): a
/// retry or a wait for a condition that backs off, not a job that runs every period.
fn backoff_sleep(ctx: &Ctx, doc: usize, at: Pos, range: Range) -> bool {
    let (Some(syn), Some(text)) = (&ctx.syntax[doc], ctx.text(doc)) else {
        return false;
    };
    let lines: Vec<&str> = text.lines().collect();
    let Some(arg) = syn
        .calls
        .iter()
        .find(|c| c.at == at)
        .and_then(|c| c.args.first())
    else {
        return false;
    };
    let Some(var) = lines
        .get(arg.start.line as usize)
        .filter(|_| arg.start.line == arg.end.line)
        .and_then(|l| l.get(arg.start.col as usize..arg.end.col as usize))
        .map(str::trim)
        .filter(|v| {
            v.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
                && v.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
    else {
        return false;
    };
    let body = lines
        .get(
            range.start.line as usize
                ..=(range.end.line as usize).min(lines.len().saturating_sub(1)),
        )
        .unwrap_or_default();
    body.iter().any(|l| {
        let t = l.trim_start();
        t.strip_prefix(var).is_some_and(|rest| {
            let rest = rest.trim_start();
            let op = rest.trim_start_matches(['+', '-', '*', '/']);
            op.starts_with('=') && !op.starts_with("==")
        })
    })
}

fn waits_for_message(raw: &str, sym: &Symbol, name: &str) -> bool {
    (is_channel(raw, sym) && RECV_NAMES.contains(&name))
        || (is_watch_receiver(raw, sym) && matches!(name, "changed" | "wait_for"))
}

/// The timer a loop waits on. A loop that also receives from a channel is driven by its messages
/// (a debounce), not by the clock. A sleep that backs off (`backoff_sleep`) is not a timer.
fn loop_wait(ctx: &Ctx, doc: usize, range: Range) -> Option<Wait> {
    let refs = &ctx.ix.documents[doc].refs;
    let from = refs.partition_point(|r| r.at < range.start);
    let mut wait = None;
    for r in refs[from..].iter().take_while(|r| range.contains(r.at)) {
        let Some(sym) = Symbol::parse(&r.symbol) else {
            continue;
        };
        let name = sym.method().unwrap_or_default();
        if waits_for_message(&r.symbol, &sym, name) {
            return None;
        }
        if wait.is_some() {
            continue;
        }
        if sym.package == "tokio" && name == "tick" && r.symbol.contains("Interval") {
            wait = Some(Wait::Tick);
        } else if SLEEP_CRATES.contains(&sym.package.as_str())
            && name == "sleep"
            && ["time/", "thread/", "task/"]
                .iter()
                .any(|p| r.symbol.contains(p))
            && !ctx.syntax[doc]
                .as_ref()?
                .bounded_sleep_loops
                .iter()
                .any(|l| l.contains(r.at) && range.start <= l.start)
            && !backoff_sleep(ctx, doc, r.at, range)
        {
            wait = Some(Wait::Sleep(r.at));
        }
    }
    wait
}

/// For a function whose own body has a loop that waits on a timer: the period in milliseconds
/// when it is written with literals.
fn timer_period(ctx: &Ctx, root: usize) -> Option<Option<u64>> {
    let doc = ctx.doc_of(root);
    let syn = ctx.syntax[doc].as_ref()?;
    let body = ctx.range(root);
    let wait = syn
        .loops
        .iter()
        .filter(|l| body.contains(l.start) && ctx.enclosing(doc, l.start) == Some(root))
        .find_map(|l| loop_wait(ctx, doc, *l))?;
    let literal = |arg: Option<&Range>| {
        let arg = arg?;
        syn.durations
            .iter()
            .find(|(r, _)| r == arg)
            .map(|(_, ms)| *ms)
    };
    Some(match wait {
        Wait::Sleep(at) => literal(
            syn.calls
                .iter()
                .find(|c| c.at == at)
                .and_then(|c| c.args.first()),
        ),
        // `interval(period)`, `interval_at(start, period)`
        Wait::Tick => syn
            .calls
            .iter()
            .filter(|c| body.contains(c.at) && (c.name == "interval" || c.name == "interval_at"))
            .find(|c| {
                ctx.symbol_at(doc, c.at)
                    .is_some_and(|raw| raw.contains(" tokio ") && raw.contains("time/"))
            })
            .and_then(|c| literal(c.args.last())),
    })
}

/// `600_000` → `10분`: the largest unit that divides the period.
pub(super) fn period_label(ms: u64) -> String {
    if !ms.is_multiple_of(1_000) {
        return format!("{ms}ms");
    }
    let s = ms / 1_000;
    for (unit, name) in [(86_400, "일"), (3_600, "시간"), (60, "분")] {
        if s >= unit && s.is_multiple_of(unit) {
            return format!("{}{name}", s / unit);
        }
    }
    format!("{s}초")
}

/// Stage 9: periodic jobs: a spawned function whose own loop waits on an interval's tick or a
/// sleep.
pub(super) fn timer_commands(ctx: &Ctx, s: &mut Scan) {
    let Scan { f, spawns, .. } = s;
    let mut timers: HashSet<usize> = HashSet::new();
    for (doc, at, args) in spawns.iter() {
        if !ctx.enclosing(*doc, *at).is_some_and(|i| ctx.is_graph(i)) {
            continue;
        }
        let file = &ctx.ix.documents[*doc].path;
        for arg in args {
            for (_, root) in ctx.functions_in(*doc, *arg) {
                let Some(period) = timer_period(ctx, root) else {
                    continue;
                };
                if !timers.insert(root) {
                    continue;
                }
                let name = ctx.display(root);
                f.commands.push(Command {
                    id: format!("TIMER {}", ctx.ids[root]),
                    group: "내부 트리거".into(),
                    verb: "TIMER".into(),
                    label: match period {
                        Some(ms) => format!("{name} ({})", period_label(ms)),
                        None => name,
                    },
                    root: ctx.ids[root].clone(),
                    desc: ctx.summary(root),
                    reg: Some(format!("{file}:{}", at.line + 1)),
                });
                f.report.timers += 1;
            }
            // a loop written in the spawned closure itself has no function to start from
            let inline = ctx.syntax[*doc].as_ref().is_some_and(|s| {
                s.loops
                    .iter()
                    .any(|l| arg.contains(l.start) && loop_wait(ctx, *doc, *l).is_some())
            });
            if inline {
                f.report
                    .inline_handlers
                    .push(format!("TIMER {file}:{}", at.line + 1));
            }
        }
    }
}
