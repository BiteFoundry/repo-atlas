use super::scan::{CallCtx, Scan};
use crate::Ctx;
use crate::index::{Pos, Range};
use crate::symbol::Symbol;
use std::collections::{HashMap, HashSet};

const SPAWN_CRATES: [&str; 7] = [
    "tokio",
    "std",
    "async-std",
    "smol",
    "rayon",
    "rayon-core",
    "actix-rt",
];
const SPAWN_NAMES: [&str; 4] = ["spawn", "spawn_blocking", "spawn_local", "spawn_fifo"];
/// A spawn call: its arguments are registered, not called, where it is written.
pub(super) fn spawn_call(ctx: &Ctx, s: &mut Scan, cs: &CallCtx) -> bool {
    if cs.pkg == "std" && cs.raw.contains("thread/") && cs.name == "spawn_scoped" {
        let deferred: Vec<Range> = deferred_spawn_range(ctx, cs.doc, cs.syn, cs.c, 1)
            .into_iter()
            .collect();
        s.f.spawn[cs.doc].extend(deferred.iter().copied());
        s.spawns.push((cs.doc, cs.c.at, deferred));
        return true;
    }
    if SPAWN_CRATES.contains(&cs.pkg)
        && SPAWN_NAMES.contains(&cs.name)
        && !cs.raw.contains("process/")
    {
        // std threads take FnOnce. A factory or argument expression is evaluated
        // on the submitting thread before its returned closure can run.
        let deferred = if cs.pkg == "std" && cs.raw.contains("thread/") {
            (0..cs.c.args.len())
                .filter_map(|i| deferred_spawn_range(ctx, cs.doc, cs.syn, cs.c, i))
                .collect()
        } else {
            cs.c.args.clone()
        };
        s.f.spawn[cs.doc].extend(deferred.iter().copied());
        s.spawns.push((cs.doc, cs.c.at, deferred));
        return true;
    }
    false
}

/// The SCIP local symbol written at `at` in `doc`.
pub(super) fn local_sym_at<'a>(ctx: &'a Ctx, doc: usize, at: Pos) -> Option<&'a str> {
    let occ = &ctx.ix.documents[doc].local_occ;
    let i = occ.partition_point(|(q, _, _)| *q < at);
    occ.get(i)
        .filter(|(q, _, _)| *q == at)
        .map(|(_, s, _)| &**s)
}

fn is_catch_unwind(raw: &str, sym: &Symbol) -> bool {
    matches!(sym.package.as_str(), "std" | "core")
        && raw.contains("panic/")
        && sym.method() == Some("catch_unwind")
}

fn is_assert_unwind_safe(raw: &str, sym: &Symbol) -> bool {
    matches!(sym.package.as_str(), "std" | "core") && raw.contains("AssertUnwindSafe")
}

fn is_box_new(raw: &str, sym: &Symbol) -> bool {
    matches!(sym.package.as_str(), "alloc" | "std")
        && raw.contains("Box")
        && sym.method() == Some("new")
}

