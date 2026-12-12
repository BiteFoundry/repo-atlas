use super::*;

/// The names of the types a symbol's descriptors pass through (`… a/A#new().` → `A`).
fn named_types(symbol: &str) -> impl Iterator<Item = &str> {
    symbol.match_indices('#').filter_map(move |(i, _)| {
        let start = symbol[..i]
            .rfind(|c: char| !(c.is_alphanumeric() || c == '_'))
            .map_or(0, |j| j + 1);
        (start < i).then(|| &symbol[start..i])
    })
}

/// E4: per binary main, the `dyn` impl methods whose concrete type that main never makes. A
/// type is made by the functions that name it (or name a struct/enum that contains it in a
/// field/variant); a main makes it when it reaches one of them without dispatching to the type
/// itself, or when a `const`/`static` in a package linked into that main names it. A type no
/// function or reachable container ever names (macro, serde or external construction) is never
/// excluded.
pub(super) fn unmade_impls<'a>(
    ctx: &'a Ctx<'a>,
    defs: &'a [Def],
    edges: &[Edge],
    id_to_def: &HashMap<&str, usize>,
    out_edges: &HashMap<usize, Vec<(usize, usize)>>,
    pkg_in_program: impl Fn(usize, &str) -> bool,
    mains: impl Iterator<Item = usize>,
) -> HashMap<usize, BTreeSet<usize>> {
    let mut impl_ty = implementation_types(defs, edges, id_to_def);
    let wanted: HashSet<&str> = impl_ty.values().copied().collect();

    let (tracked, contains) = tracked_types(ctx, wanted);
    let (makers, static_makers) = type_makers(ctx, &tracked);
    retain_constructible(&mut impl_ty, &makers, &static_makers, &contains);
    let mut out = HashMap::new();
    for main in mains {
        let mut made: HashSet<&'a str> = HashSet::new();
        let mut waiting: HashMap<&'a str, Vec<usize>> = HashMap::new();
        let mut seen = HashSet::from([main]);
        let mut stack = vec![main];
        for (pkg, name) in &static_makers {
            if pkg.is_empty() || pkg_in_program(main, pkg) {
                mark_made(
                    name,
                    &contains,
                    &mut made,
                    &mut waiting,
                    &mut seen,
                    &mut stack,
                );
            }
        }
        while let Some(u) = stack.pop() {
            for &name in makers.get(&u).into_iter().flatten() {
                mark_made(
                    name,
                    &contains,
                    &mut made,
                    &mut waiting,
                    &mut seen,
                    &mut stack,
                );
            }
            for &(ei, v) in out_edges.get(&u).into_iter().flatten() {
                let e = &edges[ei];
                if is_process_boundary(e) || !pkg_in_program(main, defs[v].sym.package.as_str()) {
                    continue;
                }
                match impl_ty.get(&v) {
                    Some(&name) if e.kind == EdgeKind::Dyn && !made.contains(name) => {
                        waiting.entry(name).or_default().push(v);
                    }
                    _ => {
                        if seen.insert(v) {
                            stack.push(v);
                        }
                    }
                }
            }
        }
        let unmade = impl_ty
            .iter()
            .filter(|(_, name)| !made.contains(*name))
            .map(|(&v, _)| v)
            .collect();
        out.insert(main, unmade);
    }
    out
}

fn implementation_types<'a>(
    defs: &'a [Def],
    edges: &[Edge],
    id_to_def: &HashMap<&str, usize>,
) -> HashMap<usize, &'a str> {
    let mut impl_ty: HashMap<usize, &'a str> = HashMap::new();
    for e in edges.iter().filter(|e| e.kind == EdgeKind::Dyn) {
        if let Some(&v) = id_to_def.get(e.to.as_str())
            && let Some((ty, _)) = defs[v].sym.impl_of()
            && let Some(name) = ty
                .split('<')
                .next()
                .and_then(|head| {
                    head.rsplit(|c: char| !(c.is_alphanumeric() || c == '_'))
                        .next()
                })
                .filter(|name| !name.is_empty())
        {
            impl_ty.insert(v, name);
        }
    }
    impl_ty
}

type Contains<'a> = HashMap<&'a str, Vec<&'a str>>;

fn tracked_types<'a>(
    ctx: &'a Ctx<'a>,
    wanted: HashSet<&'a str>,
) -> (HashSet<&'a str>, Contains<'a>) {
    let rev_contains = reverse_containment(ctx);
    let mut tracked: HashSet<&str> = wanted.clone();
    let mut contains: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut q: Vec<&str> = wanted.iter().copied().collect();
    while let Some(inner) = q.pop() {
        for &outer in rev_contains.get(inner).into_iter().flatten() {
            contains.entry(outer).or_default().push(inner);
            if tracked.insert(outer) {
                q.push(outer);
            }
        }
    }
    for list in contains.values_mut() {
        list.sort_unstable();
        list.dedup();
    }

    (tracked, contains)
}

