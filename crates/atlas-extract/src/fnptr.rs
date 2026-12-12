//! Calls through function items stored in a local table in stable MIR.
use std::collections::{BTreeSet, HashMap, VecDeque};

use crate::implicit_drop::{
    MirBasicBlock, MirCall, MirFnHeader, ParsedMirFn, ParsedUnit, parse_bb_id,
    parse_labeled_targets, split_last_mir_segment, split_top_level_commas, strip_mir_turbofish,
};
use crate::{Ctx, EdgeKind, Role, Site};

const VIA: &str = "fn pointer table";

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Shape {
    Pointer,
    Entry,
    Elements,
    Entries,
    Loaded,
    LoadedEntry,
}

type Items<'a> = BTreeSet<(Shape, &'a str)>;

#[derive(Clone, Default)]
struct Value<'a> {
    items: Items<'a>,
    borrowed: BTreeSet<u32>,
}

type State<'a> = HashMap<u32, Value<'a>>;

fn place(expr: &str) -> Option<(u32, &str)> {
    let expr = expr.trim_start_matches(['(', '*', ' ']).strip_prefix('_')?;
    let n = expr.bytes().take_while(u8::is_ascii_digit).count();
    Some((expr[..n].parse().ok()?, &expr[n..]))
}

fn local(expr: &str) -> Option<u32> {
    let (id, rest) = place(expr)?;
    (expr.starts_with('_') && rest.is_empty()).then_some(id)
}

fn copied(expr: &str) -> &str {
    expr.strip_prefix("copy ")
        .or_else(|| expr.strip_prefix("move "))
        .unwrap_or(expr)
}

fn items<'a>(state: &State<'a>, value: Value<'a>) -> Items<'a> {
    let mut out = value.items;
    for id in value.borrowed {
        if let Some(source) = state.get(&id) {
            out.extend(&source.items);
        }
    }
    out
}

fn transform<'a>(input: Items<'a>, f: impl Fn(Shape) -> Option<Shape>) -> Items<'a> {
    input
        .into_iter()
        .filter_map(|(shape, item)| Some((f(shape)?, item)))
        .collect()
}

fn stored(shape: Shape) -> Option<Shape> {
    match shape {
        Shape::Pointer | Shape::Loaded => Some(Shape::Elements),
        Shape::Entry => Some(Shape::Entries),
        _ => None,
    }
}

fn is_empty_count(count: &str) -> bool {
    matches!(count.trim(), "0" | "0_usize" | "const 0_usize")
}

fn loaded(shape: Shape) -> Option<Shape> {
    match shape {
        Shape::Elements => Some(Shape::Loaded),
        Shape::Entries => Some(Shape::LoadedEntry),
        _ => None,
    }
}

fn operand<'a>(state: &State<'a>, expr: &str) -> Value<'a> {
    let expr = copied(expr.trim());
    let Some((id, projection)) = place(expr) else {
        return Value::default();
    };
    let value = state.get(&id).cloned().unwrap_or_default();
    let items = if projection.starts_with('[') {
        let vals = transform(items(state, value), loaded);
        if projection.contains("].1:") {
            transform(vals, |s| (s == Shape::LoadedEntry).then_some(Shape::Loaded))
        } else {
            vals
        }
    } else if projection.starts_with(".1:") {
        transform(items(state, value), |s| match s {
            Shape::Entry => Some(Shape::Pointer),
            Shape::LoadedEntry => Some(Shape::Loaded),
            _ => None,
        })
    } else if projection.starts_with(" as Some).0:") {
        items(state, value)
    } else if projection.bytes().all(|ch| ch == b')') {
        return value;
    } else {
        Items::new()
    };
    Value {
        items,
        ..Value::default()
    }
}

fn assign<'a>(state: &mut State<'a>, id: u32, value: Value<'a>) {
    if value.items.is_empty() && value.borrowed.is_empty() {
        state.remove(&id);
    } else {
        state.insert(id, value);
    }
}

fn borrow<'a>(state: &State<'a>, id: u32) -> Value<'a> {
    let borrowed = state
        .get(&id)
        .filter(|v| !v.borrowed.is_empty())
        .map_or_else(|| BTreeSet::from([id]), |v| v.borrowed.clone());
    Value {
        borrowed,
        ..Value::default()
    }
}