/// Unwraps transparent wrapper calls (`Box::new`, and optionally `AssertUnwindSafe`) around a
/// local variable reference.
fn unwrap_task_local(
    ctx: &Ctx,
    doc: usize,
    shape: &crate::syntax::Shape,
    allow_unwind_safe: bool,
) -> Option<Pos> {
    use crate::syntax::Shape;
    match shape.without_try() {
        Shape::Local(pos) => Some(*pos),
        Shape::CallPath(wrap_at, Some(inner)) => {
            let raw = ctx.symbol_at(doc, *wrap_at)?;
            let sym = Symbol::parse(raw)?;
            if is_box_new(raw, &sym) || (allow_unwind_safe && is_assert_unwind_safe(raw, &sym)) {
                unwrap_task_local(ctx, doc, inner, allow_unwind_safe)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Maps a callee's `FnSig::inputs` parameter index to the argument index in `call.args`.
fn call_arg_index(method: bool, callee_has_self: bool, param_idx: usize) -> Option<usize> {
    if method {
        (callee_has_self && param_idx > 0).then(|| param_idx - 1)
    } else {
        Some(param_idx)
    }
}

/// For an argument passed to a spawn wrapper's task parameter, returns the deferred source range
/// that runs on the spawned thread: the body of a closure/`async` block (directly or inside
/// `Box::new`), or a bare function-item path passed as a value. Expressions evaluated before the
/// call (e.g. `make_task(prep())`) return `None`.
fn deferred_spawn_range(
    ctx: &Ctx,
    doc: usize,
    syn: &crate::syntax::Syntax,
    c: &crate::syntax::Call,
    arg_idx: usize,
) -> Option<Range> {
    use crate::syntax::Shape;
    let lookup = |call_at: Pos, idx: usize| -> Option<Range> {
        let i = syn
            .deferred_args
            .partition_point(|&(at, k, _)| (at, k) < (call_at, idx));
        syn.deferred_args
            .get(i)
            .filter(|&&(at, k, _)| at == call_at && k == idx)
            .map(|&(_, _, r)| r)
    };
    if let Some(body) = lookup(c.at, arg_idx) {
        return Some(body);
    }
    match c.shapes.get(arg_idx)?.without_try() {
        Shape::CallPath(inner_at, _) => {
            let raw = ctx.symbol_at(doc, *inner_at)?;
            let sym = Symbol::parse(raw)?;
            is_box_new(raw, &sym)
                .then(|| lookup(*inner_at, 0))
                .flatten()
        }
        Shape::Local(p) | Shape::Named(p) => {
            let raw = ctx.symbol_at(doc, *p)?;
            let f = ctx.resolve(raw, doc, *p)?;
            ctx.is_graph(f)
                .then(|| c.args.get(arg_idx).copied())
                .flatten()
        }
        _ => None,
    }
}

struct FnParams<'a> {
    func: usize,
    doc: usize,
    range: Range,
    param_map: HashMap<&'a str, usize>,
}

fn propagate_aliases<'a>(
    ctx: &'a Ctx,
    doc: usize,
    syn: &crate::syntax::Syntax,
    range: Range,
    param_map: &mut HashMap<&'a str, usize>,
) {
    // Propagate simple local aliases (`let work = task;`, `let g = AssertUnwindSafe(task);`).
    let mut alias_changed = true;
    while alias_changed {
        alias_changed = false;
        for &(lhs, rhs, wrap) in &syn.local_aliases {
            if !range.contains(lhs) {
                continue;
            }
            if let Some(wrap_at) = wrap {
                let allowed = ctx
                    .symbol_at(doc, wrap_at)
                    .and_then(|raw| Symbol::parse(raw).map(|sym| (raw, sym)))
                    .is_some_and(|(raw, sym)| {
                        is_assert_unwind_safe(raw, &sym) || is_box_new(raw, &sym)
                    });
                if !allowed {
                    continue;
                }
            }
            if let Some(&p_idx) = local_sym_at(ctx, doc, rhs).and_then(|r| param_map.get(r))
                && let Some(lhs_sym) = local_sym_at(ctx, doc, lhs)
                && !param_map.contains_key(lhs_sym)
            {
                param_map.insert(lhs_sym, p_idx);
                alias_changed = true;
            }
        }
    }
}

fn function_params<'a>(ctx: &'a Ctx, has_self_map: &mut HashMap<usize, bool>) -> Vec<FnParams<'a>> {
    let mut fn_params: Vec<FnParams<'_>> = Vec::new();
    for f in 0..ctx.def_count() {
        if !ctx.is_graph(f) {
            continue;
        }
        let doc = ctx.doc_of(f);
        let Some(syn) = &ctx.syntax[doc] else {
            continue;
        };
        let fn_at = ctx.fn_at(f);
        let Some(sig) = syn.fn_sigs.iter().find(|sig| sig.at == fn_at) else {
            continue;
        };
        let has_self = sig.inputs.first().is_some_and(|i| i.is_self);
        has_self_map.insert(f, has_self);
        let mut param_map: HashMap<&str, usize> = HashMap::new();
        for (idx, input) in sig.inputs.iter().enumerate() {
            if input.is_self {
                continue;
            }
            if let Some(at) = input.at
                && let Some(sym) = local_sym_at(ctx, doc, at)
            {
                param_map.insert(sym, idx);
            }
        }
        if param_map.is_empty() {
            continue;
        }
        let range = ctx.range(f);
        propagate_aliases(ctx, doc, syn, range, &mut param_map);
        fn_params.push(FnParams {
            func: f,
            doc,
            range,
            param_map,
        });
    }

    fn_params
}

