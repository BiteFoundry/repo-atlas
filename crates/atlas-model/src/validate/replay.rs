use super::chart::{Chart, check_statechart};
use super::refs::{check_couplings, check_policy, check_refs, check_tests, check_ui_start};
use super::unreached::{Unreached, find_unreached};
use super::{Checker, Ids, beside, get, hash_checks, items};
use crate::fx::FxHashMap;
use crate::js::{JsSet, array, id_of, map_key, non_empty_str, or_question, string};
use indexmap::IndexMap;
use serde_json::Value;

/// The live state while the commits are replayed.
struct Replay<'a> {
    ids: Ids<'a>,
    edges: Vec<(u32, u32)>,
    stale: bool,
    cmds: Cmds<'a>,
}

/// The live commands by key. A JS Map: re-setting a key keeps its place, deleting and setting
/// again moves it to the end.
struct Cmds<'a> {
    map: IndexMap<String, &'a Value>,
    seq: usize,
}

impl Cmds<'_> {
    /// The map key of a command id; an id with no key of its own (an object) gets a fresh one.
    fn key(&mut self, v: Option<&Value>) -> String {
        map_key(v).unwrap_or_else(|| {
            self.seq += 1;
            format!("\u{0}obj{}", self.seq)
        })
    }
}

/// The checks of [`super::validate`] from the base functions to the state chart, and the functions no
/// command reaches in the base snapshot (found beside the checks after the replay).
pub(super) fn checks<'a>(
    ck: &mut Checker,
    d: &'a Value,
    base: &'a Value,
    base_sha: &str,
    crates: &JsSet,
) -> Unreached<'a> {
    ck.no_code = get(d, "noCode") == Some(&Value::Bool(true));
    ck.hashes = hash_checks(d, base, ck.no_code);
    let (mut ids, base_fns) = check_base_functions(ck, base, crates);
    // the live edge list as (from, to), each end as its `===` key so that the filters in the
    // replay compare integers instead of reading 200k scattered values. `stale` means some edge
    // may name a function that is not in `fns`; only then does the per-commit filter have
    // anything to remove.
    let (edges, stale) = check_base_edges(ck, base, &mut ids);
    // the replay changes the list only when there are commits
    let base_edges = (!items(d, "commits").is_empty()).then(|| edges.clone());
    let cmds = check_base_commands(ck, base, &ids);

    let mut state = Replay {
        ids,
        edges,
        stale,
        cmds,
    };
    let shas = replay_commits(ck, d, base_sha, crates, &mut state);
    let Replay { ids, edges, .. } = state;
    let base_edges = base_edges.unwrap_or(edges);

    // functions that no command reaches in the base snapshot
    let (unreached, ()) = beside(
        || find_unreached(base, &ids, &base_edges, &base_fns),
        || {
            check_tests(ck, d, base, &ids, &shas);
            check_couplings(ck, d, &ids);
            check_policy(ck, d);
            check_ui_start(ck, d, base);
            check_refs(ck, d);

            if let Some(sc) = get(d, "statechart").filter(|s| s.is_object()) {
                let tests: Vec<&str> = (items(d, "tests").iter())
                    .filter_map(|t| get(t, "name").and_then(Value::as_str))
                    .collect();
                let ever = |f: &str| ids.ever(Some(&Value::String(f.into())));
                check_statechart(ck, &Chart::of_value(sc), &ever, &tests);
            }
        },
    );
    ck.hashes = FxHashMap::default();
    unreached
}

/// The base functions. Returns their ids and the key of each function, in order.
fn check_base_functions<'a>(
    ck: &mut Checker,
    base: &'a Value,
    crates: &JsSet,
) -> (Ids<'a>, Vec<u32>) {
    let mut ids = Ids::default();
    // the key of each base function, for the reachability check at the end
    let mut base_fns: Vec<u32> = Vec::new();
    for f in items(base, "functions") {
        let fid = get(f, "id");
        let k = ids.key(fid);
        if ids.live(k) {
            ck.err(
                "fn_duplicate",
                "base",
                id_of(fid),
                format!("함수 id 중복 {}", string(fid)),
            );
        }
        ids.add(k);
        base_fns.push(k);
        ck.check_fn(f, "base", crates);
    }
    (ids, base_fns)
}