fn aggregate<'a>(state: &State<'a>, args: &str) -> Items<'a> {
    split_top_level_commas(args)
        .iter()
        .flat_map(|arg| items(state, operand(state, arg)))
        .collect()
}

fn statement<'a>(state: &mut State<'a>, stmt: &'a str) {
    let Some((lhs, rhs)) = stmt.trim_end_matches(';').split_once(" = ") else {
        return;
    };
    if let Some(arr) = rhs.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
        assign_array(state, lhs, arr);
        return;
    }
    let Some(id) = local(lhs) else { return };
    let value = if let Some((cast, _)) = rhs.split_once(" (PointerCoercion(ReifyFnPointer(")
        && let Some((item, _)) = cast.split_once(" as ")
    {
        Value {
            items: Items::from([(Shape::Pointer, item)]),
            ..Value::default()
        }
    } else if let Some(expr) = rhs.strip_prefix('&') {
        let expr = expr.strip_prefix("mut ").unwrap_or(expr);
        match place(expr) {
            Some((id, suffix)) if suffix.bytes().all(|b| b == b')') => borrow(state, id),
            _ => operand(state, expr),
        }
    } else if rhs.ends_with(" (BoxDerefTransmute)") {
        place(copied(rhs)).map_or_else(Value::default, |(id, _)| borrow(state, id))
    } else if let Some((expr, _)) = rhs.split_once(" as ")
        && rhs.contains("(PointerCoercion(Unsize,")
    {
        operand(state, expr)
    } else if let Some(tuple) = rhs.strip_prefix('(').and_then(|r| r.strip_suffix(')'))
        && let [_, value] = split_top_level_commas(tuple).as_slice()
    {
        let vals = transform(items(state, operand(state, value)), |s| {
            matches!(s, Shape::Pointer | Shape::Loaded).then_some(Shape::Entry)
        });
        Value {
            items: vals,
            ..Value::default()
        }
    } else {
        operand(state, rhs)
    };
    assign(state, id, value);
}

fn assign_array<'a>(state: &mut State<'a>, lhs: &str, arr: &'a str) {
    let parts = arr.rsplit_once(';');
    let vals = match parts {
        Some((_, count)) if is_empty_count(count) => Items::new(),
        Some((elem, count)) if count.trim().bytes().all(|b| b.is_ascii_digit()) => {
            transform(items(state, operand(state, elem)), stored)
        }
        _ => transform(aggregate(state, arr), stored),
    };
    let value = Value {
        items: vals,
        ..Value::default()
    };
    if let Some(id) = local(lhs) {
        assign(state, id, value);
    } else if let Some((id, _)) = place(lhs) {
        // vec![..] lowers to an array write through the pointer into its new box.
        for box_id in borrow(state, id).borrowed {
            assign(state, box_id, value.clone());
        }
    }
}

fn std_name(ty: &str) -> &str {
    let path = ty.split('<').next().unwrap_or(ty).trim_end_matches("::");
    match path.split_once("::") {
        None => path,
        Some(("std" | "core" | "alloc", _)) => path.rsplit("::").next().unwrap_or(""),
        _ => "",
    }
}

fn map_type(ty: &str) -> bool {
    matches!(std_name(ty), "BTreeMap" | "HashMap")
}

fn forward<'a>(call: &MirCall, input: Items<'a>) -> Items<'a> {
    let base = call.base;
    let args = &call.generics;
    if matches!(
        base,
        "std::boxed::box_assume_init_into_vec_unsafe"
            | "alloc::boxed::box_assume_init_into_vec_unsafe"
            | "box_assume_init_into_vec_unsafe"
            | "std::hint::black_box"
            | "core::hint::black_box"
            | "black_box"
    ) {
        return input;
    }
    let Some((owner, method)) = split_last_mir_segment(base) else {
        return Items::new();
    };
    let qualified = owner.strip_prefix('<').and_then(|s| s.strip_suffix('>'));
    let (ty, tr) = qualified
        .and_then(|s| s.rsplit_once(" as "))
        .unwrap_or((owner, ""));
    let tr = std_name(tr);
    let collect_ty = args.as_ref().and_then(|a| a.first());
    if tr == "Iterator" && method == "collect" {
        return match collect_ty {
            Some(t) if map_type(t) => map_entries(input),
            Some(t) if std_name(t) == "Vec" => input,
            _ => Items::new(),
        };
    }
    forward_collection(owner, ty, tr, method, input)
}