fn reverse_containment<'a>(ctx: &'a Ctx<'a>) -> Contains<'a> {
    // Build `contains[outer] -> [inner]` from field/variant/type definitions so making an outer
    // wrapper (e.g. `#[derive(Default)] struct Holder { inner: Inner }`) transitively marks
    // `Inner` as made for the binary that constructs `Holder`, without leaking `Inner` into other
    // binaries that never touch `Holder`.
    let mut rev_contains: HashMap<&str, Vec<&str>> = HashMap::new();
    for (di, d) in ctx.ix.documents.iter().enumerate() {
        let type_defs: Vec<_> = d
            .defs
            .iter()
            .filter(|def| {
                matches!(
                    ctx.ix.kind(&def.symbol),
                    Kind::Type | Kind::Field | Kind::Variant
                )
            })
            .collect();
        if type_defs.is_empty() {
            continue;
        }
        for r in &d.refs {
            if ctx.enclosing(di, r.at).is_some()
                || ctx.const_inits[di].iter().any(|init| init.contains(r.at))
            {
                continue;
            }
            for def in &type_defs {
                if !def.range.contains(r.at) {
                    continue;
                }
                for outer in named_types(&def.symbol) {
                    for inner in named_types(&r.symbol) {
                        if inner != outer {
                            rev_contains.entry(inner).or_default().push(outer);
                        }
                    }
                }
            }
        }
    }

    rev_contains
}

type Makers<'a> = HashMap<usize, Vec<&'a str>>;

type StaticMakers<'a> = Vec<(String, &'a str)>;

fn type_makers<'a>(ctx: &Ctx<'_>, tracked: &HashSet<&'a str>) -> (Makers<'a>, StaticMakers<'a>) {
    let mut makers: HashMap<usize, Vec<&str>> = HashMap::new();
    let mut static_makers: Vec<(String, &str)> = Vec::new();
    for (di, d) in ctx.ix.documents.iter().enumerate() {
        let doc_pkg = || {
            d.defs
                .first()
                .and_then(|def| Symbol::parse(&def.symbol))
                .map(|s| s.package)
        };
        let mut pkg_cache: Option<Option<String>> = None;
        for r in &d.refs {
            for name in named_types(&r.symbol).filter_map(|n| tracked.get(n).copied()) {
                let in_init = ctx.const_inits[di].iter().any(|init| init.contains(r.at));
                match ctx.enclosing(di, r.at) {
                    Some(f) if !in_init => makers.entry(f).or_default().push(name),
                    _ if in_init => {
                        let pkg = pkg_cache.get_or_insert_with(doc_pkg).clone();
                        static_makers.push((pkg.unwrap_or_default(), name));
                    }
                    _ => {}
                }
            }
        }
    }

    (makers, static_makers)
}

fn retain_constructible<'a>(
    impl_ty: &mut HashMap<usize, &'a str>,
    makers: &Makers<'a>,
    static_makers: &StaticMakers<'a>,
    contains: &Contains<'a>,
) {
    // Keep any `wanted` type that has no maker anywhere in the workspace (neither directly nor via
    // a containing type or static/const initializer) unconstrained.
    let mut any_made: HashSet<&str> = makers
        .values()
        .flatten()
        .copied()
        .chain(static_makers.iter().map(|(_, n)| *n))
        .collect();
    let mut grow: Vec<&str> = any_made.iter().copied().collect();
    while let Some(t) = grow.pop() {
        for &inner in contains.get(t).into_iter().flatten() {
            if any_made.insert(inner) {
                grow.push(inner);
            }
        }
    }
    impl_ty.retain(|_, name| any_made.contains(name));
}

fn mark_made<'a>(
    start: &'a str,
    contains: &HashMap<&'a str, Vec<&'a str>>,
    made: &mut HashSet<&'a str>,
    waiting: &mut HashMap<&'a str, Vec<usize>>,
    seen: &mut HashSet<usize>,
    stack: &mut Vec<usize>,
) {
    let mut pending = vec![start];
    while let Some(name) = pending.pop() {
        if !made.insert(name) {
            continue;
        }
        let ready = waiting.remove(name).into_iter().flatten();
        stack.extend(ready.filter(|&v| seen.insert(v)));
        for &inner in contains.get(name).into_iter().flatten() {
            if !made.contains(inner) {
                pending.push(inner);
            }
        }
    }
}
