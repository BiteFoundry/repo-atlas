//! atlas-engine for the browser. The page hands the atlas over once (packed bytes from
//! `repo-atlas pack`, or the JSON) and keeps only the small parts (`meta`); records are asked for
//! one at a time:
//!
//! - a function is `[id, symbol, crate, name, file, line, summary, keywords, code, hash, hub,
//!   note, mark, prevCode, doc, libTrait]`
//! - an edge is `[to, kind, cond, via, conf, mark]`
//! - a command is `[id, group, verb, label, root, desc, reg, mark]`
//! - an edge of a view is `[from, n]`: the n-th edge in the view's list for function `from`
//!
//! Marks (`add`, `mod`, `del`, or "" for a record the comparison did not touch; edges have one
//! only when added or removed) are null outside a comparison. With packed data, `code` and
//! `prevCode` are null until the code chunks they are in are handed over (`missingCode`,
//! `addCode`).
//!
//! A view is named by a key: `s:<i>` is snapshot i, `d:<base>:<head>` the merged snapshot of a
//! comparison (removed functions and edges put back and marked). Every answer is a JSON string.
#![forbid(unsafe_code)]

use atlas_engine::{Engine, Merged, View};
use atlas_model::Atlas;
use atlas_model::fx::{FxHashMap, FxIndexMap};
use atlas_model::packed::{self, Code};
use atlas_model::schema::{Command, Edge, Function};
use serde_json::{Value, json};
use std::cell::OnceCell;
use std::io::Read;
use wasm_bindgen::prelude::*;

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

/// Where the code bodies are.
enum Bodies {
    /// in the records (read from JSON)
    Inline,
    /// packed: each function's number in record order (made when a body is first asked for),
    /// and the code chunks handed over so far
    Packed {
        order: OnceCell<FxHashMap<usize, u32>>,
        code: Code,
    },
}

pub struct Session {
    engine: Engine<'static>,
    atlas: &'static Atlas,
    bodies: Bodies,
    views: Vec<(String, Current)>,
}

impl Session {
    /// Reads the atlas JSON. The data lives as long as the page: a session is made once per load.
    pub fn new(text: &str) -> Result<Self, String> {
        let atlas = Atlas::from_json(text).map_err(|e| e.to_string())?;
        Self::with(atlas, Bodies::Inline)
    }

    /// Reads the structure part of packed data (atlas_model::packed). The code part comes later.
    pub fn from_packed(bytes: &[u8]) -> Result<Self, String> {
        let (atlas, lens) = packed::decode(bytes).map_err(|e| e.to_string())?;
        Self::with(
            atlas,
            Bodies::Packed {
                order: OnceCell::new(),
                code: Code::new(&lens),
            },
        )
    }