fn map_entries(input: Items<'_>) -> Items<'_> {
    transform(input, |s| (s == Shape::Entries).then_some(Shape::Elements))
}

fn forward_collection<'a>(
    owner: &str,
    ty: &str,
    tr: &str,
    method: &str,
    input: Items<'a>,
) -> Items<'a> {
    let map = map_type(ty);
    let vec = std_name(ty) == "Vec";
    match (tr, method) {
        ("From", "from") if map => map_entries(input),
        ("From", "from") if vec => input,
        ("IntoIterator", "into_iter") if map => {
            transform(input, |s| (s == Shape::Elements).then_some(Shape::Entries))
        }
        ("IntoIterator", "into_iter") => input,
        ("Deref" | "DerefMut", "deref" | "deref_mut") if vec => input,
        ("Iterator", "next") | ("Index" | "IndexMut", "index" | "index_mut") => {
            transform(input, loaded)
        }
        _ => forward_method(owner, ty, method, input),
    }
}

fn forward_method<'a>(owner: &str, ty: &str, method: &str, input: Items<'a>) -> Items<'a> {
    let slice = ty.starts_with('[') || owner.contains("slice::<impl [");
    let vec = std_name(ty) == "Vec";
    let map = map_type(ty);
    match method {
        "get" | "get_mut" | "remove" | "pop" if slice || map || vec => transform(input, loaded),
        "iter" | "iter_mut" | "as_slice" | "as_mut_slice" if slice || vec => input,
        "values" | "values_mut" if map => input,
        "unwrap" | "expect" | "copied" | "cloned" if std_name(ty) == "Option" => input,
        _ => Items::new(),
    }
}

fn call<'a>(state: &mut State<'a>, block: &'a MirBasicBlock, executed: &mut BTreeSet<&'a str>) {
    let Some((lhs, _)) = block.terminator.and_then(|term| term.rsplit_once(" -> ")) else {
        return;
    };
    let Some((dest, call)) = block.call_before(lhs) else {
        return;
    };
    let callee = call.callee;
    let args = &call.args;
    let item = |arg| items(state, operand(state, arg));
    if let Some(id) = local(copied(callee))
        && let Some(value) = state.get(&id)
    {
        executed.extend(
            items(state, value.clone())
                .into_iter()
                .filter_map(|(s, name)| (s == Shape::Loaded).then_some(name)),
        );
    }
    let name = call.base;
    let mut result = match args.as_slice() {
        [arg, count]
            if matches!(
                name,
                "std::vec::from_elem" | "alloc::vec::from_elem" | "from_elem"
            ) && !is_empty_count(count) =>
        {
            transform(item(arg), stored)
        }
        [arg, ..] => forward(call, item(arg)),
        [] => Items::new(),
    };
    if let Some((ty, method)) = split_last_mir_segment(name)
        && let Some(arg) = match method {
            "push" if std_name(ty) == "Vec" => args.get(1),
            "insert" if map_type(ty) => args.get(2),
            _ => None,
        }
    {
        let val = transform(item(arg), |s| {
            matches!(s, Shape::Pointer | Shape::Loaded).then_some(Shape::Elements)
        });
        let receiver = operand(state, args[0]);
        if method == "insert" {
            result = transform(items(state, receiver.clone()), loaded);
        }
        for id in receiver.borrowed {
            state.entry(id).or_default().items.extend(&val);
        }
    }
    if let Some(id) = dest {
        assign(
            state,
            id,
            Value {
                items: result,
                ..Value::default()
            },
        );
    }
}