fn invoked_task(ctx: &Ctx, fp: &FnParams, c: &crate::syntax::Call) -> Option<usize> {
    // Direct invocation of the task parameter inside a spawned body (`task()`).
    if !c.method
        && c.qual.is_none()
        && ctx.symbol_at(fp.doc, c.at).is_none()
        && let Some(&p_idx) = local_sym_at(ctx, fp.doc, c.at).and_then(|ls| fp.param_map.get(ls))
    {
        return Some(p_idx);
    }
    // `std::panic::catch_unwind(task)` or `catch_unwind(AssertUnwindSafe(task))`.
    if let Some(raw) = ctx.symbol_at(fp.doc, c.at)
        && let Some(sym) = Symbol::parse(raw)
        && is_catch_unwind(raw, &sym)
        && let Some(shape) = c.shapes.first()
        && let Some(pos) = unwrap_task_local(ctx, fp.doc, shape, true)
        && let Some(&p_idx) = local_sym_at(ctx, fp.doc, pos).and_then(|ls| fp.param_map.get(ls))
    {
        return Some(p_idx);
    }

    None
}

fn forwarded_tasks(
    ctx: &Ctx,
    fp: &FnParams,
    c: &crate::syntax::Call,
    wrappers: &HashMap<usize, Vec<usize>>,
    has_self_map: &HashMap<usize, bool>,
    mut mark: impl FnMut(usize),
) {
    // Forwarding the task parameter to an already-known spawn wrapper.
    if let Some(raw) = ctx.symbol_at(fp.doc, c.at)
        && let Some(callee) = ctx.resolve(raw, fp.doc, c.at)
        && let Some(callee_params) = wrappers.get(&callee)
    {
        let callee_has_self = has_self_map.get(&callee).copied().unwrap_or(false);
        for &cp in callee_params {
            if let Some(arg_idx) = call_arg_index(c.method, callee_has_self, cp)
                && let Some(shape) = c.shapes.get(arg_idx)
                && let Some(pos) = unwrap_task_local(ctx, fp.doc, shape, false)
                && let Some(&p_idx) =
                    local_sym_at(ctx, fp.doc, pos).and_then(|ls| fp.param_map.get(ls))
            {
                mark(p_idx);
            }
        }
    }
}

