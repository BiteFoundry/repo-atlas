//! Two atlases compared as call graphs (docs/DATA-SCHEMA.md 12장): which functions and edges were
//! added or removed, which bodies changed, and which functions kept their body while their direct
//! calls changed. Each atlas is read at its last snapshot. Nothing here does I/O.

use atlas_model::fx::{FxHashMap, FxHashSet};
use atlas_model::schema::{Atlas, Edge, Function};
use atlas_model::{History, Snapshot};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GraphDiffOptions {
    /// a base function's symbol (USR) or id → the symbol or id it has in head
    pub renames: BTreeMap<String, String>,
    /// also check that the change is a refactoring (see [`graph_diff`])
    pub expect_refactor: bool,
}

/// Reached functions listed per command in `commands.reachabilityChanged`.
const SAMPLE: usize = 10;

/// (from, to, kind) in the node numbers both sides share.
type Key = (usize, usize, &'static str);
type Adjacent = FxHashMap<usize, Vec<usize>>;

/// The declaration at the start of `code`, up to the body's `{`, on one line.
pub fn extract_signature(code: &str) -> String {
    let head = code.split('{').next().unwrap_or_default();
    head.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn last(atlas: &Atlas) -> Snapshot<'_> {
    let h = History::new(atlas);
    h.snapshot(h.len() - 1)
}

fn adjacent<'k>(keys: impl Iterator<Item = &'k Key>) -> Adjacent {
    let mut out = Adjacent::default();
    for &(u, v, _) in keys {
        out.entry(u).or_default().push(v);
    }
    out
}

/// The nodes one or more steps from `start`, going on only through the nodes `through` allows.
fn reach(adj: &Adjacent, start: usize, through: impl Fn(usize) -> bool) -> BTreeSet<usize> {
    let mut seen = BTreeSet::new();
    let mut stack = vec![start];
    while let Some(u) = stack.pop() {
        for &v in adj.get(&u).into_iter().flatten() {
            if seen.insert(v) && through(v) {
                stack.push(v);
            }
        }
    }
    seen
}

/// Whether both sides have the hash and it differs.
fn differs(a: &Option<String>, b: &Option<String>) -> bool {
    a.is_some() && b.is_some() && a != b
}

struct Matches {
    of_base: Vec<Option<usize>>,
    of_head: Vec<Option<usize>>,
    b_variants: Vec<usize>,
    h_variants: Vec<usize>,
}

impl Matches {
    fn pairs(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.of_base
            .iter()
            .enumerate()
            .filter_map(|(i, j)| j.map(|j| (i, j)))
    }
}

fn match_functions<'a>(bf: &[&'a Function], hf: &[&'a Function], o: &GraphDiffOptions) -> Matches {
    let (nb, nh) = (bf.len(), hf.len());

    // matching: of_base[i] is base function i's head function, of_head[j] the reverse
    let (mut of_base, mut of_head) = (vec![None; nb], vec![None; nh]);
    let (mut b_variants, mut h_variants) = (vec![0; nb], vec![0; nh]);
    for (i, f) in bf.iter().enumerate() {
        let to =
            (f.symbol.as_ref().and_then(|s| o.renames.get(s))).or_else(|| o.renames.get(&f.id));
        let found = to.and_then(|to| {
            (0..nh).find(|&j| {
                of_head[j].is_none() && (hf[j].id == *to || hf[j].symbol.as_ref() == Some(to))
            })
        });
        if let Some(j) = found {
            (of_base[i], of_head[j]) = (Some(j), Some(i));
        }
    }
    // by (symbol or id, file, crate), then what is left by (symbol, file) alone: a function whose
    // target, and with it its id, differs between two builds is still one function (A7)
    for same_crate in [true, false] {
        let key = |f: &'a Function| match &f.symbol {
            Some(s) => Some((s.as_str(), f.file.as_str(), same_crate.then_some(&f.krate))),
            None => same_crate.then_some((f.id.as_str(), f.file.as_str(), Some(&f.krate))),
        };
        let mut groups: FxHashMap<_, [Vec<usize>; 2]> = FxHashMap::default();
        for (i, f) in bf.iter().enumerate().filter(|(i, _)| of_base[*i].is_none()) {
            if let Some(k) = key(f) {
                groups.entry(k).or_default()[0].push(i);
            }
        }
        for (j, f) in hf.iter().enumerate().filter(|(j, _)| of_head[*j].is_none()) {
            if let Some(k) = key(f) {
                groups.entry(k).or_default()[1].push(j);
            }
        }
        for [bs, hs] in groups.values_mut() {
            bs.sort_by_key(|&i| bf[i].line);
            hs.sort_by_key(|&j| hf[j].line);
            for (&i, &j) in bs.iter().zip(hs.iter()) {
                (of_base[i], of_head[j]) = (Some(j), Some(i));
            }
            let n = bs.len().max(hs.len());
            if n > 1 {
                bs.iter().for_each(|&i| b_variants[i] = n);
                hs.iter().for_each(|&j| h_variants[j] = n);
            }
        }
    }

    Matches {
        of_base,
        of_head,
        b_variants,
        h_variants,
    }
}

