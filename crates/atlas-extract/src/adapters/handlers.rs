use crate::Ctx;
use crate::index::Pos;
use std::collections::{HashMap, HashSet};

/// The functions two or more arms of one `match` call: steps the subcommands share (saving the
/// configuration, refreshing a cache), not what one of them hands its work to.
pub(super) fn shared_calls(ctx: &Ctx, doc: usize, match_at: Pos) -> HashSet<usize> {
    let Some(syn) = &ctx.syntax[doc] else {
        return HashSet::new();
    };
    let mut seen: HashMap<usize, usize> = HashMap::new();
    for a in syn.arms.iter().filter(|a| a.match_at == match_at) {
        let fns: HashSet<usize> = ctx
            .functions_in(doc, a.body)
            .into_iter()
            .map(|(_, i)| i)
            .collect();
        for i in fns {
            *seen.entry(i).or_default() += 1;
        }
    }
    seen.into_iter()
        .filter(|&(_, n)| n > 1)
        .map(|(i, _)| i)
        .collect()
}

/// Where an arm's value comes from: the `let` lines the value's names were bound by, followed back
/// through the `let` lines that only show other names ([`ArmStmt::shows`]:
/// `let payload = json!({… "id": id …}); Ok(payload)` with `let id = executed.as_ref().map(…)`).
#[derive(Default)]
struct Flow {
    /// `let` lines whose own call (not a shared step) produced a name the value uses
    calls: Vec<usize>,
    /// a `let` the value uses computes it with repository calls that are not its own call
    /// (`let page = if offline { cached(…) } else { fetch(…) }`)
    choice: bool,
    /// the value uses a `let` name at all
    lets: bool,
}

/// [`Flow`] of the names statement `from` of an arm uses.
fn value_flow(
    ctx: &Ctx,
    doc: usize,
    stmts: &[crate::syntax::ArmStmt],
    fns: &[Option<usize>],
    shared: &HashSet<usize>,
    from: usize,
) -> Flow {
    use crate::syntax::StmtKind;
    let mut out = Flow::default();
    let mut seen = HashSet::new();
    let mut todo: Vec<(usize, &str)> = stmts[from]
        .uses
        .iter()
        .map(|u| (from, u.as_str()))
        .collect();
    while let Some((at, n)) = todo.pop() {
        // the last `let` before the statement that binds the name
        let Some(k) = (0..at)
            .rev()
            .find(|&k| matches!(&stmts[k].kind, StmtKind::Let(m) if m.iter().any(|x| x == n)))
        else {
            continue;
        };
        if !seen.insert(k) {
            continue;
        }
        out.lets = true;
        match fns[k] {
            Some(f) if !shared.contains(&f) => out.calls.push(k),
            Some(_) => {}
            None => {
                if ctx
                    .functions_in(doc, stmts[k].range)
                    .iter()
                    .any(|(_, i)| !shared.contains(i))
                {
                    out.choice = true;
                } else if stmts[k].shows {
                    todo.extend(stmts[k].uses.iter().map(|u| (k, u.as_str())));
                }
            }
        }
    }
    out
}

fn receiving_statements(a: &crate::syntax::Arm) -> Vec<bool> {
    use crate::syntax::StmtKind;
    let stmts = &a.stmts;
    let mut carried: HashSet<&str> = a.binds.iter().map(String::as_str).collect();
    let mut receives = Vec::with_capacity(stmts.len());
    for s in stmts {
        let r = s.uses.iter().any(|u| carried.contains(u.as_str()));
        if r && let StmtKind::Let(names) = &s.kind {
            carried.extend(names.iter().map(String::as_str));
        }
        receives.push(r);
    }
    receives
}

fn pick_statement(ks: Vec<usize>, fns: &[Option<usize>], receives: &[bool]) -> Option<usize> {
    if let [k] = ks.as_slice() {
        return fns[*k];
    }
    match ks
        .into_iter()
        .filter(|&k| receives[k])
        .collect::<Vec<_>>()
        .as_slice()
    {
        [k] => fns[*k],
        _ => None,
    }
}