fn wrapper_parameters(
    ctx: &Ctx,
    s: &Scan,
    fp: &FnParams,
    direct_spawns: &HashSet<(usize, Pos)>,
    wrappers: &HashMap<usize, Vec<usize>>,
    has_self_map: &HashMap<usize, bool>,
) -> Vec<usize> {
    let Some(syn) = &ctx.syntax[fp.doc] else {
        return Vec::new();
    };
    let active_spawns: Vec<Range> = s.f.spawn[fp.doc]
        .iter()
        .copied()
        .filter(|r| fp.range.contains(r.start))
        .collect();
    let mut found_params: Vec<usize> = Vec::new();
    let mut mark = |p_idx: usize| {
        if !found_params.contains(&p_idx) {
            found_params.push(p_idx);
        }
    };

    let start = syn.calls.partition_point(|c| c.at < fp.range.start);
    for c in syn.calls[start..]
        .iter()
        .take_while(|c| fp.range.contains(c.at))
    {
        // Direct spawn API taking the parameter as its task argument (`spawn(task)`).
        if direct_spawns.contains(&(fp.doc, c.at)) {
            for shape in &c.shapes {
                if let Some(pos) = unwrap_task_local(ctx, fp.doc, shape, false)
                    && let Some(&p_idx) =
                        local_sym_at(ctx, fp.doc, pos).and_then(|ls| fp.param_map.get(ls))
                {
                    mark(p_idx);
                }
            }
            continue;
        }

        if active_spawns.iter().any(|r| r.contains(c.at))
            && let Some(p_idx) = invoked_task(ctx, fp, c)
        {
            mark(p_idx);
            continue;
        }
        forwarded_tasks(ctx, fp, c, wrappers, has_self_map, &mut mark);
    }

    // Awaiting a future parameter inside a spawned async body (`fut.await`).
    if !active_spawns.is_empty() {
        for &at in &syn.local_awaits {
            if fp.range.contains(at)
                && active_spawns.iter().any(|r| r.contains(at))
                && let Some(&p_idx) =
                    local_sym_at(ctx, fp.doc, at).and_then(|ls| fp.param_map.get(ls))
            {
                mark(p_idx);
            }
        }
    }

    found_params
}

fn apply_wrappers(
    ctx: &Ctx,
    s: &mut Scan,
    wrappers: &HashMap<usize, Vec<usize>>,
    has_self_map: &HashMap<usize, bool>,
) -> bool {
    let mut changed = false;
    // Apply discovered wrappers to every call site in the workspace.
    for doc in 0..ctx.ix.documents.len() {
        let Some(syn) = &ctx.syntax[doc] else {
            continue;
        };
        for c in &syn.calls {
            if s.f.skip.contains(&(doc, c.at)) {
                continue;
            }
            let Some(callee) = ctx
                .symbol_at(doc, c.at)
                .and_then(|raw| ctx.resolve(raw, doc, c.at))
            else {
                continue;
            };
            let Some(callee_params) = wrappers.get(&callee) else {
                continue;
            };
            let callee_has_self = has_self_map.get(&callee).copied().unwrap_or(false);
            for &cp in callee_params {
                let Some(arg_idx) = call_arg_index(c.method, callee_has_self, cp) else {
                    continue;
                };
                if let Some(body) = deferred_spawn_range(ctx, doc, syn, c, arg_idx)
                    && !s.f.spawn[doc].contains(&body)
                {
                    s.f.spawn[doc].push(body);
                    s.spawns.push((doc, c.at, vec![body]));
                    changed = true;
                }
            }
        }
    }
    changed
}

/// Stage 2b: identifies workspace wrapper functions that execute one of their callable parameters
/// inside a spawned thread/task (directly, via `catch_unwind` / `AssertUnwindSafe`, or by
/// forwarding to another spawn wrapper) and marks only the corresponding deferred task argument at
/// each call site as a `spawn` boundary.
pub(super) fn spawn_wrappers(ctx: &Ctx, s: &mut Scan) {
    if s.spawns.is_empty() {
        return;
    }

    let mut has_self_map: HashMap<usize, bool> = HashMap::new();
    let fn_params = function_params(ctx, &mut has_self_map);
    let direct_spawns: HashSet<(usize, Pos)> = s.spawns.iter().map(|&(d, at, _)| (d, at)).collect();
    let mut wrappers: HashMap<usize, Vec<usize>> = HashMap::new();

    for _ in 0..8 {
        let mut changed = false;
        for fp in &fn_params {
            let found_params =
                wrapper_parameters(ctx, s, fp, &direct_spawns, &wrappers, &has_self_map);
            if !found_params.is_empty() {
                let entry = wrappers.entry(fp.func).or_default();
                for p_idx in found_params {
                    if !entry.contains(&p_idx) {
                        entry.push(p_idx);
                        changed = true;
                    }
                }
                entry.sort_unstable();
            }
        }

        if wrappers.is_empty() {
            break;
        }

        changed |= apply_wrappers(ctx, s, &wrappers, &has_self_map);

        if !changed {
            break;
        }
    }
}