/// The base edges as (from, to) keys, and whether some edge names a function that is not live.
fn check_base_edges<'a>(
    ck: &mut Checker,
    base: &'a Value,
    ids: &mut Ids<'a>,
) -> (Vec<(u32, u32)>, bool) {
    // the live edge list as (from, to), each end as its `===` key so that the filters below
    // compare integers instead of reading 200k scattered values. `stale` means some edge may name
    // a function that is not in `fns`; only then does the per-commit filter below have anything to
    // remove.
    let mut edges: Vec<(u32, u32)> = Vec::new();
    let mut stale = false;
    for e in items(base, "edges") {
        let (from, to) = (get(e, "from"), get(e, "to"));
        let (kf, kt) = (ids.key(from), ids.key(to));
        let (from_ok, to_ok) = (ids.live(kf), ids.live(kt));
        ck.check_edge(e, (from, from_ok), (to, to_ok), "base");
        stale |= !(from_ok && to_ok);
        edges.push((kf, kt));
    }
    (edges, stale)
}

/// The external commands of the base snapshot: duplicates, bad handlers, and none at all.
fn check_base_commands<'a>(ck: &mut Checker, base: &'a Value, ids: &Ids<'_>) -> Cmds<'a> {
    let mut cmds = Cmds {
        map: IndexMap::new(),
        seq: 0,
    };
    for c in items(base, "commands") {
        let cid = get(c, "id");
        let k = cmds.key(cid);
        if cmds.map.contains_key(&k) {
            ck.err(
                "cmd_duplicate",
                "base",
                id_of(cid),
                format!("커맨드 id 중복 {}", string(cid)),
            );
        }
        cmds.map.insert(k, c);
        ck.check_cmd(c, ids, "base");
    }
    if cmds.map.is_empty() {
        no_commands(ck);
    }
    cmds
}

/// `cmd_none`: an error, or a warning for a library.
pub(super) fn no_commands(ck: &mut Checker) {
    if ck.library {
        ck.warn(
            "cmd_none",
            "base",
            Value::Null,
            "외부 커맨드가 없음 (library 모드)".into(),
        );
    } else {
        ck.err(
            "cmd_none",
            "base",
            Value::Null,
            "외부 커맨드가 하나도 없음".into(),
        );
    }
}

/// Takes the commit's removed edges out of the live list `edges`, after the edges whose ends are
/// no longer functions (`live`) when one may be (`stale`, or `fns_removed`). `pairs` are the
/// (from, to) keys asked to go, `None` for a pair with an end never seen; gives whether each
/// request took an edge: the first request for a pair takes every copy of it, and a repeat in the
/// same commit finds none left, like a request for an edge that is not there.
pub(super) fn drop_edges(
    edges: &mut Vec<(u32, u32)>,
    stale: &mut bool,
    fns_removed: bool,
    live: impl Fn(u32) -> bool,
    pairs: &[Option<(u32, u32)>],
) -> Vec<bool> {
    // When every listed edge had both ends before this commit (`stale` is false) and no function
    // went, none can have lost one.
    let clean = *stale || fns_removed;
    *stale = false;
    // each pair asked to go, and whether it took a live edge (in one pass over the edges)
    let mut took: FxHashMap<(u32, u32), bool> =
        pairs.iter().flatten().map(|&p| (p, false)).collect();
    if clean || !took.is_empty() {
        edges.retain(|&(from, to)| {
            if clean && !(live(from) && live(to)) {
                return false;
            }
            match took.get_mut(&(from, to)) {
                Some(t) => {
                    *t = true;
                    false
                }
                None => true,
            }
        });
    }
    (pairs.iter())
        .map(|p| p.and_then(|p| took.get_mut(&p)).is_some_and(std::mem::take))
        .collect()
}

