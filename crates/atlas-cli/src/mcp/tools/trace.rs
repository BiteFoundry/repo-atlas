use super::*;

/// The declaration of `f`: stored in `--no-code` data, else read from its code.
fn signature_of(f: &Function) -> String {
    (f.signature.clone()).unwrap_or_else(|| extract_signature(&f.code))
}

pub(super) fn search(s: &Session<'_>, atlas: &Atlas, view: &View<'_>, args: &Args) -> Out {
    let query = text(args, "query")?.ok_or_else(|| invalid("`query` is required".into()))?;
    let prefix = text(args, "file_prefix")?.unwrap_or("");
    let r = Render::new(s, atlas, false);
    let hits: Vec<Value> = view
        .search_in(query, |f| f.file.starts_with(prefix))
        .iter()
        .map(|h| {
            let mut v = r.function(h.function);
            v["score"] = json!(h.score);
            if let Some(s) = &h.function.summary {
                v["summary"] = json!(s);
            }
            v
        })
        .collect();
    let mut out = head(s, atlas);
    out["query"] = json!(query);
    out["hits"] = Value::Array(hits);
    Ok(out)
}

/// The functions of a snapshot by symbol and by name, and those overriding a method by the method's
/// symbol and name, each list in snapshot order.
#[derive(Default)]
pub(crate) struct NameIndex<'a> {
    by_symbol: FxHashMap<&'a str, Vec<&'a Function>>,
    by_name: FxHashMap<&'a str, Vec<&'a Function>>,
    /// a function once per key, with the first of its overrides that has the key
    overriders_by_base: FxHashMap<&'a str, Vec<(&'a Function, &'a OverrideRef)>>,
}

fn overrides(f: &Function) -> &[OverrideRef] {
    let overrides = f.meta.as_ref().and_then(|m| m.overrides.as_deref());
    overrides.unwrap_or_default()
}

impl<'a> NameIndex<'a> {
    fn of(view: &View<'a>) -> Self {
        let mut index = Self::default();
        for &f in view.snapshot.functions.values() {
            if let Some(symbol) = &f.symbol {
                index.by_symbol.entry(symbol).or_default().push(f);
            }
            index.by_name.entry(&f.name).or_default().push(f);
            for o in overrides(f) {
                for key in [&o.symbol, &o.name] {
                    let list = index.overriders_by_base.entry(key).or_default();
                    if list.last().is_none_or(|(last, _)| !std::ptr::eq(*last, f)) {
                        list.push((f, o));
                    }
                }
            }
        }
        index
    }

    /// The functions whose `meta.overrides` has a method with the symbol `base` or, unless
    /// `symbol_only`, the name `base`; and the first such method.
    pub(super) fn overriders(
        &self,
        base: &str,
        symbol_only: bool,
    ) -> (Option<&'a OverrideRef>, Vec<Value>) {
        let found = self.overriders_by_base.get(base);
        let (mut method, mut by) = (None, Vec::new());
        for &(f, o) in found.into_iter().flatten() {
            if symbol_only && !overrides(f).iter().any(|o| o.symbol == base) {
                continue;
            }
            method.get_or_insert(o);
            by.push(json!({"id": f.id, "symbol": f.symbol, "name": f.name, "file": f.file, "line": f.line}));
        }
        (method, by)
    }
}

/// The index in `cell`, made by the first call that needs it.
pub(super) fn names<'s, 'a>(
    cell: &'s OnceCell<NameIndex<'a>>,
    view: &View<'a>,
) -> &'s NameIndex<'a> {
    cell.get_or_init(|| NameIndex::of(view))
}

/// The function `target` names: its id, else the only function with that symbol (USR), else the
/// only one with that name. None when no function has it; the error lists the functions of one
/// name. `index` holds the index of `view` once a target is no id.
pub(crate) fn resolve<'a>(
    index: &OnceCell<NameIndex<'a>>,
    view: &View<'a>,
    target: &str,
) -> Result<Option<(&'a str, &'a Function)>, String> {
    let functions = &view.snapshot.functions;
    if let Some((&id, &f)) = functions.get_key_value(target) {
        return Ok(Some((id, f)));
    }
    let index = names(index, view);
    let found = (index.by_symbol.get(target)).or_else(|| index.by_name.get(target));
    match found.map_or(&[][..], Vec::as_slice) {
        [] => Ok(None),
        &[f] => Ok(Some((&f.id, f))),
        all => {
            let lines: Vec<String> = all
                .iter()
                .map(|f| {
                    let signature = signature_of(f);
                    format!("{} ({}, {}:{}) {signature}", f.id, f.krate, f.file, f.line)
                })
                .collect();
            Err(format!(
                "이름이 {target}인 함수 {}개, id로 다시 호출:\n{}",
                all.len(),
                lines.join("\n")
            ))
        }
    }
}