    /// `from_packed` for the structure gzip'd, as `repo-atlas pack` puts it in the page.
    pub fn from_packed_gz(gz: &[u8]) -> Result<Self, String> {
        let mut bytes = Vec::new();
        flate2::read::GzDecoder::new(gz)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("packed data: {e}"))?;
        Self::from_packed(&bytes)
    }

    fn with(atlas: Atlas, bodies: Bodies) -> Result<Self, String> {
        let atlas: &'static Atlas = Box::leak(Box::new(atlas));
        let engine = Engine::new(atlas).map_err(|e| format!("policy.fullRunPaths: {e}"))?;
        Ok(Self {
            engine,
            atlas,
            bodies,
            views: Vec::new(),
        })
    }

    /// Each function record's number in record order (packed::functions_in_order).
    fn order<'a>(
        atlas: &Atlas,
        order: &'a OnceCell<FxHashMap<usize, u32>>,
    ) -> &'a FxHashMap<usize, u32> {
        order.get_or_init(|| {
            packed::functions_in_order(atlas)
                .enumerate()
                .map(|(i, f)| (addr(f), i as u32))
                .collect()
        })
    }

    /// The code chunks (atlas_model::packed::CODE_CHUNK) the bodies of function `id` of the view
    /// need and that are not in yet: `[k]`, empty when nothing is missing.
    pub fn missing_code(&mut self, key: &str, id: &str) -> Result<String, String> {
        self.current(key)?;
        let Bodies::Packed { order, code } = &self.bodies else {
            return Ok("[]".into());
        };
        let order = Self::order(self.atlas, order);
        let merged = self.merged();
        let view = self.cur().view();
        let mut need: Vec<usize> = view
            .snapshot
            .functions
            .get(id)
            .copied()
            .into_iter()
            .chain(merged.and_then(|m| m.previous.get(id).copied()))
            .filter_map(|f| order.get(&addr(f)))
            .map(|&i| Code::chunk_of(i as usize))
            .filter(|&k| !code.has(k))
            .collect();
        need.dedup();
        Ok(json!(need).to_string())
    }

    /// Hands over code chunk `k` of packed data, gzip'd as `repo-atlas pack` put it in the page.
    pub fn add_code(&mut self, k: usize, gz: &[u8]) -> Result<(), String> {
        let Bodies::Packed { code, .. } = &mut self.bodies else {
            return Err("this session read JSON: its code is in the records".into());
        };
        let mut bytes = Vec::new();
        flate2::read::GzDecoder::new(gz)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("code chunk {k}: {e}"))?;
        code.add(k, bytes).map_err(|e| e.to_string())
    }

    /// The commits after `base` up to `head` that added or changed function `id`.
    pub fn touched(&self, base: usize, head: usize, id: &str) -> Result<String, String> {
        if base > head || head >= self.len() {
            return Err(format!("touched {base}..{head} of {}", self.len()));
        }
        let commits = self.atlas.commits();
        let hits: Vec<usize> = (base + 1..=head)
            .filter(|&k| {
                let fx = commits[k - 1]
                    .delta
                    .as_ref()
                    .and_then(|d| d.functions.as_ref());
                fx.is_some_and(|fx| {
                    fx.added
                        .iter()
                        .flatten()
                        .chain(fx.modified.iter().flatten())
                        .any(|f| f.id == id)
                })
            })
            .collect();
        Ok(json!(hits).to_string())
    }

    fn code<'a>(&'a self, f: &'a Function) -> Option<&'a str> {
        match &self.bodies {
            Bodies::Inline => Some(&f.code),
            Bodies::Packed { order, code } => {
                code.get(*Self::order(self.atlas, order).get(&addr(f))? as usize)
            }
        }
    }

    pub fn len(&self) -> usize {
        self.engine.history().len()
    }

    pub fn is_empty(&self) -> bool {
        false
    }

    /// The atlas without its record lists: repo, crates, commits (without deltas), tests,
    /// couplings, policy, ui, statechart.
    pub fn meta(&self) -> String {
        let a = self.atlas;
        let commits: Vec<Value> = a
            .commits()
            .iter()
            .map(|c| {
                let mut v = serde_json::to_value(c).expect("records serialize");
                v.as_object_mut()
                    .expect("a commit is an object")
                    .remove("delta");
                v
            })
            .collect();
        let mut v = json!({
            "schema": a.schema,
            "repo": a.repo,
            "crates": a.crates,
            "base": {"commit": a.base.commit, "functions": [], "edges": [], "commands": []},
            "commits": commits,
        });
        for (k, x) in [
            ("tests", serde_json::to_value(&a.tests)),
            ("couplings", serde_json::to_value(&a.couplings)),
            ("policy", serde_json::to_value(&a.policy)),
            ("ui", serde_json::to_value(&a.ui)),
            ("statechart", serde_json::to_value(&a.statechart)),
        ] {
            let x = x.expect("records serialize");
            if !x.is_null() {
                v[k] = x;
            }
        }
        v.to_string()
    }

    fn function_row(&self, f: &Function, mark: Option<&str>, previous: Option<&Function>) -> Value {
        json!([
            f.id,
            f.symbol,
            f.krate,
            f.name,
            f.file,
            f.line,
            f.summary,
            f.keywords,
            self.code(f),
            f.hash,
            f.hub.as_ref().map(|h| h.callers),
            f.note,
            mark,
            previous.and_then(|p| self.code(p)),
            f.doc,
            f.lib_trait,
        ])
    }

    fn edge_row(e: &Edge, mark: Option<&str>) -> Value {
        match &e.ctx {
            None => json!([
                e.to,
                e.kind.as_str(),
                e.cond,
                e.via,
                e.conf.map(|_| "inferred"),
                mark
            ]),
            Some(rules) => {
                let ctx: Vec<Value> = rules.iter().map(|r| json!([r.from, r.to])).collect();
                json!([
                    e.to,
                    e.kind.as_str(),
                    e.cond,
                    e.via,
                    e.conf.map(|_| "inferred"),
                    mark,
                    ctx
                ])
            }
        }
    }

    fn command_row(c: &Command, mark: Option<&str>) -> Value {
        json!([c.id, c.group, c.verb, c.label, c.root, c.desc, c.reg, mark])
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

    fn merged(&self) -> Option<&Merged<'static>> {
        match self.cur() {
            Current::Merged(m) => Some(m),
            Current::Plain(_) => None,
        }
    }

    /// The view's function ids, in snapshot order.
    pub fn ids(&mut self, key: &str) -> Result<String, String> {
        self.current(key)?;
        Ok(json!(
            self.cur()
                .view()
                .snapshot
                .functions
                .keys()
                .collect::<Vec<_>>()
        )
        .to_string())
    }

    /// The functions of the view that have edges, in snapshot order.
    pub fn sources(&mut self, key: &str) -> Result<String, String> {
        self.current(key)?;
        Ok(json!(self.cur().view().snapshot.edges.keys().collect::<Vec<_>>()).to_string())
    }

    /// One function of the view, or null.
    pub fn function(&mut self, key: &str, id: &str) -> Result<String, String> {
        self.current(key)?;
        let merged = self.merged();
        let Some(f) = self.cur().view().snapshot.functions.get(id) else {
            return Ok("null".into());
        };
        let mark = merged.map(|m| m.changes.get(id).map_or("", |c| c.as_str()));
        let previous = merged.and_then(|m| m.previous.get(id).copied());
        Ok(self.function_row(f, mark, previous).to_string())
    }

    /// The edges leaving a function of the view, in its list order (empty when none).
    pub fn edges(&mut self, key: &str, from: &str) -> Result<String, String> {
        self.current(key)?;
        let merged = self.merged();
        let list = self.cur().view().snapshot.edges.get(from);
        let rows: Vec<Value> = list
            .into_iter()
            .flatten()
            .map(|e| Self::edge_row(e, merged.and_then(|m| m.edge_mark(e))))
            .collect();
        Ok(Value::Array(rows).to_string())
    }

    /// The view's commands, in order.
    pub fn commands(&mut self, key: &str) -> Result<String, String> {
        self.current(key)?;
        let merged = self.merged();
        let rows: Vec<Value> = self
            .cur()
            .view()
            .snapshot
            .commands
            .iter()
            .map(|c| {
                let mark = merged.map(|m| {
                    if m.commands_added.contains(c.id.as_str()) {
                        "add"
                    } else {
                        ""
                    }
                });
                Self::command_row(c, mark)
            })
            .collect();
        Ok(Value::Array(rows).to_string())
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

    /// `stats` for the commands at `positions` (a JSON array of places in the view's command list),
    /// in that order. Each command's numbers are the same whichever others are asked with it.
    pub fn stats_of(&mut self, key: &str, positions: &str) -> Result<String, String> {
        self.current(key)?;
        let at: Vec<usize> = serde_json::from_str(positions).map_err(|e| e.to_string())?;
        let view = self.cur().view();
        let commands = &view.snapshot.commands;
        let starts = at
            .iter()
            .map(|&i| {
                commands
                    .get(i)
                    .map(|c| view.graph.node(&c.root))
                    .ok_or_else(|| format!("command {i} of {}", commands.len()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(json!(view.graph.reach_counts(&starts)).to_string())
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
                // a function's node number is its place in the snapshot (see Graph)
                if let Some((_, f)) = view.snapshot.functions.get_index(n as usize) {
                    *crates.entry(f.krate.as_str()).or_default() += 1;
                }
            }
            bounds = r.active_indirect_count(g);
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

    /// For each of `ids` (a JSON array of function ids): whether a command reaches it, and if
    /// not, whether library code calls it (atlas_engine::Reached): `command`, `library`,
    /// `underLibrary`, `nowhere`, or null for an id that is no function of the view.
    pub fn reached_of(&mut self, key: &str, ids: &str) -> Result<String, String> {
        self.current(key)?;
        let view = self.cur().view();
        let ids: Vec<String> = serde_json::from_str(ids).map_err(|e| e.to_string())?;
        let out: Vec<Option<&str>> = ids
            .iter()
            .map(|id| view.reached(id).map(|r| r.as_str()))
            .collect();
        Ok(json!(out).to_string())
    }

    /// The functions no command reaches but library code calls (`libTrait`) that reach `id`,
    /// nearest first, at most `limit`, and how many there are: `{ids, total}`.
    pub fn library_callers(&mut self, key: &str, id: &str, limit: usize) -> Result<String, String> {
        self.current(key)?;
        let all = self.cur().view().library_callers(id);
        Ok(json!({"ids": &all[..all.len().min(limit)], "total": all.len()}).to_string())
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

    /// Builds the search index of view `key` a little (up to `n` more functions); true when it
    /// is complete. The page calls this while idle so that the first search does not wait.
    pub fn prepare_search(&mut self, key: &str, n: usize) -> Result<bool, String> {
        self.current(key)?;
        Ok(self.cur().view().prepare_search(n))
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
    /// result: test positions, the command and edge records along each impact path, and package scope.
    pub fn diff(&self, base: usize, head: usize) -> Result<String, String> {
        if base > head || head >= self.len() {
            return Err(format!("diff {base}..{head} of {}", self.len()));
        }
        let (d, b, h) = self.engine.diff_snapshots(base, head);
        let mut v = atlas_engine::golden::diff(&d);
        v["testCommand"] = json!(d.test_command(self.atlas.repo.lang()));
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
                    .map(|c| Self::command_row(c, None)))
                .collect::<Vec<_>>()
        );
        v["testIndex"] = json!(d.tests.iter().map(|t| t.index).collect::<Vec<_>>());
        v["skippedIndex"] = json!(d.skipped.iter().map(|t| t.index).collect::<Vec<_>>());
        // Most positions still refer to identical display data in the latest test list. Send
        // overrides for renamed, retargeted or removed tests in a historical comparison.
        let latest = self.atlas.tests.as_deref().unwrap_or_default();
        let override_row = |index: usize, t: &atlas_model::schema::Test| {
            let same = latest.get(index).is_some_and(|s| {
                s.name == t.name
                    && s.krate == t.krate
                    && s.kind == t.kind
                    && s.entry == t.entry
                    && s.since == t.since
            });
            (!same).then(|| json!({"name":t.name, "crate":t.krate, "kind":t.kind, "entry":t.entry, "since":t.since}))
        };
        for (key, overrides) in [
            (
                "testRows",
                d.tests
                    .iter()
                    .enumerate()
                    .filter_map(|(i, t)| {
                        override_row(t.index, t.record).map(|row| (i.to_string(), row))
                    })
                    .collect::<serde_json::Map<_, _>>(),
            ),
            (
                "skippedRows",
                d.skipped
                    .iter()
                    .enumerate()
                    .filter_map(|(i, t)| {
                        override_row(t.index, t.record).map(|row| (i.to_string(), row))
                    })
                    .collect(),
            ),
        ] {
            if !overrides.is_empty() {
                v[key] = Value::Object(overrides);
            }
        }
        v["impactEdges"] = json!(
            d.impact
                .iter()
                .map(|x| x
                    .edges
                    .iter()
                    .map(|e| Self::edge_row(e, None))
                    .collect::<Vec<_>>())
                .collect::<Vec<_>>()
        );
        v["hubCrates"] = json!(d.hub_crates);
        let mut packages = d.hub_crates;
        for rule in d.rules {
            if let atlas_engine::Evidence::Coverage {
                packages: widened, ..
            } = rule.evidence
            {
                packages.extend(
                    widened
                        .into_iter()
                        .filter(|p| !packages.contains(p))
                        .collect::<Vec<_>>(),
                );
            }
        }
        v["packageScope"] = json!(packages);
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

    #[wasm_bindgen(js_name = fromPacked)]
    pub fn from_packed(bytes: &[u8]) -> Result<JsSession, JsError> {
        Session::from_packed(bytes)
            .map(JsSession)
            .map_err(|e| JsError::new(&e))
    }

    #[wasm_bindgen(js_name = fromPackedGz)]
    pub fn from_packed_gz(gz: &[u8]) -> Result<JsSession, JsError> {
        Session::from_packed_gz(gz)
            .map(JsSession)
            .map_err(|e| JsError::new(&e))
    }

    #[wasm_bindgen(js_name = missingCode)]
    pub fn missing_code(&mut self, key: &str, id: &str) -> Result<String, JsError> {
        self.0.missing_code(key, id).map_err(|e| JsError::new(&e))
    }

    #[wasm_bindgen(js_name = addCode)]
    pub fn add_code(&mut self, k: usize, gz: &[u8]) -> Result<(), JsError> {
        self.0.add_code(k, gz).map_err(|e| JsError::new(&e))
    }

    pub fn touched(&self, base: usize, head: usize, id: &str) -> Result<String, JsError> {
        self.0.touched(base, head, id).map_err(|e| JsError::new(&e))
    }

    pub fn meta(&self) -> String {
        self.0.meta()
    }

    pub fn ids(&mut self, key: &str) -> Result<String, JsError> {
        self.0.ids(key).map_err(|e| JsError::new(&e))
    }

    pub fn sources(&mut self, key: &str) -> Result<String, JsError> {
        self.0.sources(key).map_err(|e| JsError::new(&e))
    }

    pub fn function(&mut self, key: &str, id: &str) -> Result<String, JsError> {
        self.0.function(key, id).map_err(|e| JsError::new(&e))
    }

    pub fn edges(&mut self, key: &str, from: &str) -> Result<String, JsError> {
        self.0.edges(key, from).map_err(|e| JsError::new(&e))
    }

    pub fn commands(&mut self, key: &str) -> Result<String, JsError> {
        self.0.commands(key).map_err(|e| JsError::new(&e))
    }

    #[wasm_bindgen(getter)]
    pub fn length(&self) -> usize {
        self.0.len()
    }

    pub fn stats(&mut self, key: &str) -> Result<String, JsError> {
        self.0.stats(key).map_err(|e| JsError::new(&e))
    }

    #[wasm_bindgen(js_name = statsOf)]
    pub fn stats_of(&mut self, key: &str, positions: &str) -> Result<String, JsError> {
        self.0
            .stats_of(key, positions)
            .map_err(|e| JsError::new(&e))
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

    #[wasm_bindgen(js_name = reachedOf)]
    pub fn reached_of(&mut self, key: &str, ids: &str) -> Result<String, JsError> {
        self.0.reached_of(key, ids).map_err(|e| JsError::new(&e))
    }

    #[wasm_bindgen(js_name = libraryCallers)]
    pub fn library_callers(
        &mut self,
        key: &str,
        id: &str,
        limit: usize,
    ) -> Result<String, JsError> {
        self.0
            .library_callers(key, id, limit)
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

    #[wasm_bindgen(js_name = prepareSearch)]
    pub fn prepare_search(&mut self, key: &str, n: u32) -> Result<bool, JsError> {
        self.0
            .prepare_search(key, n as usize)
            .map_err(|e| JsError::new(&e))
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