/// Replays the commits in order, the same way the engine does, checking each delta against the
/// state so far. Returns the set of commit shas.
fn replay_commits<'a>(
    ck: &mut Checker,
    d: &'a Value,
    base_sha: &str,
    crates: &JsSet,
    state: &mut Replay<'a>,
) -> JsSet {
    let mut shas = JsSet::default();
    shas.add(Some(&Value::String(base_sha.into())));
    for c in items(d, "commits") {
        let sha = get(c, "sha");
        let w = format!("commit {}", or_question(sha));
        if non_empty_str(sha).is_none() || shas.has(sha) {
            ck.err(
                "commit_sha_invalid",
                &w,
                id_of(sha),
                "sha 없음 또는 중복".into(),
            );
        }
        shas.add(sha);
        if non_empty_str(get(c, "title")).is_none() {
            ck.warn("commit_title_missing", &w, id_of(sha), "title 없음".into());
        }
        for f in items(c, "files") {
            if non_empty_str(get(f, "path")).is_none()
                || get(f, "add").and_then(Value::as_u64).is_none()
                || get(f, "del").and_then(Value::as_u64).is_none()
            {
                ck.err(
                    "commit_files_invalid",
                    &w,
                    id_of(get(f, "path")),
                    "files 항목 형식 (path, add, del)".into(),
                );
            }
        }
        state.apply_functions(ck, c, &w, crates);
        state.apply_edges(ck, c, &w);
        state.apply_commands(ck, c, &w);
    }
    shas
}

// `c.delta || {}` and so on: get() on anything that is not an object finds nothing, like JS
fn delta<'a>(c: &'a Value, a: &str, b: &str) -> &'a [Value] {
    array(
        get(c, "delta")
            .and_then(|x| x.get(a))
            .and_then(|x| x.get(b)),
    )
}

impl<'a> Replay<'a> {
    fn apply_functions(&mut self, ck: &mut Checker, c: &'a Value, w: &str, crates: &JsSet) {
        let ids = &mut self.ids;
        for f in delta(c, "functions", "added") {
            let fid = get(f, "id");
            let k = ids.key(fid);
            if ids.live(k) {
                ck.err(
                    "delta_fn_add_exists",
                    w,
                    id_of(fid),
                    format!("이미 있는 함수를 added로 넣음 {}", string(fid)),
                );
            }
            ids.add(k);
            ck.check_fn(f, w, crates);
        }
        for f in delta(c, "functions", "modified") {
            let fid = get(f, "id");
            if !ids.has(fid) {
                ck.err(
                    "delta_fn_mod_unknown",
                    w,
                    id_of(fid),
                    format!("없는 함수를 modified로 넣음 {}", string(fid)),
                );
            }
            ck.check_fn(f, w, crates);
        }
        for id in delta(c, "functions", "removed") {
            if !ids.has(Some(id)) {
                ck.err(
                    "delta_fn_del_unknown",
                    w,
                    id.clone(),
                    format!("없는 함수를 removed로 넣음 {}", string(Some(id))),
                );
            }
            ids.delete(Some(id));
        }
    }

    fn apply_edges(&mut self, ck: &mut Checker, c: &'a Value, w: &str) {
        let Self {
            ids, edges, stale, ..
        } = self;
        let removed = delta(c, "edges", "removed");
        let pairs: Vec<Option<(u32, u32)>> = (removed.iter())
            .map(|e| Some((ids.keys.find(get(e, "from"))?, ids.keys.find(get(e, "to"))?)))
            .collect();
        let fns_removed = !delta(c, "functions", "removed").is_empty();
        let took = drop_edges(edges, stale, fns_removed, |k| ids.live(k), &pairs);
        for (e, took) in removed.iter().zip(took) {
            if !took {
                let (from, to) = (string(get(e, "from")), string(get(e, "to")));
                ck.err(
                    "delta_edge_del_unknown",
                    w,
                    Value::String(format!("{from}>{to}")),
                    format!("없는 엣지를 removed로 넣음 {from} → {to}"),
                );
            }
        }
        for e in delta(c, "edges", "added") {
            let (from, to) = (get(e, "from"), get(e, "to"));
            let (kf, kt) = (ids.key(from), ids.key(to));
            let (from_ok, to_ok) = (ids.live(kf), ids.live(kt));
            ck.check_edge(e, (from, from_ok), (to, to_ok), w);
            *stale |= !(from_ok && to_ok);
            edges.push((kf, kt));
        }
    }