/// What `atlas_trace` lists around its targets: the directions, the edges kept, and the page.
struct Listing<'q> {
    inbound: bool,
    outbound: bool,
    file_prefix: &'q str,
    direct_only: bool,
    offset: usize,
    limit: usize,
}

impl Listing<'_> {
    /// Whether an edge into (`inbound`) or out of a target is listed: not inferred under
    /// `direct_only`, and its other end in a file under `file_prefix`.
    fn keeps(&self, view: &View<'_>, e: &Edge, inbound: bool) -> bool {
        let neighbor = if inbound { &e.from } else { &e.to };
        let in_prefix = || {
            (view.snapshot.functions.get(neighbor.as_str()))
                .is_some_and(|f| f.file.starts_with(self.file_prefix))
        };
        (!self.direct_only || e.conf.is_none()) && (self.file_prefix.is_empty() || in_prefix())
    }
}

fn listing<'q>(args: &'q Args) -> Result<Listing<'q>, ToolCallResult> {
    let (inbound, outbound) = match text(args, "direction")?.unwrap_or("both") {
        "both" => (true, true),
        "inbound" => (true, false),
        "outbound" => (false, true),
        d => {
            let known = "both | inbound | outbound";
            return Err(invalid(format!("unknown direction: {d} ({known})")));
        }
    };
    Ok(Listing {
        inbound,
        outbound,
        file_prefix: text(args, "file_prefix")?.unwrap_or(""),
        direct_only: flag(args, "direct_only")?,
        offset: count(args, "offset", 0)?,
        limit: count(args, "limit", 50)?,
    })
}

/// `targets` when given: a non-empty array of non-empty strings.
fn targets(args: &Args) -> Result<Option<Vec<&str>>, ToolCallResult> {
    let Some(given) = args.get("targets") else {
        return Ok(None);
    };
    let names: Option<Vec<&str>> = (given.as_array()).and_then(|a| {
        (a.iter())
            .map(|t| t.as_str().filter(|t| !t.is_empty()))
            .collect()
    });
    match names {
        Some(names) if !names.is_empty() => Ok(Some(names)),
        _ => Err(invalid(
            "`targets` must be a non-empty array of non-empty strings".into(),
        )),
    }
}

/// `atlas_trace`: one target's neighbors or the command path to it, or the neighbors of several
/// targets grouped by neighbor.
pub(super) fn trace<'a>(s: &Session<'a>, atlas: &Atlas, view: &View<'a>, args: &Args) -> Out {
    let target = text(args, "target")?.filter(|t| !t.is_empty());
    let (targets, command) = (targets(args)?, text(args, "command")?);
    if command.is_some() && (targets.is_some() || args.contains_key("direction")) {
        let message = "`command` takes one `target`, without `targets` or `direction`";
        return Err(invalid(message.into()));
    }
    let listing = listing(args)?;
    let r = Render::new(s, atlas, flag(args, "compact")?);
    match (target, targets) {
        (Some(_), Some(_)) => Err(invalid("give `target` or `targets`, not both".into())),
        (None, None) => Err(invalid("`target` or `targets` is required".into())),
        (None, Some(ts)) => batch(&r, view, &ts, &listing),
        (Some(t), None) => single(&r, view, t, command, &listing),
    }
}

/// The edges into (`inbound`) or out of function `id`, in snapshot order.
fn edges_of<'a>(view: &View<'a>, id: &str, inbound: bool) -> Vec<&'a Edge> {
    if inbound {
        return view.callers(id).into_iter().map(|(_, _, e)| e).collect();
    }
    let n = view.graph.node(id);
    (n.map(|n| view.graph.out(n).map(|(_, e)| e).collect())).unwrap_or_default()
}

/// One target: its neighbors in the directions asked, or the shortest path to it from `command`.
fn single<'a>(
    r: &Render<'_, 'a>,
    view: &View<'a>,
    target: &str,
    command: Option<&str>,
    l: &Listing<'_>,
) -> Out {
    let Some((id, f)) = resolve(&r.s.names, view, target).map_err(ToolCallResult::ToolError)?
    else {
        return Ok(not_found(r.s, r.atlas, target));
    };
    let mut t = r.function(f);
    if let Some(h) = &f.hub {
        t["hub"] = json!(h);
    }
    if let Some(l) = &f.lib_trait {
        t["libTrait"] = json!(l);
    }
    if f.partial == Some(true) {
        t["partial"] = json!(true);
    }
    let mut out = r.head();
    if let Some(command) = command {
        return command_path(r, view, command, id, l.direct_only, out, t);
    }
    out["mode"] = json!("neighbors");
    if l.inbound {
        out["inbound"] = listed(r, view, &edges_of(view, id, true), true, l);
    }
    if l.outbound {
        let mut outbound = listed(r, view, &edges_of(view, id, false), false, l);
        (outbound.as_object_mut().expect("a page")).extend(outbound_meta(f));
        out["outbound"] = outbound;
    } else {
        t["outboundCompleteness"] = Value::Object(outbound_meta(f));
    }
    out["target"] = t;
    Ok(out)
}