/// The function an arm whose body is a block of several statements hands its work to
/// (docs/BUILD-GUIDE.md 2.2), or none when the arm does the work in place. A statement's function
/// is the first repository function among the names it calls ([`ArmStmt::heads`]).
///
/// What other arms of the same `match` call too (`cfg.save()?;`, a filter every query reads) is a
/// shared step, never the handler unless it is the last expression.
///
/// 1. The arm's value: the last expression when it calls one. When the last expression calls
///    repository functions inside it that are not shared steps (`if s { a(&x) } else { b(&x) }`):
///    in place. Else the call the value comes from ([`value_flow`]):
///    `let page = c.move_page(&id)?; refresh(&id); (json!({"page": page}), …)`, and through
///    `let` lines that only show names
///    (`let executed = c.transition(&key)?; let payload = json!({… executed …}); Ok(payload)`).
///    A call whose arguments use another such call's result formats it
///    (`let path = normalize(&downloaded.path)`) and drops out. A `let` the value uses that
///    chooses among calls (`let page = if offline { … } else { … }`): in place. Several calls of
///    different functions: in place.
/// 2. Else a statement whose value is dropped (`add_site(&mut cfg, args)?;`, the call in
///    `if let Err(e) = c.assign(&key).await { … }`).
/// 3. Else a `let` (`let st = daemon::start(cfg).await?;` before printing `st`), only when the
///    arm calls no other repository function anywhere in its body, and only when the value uses
///    no `let` name (`Ok(Self::Search(SearchRequest { query, filter, … }))` is built in place).
///
/// Where several are left, the only one that receives what the pattern bound (`args`, `id`, or a
/// `let` name made from them); none or several of those: in place. When 1 or 2 found the handler
/// and another statement returns a value of its own made with repository calls that are not shared
/// steps (`if dry_run { let p = c.preview(…)?; return Ok(p); }`), the arm chooses between them: in
/// place.
pub(super) fn block_handler(
    ctx: &Ctx,
    doc: usize,
    a: &crate::syntax::Arm,
    shared: &HashSet<usize>,
) -> Option<usize> {
    use crate::syntax::StmtKind;
    let stmts = &a.stmts;
    let fns: Vec<Option<usize>> = stmts
        .iter()
        .map(|s| {
            s.heads.iter().find_map(|&at| {
                ctx.symbol_at(doc, at)
                    .and_then(|sym| ctx.resolve(sym, doc, at))
                    .filter(|&i| ctx.is_graph(i))
            })
        })
        .collect();
    let receives = receiving_statements(a);
    let pick = |ks| pick_statement(ks, &fns, &receives);
    let last = stmts.len().checked_sub(1)?;
    // another statement returns a value of its own made with calls that are not shared steps
    let other_exit = || {
        (0..last).any(|k| {
            stmts[k].returns
                && ctx
                    .functions_in(doc, stmts[k].range)
                    .iter()
                    .any(|(_, i)| !shared.contains(i))
        })
    };
    let mut value_lets = false;
    if stmts[last].kind == StmtKind::Value {
        if fns[last].is_some() {
            return fns[last];
        }
        // the last expression chooses among calls of its own (`if s { a(&x) } else { b(&x) }`): the
        // `let` lines prepare their arguments
        if ctx
            .functions_in(doc, stmts[last].range)
            .iter()
            .any(|(_, i)| !shared.contains(i))
        {
            return None;
        }
        let flow = value_flow(ctx, doc, stmts, &fns, shared, last);
        if flow.choice {
            return None;
        }
        // a call that formats another one's result (`normalize(&downloaded.path)`) drops out
        let ks: Vec<usize> = flow
            .calls
            .iter()
            .copied()
            .filter(|&k| {
                !value_flow(ctx, doc, stmts, &fns, shared, k)
                    .calls
                    .iter()
                    .any(|j| flow.calls.contains(j))
            })
            .collect();
        if !ks.is_empty() {
            let distinct: HashSet<Option<usize>> = ks.iter().map(|&k| fns[k]).collect();
            let h = if distinct.len() == 1 {
                fns[ks[0]]
            } else {
                pick(ks)
            };
            return h.filter(|_| !other_exit());
        }
        value_lets = flow.lets;
    }
    let ks: Vec<usize> = (0..stmts.len())
        .filter(|&k| {
            stmts[k].kind == StmtKind::Dropped && fns[k].is_some_and(|f| !shared.contains(&f))
        })
        .collect();
    if !ks.is_empty() {
        return pick(ks).filter(|_| !(value_lets && other_exit()));
    }
    // a value made of what the `let` lines hold (`Ok(Self::Search(SearchRequest { query, … }))`)
    // is built in place
    if value_lets {
        return None;
    }
    let known: HashSet<usize> = fns.iter().flatten().chain(shared).copied().collect();
    if ctx
        .functions_in(doc, a.body)
        .iter()
        .any(|(_, i)| !known.contains(i))
    {
        return None;
    }
    let ks: Vec<usize> = (0..stmts.len())
        .filter(|&k| {
            fns[k].is_some_and(|f| !shared.contains(&f))
                && matches!(stmts[k].kind, StmtKind::Let(_))
        })
        .collect();
    pick(ks)
}

/// The function a `match` arm hands the work to (the rule of [`block_handler`] for a block of
/// several statements). `None`: the arm's code is written in place. The clap and MCP adapters both
/// pick handlers this way.
/// The shared steps are given: the clap adapter takes [`shared_calls`] of the arm's own match, the
/// MCP adapter also counts the arms of the other matches on the same tool names (the argument
/// checks run before the dispatch).
pub(crate) fn arm_handler_shared(
    ctx: &Ctx,
    doc: usize,
    a: &crate::syntax::Arm,
    shared: &HashSet<usize>,
) -> Option<usize> {
    if !a.stmts.is_empty() {
        block_handler(ctx, doc, a, shared)
    } else if a.inline {
        None
    } else {
        ctx.functions_in(doc, a.body).first().map(|&(_, i)| i)
    }
}
