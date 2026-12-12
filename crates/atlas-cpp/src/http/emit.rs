use super::{AdapterReport, FnRef, Route, TuHttp};
use atlas_model::schema::{Command, Confidence, Edge, EdgeKind, Function};
use std::collections::{HashMap, HashSet};

/// Whether a route's path takes a request's path: parameter segments (`{id}`, `:id`, `<int>`, a
/// regular-expression group `(\d+)`) take any one segment.
pub fn route_matches(route: &str, url: &str) -> bool {
    let r: Vec<&str> = route.trim_end_matches('/').split('/').collect();
    let u: Vec<&str> = url.trim_end_matches('/').split('/').collect();
    r.len() == u.len()
        && r.iter().zip(&u).all(|(a, b)| {
            a == b
                || a.starts_with(['{', ':', '*', '<'])
                || (a.starts_with('(') && a.ends_with(')'))
        })
}

pub(super) fn join_path(prefix: &str, path: &str) -> String {
    if prefix.is_empty() {
        return path.to_string();
    }
    if path == "/" || path.is_empty() {
        return prefix.to_string();
    }
    format!("{}{}", prefix.trim_end_matches('/'), path)
}

// ---- after all units

/// What [`finish`] needs of the functions and targets.
pub struct Context<'a> {
    pub functions: &'a [Function],
    /// each unit's target name, in the units' order
    pub unit_targets: &'a [Option<String>],
    /// targets that are test programs: their routes are not entry points. C2-2 decides them
    /// (`tests_api`: a test framework's cases or CTest's `add_test`, and not installed)
    pub test_targets: &'a HashSet<String>,
}

pub struct Found {
    pub commands: Vec<Command>,
    pub edges: Vec<Edge>,
    pub report: AdapterReport,
}

/// The function a reference means: by USR and definition file, then the unit's target.
struct Refs<'a> {
    ctx: &'a Context<'a>,
    by_usr: HashMap<&'a str, Vec<usize>>,
}

impl<'a> Refs<'a> {
    fn new(ctx: &'a Context<'a>) -> Self {
        let mut by_usr: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, f) in ctx.functions.iter().enumerate() {
            if let Some(s) = &f.symbol {
                by_usr.entry(s.as_str()).or_default().push(i);
            }
        }
        Self { ctx, by_usr }
    }

    /// The function `r` means in unit `unit`. A definition file with no graph function of that
    /// USR is code left out of the graph (test code, C2-2), not another program's function of
    /// the same USR (`main`).
    fn lookup(&self, r: &FnRef, unit: usize) -> Option<usize> {
        let ctx = self.ctx;
        let list = self.by_usr.get(r.usr.as_str())?;
        let mut c: Vec<usize> = list.clone();
        if let Some(file) = &r.file {
            c.retain(|&i| &ctx.functions[i].file == file);
            if c.is_empty() {
                return None;
            }
        }
        if c.len() > 1
            && let Some(t) = ctx.unit_targets.get(unit).cloned().flatten()
            && let Some(&i) = c.iter().find(|&&i| ctx.functions[i].krate == t)
        {
            return Some(i);
        }
        c.first().copied()
    }
}

/// Crow blueprints: variable → prefix, child → parent (None: an app).
struct Blueprints<'a> {
    prefix_of: HashMap<&'a str, &'a str>,
    parent_of: HashMap<&'a str, Option<&'a str>>,
}

impl<'a> Blueprints<'a> {
    fn gather(tus: &[&'a TuHttp]) -> Self {
        let mut prefix_of: HashMap<&str, &str> = HashMap::new();
        let mut parent_of: HashMap<&str, Option<&str>> = HashMap::new();
        for t in tus {
            for b in &t.blueprints {
                prefix_of.entry(b.usr.as_str()).or_insert(b.prefix.as_str());
            }
            for m in &t.mounts {
                parent_of
                    .entry(m.child.as_str())
                    .or_insert(m.parent.as_deref());
            }
        }
        Self {
            prefix_of,
            parent_of,
        }
    }

    /// A blueprint's whole prefix, from the app down; None when no app serves it.
    fn full_prefix(&self, bp: &str) -> Option<String> {
        let mut parts: Vec<&str> = Vec::new();
        let mut cur = bp;
        for _ in 0..16 {
            parts.push(self.prefix_of.get(cur)?);
            match self.parent_of.get(cur)? {
                None => {
                    parts.reverse();
                    return Some(parts.iter().map(|p| format!("/{p}")).collect());
                }
                Some(p) => cur = p,
            }
        }
        None
    }
}

/// A command before its id is made unique.
struct Cmd {
    id: String,
    verb: String,
    label: String,
    group: &'static str,
    handler: usize,
    reg: String,
}

impl Blueprints<'_> {
    fn route_path(&self, r: &Route) -> Option<String> {
        match &r.blueprint {
            // A blueprint no app serves has no full prefix.
            Some(bp) => Some(join_path(&self.full_prefix(bp)?, &r.path)),
            None => Some(r.path.clone()),
        }
    }
}