struct Numbered<'a> {
    ids: Vec<&'a str>,
    base_edges: BTreeMap<Key, &'a Edge>,
    head_edges: BTreeMap<Key, &'a Edge>,
    base_commands: BTreeMap<&'a str, usize>,
    head_commands: BTreeMap<&'a str, usize>,
}

fn number_graphs<'a>(
    b: &Snapshot<'a>,
    h: &Snapshot<'a>,
    bf: &[&'a Function],
    hf: &[&'a Function],
    of_head: &[Option<usize>],
) -> Numbered<'a> {
    let nb = bf.len();
    // nodes: a base function is its index, a head function its base function's or nb + its index,
    // any other id (an edge end that is no function) a number after those
    let mut ids: Vec<&str> = bf.iter().chain(hf).map(|f| f.id.as_str()).collect();
    let mut other: FxHashMap<&str, usize> = FxHashMap::default();
    let mut number = |own: &FxHashMap<&'a str, usize>, id: &'a str| {
        own.get(id).copied().unwrap_or_else(|| {
            *other.entry(id).or_insert_with(|| {
                ids.push(id);
                ids.len() - 1
            })
        })
    };
    let b_ids: FxHashMap<&str, usize> = bf
        .iter()
        .enumerate()
        .map(|(i, f)| (f.id.as_str(), i))
        .collect();
    let h_ids: FxHashMap<&str, usize> = (hf.iter().enumerate())
        .map(|(j, f)| (f.id.as_str(), of_head[j].unwrap_or(nb + j)))
        .collect();
    let mut side = |s: &Snapshot<'a>, own: &FxHashMap<&'a str, usize>| {
        let mut edges: BTreeMap<Key, &Edge> = BTreeMap::new();
        for &e in s.edges.values().flatten() {
            let k = (
                number(own, e.from.as_str()),
                number(own, e.to.as_str()),
                e.kind.as_str(),
            );
            edges.entry(k).or_insert(e);
        }
        let roots: BTreeMap<&str, usize> = (s.commands.iter())
            .map(|c| (c.id.as_str(), number(own, c.root.as_str())))
            .collect();
        (edges, roots)
    };

    let (base_edges, base_commands) = side(b, &b_ids);
    let (head_edges, head_commands) = side(h, &h_ids);
    Numbered {
        ids,
        base_edges,
        head_edges,
        base_commands,
        head_commands,
    }
}