/// One direction of a target's edges: how many are direct and inferred in all, and a page of the
/// ones `l` keeps (`total`), each without the target's end.
fn listed(
    r: &Render<'_, '_>,
    view: &View<'_>,
    edges: &[&Edge],
    inbound: bool,
    l: &Listing<'_>,
) -> Value {
    let direct = edges.iter().filter(|e| e.conf.is_none()).count();
    let shown: Vec<&Edge> = (edges.iter().copied())
        .filter(|e| l.keeps(view, e, inbound))
        .collect();
    let counts = json!({"direct": direct, "inferred": edges.len() - direct, "total": shown.len()});
    let end = if inbound { "to" } else { "from" };
    page(counts, &shown, l.offset, l.limit, "edges", |e| {
        r.edge(e, &[end])
    })
}

/// The neighbors of several targets: each target with its outbound completeness, and per
/// direction asked one row per neighbor with the targets it is linked to and the edges between.
fn batch<'a>(r: &Render<'_, 'a>, view: &View<'a>, targets: &[&str], l: &Listing<'_>) -> Out {
    let (mut found, mut missing): (Vec<(&'a str, &'a Function)>, Vec<&str>) = Default::default();
    for &t in targets {
        match resolve(&r.s.names, view, t).map_err(ToolCallResult::ToolError)? {
            None => missing.push(t),
            Some(hit) if !found.iter().any(|(id, _)| *id == hit.0) => found.push(hit),
            Some(_) => {}
        }
    }
    let mut out = r.head();
    out["mode"] = json!("batch_neighbors");
    let shown = found.iter().map(|(_, f)| {
        let mut v = r.function(f);
        v["outbound"] = Value::Object(outbound_meta(f));
        v
    });
    out["targets"] = shown.collect();
    if !missing.is_empty() {
        out["notFound"] = json!(missing);
    }
    out["hasIncomplete"] = json!(found.iter().any(|(_, f)| is_incomplete(f)));
    for (key, inbound, asked) in [
        ("inbound", true, l.inbound),
        ("outbound", false, l.outbound),
    ] {
        if asked {
            out[key] = grouped(r, view, &found, inbound, l);
        }
    }
    Ok(out)
}

/// One direction of [`batch`]: the edges `l` keeps, one row per neighbor in (file, line, id)
/// order, each edge without the neighbor's end; `total` counts rows and `edgeTotal` edges.
fn grouped<'a>(
    r: &Render<'_, 'a>,
    view: &View<'a>,
    targets: &[(&'a str, &'a Function)],
    inbound: bool,
    l: &Listing<'_>,
) -> Value {
    type Row<'a> = (&'a str, BTreeSet<&'a str>, Vec<&'a Edge>);
    let mut rows: BTreeMap<(&str, u32, &str), Row<'a>> = BTreeMap::new();
    let mut edge_total = 0;
    for &(target, _) in targets {
        for e in edges_of(view, target, inbound) {
            if !l.keeps(view, e, inbound) {
                continue;
            }
            let id = if inbound {
                e.from.as_str()
            } else {
                e.to.as_str()
            };
            let f = view.snapshot.functions.get(id);
            let key = f.map_or(("", 0, id), |f| (f.file.as_str(), f.line, id));
            let row = rows.entry(key).or_insert((id, BTreeSet::new(), Vec::new()));
            row.1.insert(target);
            row.2.push(e);
            edge_total += 1;
        }
    }
    let rows: Vec<Row<'a>> = rows.into_values().collect();
    let end = if inbound { "from" } else { "to" };
    let counts = json!({"total": rows.len(), "edgeTotal": edge_total});
    page(
        counts,
        &rows,
        l.offset,
        l.limit,
        "items",
        |(id, via, edges)| {
            let edges: Vec<Value> = edges.iter().map(|e| r.edge(e, &[end])).collect();
            json!({"neighbor": step(r, view, id), "viaTargets": via, "edges": edges})
        },
    )
}

