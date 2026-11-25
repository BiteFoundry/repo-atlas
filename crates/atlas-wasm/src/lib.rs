//! atlas-engine for the browser. The viewer keeps the atlas data it read for display; this side
//! answers with references into that data instead of copies:
//!
//! - a function record is `[src, i]`: `src` 0 is `base.functions[i]`, `src` k is commit k's
//!   `delta.functions.added` followed by its `modified`, item i
//! - an edge record is `[src, i]` into `base.edges` or commit k's `delta.edges.added`
//! - a command record is `[src, i]` into `base.commands` or commit k's `delta.commands.added`
//! - an edge of a view is `[from, n]`: the n-th edge in the view's list for function `from`
//!
//! A view is named by a key: `s:<i>` is snapshot i, `d:<base>:<head>` the merged snapshot of a
//! comparison (removed functions and edges put back and marked). Every answer is a JSON string.
#![forbid(unsafe_code)]

use atlas_engine::{Engine, Merged, View};
use atlas_model::Atlas;
use atlas_model::fx::FxIndexMap;
use atlas_model::schema::{Command, Edge, Function};
use serde_json::{Value, json};
use std::collections::HashMap;
use wasm_bindgen::prelude::*;

type Ref = (u32, u32);

fn addr<T>(x: &T) -> usize {
    std::ptr::from_ref(x) as usize
}

enum Current {
    Plain(Box<View<'static>>),
    Merged(Box<Merged<'static>>),
}

impl Current {
    fn view(&self) -> &View<'static> {
        match self {
            Self::Plain(v) => v,
            Self::Merged(m) => &m.view,
        }
    }
}

/// Views kept at once. The viewer switches between the shown comparison and a few snapshots.
const KEEP: usize = 4;

pub struct Session {
    engine: Engine<'static>,
    functions: HashMap<usize, Ref>,
    edges: HashMap<usize, Ref>,
    commands: HashMap<usize, Ref>,
    views: Vec<(String, Current)>,
}

fn index<T>(
    map: &mut HashMap<usize, Ref>,
    src: u32,
    items: impl Iterator<Item = T>,
    f: impl Fn(&T) -> usize,
) {
    for (i, x) in items.enumerate() {
        map.insert(f(&x), (src, i as u32));
    }
}

impl Session {
    /// Reads the atlas. The data lives as long as the page: a session is made once per load.
    pub fn new(text: &str) -> Result<Self, String> {
        let atlas: &'static Atlas =
            Box::leak(Box::new(Atlas::from_json(text).map_err(|e| e.to_string())?));
        let engine = Engine::new(atlas).map_err(|e| format!("policy.fullRunPaths: {e}"))?;
        let (mut functions, mut edges, mut commands) =
            (HashMap::new(), HashMap::new(), HashMap::new());
        index(&mut functions, 0, atlas.base.functions.iter(), |f| addr(*f));
        index(&mut edges, 0, atlas.base.edges.iter(), |e| addr(*e));
        index(&mut commands, 0, atlas.base.commands.iter(), |c| addr(*c));
        for (k, c) in atlas.commits().iter().enumerate() {
            let Some(d) = &c.delta else { continue };
            let src = k as u32 + 1;
            if let Some(fx) = &d.functions {
                index(
                    &mut functions,
                    src,
                    fx.added
                        .iter()
                        .flatten()
                        .chain(fx.modified.iter().flatten()),
                    |f| addr(*f),
                );
            }
            if let Some(ex) = &d.edges {
                index(&mut edges, src, ex.added.iter().flatten(), |e| addr(*e));
            }
            if let Some(cx) = &d.commands {
                index(&mut commands, src, cx.added.iter().flatten(), |c| addr(*c));
            }
        }
        Ok(Self {
            engine,
            functions,
            edges,
            commands,
            views: Vec::new(),
        })
    }

    pub fn len(&self) -> usize {
        self.engine.history().len()
    }

    pub fn is_empty(&self) -> bool {
        false
    }

    fn fref(&self, f: &Function) -> Ref {
        self.functions[&addr(f)]
    }

    fn eref(&self, e: &Edge) -> Ref {
        self.edges[&addr(e)]
    }

    fn cref(&self, c: &Command) -> Ref {
        self.commands[&addr(c)]
    }