impl Numbered<'_> {
    // per command of both sides: what its reach gained and lost, over the edges of adj and the
    // nodes keep passes
    fn reach_changes(
        &self,
        ba: &Adjacent,
        ha: &Adjacent,
        keep: &dyn Fn(&usize) -> bool,
    ) -> Vec<Value> {
        let (bc, hc, ids) = (&self.base_commands, &self.head_commands, &self.ids);
        let mut out = Vec::new();
        for (c, &br) in bc {
            let Some(&hr) = hc.get(c) else { continue };
            let all = |adj, root| -> BTreeSet<usize> {
                (reach(adj, root, |_| true)
                    .into_iter()
                    .chain([root])
                    .filter(keep))
                .collect()
            };
            let (was, now) = (all(ba, br), all(ha, hr));
            let (added, removed): (Vec<&str>, Vec<&str>) = (
                now.difference(&was).map(|&n| ids[n]).collect(),
                was.difference(&now).map(|&n| ids[n]).collect(),
            );
            if !added.is_empty() || !removed.is_empty() {
                out.push(json!({
                    "command": c, "addedCount": added.len(), "removedCount": removed.len(),
                    "added": added[..added.len().min(SAMPLE)], "removed": removed[..removed.len().min(SAMPLE)],
                }));
            }
        }
        out
    }

    fn refactor_check(&self, matches: &Matches, bd: &BTreeSet<Key>, hd: &BTreeSet<Key>) -> Value {
        let ids = &self.ids;
        let of_base = &matches.of_base;
        let (nb, nh) = (of_base.len(), matches.of_head.len());
        let gone = |n: usize| n < nb && of_base[n].is_none();
        let new = |n: usize| (nb..nb + nh).contains(&n);
        let kept = |n: &usize| !gone(*n) && !new(*n);
        let (ba, ha) = (adjacent(bd.iter()), adjacent(hd.iter()));
        let mut violations = Vec::new();
        for u in matches.pairs().map(|(i, _)| i) {
            let was: BTreeSet<usize> = reach(&ba, u, gone).into_iter().filter(kept).collect();
            let now: BTreeSet<usize> = reach(&ha, u, new).into_iter().filter(kept).collect();
            for v in was.symmetric_difference(&now) {
                let only = if was.contains(v) { "base" } else { "head" };
                violations.push(json!({"from": ids[u], "to": ids[*v], "only": only}));
            }
        }
        violations.extend(self.reach_changes(&ba, &ha, &kept));
        json!({
            "checked": "call-graph (direct edges)",
            "ok": violations.is_empty(),
            "violations": violations,
        })
    }
}

fn edges_only(a: &BTreeMap<Key, &Edge>, b: &BTreeMap<Key, &Edge>) -> Vec<Value> {
    let edge = |e: &Edge| {
        let mut v = json!(e);
        for k in ["cond", "ctx"] {
            v.as_object_mut().expect("an edge").shift_remove(k);
        }
        v
    };
    (a.iter()
        .filter(|(k, _)| !b.contains_key(k))
        .map(|(_, e)| edge(e)))
    .collect()
}