/// Routes: commands in unit order, each once (a header seen by several units); a route with no
/// handler function goes to the report. Returns (verb, path, handler) of the routes.
fn routes(
    tus: &[&TuHttp],
    refs: &Refs,
    cmds: &mut Vec<Cmd>,
    seen: &mut HashSet<(String, String, String)>,
    report: &mut AdapterReport,
) -> Vec<(String, String, usize)> {
    let ctx = refs.ctx;
    let bps = Blueprints::gather(tus);
    let mut route_list: Vec<(String, String, usize)> = Vec::new();
    for (unit, t) in tus.iter().enumerate() {
        for r in &t.routes {
            let reg = format!("{}:{}", r.reg.file, r.reg.line);
            let from = r.from.as_ref().and_then(|f| refs.lookup(f, unit));
            let in_test = from.is_some_and(|i| ctx.test_targets.contains(&ctx.functions[i].krate))
                || (from.is_none()
                    && ctx
                        .unit_targets
                        .get(unit)
                        .cloned()
                        .flatten()
                        .is_some_and(|t| ctx.test_targets.contains(&t)));
            if in_test {
                continue;
            }
            let Some(path) = bps.route_path(r) else {
                continue;
            };
            let handler = r.handler.as_ref().and_then(|h| refs.lookup(h, unit));
            for verb in &r.verbs {
                if !seen.insert((verb.clone(), path.clone(), reg.clone())) {
                    continue;
                }
                let fixed = verb == "SERVICE";
                match handler.filter(|_| !fixed) {
                    // a fallback given a function: what answers any path no route takes
                    Some(h) if verb == "FALLBACK" => cmds.push(Cmd {
                        id: "FALLBACK *".into(),
                        verb: verb.clone(),
                        label: "*".into(),
                        group: "HTTP API",
                        handler: h,
                        reg: reg.clone(),
                    }),
                    Some(h) => {
                        cmds.push(Cmd {
                            id: format!("{verb} {path}"),
                            verb: verb.clone(),
                            label: path.clone(),
                            group: "HTTP API",
                            handler: h,
                            reg: reg.clone(),
                        });
                        route_list.push((verb.clone(), path.clone(), h));
                    }
                    None => {
                        let words: Vec<&str> = [verb.as_str(), path.as_str(), reg.as_str()]
                            .into_iter()
                            .filter(|w| !w.is_empty())
                            .collect();
                        report.inline_handlers.push(words.join(" "));
                    }
                }
            }
        }
    }
    route_list
}

/// gRPC service methods: commands in unit order, each once. Returns (label, handler) of each.
fn rpcs(
    tus: &[&TuHttp],
    refs: &Refs,
    cmds: &mut Vec<Cmd>,
    seen: &mut HashSet<(String, String, String)>,
    report: &mut AdapterReport,
) -> Vec<(String, usize)> {
    let mut rpc_list: Vec<(String, usize)> = Vec::new();
    for (unit, t) in tus.iter().enumerate() {
        for r in &t.rpcs {
            let Some(h) = refs.lookup(&r.method, unit) else {
                continue;
            };
            let label = format!("{}.{}", r.service, r.name);
            let reg = format!("{}:{}", r.reg.file, r.reg.line);
            if !seen.insert(("gRPC".into(), label.clone(), reg.clone())) {
                continue;
            }
            cmds.push(Cmd {
                id: format!("gRPC {label}"),
                verb: "gRPC".into(),
                label: label.clone(),
                group: "gRPC",
                handler: h,
                reg,
            });
            rpc_list.push((label, h));
            report.rpcs += 1;
        }
    }
    rpc_list
}