    fn apply_commands(&mut self, ck: &mut Checker, c: &'a Value, w: &str) {
        let Self { ids, cmds, .. } = self;
        for id in delta(c, "commands", "removed") {
            let k = cmds.key(Some(id));
            if cmds.map.shift_remove(&k).is_none() {
                ck.err(
                    "delta_cmd_del_unknown",
                    w,
                    id.clone(),
                    format!("없는 커맨드를 removed로 넣음 {}", string(Some(id))),
                );
            }
        }
        for cm in delta(c, "commands", "added") {
            let cid = get(cm, "id");
            let k = cmds.key(cid);
            if cmds.map.contains_key(&k) {
                ck.err(
                    "delta_cmd_add_exists",
                    w,
                    id_of(cid),
                    format!("이미 있는 커맨드를 added로 넣음 {}", string(cid)),
                );
            }
            cmds.map.insert(k, cm);
            ck.check_cmd(cm, ids, w);
        }
        for cm in cmds.map.values() {
            let root = get(cm, "root");
            if non_empty_str(root).is_some() && ids.ever(root) && !ids.has(root) {
                let cid = get(cm, "id");
                ck.err(
                    "cmd_root_vanished",
                    w,
                    id_of(cid),
                    format!("커맨드 {}의 핸들러 {}가 사라짐", string(cid), string(root)),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    /// `(where, id)` of each `delta_edge_del_unknown` error, in the order reported.
    fn unknown_edges(commits: Value) -> Vec<(String, String)> {
        let f = |id: &str| {
            let code = format!("void {id}() {{}}");
            json!({"id": id, "crate": "app", "name": id, "file": "src/a.cc", "line": 1,
                   "hash": crate::hash::body_hash(&code), "code": code})
        };
        let e = |from: &str, to: &str| json!({"from": from, "to": to, "kind": "call"});
        let d = json!({
            "schema": crate::SCHEMA, "repo": {"name": "t"}, "crates": [{"id": "app", "name": "app"}],
            "base": {
                "commit": {"sha": "abc"},
                "functions": [f("a"), f("b"), f("c"), f("x")],
                "edges": [e("a", "b"), e("a", "b"), e("a", "c"), e("b", "c"), e("x", "c")],
                "commands": [{"id": "bin:a", "group": "bin", "verb": "RUN", "label": "a", "root": "a"}],
            },
            "commits": commits,
        });
        (crate::validate(&d).errors.into_iter())
            .filter(|i| i.code == "delta_edge_del_unknown")
            .map(|i| (i.location, i.id.as_str().unwrap_or_default().to_string()))
            .collect()
    }

    fn commit(sha: &str, removed_fns: &[&str], removed_edges: &[(&str, &str)]) -> Value {
        let edges: Vec<Value> = (removed_edges.iter())
            .map(|(from, to)| json!({"from": from, "to": to, "kind": "call"}))
            .collect();
        json!({"sha": sha, "title": sha,
               "delta": {"functions": {"removed": removed_fns}, "edges": {"removed": edges}}})
    }

    #[test]
    fn one_request_removes_every_copy_and_a_repeat_or_a_stale_edge_is_unknown_in_order() {
        let at = |sha: &str, from_to: &str| (format!("commit {sha}"), from_to.to_string());
        // x goes, so x>c is stale before its request; a>b is asked twice and has two copies
        let c1 = commit(
            "c1",
            &["x"],
            &[("x", "c"), ("a", "b"), ("b", "c"), ("a", "b"), ("q", "a")],
        );
        // a>c is still there; both copies of a>b and the single b>c went in c1
        let c2 = commit("c2", &[], &[("a", "b"), ("a", "c"), ("b", "c")]);
        assert_eq!(
            unknown_edges(json!([c1, c2])),
            [
                at("c1", "x>c"),
                at("c1", "a>b"),
                at("c1", "q>a"),
                at("c2", "a>b"),
                at("c2", "b>c"),
            ]
        );
        assert_eq!(unknown_edges(json!([commit("c1", &[], &[("a", "c")])])), []);
    }
}