/// `head` against `base`. Functions are matched by `renames`, then by (symbol or id, file, crate),
/// then by (symbol, file); several records of one key (build variants) pair in line order. An edge is its (from, to, kind);
/// a change of `conf`, `via` or `ctx` alone is only counted. `semanticOnly` lists the functions with
/// the same body hash whose direct (not inferred) edges in or out changed.
///
/// `hasSemHash` says whether some matched pair has `semHash` on both sides (C/C++ atlases of
/// stage 3). Then `functions` also lists `semChanged` (the `semHash` differs), `depChanged` (the
/// `depHash` differs: a callee's signature or a referenced type, macro, field or global changed)
/// and `cosmeticOnly` (the body hash differs while `semHash` is equal and `depHash` does not differ).
///
/// With `expect_refactor`, `refactorCheck` says whether every matched function reaches the same
/// matched functions over direct edges once the paths through removed (base) or added (head)
/// functions are contracted, and whether each command still reaches the same matched functions.
pub fn graph_diff<'a>(base: &'a Atlas, head: &'a Atlas, o: &GraphDiffOptions) -> Value {
    let (b, h) = (last(base), last(head));
    let bf: Vec<&Function> = b.functions.values().copied().collect();
    let hf: Vec<&Function> = h.functions.values().copied().collect();
    let (nb, nh) = (bf.len(), hf.len());

    let matches = match_functions(&bf, &hf, o);
    let Matches {
        of_base,
        of_head,
        b_variants,
        h_variants,
    } = &matches;
    let graph = number_graphs(&b, &h, &bf, &hf, of_head);
    let (be, he) = (&graph.base_edges, &graph.head_edges);
    let (bc, hc) = (&graph.base_commands, &graph.head_commands);
    let direct = |m: &BTreeMap<Key, &Edge>| -> BTreeSet<Key> {
        (m.iter().filter(|(_, e)| e.conf.is_none()).map(|(k, _)| *k)).collect()
    };
    let (bd, hd) = (direct(be), direct(he));
    let touched: FxHashSet<usize> = bd
        .symmetric_difference(&hd)
        .flat_map(|k| [k.0, k.1])
        .collect();
    let gone = |n: usize| n < nb && of_base[n].is_none();

    let function = |f: &Function, variants: usize| {
        let mut v = json!({"id": f.id, "name": f.name, "file": f.file, "line": f.line});
        if variants > 1 {
            v["variants"] = json!(variants);
        }
        v
    };
    let listed = |keep: &dyn Fn(usize, usize) -> bool| -> Vec<Value> {
        (matches
            .pairs()
            .filter(|&(i, j)| keep(i, j))
            .map(|(_, j)| function(hf[j], h_variants[j])))
        .collect()
    };
    let files =
        |fs: &[&Function]| -> BTreeSet<String> { fs.iter().map(|f| f.file.clone()).collect() };
    let (b_files, h_files) = (files(&bf), files(&hf));
    let header = |a: &Atlas, s: &Snapshot<'_>, functions: usize, files: usize| {
        json!({
            "snapshot": a.snapshot,
            "commit": a.commits().last().map_or(&a.base.commit.sha, |c| &c.sha),
            "functionCount": functions,
            "edgeCount": s.edges.values().map(Vec::len).sum::<usize>(),
            "fileCount": files,
            "crates": a.crates.iter().map(|c| &c.id).collect::<Vec<_>>(),
        })
    };
    let commands = |a: &BTreeMap<&'a str, usize>, b: &BTreeMap<&'a str, usize>| -> Vec<&'a str> {
        a.keys().filter(|c| !b.contains_key(*c)).copied().collect()
    };
    let mut out = json!({
        "base": header(base, &b, nb, b_files.len()),
        "head": header(head, &h, nh, h_files.len()),
        "commonFileCount": b_files.intersection(&h_files).count(),
        "edgeMetadataChanged": be.iter().filter(|(k, e)| he.get(k).is_some_and(|g| {
            (e.conf, &e.via, &e.ctx) != (g.conf, &g.via, &g.ctx)
        })).count(),
        "functions": {
            "added": (0..nh).filter(|&j| of_head[j].is_none()).map(|j| function(hf[j], h_variants[j])).collect::<Vec<_>>(),
            "removed": (0..nb).filter(|&i| gone(i)).map(|i| function(bf[i], b_variants[i])).collect::<Vec<_>>(),
            "bodyChanged": listed(&|i, j| bf[i].hash != hf[j].hash),
            "semanticOnly": listed(&|i, j| bf[i].hash == hf[j].hash && touched.contains(&i)),
        },
        "edges": {"added": edges_only(he, be), "removed": edges_only(be, he)},
        "commands": {
            "added": commands(hc, bc),
            "removed": commands(bc, hc),
            "reachabilityChanged": graph.reach_changes(&adjacent(be.keys()), &adjacent(he.keys()), &|_| true),
        },
    });
    let has_sem_hash = matches
        .pairs()
        .any(|(i, j)| bf[i].sem_hash.is_some() && hf[j].sem_hash.is_some());
    out["hasSemHash"] = json!(has_sem_hash);
    if has_sem_hash {
        let sem = |i: usize, j: usize| differs(&bf[i].sem_hash, &hf[j].sem_hash);
        let dep = |i: usize, j: usize| differs(&bf[i].dep_hash, &hf[j].dep_hash);
        out["functions"]["semChanged"] = json!(listed(&sem));
        out["functions"]["depChanged"] = json!(listed(&dep));
        out["functions"]["cosmeticOnly"] = json!(listed(&|i, j| {
            bf[i].hash != hf[j].hash
                && bf[i].sem_hash.is_some()
                && bf[i].sem_hash == hf[j].sem_hash
                && !dep(i, j)
        }));
    }
    if o.expect_refactor {
        out["refactorCheck"] = graph.refactor_check(&matches, &bd, &hd);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    /// Functions `(id, line, code)` in src/a.cc of crate app (the symbol is the id up to a `#`), edges
    /// `(from, to, inferred)` and one command per root.
    fn atlas(
        functions: &[(&str, u32, &str)],
        edges: &[(&str, &str, bool)],
        roots: &[&str],
    ) -> Atlas {
        let functions: Vec<Value> = (functions.iter())
            .map(|(id, line, code)| {
                json!({"id": id, "symbol": id.split('#').next(), "crate": "app", "name": id, "file": "src/a.cc",
                       "line": line, "code": code, "hash": atlas_model::hash::body_hash(code)})
            })
            .collect();
        let edges: Vec<Value> = (edges.iter())
            .map(|(from, to, inferred)| {
                let mut e = json!({"from": from, "to": to, "kind": "call", "sites": [{"line": 3}]});
                if *inferred {
                    e["conf"] = json!("inferred");
                }
                e
            })
            .collect();
        let commands: Vec<Value> = (roots.iter())
            .map(|r| json!({"id": format!("bin:{r}"), "group": "bin", "verb": "RUN", "label": r, "root": r}))
            .collect();
        Atlas::from_value(json!({
            "schema": atlas_model::SCHEMA, "repo": {"name": "t"}, "crates": [{"id": "app", "name": "app"}],
            "base": {"commit": {"sha": "abc"}, "functions": functions, "edges": edges, "commands": commands},
        }))
        .expect("atlas")
    }

    fn ids(v: &Value) -> Vec<&str> {
        (v.as_array().expect("array").iter())
            .map(|x| x["id"].as_str().expect("id"))
            .collect()
    }

    fn check(base: &Atlas, head: &Atlas, renames: &[(&str, &str)]) -> Value {
        let renames = renames
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect();
        let o = GraphDiffOptions {
            renames,
            expect_refactor: true,
        };
        graph_diff(base, head, &o)["refactorCheck"].clone()
    }

    const BODIES: [(&str, u32, &str); 3] = [
        ("f", 1, "void f() { CALL(); }"),
        ("a", 5, "void a() {}"),
        ("b", 9, "void b() {}"),
    ];

    #[test]
    fn a_macro_swap_is_semantic_only_and_headers_are_always_there() {
        let base = atlas(&BODIES, &[("f", "a", false)], &["f"]);
        let mut head = atlas(&BODIES, &[("f", "b", false)], &["f"]);
        head.snapshot = Some(atlas_model::schema::SnapshotMeta {
            id: "P4:2".into(),
            label: None,
            tool_version: None,
        });
        let d = graph_diff(&base, &head, &GraphDiffOptions::default());
        assert_eq!(ids(&d["functions"]["semanticOnly"]), ["f", "a", "b"]);
        for k in ["added", "removed", "bodyChanged"] {
            assert_eq!(d["functions"][k], json!([]), "{k}");
        }
        assert_eq!(
            d["edges"]["added"],
            json!([{"from": "f", "to": "b", "kind": "call", "sites": [{"line": 3}]}])
        );
        assert_eq!(
            d["edges"]["removed"],
            json!([{"from": "f", "to": "a", "kind": "call", "sites": [{"line": 3}]}])
        );
        assert_eq!(
            d["base"],
            json!({"snapshot": null, "commit": "abc", "functionCount": 3, "edgeCount": 1, "fileCount": 1, "crates": ["app"]})
        );
        assert_eq!(
            (&d["head"]["snapshot"], &d["commonFileCount"]),
            (&json!({"id": "P4:2"}), &json!(1))
        );
        assert_eq!(
            d["commands"],
            json!({"added": [], "removed": [], "reachabilityChanged": [
                {"command": "bin:f", "addedCount": 1, "removedCount": 1, "added": ["b"], "removed": ["a"]}]})
        );
        assert!(d.get("refactorCheck").is_none());
    }

    #[test]
    fn inferred_edges_and_edge_metadata_do_not_make_a_function_semantic_only() {
        let base = atlas(&BODIES, &[("f", "a", false), ("f", "b", true)], &[]);
        let head = atlas(&BODIES, &[("f", "a", true)], &[]);
        let d = graph_diff(&base, &head, &GraphDiffOptions::default());
        // f → a became inferred: the same edge with other metadata, but one direct edge less
        assert_eq!(
            (
                &d["edgeMetadataChanged"],
                ids(&d["functions"]["semanticOnly"])
            ),
            (&json!(1), vec!["f", "a"])
        );
        assert_eq!(d["edges"]["removed"][0]["to"], "b");
        let same = graph_diff(
            &base,
            &atlas(&BODIES, &[("f", "a", false)], &[]),
            &GraphDiffOptions::default(),
        );
        assert_eq!(same["functions"]["semanticOnly"], json!([]));
    }

    #[test]
    fn build_variants_of_one_symbol_pair_in_line_order() {
        let base = atlas(
            &[
                ("v#1", 10, "int v() { return 1; }"),
                ("v#2", 20, "int v() { return 2; }"),
            ],
            &[],
            &[],
        );
        let head = atlas(
            &[
                ("v#x", 30, "int v() { return 2; }"),
                ("v#y", 12, "int v() { return 0; }"),
                ("v#z", 40, "int v() { return 3; }"),
            ],
            &[],
            &[],
        );
        let d = graph_diff(&base, &head, &GraphDiffOptions::default());
        assert_eq!(
            d["functions"]["bodyChanged"],
            json!([{"id": "v#y", "name": "v#y", "file": "src/a.cc", "line": 12, "variants": 3}])
        );
        assert_eq!(
            (ids(&d["functions"]["added"]), &d["functions"]["removed"]),
            (vec!["v#z"], &json!([]))
        );
    }

    /// `a` with every function moved to crate `krate`: its id gets the crate, its symbol stays.
    fn moved(mut a: Atlas, krate: &str) -> Atlas {
        let id = |old: &str| format!("{krate}::{old}");
        for f in &mut a.base.functions {
            (f.id, f.krate) = (id(&f.id), krate.into());
        }
        for e in &mut a.base.edges {
            (e.from, e.to) = (id(&e.from), id(&e.to));
        }
        a
    }

    #[test]
    fn a_function_under_another_crate_is_the_same_function() {
        let base = moved(atlas(&BODIES, &[("f", "a", false)], &[]), "lib_a");
        let head = moved(
            atlas(
                &[("f", 1, "void f() { CALL(1); }"), BODIES[1], BODIES[2]],
                &[("f", "a", false), ("f", "b", false)],
                &[],
            ),
            "lib_b",
        );
        let d = graph_diff(&base, &head, &GraphDiffOptions::default());
        assert_eq!(
            (&d["functions"]["added"], &d["functions"]["removed"]),
            (&json!([]), &json!([]))
        );
        assert_eq!(
            d["functions"]["bodyChanged"],
            json!([{"id": "lib_b::f", "name": "f", "file": "src/a.cc", "line": 1}])
        );
        assert_eq!(ids(&d["functions"]["semanticOnly"]), ["lib_b::b"]);
        assert_eq!(
            (&d["edges"]["added"], &d["edges"]["removed"]),
            (
                &json!([{"from": "lib_b::f", "to": "lib_b::b", "kind": "call", "sites": [{"line": 3}]}]),
                &json!([])
            )
        );
        // the same crate first: lib_a's f stays lib_a's although lib_b's comes first in line order
        let both = |a: &Atlas, b: &Atlas| {
            let mut out = a.clone();
            out.base.functions.extend(b.base.functions.iter().cloned());
            out
        };
        let two = both(&head, &base);
        let d = graph_diff(&base, &two, &GraphDiffOptions::default());
        assert_eq!(
            (
                ids(&d["functions"]["added"]),
                &d["functions"]["removed"],
                &d["functions"]["bodyChanged"]
            ),
            (
                vec!["lib_b::f", "lib_b::a", "lib_b::b"],
                &json!([]),
                &json!([])
            )
        );
    }

    #[test]
    fn a_rename_an_extraction_and_an_inlining_are_refactorings() {
        let base = atlas(&BODIES, &[("f", "a", false), ("f", "b", false)], &["f"]);
        // b renamed to c
        let renamed = atlas(
            &[BODIES[0], BODIES[1], ("c", 9, "void c() {}")],
            &[("f", "a", false), ("f", "c", false)],
            &["f"],
        );
        let d = graph_diff(
            &base,
            &renamed,
            &GraphDiffOptions {
                renames: [("b".into(), "c".into())].into(),
                expect_refactor: true,
            },
        );
        assert_eq!(
            d["refactorCheck"],
            json!({"checked": "call-graph (direct edges)", "ok": true, "violations": []})
        );
        assert_eq!(
            (
                &d["functions"]["added"],
                &d["functions"]["removed"],
                ids(&d["functions"]["bodyChanged"])
            ),
            (&json!([]), &json!([]), vec!["c"])
        );
        // g extracted from f, and back
        let extracted = atlas(
            &[
                ("f", 1, "void f() { g(); }"),
                BODIES[1],
                BODIES[2],
                ("g", 20, "void g() { a(); b(); }"),
            ],
            &[("f", "g", false), ("g", "a", false), ("g", "b", false)],
            &["f"],
        );
        assert_eq!(check(&base, &extracted, &[])["ok"], true);
        assert_eq!(check(&extracted, &base, &[])["ok"], true);
    }

    #[test]
    fn a_lost_or_new_call_between_kept_functions_is_a_violation() {
        let base = atlas(&BODIES, &[("f", "a", false), ("f", "b", false)], &["f"]);
        let lost = atlas(&BODIES, &[("f", "a", false), ("b", "a", false)], &["f"]);
        assert_eq!(
            check(&base, &lost, &[]),
            json!({"checked": "call-graph (direct edges)", "ok": false, "violations": [
                {"from": "f", "to": "b", "only": "base"},
                {"from": "b", "to": "a", "only": "head"},
                {"command": "bin:f", "addedCount": 0, "removedCount": 1, "added": [], "removed": ["b"]},
            ]})
        );
        // an inferred edge is not part of the check
        let inferred = atlas(
            &BODIES,
            &[("f", "a", false), ("f", "b", false), ("a", "b", true)],
            &["f"],
        );
        assert_eq!(check(&base, &inferred, &[])["ok"], true);
    }

    #[test]
    fn a_signature_is_the_code_before_the_body_on_one_line() {
        let code = "template <class T>\nstatic  int\nFoo<T>::bar(const T& a,\n\t\tint b) const\n{\n  return {};\n}";
        assert_eq!(
            extract_signature(code),
            "template <class T> static int Foo<T>::bar(const T& a, int b) const"
        );
        assert_eq!(extract_signature("int x;"), "int x;");
        assert_eq!(extract_signature(""), "");
    }
}