    /// The view for `key`, built on first use.
    fn current(&mut self, key: &str) -> Result<(), String> {
        if let Some(i) = self.views.iter().position(|(k, _)| k == key) {
            let v = self.views.remove(i);
            self.views.push(v);
        } else {
            let h = self.engine.history();
            let bad = || format!("view key {key}");
            let parts: Vec<&str> = key.split(':').collect();
            let num = |s: &str| {
                s.parse::<usize>()
                    .ok()
                    .filter(|&i| i < h.len())
                    .ok_or_else(bad)
            };
            let view = match parts.as_slice() {
                ["s", i] => Current::Plain(Box::new(self.engine.view(num(i)?))),
                ["d", b, hd] => {
                    let (b, hd) = (num(b)?, num(hd)?);
                    if b > hd {
                        return Err(bad());
                    }
                    Current::Merged(Box::new(self.engine.merged(b, hd)))
                }
                _ => return Err(bad()),
            };
            if self.views.len() == KEEP {
                self.views.remove(0);
            }
            self.views.push((key.to_string(), view));
        }
        Ok(())
    }

    /// The view `current` made ready.
    fn cur(&self) -> &Current {
        &self.views.last().expect("current() ran").1
    }

    /// The view's records: `{functions: [[src, i, mark]], edges: [[from, [[src, i, mark]]]],
    /// commands: [[src, i, mark]], previous: {id: [src, i]}}`. Marks (`add`, `mod`, `del`, or ""
    /// for a function or command the comparison did not touch; edges have a mark only when
    /// added or removed) are null outside a comparison.
    pub fn describe(&mut self, key: &str) -> Result<String, String> {
        self.current(key)?;
        let cur = self.cur();
        let merged = match cur {
            Current::Merged(m) => Some(m),
            Current::Plain(_) => None,
        };
        let s = &cur.view().snapshot;
        let functions: Vec<Value> = s
            .functions
            .iter()
            .map(|(id, f)| {
                let (src, i) = self.fref(f);
                let mark = merged.map(|m| m.changes.get(id).map_or("", |c| c.as_str()));
                json!([src, i, mark])
            })
            .collect();
        let edges: Vec<Value> = s
            .edges
            .iter()
            .map(|(from, list)| {
                let items: Vec<Value> = list
                    .iter()
                    .map(|e| {
                        let (src, i) = self.eref(e);
                        json!([src, i, merged.and_then(|m| m.edge_mark(e))])
                    })
                    .collect();
                json!([from, items])
            })
            .collect();
        let commands: Vec<Value> = s
            .commands
            .iter()
            .map(|c| {
                let (src, i) = self.cref(c);
                let mark = merged.map(|m| {
                    if m.commands_added.contains(c.id.as_str()) {
                        "add"
                    } else {
                        ""
                    }
                });
                json!([src, i, mark])
            })
            .collect();
        let previous: serde_json::Map<String, Value> = merged
            .map(|m| {
                m.changes
                    .keys()
                    .filter_map(|id| {
                        m.previous
                            .get(id)
                            .map(|f| (id.to_string(), json!(self.fref(f))))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(json!({"functions": functions, "edges": edges, "commands": commands, "previous": previous}).to_string())
    }

    /// `[from, n]` for an edge of the view: its place in the view's list for `from`.
    fn place(view: &View<'_>, from: &str, e: &Edge) -> Value {
        let n = view
            .snapshot
            .edges
            .get(from)
            .and_then(|l| l.iter().position(|x| std::ptr::eq(*x, e)));
        json!(n)
    }

    /// For each command of the view: how many functions it reaches and the most steps,
    /// `[[count, steps]]` (`[0, 0]` when its handler is missing).
    pub fn stats(&mut self, key: &str) -> Result<String, String> {
        self.current(key)?;
        Ok(json!(self.cur().view().reach_counts()).to_string())
    }

    /// How a command reaches `id`: `[d, ind, prev, n]` (`n` places the edge in `prev`'s list),
    /// or null when it does not.
    pub fn step(&mut self, key: &str, command: &str, id: &str) -> Result<String, String> {
        self.current(key)?;
        let view = self.cur().view();
        let g = &view.graph;
        let row = view.shortest(command).and_then(|r| {
            let s = r.get(g.node(id)?)?;
            let prev = s.prev.map(|p| g.id(p));
            let place = match (prev, s.edge) {
                (Some(p), Some(e)) => Self::place(view, p, e),
                _ => Value::Null,
            };
            Some(json!([s.d, s.ind, prev, place]))
        });
        Ok(row.unwrap_or(Value::Null).to_string())
    }

    /// The shortest path from a command's handler to `id`: `[[id, n]]` from the handler, `n`
    /// placing the edge taken into the function in the previous one's list (null for the handler).
    /// Null when the command does not reach `id`.
    pub fn path(&mut self, key: &str, command: &str, id: &str) -> Result<String, String> {
        self.current(key)?;
        let view = self.cur().view();
        let row = view.path_to(command, id).map(|(nodes, edges)| {
            let mut rows = vec![json!([nodes[0], Value::Null])];
            for (i, e) in edges.iter().enumerate() {
                rows.push(json!([nodes[i + 1], Self::place(view, nodes[i], e)]));
            }
            Value::Array(rows)
        });
        Ok(row.unwrap_or(Value::Null).to_string())
    }

    /// What the command header shows: functions reached per crate (in the order first reached)
    /// and the indirect edges leaving them, `{crates: [[crate, n]], bounds}`.
    pub fn summary(&mut self, key: &str, command: &str) -> Result<String, String> {
        self.current(key)?;
        let view = self.cur().view();
        let g = &view.graph;
        let mut crates: FxIndexMap<&str, u32> = FxIndexMap::default();
        let mut bounds = 0;
        if let Some(r) = view.shortest(command) {
            for &n in r.order() {
                if let Some(f) = view.snapshot.functions.get(g.id(n)) {
                    *crates.entry(f.krate.as_str()).or_default() += 1;
                }
                bounds += g.out(n).filter(|(_, e)| e.kind.is_indirect()).count();
            }
        }
        Ok(json!({"crates": crates.into_iter().collect::<Vec<_>>(), "bounds": bounds}).to_string())
    }

    /// For each of `entries` (a JSON array of function ids): whether it reaches `id` over the
    /// edges searches follow.
    pub fn reaching(&mut self, key: &str, id: &str, entries: &str) -> Result<String, String> {
        self.current(key)?;
        let view = self.cur().view();
        let g = &view.graph;
        let entries: Vec<String> = serde_json::from_str(entries).map_err(|e| e.to_string())?;
        let seen = g.node(id).map(|n| g.reaches(n));
        let out: Vec<bool> = entries
            .iter()
            .map(|en| {
                seen.as_ref()
                    .zip(g.node(en))
                    .is_some_and(|(s, n)| s[n as usize])
            })
            .collect();
        Ok(json!(out).to_string())
    }

    /// What the graph map draws for a command: `{nodes: [[kind, ref, region, rank, count]],
    /// regions: [[kind, crate]], edges: [[from, to, kind, arc, count]], shown, total}`. Kinds are
    /// `cmd`, `fn`, `more`, `crate`, `group`; `arc` places an edge of the snapshot in its
    /// source's list. Null when there is no such command.
    pub fn scene(&mut self, key: &str, command: &str, limit: usize) -> Result<String, String> {
        self.current(key)?;
        let view = self.cur().view();
        Ok(view
            .command_scene(command, limit)
            .map_or(Value::Null, |s| Self::scene_json(&s))
            .to_string())
    }

    /// The same for the whole repository, folded by crate past `limit` functions.
    pub fn repo_scene(&mut self, key: &str, limit: usize) -> Result<String, String> {
        self.current(key)?;
        Ok(Self::scene_json(&self.cur().view().repo_scene(limit)).to_string())
    }

    fn scene_json(s: &atlas_engine::Scene<'_>) -> Value {
        use atlas_engine::{Item, Region};
        let nodes: Vec<Value> = s
            .nodes
            .iter()
            .map(|n| {
                let (kind, r, count) = match &n.item {
                    Item::Command(id) => ("cmd", *id, Value::Null),
                    Item::Function(id) => ("fn", *id, Value::Null),
                    Item::More { krate, count } => ("more", *krate, json!(count)),
                    Item::Crate { krate, count } => ("crate", *krate, json!(count)),
                    Item::Group { group, count } => ("group", *group, json!(count)),
                };
                json!([kind, r, n.region, n.rank, count])
            })
            .collect();
        let regions: Vec<Value> = s
            .regions
            .iter()
            .map(|r| match r {
                Region::Commands => json!(["cmd", Value::Null]),
                Region::Crate(k) => json!(["crate", k]),
                Region::Crates => json!(["crates", Value::Null]),
            })
            .collect();
        let edges: Vec<Value> = s
            .edges
            .iter()
            .map(|e| json!([e.from, e.to, e.kind, e.arc, e.count]))
            .collect();
        json!({"nodes": nodes, "regions": regions, "edges": edges, "shown": s.shown, "total": s.total})
    }

    /// Lays out a graph: `{nodes: [[w, h, rank, region]], edges: [[from, to]], regions: n}` to
    /// `{nodes: [[x, y]], regions: [{rects: [[x, y, w, h]], titles: [[x, y]]}], edges: [[x, y,
    /// x, y, …]], w, h}` (node centers; region rects and title places by their top-left corner;
    /// see atlas-layout).
    pub fn layout(input: &str) -> Result<String, String> {
        #[derive(serde::Deserialize)]
        struct In {
            nodes: Vec<(f64, f64, u32, u32)>,
            edges: Vec<(u32, u32)>,
            regions: usize,
        }
        let inp: In = serde_json::from_str(input).map_err(|e| e.to_string())?;
        let n = inp.nodes.len() as u32;
        if let Some(&(a, b)) = inp.edges.iter().find(|&&(a, b)| a >= n || b >= n) {
            return Err(format!("edge {a}->{b} names a node past {n}"));
        }
        let nodes: Vec<atlas_layout::Node> = inp
            .nodes
            .iter()
            .map(|&(w, h, rank, cluster)| atlas_layout::Node {
                w,
                h,
                rank,
                cluster,
            })
            .collect();
        let l = atlas_layout::layout(
            &nodes,
            &inp.edges,
            inp.regions,
            &atlas_layout::Options::default(),
        );
        let r1 = |v: f64| (v * 10.0).round() / 10.0;
        Ok(json!({
            "nodes": l.nodes.iter().map(|p| [r1(p.x), r1(p.y)]).collect::<Vec<_>>(),
            "regions": l.clusters.iter().map(|c| json!({
                "rects": c.rects.iter().map(|c| [r1(c.x), r1(c.y), r1(c.w), r1(c.h)]).collect::<Vec<_>>(),
                "titles": c.titles.iter().map(|p| [r1(p.x), r1(p.y)]).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "edges": l.edges.iter().map(|pts| pts.iter().flat_map(|p| [r1(p.x), r1(p.y)]).collect::<Vec<_>>()).collect::<Vec<_>>(),
            "w": r1(l.width),
            "h": r1(l.height),
        })
        .to_string())
    }

    /// Each commit's verdict against the one before it (null for the base).
    pub fn verdicts(&self) -> String {
        json!(
            self.engine
                .verdicts()
                .iter()
                .map(|v| v.map(|v| v.as_str()))
                .collect::<Vec<_>>()
        )
        .to_string()
    }

    /// `[[command position, d, ind, [via]]]`, nearest first.
    pub fn kinship(&mut self, key: &str, id: &str) -> Result<String, String> {
        self.current(key)?;
        let view = self.cur().view();
        let rows: Vec<Value> = view
            .kinship(id)
            .iter()
            .map(|k| {
                let at = view
                    .snapshot
                    .commands
                    .iter()
                    .position(|c| std::ptr::eq(*c, k.command));
                json!([at, k.d, k.ind, k.via])
            })
            .collect();
        Ok(Value::Array(rows).to_string())
    }

    /// `[[from, n]]` for every edge into `id`, removed ones included.
    pub fn callers(&mut self, key: &str, id: &str) -> Result<String, String> {
        self.current(key)?;
        let view = self.cur().view();
        let rows: Vec<Value> = view
            .callers(id)
            .iter()
            .map(|(from, n, _)| json!([from, n]))
            .collect();
        Ok(Value::Array(rows).to_string())
    }

    pub fn reach_all(&mut self, key: &str, start: &str) -> Result<String, String> {
        self.current(key)?;
        let view = self.cur().view();
        Ok(json!(view.reach_all(start)).to_string())
    }

    /// `[[id, score]]`, best first.
    pub fn search(&mut self, key: &str, query: &str) -> Result<String, String> {
        self.current(key)?;
        let view = self.cur().view();
        let rows: Vec<Value> = view
            .search(query)
            .iter()
            .map(|h| json!([h.function.id, h.score]))
            .collect();
        Ok(Value::Array(rows).to_string())
    }

    /// The comparison in the golden format, plus what the viewer needs to rebuild engine.js's
    /// result: test positions, the edge records along each impact path, edge counts, hub crates.
    pub fn diff(&self, base: usize, head: usize) -> Result<String, String> {
        if base > head || head >= self.len() {
            return Err(format!("diff {base}..{head} of {}", self.len()));
        }
        let (d, b, h) = self.engine.diff_snapshots(base, head);
        let mut v = atlas_engine::golden::diff(&d);
        v["changes"] = json!(
            atlas_engine::changes(&b, &h)
                .iter()
                .map(|(id, c)| json!([id, c.as_str()]))
                .collect::<Vec<_>>()
        );
        v["impactCommands"] = json!(
            d.impact
                .iter()
                .map(|x| h
                    .commands
                    .iter()
                    .find(|c| c.id == x.command)
                    .map(|c| self.cref(c)))
                .collect::<Vec<_>>()
        );
        v["testIndex"] = json!(d.tests.iter().map(|t| t.index).collect::<Vec<_>>());
        v["skippedIndex"] = json!(d.skipped.iter().map(|t| t.index).collect::<Vec<_>>());
        v["impactEdges"] = json!(
            d.impact
                .iter()
                .map(|x| x.edges.iter().map(|e| self.eref(e)).collect::<Vec<_>>())
                .collect::<Vec<_>>()
        );
        v["hubCrates"] = json!(d.hub_crates);
        Ok(v.to_string())
    }
}

/// The browser face of [`Session`]. Errors become JS exceptions with the message.
#[wasm_bindgen(js_name = Session)]
pub struct JsSession(Session);

#[wasm_bindgen(js_class = Session)]
impl JsSession {
    #[wasm_bindgen(constructor)]
    pub fn new(text: &str) -> Result<JsSession, JsError> {
        Session::new(text)
            .map(JsSession)
            .map_err(|e| JsError::new(&e))
    }

    #[wasm_bindgen(getter)]
    pub fn length(&self) -> usize {
        self.0.len()
    }

    pub fn describe(&mut self, key: &str) -> Result<String, JsError> {
        self.0.describe(key).map_err(|e| JsError::new(&e))
    }

    pub fn stats(&mut self, key: &str) -> Result<String, JsError> {
        self.0.stats(key).map_err(|e| JsError::new(&e))
    }

    pub fn step(&mut self, key: &str, command: &str, id: &str) -> Result<String, JsError> {
        self.0.step(key, command, id).map_err(|e| JsError::new(&e))
    }

    pub fn path(&mut self, key: &str, command: &str, id: &str) -> Result<String, JsError> {
        self.0.path(key, command, id).map_err(|e| JsError::new(&e))
    }

    pub fn summary(&mut self, key: &str, command: &str) -> Result<String, JsError> {
        self.0.summary(key, command).map_err(|e| JsError::new(&e))
    }

    pub fn reaching(&mut self, key: &str, id: &str, entries: &str) -> Result<String, JsError> {
        self.0
            .reaching(key, id, entries)
            .map_err(|e| JsError::new(&e))
    }

    pub fn verdicts(&self) -> String {
        self.0.verdicts()
    }

    pub fn scene(&mut self, key: &str, command: &str, limit: usize) -> Result<String, JsError> {
        self.0
            .scene(key, command, limit)
            .map_err(|e| JsError::new(&e))
    }

    #[wasm_bindgen(js_name = repoScene)]
    pub fn repo_scene(&mut self, key: &str, limit: usize) -> Result<String, JsError> {
        self.0.repo_scene(key, limit).map_err(|e| JsError::new(&e))
    }

    pub fn layout(input: &str) -> Result<String, JsError> {
        Session::layout(input).map_err(|e| JsError::new(&e))
    }

    pub fn kinship(&mut self, key: &str, id: &str) -> Result<String, JsError> {
        self.0.kinship(key, id).map_err(|e| JsError::new(&e))
    }

    pub fn callers(&mut self, key: &str, id: &str) -> Result<String, JsError> {
        self.0.callers(key, id).map_err(|e| JsError::new(&e))
    }

    #[wasm_bindgen(js_name = reachAll)]
    pub fn reach_all(&mut self, key: &str, start: &str) -> Result<String, JsError> {
        self.0.reach_all(key, start).map_err(|e| JsError::new(&e))
    }

    pub fn search(&mut self, key: &str, query: &str) -> Result<String, JsError> {
        self.0.search(key, query).map_err(|e| JsError::new(&e))
    }

    pub fn diff(&self, base: usize, head: usize) -> Result<String, JsError> {
        self.0.diff(base, head).map_err(|e| JsError::new(&e))
    }
}

/// Search words of a query (`tokens` in engine.js), as a JSON array.
#[wasm_bindgen]
pub fn tokens(query: &str) -> String {
    json!(atlas_engine::tokens(query)).to_string()
}