/// A function on a path or next to the targets, saying when its callees may not all be listed
/// ([`attach_incomplete`]); only its id when it is no function of the snapshot.
fn step(r: &Render<'_, '_>, view: &View<'_>, id: &str) -> Value {
    let Some(f) = view.snapshot.functions.get(id) else {
        return json!({"id": id});
    };
    let mut v = r.function(f);
    attach_incomplete(f, &mut v);
    v
}

/// The view without inferred edges, made by the first call that needs it.
fn direct<'s, 'a>(s: &'s Session<'a>, view: &View<'a>) -> &'s View<'a> {
    (s.direct).get_or_init(|| View::with_hidden(view.snapshot.clone(), |e| e.conf.is_some()))
}

/// `reachable`, and the `steps` and `edges` of `path` (empty without one).
fn populate_path(
    r: &Render<'_, '_>,
    view: &View<'_>,
    out: &mut Value,
    path: Option<(Vec<&str>, Vec<&Edge>)>,
) {
    out["reachable"] = json!(path.is_some());
    let (ids, edges) = path.unwrap_or_default();
    out["steps"] = ids.iter().map(|id| step(r, view, id)).collect();
    out["edges"] = edges.iter().map(|e| r.edge(e, &[])).collect();
}

fn command_path<'a>(
    r: &Render<'_, 'a>,
    view: &View<'a>,
    command: &str,
    id: &str,
    direct_only: bool,
    mut out: Value,
    t: Value,
) -> Out {
    if !view.snapshot.commands.iter().any(|c| c.id == command) {
        return Err(ToolCallResult::ToolError(format!(
            "해당 커맨드 없음: {command}"
        )));
    }
    let path = if direct_only {
        direct(r.s, view).path_to(command, id)
    } else {
        view.path_to(command, id)
    };
    out["mode"] = json!("command_path");
    out["command"] = json!(command);
    out["target"] = t;
    if direct_only && path.is_none() {
        out["reachableWithInferred"] = json!(view.path_to(command, id).is_some());
    }
    populate_path(r, view, &mut out, path);
    Ok(out)
}

/// `atlas_path`: the shortest call path from one function to another, with the static branch
/// conditions on it.
pub(super) fn path_tool<'a>(s: &Session<'a>, atlas: &Atlas, view: &View<'a>, args: &Args) -> Out {
    let ends = [
        ("from", required(args, "from")?),
        ("to", required(args, "to")?),
    ];
    let direct_only = flag(args, "direct_only")?;
    let r = Render::new(s, atlas, flag(args, "compact")?);
    let mut found = Vec::with_capacity(2);
    for (end, target) in ends {
        let Some(hit) = resolve(&s.names, view, target).map_err(ToolCallResult::ToolError)? else {
            let mut out = not_found(s, atlas, target);
            out["missingEnd"] = json!(end);
            return Ok(out);
        };
        found.push(hit);
    }
    let ((from, ff), (to, tf)) = (found[0], found[1]);
    let path = if direct_only {
        direct(s, view).path_between(from, to)
    } else {
        view.path_between(from, to)
    };
    let mut out = r.head();
    out["from"] = r.function(ff);
    out["to"] = r.function(tf);
    if direct_only && path.is_none() {
        out["reachableWithInferred"] = json!(view.path_between(from, to).is_some());
    }
    if let Some((_, edges)) = &path {
        out["hops"] = json!(edges.len());
        out["conditionKind"] = json!("static_syntax");
        if !r.compact {
            out["conditions"] = Value::Array(conditions(view, edges));
        }
    }
    populate_path(&r, view, &mut out, path);
    Ok(out)
}

/// The branch conditions on a path: each edge's condition common to all its call sites
/// (`all_sites`), and each call site's own condition where it differs from that (`site`).
fn conditions(view: &View<'_>, edges: &[&Edge]) -> Vec<Value> {
    let mut out = Vec::new();
    for (i, e) in edges.iter().enumerate() {
        let file = view
            .snapshot
            .functions
            .get(e.from.as_str())
            .map(|f| &f.file);
        let sites = e.sites.as_deref().unwrap_or_default();
        let at = |line: Option<u32>, cond: &str, scope: &str| {
            json!({"step": i, "from": e.from, "to": e.to, "file": file, "line": line,
                   "cond": cond, "scope": scope})
        };
        if let Some(c) = &e.cond {
            out.push(at(sites.first().map(|s| s.line), c, "all_sites"));
        }
        for site in sites {
            if let Some(c) = site
                .cond
                .as_deref()
                .filter(|c| Some(*c) != e.cond.as_deref())
            {
                out.push(at(Some(site.line), c, "site"));
            }
        }
    }
    out
}