fn executed_items<'a>(f: &'a ParsedMirFn) -> BTreeSet<&'a str> {
    if !f
        .blocks
        .values()
        .any(|b| b.stmts.iter().any(|stmt| stmt.contains("ReifyFnPointer(")))
    {
        return BTreeSet::new();
    }
    let mut executed = BTreeSet::new();
    let mut incoming = HashMap::from([(0, State::new())]);
    let mut work = VecDeque::from([0]);
    while let Some(id) = work.pop_front() {
        let Some(block) = f.blocks.get(&id).filter(|b| !b.is_cleanup) else {
            continue;
        };
        let mut state = incoming[&id].clone();
        for stmt in &block.stmts {
            statement(&mut state, stmt);
        }
        let Some(term) = block.terminator else {
            continue;
        };
        call(&mut state, block, &mut executed);
        let Some((_, rest)) = term.rsplit_once(" -> ") else {
            continue;
        };
        let direct = parse_bb_id(rest.trim_end_matches(';'));
        let successors = parse_labeled_targets(rest)
            .into_iter()
            .filter(|(label, _)| !matches!(*label, "unwind" | "imaginary"))
            .map(|(_, target)| target)
            .chain(direct);
        for target in successors {
            let fresh = !incoming.contains_key(&target);
            let entry = incoming.entry(target).or_default();
            let mut changed = fresh;
            for (&id, vals) in &state {
                let dest = entry.entry(id).or_default();
                let before = (dest.items.len(), dest.borrowed.len());
                dest.items.extend(&vals.items);
                dest.borrowed.extend(&vals.borrowed);
                changed |= before != (dest.items.len(), dest.borrowed.len());
            }
            if changed {
                work.push_back(target);
            }
        }
    }
    executed
}

fn target_item(ctx: &Ctx<'_>, from: usize, fns: &[ParsedMirFn], item: &str) -> Option<usize> {
    let path = strip_mir_turbofish(item).0;
    let leaf = path.rsplit("::").next()?;
    let d = &ctx.defs[from];
    let mut candidates = BTreeSet::new();
    let refs = &ctx.ix.documents[d.doc].refs;
    let start = refs.partition_point(|r| r.at < d.range.start);
    for r in refs[start..].iter().take_while(|r| d.range.contains(r.at)) {
        if ctx.enclosing(d.doc, r.at) == Some(from)
            && let Some(to) = ctx.resolve(&r.symbol, d.doc, r.at)
            && ctx.defs[to].role == Role::Graph
            && ctx.defs[to].sym.method() == Some(leaf)
        {
            let sym = &ctx.defs[to].sym;
            let crate_path = sym.crate_path();
            if path == leaf
                || crate_path == path
                || path.ends_with(&format!("::{crate_path}"))
                || crate_path.ends_with(&format!("::{path}"))
            {
                candidates.insert(to);
            }
        }
    }
    if !candidates.is_empty() {
        return (candidates.len() == 1).then(|| *candidates.first().expect("one candidate"));
    }

    // A macro can write the function name in its definition, outside the caller's source span.
    let mut compiled = fns.iter().filter(|f| {
        matches!(&f.header, MirFnHeader::PathFn { segments }
            if segments.join("::") == path)
    });
    let callee = compiled.next()?;
    if compiled.next().is_some() {
        return None;
    }
    callee.caller
}

pub(crate) fn mir_edges(ctx: &Ctx<'_>, units: &[ParsedUnit]) -> Vec<(usize, Site)> {
    let mut pairs = BTreeSet::new();
    for (target, _, fns) in units {
        if target.is_none() {
            continue;
        }
        for f in fns {
            let items = executed_items(f);
            if !items.is_empty()
                && let Some(from) = f.caller
            {
                for item in items {
                    if let Some(to) = target_item(ctx, from, fns, item) {
                        pairs.insert((from, to));
                    }
                }
            }
        }
    }
    pairs
        .into_iter()
        .map(|(from, to)| {
            (
                from,
                Site {
                    to,
                    kind: EdgeKind::Call,
                    cond: None,
                    via: Some(VIA.into()),
                    inferred: false,
                    site: None,
                },
            )
        })
        .collect()
}

pub(crate) fn take_sites(extra: &mut Vec<(usize, Site)>) -> Vec<(usize, Site)> {
    extra
        .extract_if(.., |(_, site)| site.via.as_deref() == Some(VIA))
        .collect()
}

pub(crate) fn append_sites(out: &mut [Vec<Site>], tables: Vec<(usize, Site)>) {
    for (from, site) in tables {
        if !out[from].iter().any(|existing| existing.to == site.to) {
            out[from].push(site);
        }
    }
}