/// Ids that collide get the target when the colliding ones are in different targets, else #2;
/// each collision goes to the report.
fn rename_collisions(cmds: &mut [Cmd], ctx: &Context, report: &mut AdapterReport) {
    let mut groups: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, c) in cmds.iter().enumerate() {
        groups.entry(c.id.clone()).or_default().push(i);
    }
    let mut keys: Vec<&String> = groups.keys().collect();
    keys.sort();
    let mut renamed: Vec<(usize, String)> = Vec::new();
    for k in keys {
        let list = &groups[k];
        if list.len() < 2 {
            continue;
        }
        let regs: Vec<&str> = list.iter().map(|&i| cmds[i].reg.as_str()).collect();
        report
            .command_collisions
            .push(format!("{k} {}", regs.join(" ")));
        let target = |i: usize| ctx.functions[cmds[i].handler].krate.clone();
        let mut targets: Vec<String> = list.iter().map(|&i| target(i)).collect();
        targets.sort();
        targets.dedup();
        let mut count: HashMap<String, usize> = HashMap::new();
        for &i in list {
            let base = if targets.len() > 1 {
                format!("{k} ({})", target(i))
            } else {
                k.clone()
            };
            let n = count.entry(base.clone()).or_default();
            *n += 1;
            let id = if *n > 1 { format!("{base} #{n}") } else { base };
            renamed.push((i, id));
        }
    }
    for (i, id) in renamed {
        cmds[i].id = id;
    }
}

/// Client requests → net edges to the routes and gRPC methods they reach; a request that
/// reaches none of a known kind goes to the report.
fn net_edges(
    tus: &[&TuHttp],
    refs: &Refs,
    route_list: &[(String, String, usize)],
    rpc_list: &[(String, usize)],
    report: &mut AdapterReport,
) -> Vec<Edge> {
    let ctx = refs.ctx;
    let mut edges = Vec::new();
    let mut done: HashSet<(usize, usize)> = HashSet::new();
    for (unit, t) in tus.iter().enumerate() {
        for q in &t.requests {
            let Some(from) = refs.lookup(&q.from, unit) else {
                continue;
            };
            let hits: Vec<(String, usize)> = if q.verb == "gRPC" {
                rpc_list
                    .iter()
                    .filter(|(l, _)| *l == q.target)
                    .map(|(l, h)| (format!("gRPC {l} ⇢"), *h))
                    .collect()
            } else {
                route_list
                    .iter()
                    .filter(|(v, l, _)| (*v == q.verb || v == "ANY") && route_matches(l, &q.target))
                    .map(|(v, l, h)| (format!("{v} {l} ⇢"), *h))
                    .collect()
            };
            if hits.is_empty() {
                let known = q.verb != "gRPC"
                    || rpc_list
                        .iter()
                        .any(|(l, _)| l.split('.').next() == q.target.split('.').next());
                if known {
                    report.unmatched_requests.push(format!(
                        "{} {} ({}:{})",
                        q.verb, q.target, q.at.file, q.at.line
                    ));
                }
                continue;
            }
            for (via, h) in hits {
                if h == from || !done.insert((from, h)) {
                    continue;
                }
                edges.push(Edge {
                    from: ctx.functions[from].id.clone(),
                    to: ctx.functions[h].id.clone(),
                    kind: EdgeKind::Net,
                    cond: None,
                    via: Some(via),
                    conf: Some(Confidence::Inferred),
                    ctx: None,
                    sites: None,
                    candidates: None,
                });
            }
        }
    }
    edges
}

/// Commands, edges and the report from every unit's findings, in unit order (deterministic).
pub fn finish(tus: &[&TuHttp], ctx: &Context) -> Found {
    let mut report = AdapterReport::default();
    let refs = Refs::new(ctx);
    let mut cmds: Vec<Cmd> = Vec::new();
    let mut seen: HashSet<(String, String, String)> = HashSet::new();
    let route_list = routes(tus, &refs, &mut cmds, &mut seen, &mut report);
    report.routes = cmds.len();
    let rpc_list = rpcs(tus, &refs, &mut cmds, &mut seen, &mut report);
    rename_collisions(&mut cmds, ctx, &mut report);
    let commands = cmds
        .iter()
        .map(|c| {
            let f = &ctx.functions[c.handler];
            Command {
                id: c.id.clone(),
                group: c.group.into(),
                verb: c.verb.clone(),
                label: c.label.clone(),
                root: f.id.clone(),
                desc: f.summary.clone(),
                reg: Some(c.reg.clone()),
            }
        })
        .collect();
    let edges = net_edges(tus, &refs, &route_list, &rpc_list, &mut report);
    Found {
        commands,
        edges,
        report,
    }
}