pub(super) fn symbol<'a>(s: &Session<'a>, atlas: &Atlas, view: &View<'a>, args: &Args) -> Out {
    let target = required(args, "target")?;
    let mut out = head(s, atlas);
    out["found"] = json!(true);
    let Some((_, f)) = resolve(&s.names, view, target).map_err(ToolCallResult::ToolError)? else {
        // a pure virtual or declared-only method has no record, only the overrides naming it
        let (Some(o), by) = names(&s.names, view).overriders(target, false) else {
            return Ok(not_found(s, atlas, target));
        };
        out["declaredOnly"] = json!(true);
        out["symbol"] = json!(o.symbol);
        out["name"] = json!(o.name);
        out["overriddenBy"] = Value::Array(by);
        return Ok(out);
    };
    let mut record = json!(f);
    for k in ["code", "hash", "keywords", "doc"] {
        record.as_object_mut().expect("a function").shift_remove(k);
    }
    if f.partial == Some(false) {
        record
            .as_object_mut()
            .expect("a function")
            .shift_remove("partial");
    }
    record["signature"] = json!(signature_of(f));
    if let Some(fresh) = Render::new(s, atlas, false).freshness(&f.file) {
        record["freshness"] = json!(fresh);
    }
    out["function"] = record;
    let by = (f.symbol.as_ref()).map(|base| names(&s.names, view).overriders(base, true).1);
    out["overriddenBy"] = Value::Array(by.unwrap_or_default());
    out["outboundCompleteness"] = json!(completeness(f));
    Ok(out)
}

#[cfg(test)]
mod index_tests {
    use super::*;
    use atlas_model::schema::SymbolMeta;

    /// The index finds what going through all functions does, in the same order.
    #[test]
    fn the_index_answers_as_a_scan_does() {
        let text = include_str!("../../../../../fixtures/extract-svc/atlas-data.json");
        let mut atlas = Atlas::from_json(text).unwrap();
        // names, symbols and overridden methods repeat, and some symbols are names elsewhere
        let method = |i: usize| OverrideRef {
            symbol: format!("s{}", i % 4),
            name: format!("s{}", i % 3),
        };
        for (i, f) in atlas.base.functions.iter_mut().enumerate() {
            f.name = format!("n{}", i % 5);
            f.symbol = (i % 2 == 0).then(|| format!("s{}", i % 6));
            f.meta = Some(SymbolMeta {
                access: None,
                qualifiers: None,
                decl_site: None,
                overrides: (i % 3 > 0).then(|| vec![method(i), method(i / 2)]),
            });
        }
        let engine = atlas_engine::Engine::new(&atlas).unwrap();
        let view = engine.view(engine.history().len() - 1);
        let functions = || view.snapshot.functions.values().copied();
        let ids = |by: &[Value]| -> Vec<String> {
            by.iter()
                .map(|v| v["id"].as_str().unwrap().into())
                .collect()
        };
        let cell = OnceCell::new();
        assert!(functions().count() > 6);
        for key in (0..7).flat_map(|i| [format!("s{i}"), format!("n{i}")]) {
            for symbol_only in [false, true] {
                let is = |o: &&OverrideRef| o.symbol == key || (!symbol_only && o.name == key);
                let want: Vec<_> = functions()
                    .filter_map(|f| Some((f.id.clone(), overrides(f).iter().find(is)?)))
                    .collect();
                let (method, by) = names(&cell, &view).overriders(&key, symbol_only);
                assert_eq!(
                    ids(&by),
                    want.iter().map(|w| w.0.clone()).collect::<Vec<_>>()
                );
                if !symbol_only {
                    assert_eq!(method, want.first().map(|w| w.1), "{key}");
                }
            }
            let mut want: Vec<_> = functions()
                .filter(|f| f.symbol.as_ref() == Some(&key))
                .collect();
            if want.is_empty() {
                want = functions().filter(|f| f.name == key).collect();
            }
            match resolve(&cell, &view, &key) {
                Ok(found) => assert_eq!(found.map(|(_, f)| f), want.first().copied()),
                Err(e) => {
                    let lines: Vec<&str> = e.lines().skip(1).collect();
                    assert!(want.len() > 1 && lines.len() == want.len(), "{e}");
                    let in_order = |(l, f): (&&str, &&Function)| l.starts_with(&f.id);
                    assert!(lines.iter().zip(&want).all(in_order), "{e}");
                }
            }
        }
        let first = functions().next().unwrap();
        assert_eq!(
            resolve(&cell, &view, &first.id),
            Ok(Some((&*first.id, first)))
        );
    }
}
