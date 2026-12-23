//! [`validate_atlas`]: the checks of [`super::validate`] made on the typed records an indexer has
//! just built, without turning them into JSON first. The types already hold most of what the
//! checks of raw data look for (every id is a string, every count a number in range, each known
//! field and no other), so only what typed records can still get wrong is checked here, in the
//! same order and with the same texts. `typed_tests` holds the two validators to the same report.

use super::chart::{Chart, check_statechart};
use super::fields::REF_ACCESS;
use super::refs::{numeric_text, policy_regex_ok};
use super::replay::{drop_edges, no_commands};
use super::unreached::{Graph, Queue, Step, Unreached, report_unreached, sort_unreached};
use super::walk::shape_ok;
use super::{Checker, Report, addr, beside, finish, hash_ok, is_hex16, par_map, stats};
use crate::fx::{FxHashMap, FxHashSet};
use crate::schema::{
    Atlas, Base, Command, CommandDelta, Delta, Function, FunctionDelta, RefUse, Test,
    visit_edge_contexts,
};
use crate::{LANGS, SCHEMA};
use indexmap::IndexMap;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// A list that may be absent, read as `v || []`.
fn list<T>(v: &Option<Vec<T>>) -> &[T] {
    v.as_deref().unwrap_or_default()
}

/// An optional text that is absent or empty.
fn blank(v: &Option<String>) -> bool {
    v.as_deref().is_none_or(str::is_empty)
}

/// `s || '?'` in a message.
fn or_question(s: &str) -> &str {
    if s.is_empty() { "?" } else { s }
}

fn id(s: &str) -> Value {
    Value::String(s.into())
}

/// The array index a key stands for in JS (`"7"`, not `"07"`).
fn array_index(k: &str) -> Option<u32> {
    if k != "0" && k.starts_with('0') || !k.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: u64 = k.parse().ok()?;
    u32::try_from(n).ok().filter(|&n| n < u32::MAX)
}

/// The entries of a map in the `Object.keys` order of the JSON it serializes to: array-index keys
/// first in ascending order, then the rest in the map's own.
fn js_entries<V>(m: &BTreeMap<String, V>) -> impl Iterator<Item = (&str, &V)> {
    let mut index: Vec<(u32, &str, &V)> = (m.iter())
        .filter_map(|(k, v)| array_index(k).map(|n| (n, k.as_str(), v)))
        .collect();
    index.sort_unstable_by_key(|&(n, _, _)| n);
    let rest = (m.iter())
        .filter(|(k, _)| array_index(k).is_none())
        .map(|(k, v)| (k.as_str(), v));
    index.into_iter().map(|(_, k, v)| (k, v)).chain(rest)
}

/// Function ids by key, as [`super::Ids`] keeps them for raw data.
#[derive(Default)]
struct Ids<'a> {
    keys: FxHashMap<&'a str, u32>,
    /// in the snapshot now, and in any snapshot so far, by key
    fns: Vec<bool>,
    ever: Vec<bool>,
}

impl<'a> Ids<'a> {
    fn key(&mut self, id: &'a str) -> u32 {
        let next = u32::try_from(self.fns.len()).expect("fewer than 2^32 ids");
        let k = *self.keys.entry(id).or_insert(next);
        if k == next {
            self.fns.push(false);
            self.ever.push(false);
        }
        k
    }
    fn find(&self, id: &str) -> Option<u32> {
        self.keys.get(id).copied()
    }
    fn live(&self, k: u32) -> bool {
        self.fns[k as usize]
    }
    fn add(&mut self, k: u32) {
        self.fns[k as usize] = true;
        self.ever[k as usize] = true;
    }
    fn has(&self, id: &str) -> bool {
        self.find(id).is_some_and(|k| self.live(k))
    }
    fn ever(&self, id: &str) -> bool {
        self.find(id).is_some_and(|k| self.ever[k as usize])
    }
    fn delete(&mut self, id: &str) {
        if let Some(k) = self.find(id) {
            self.fns[k as usize] = false;
        }
    }
}

/// Checks an atlas an indexer has just built: the report [`super::validate`] gives for the JSON
/// it serializes to, made from the records themselves.
pub fn validate_atlas(a: &Atlas) -> Report {
    validate_with(a, true)
}

/// [`validate_atlas`] for an indexer that made each record's `hash` from its `code` moments ago:
/// the bodies are not hashed again. Data from anywhere else goes through [`validate_atlas`].
pub fn validate_atlas_skip_body_hashes(a: &Atlas) -> Report {
    validate_with(a, false)
}

fn validate_with(a: &Atlas, check_body_hashes: bool) -> Report {
    let mut ck = Checker {
        skip_body_hashes: !check_body_hashes,
        ..Checker::default()
    };
    check_root_fields(&mut ck, a);
    let crates = check_crates(&mut ck, a);
    let base = &a.base;
    if base.commit.sha.is_empty() {
        let message = "base.commit.sha 없음".into();
        ck.err("base_commit_missing", "base", Value::Null, message);
        return finish(ck, Map::new());
    }
    let unreached = checks(&mut ck, a, &crates);
    // the field walk's issues, after the state chart's and before the unreached functions'
    check_access(&mut ck, a);
    report_unreached(&mut ck, unreached);
    let counts = [
        base.functions.len(),
        base.edges.len(),
        base.commands.len(),
        a.commits().len(),
        list(&a.tests).len(),
        list(&a.couplings).len(),
    ];
    finish(ck, stats(counts))
}

fn check_root_fields(ck: &mut Checker, a: &Atlas) {
    if a.schema != SCHEMA {
        let message = format!("schema가 {SCHEMA}가 아님: {}", a.schema);
        ck.err("schema_mismatch", "root", Value::Null, message);
    }
    if a.repo.name.is_empty() {
        let message = "repo.name 없음".into();
        ck.err("repo_name_missing", "root", Value::Null, message);
    }
    if let Some(lang) = &a.repo.lang
        && !LANGS.contains(&lang.as_str())
    {
        let message = format!("repo.lang이 {}가 아님: {lang}", LANGS.join(", "));
        ck.err("repo_lang_invalid", "root", id(lang), message);
    }
    ck.library = a.repo.library == Some(true);
}

fn check_crates<'a>(ck: &mut Checker, a: &'a Atlas) -> FxHashSet<&'a str> {
    let mut crates = FxHashSet::default();
    for c in &a.crates {
        if !crates.insert(c.id.as_str()) {
            let message = format!("crate id 중복: {}", c.id);
            ck.err("crate_duplicate", "root", id(&c.id), message);
        }
        if c.name.is_empty() {
            let message = format!("crate 이름 없음: {}", c.id);
            ck.err("crate_name_missing", "root", id(&c.id), message);
        }
    }
    crates
}

/// The field walk on typed records: their types hold all the field table asks but
/// `refUse.access`, a `u8` the table allows only up to 7.
fn check_access(ck: &mut Checker, a: &Atlas) {
    let bad = |u: &RefUse| !shape_ok(&Value::from(u.access), REF_ACCESS);
    // the order of the entries is only made when there is an issue to put in it
    let refs = (a.refs.iter()).filter(|r| r.by_fn.values().flatten().any(bad));
    for (fn_id, uses) in refs.flat_map(|r| js_entries(&r.by_fn)) {
        for (i, u) in uses.iter().enumerate() {
            if bad(u) {
                let path = format!("refs.byFn.{fn_id}[{i}].access");
                ck.type_invalid("refs", path, REF_ACCESS);
            }
        }
    }
}

/// The live state while the commits are replayed.
struct Replay<'a> {
    ids: Ids<'a>,
    edges: Vec<(u32, u32)>,
    stale: bool,
    cmds: IndexMap<&'a str, &'a Command>,
}

/// The checks from the base functions to the state chart, as `replay::checks` makes them.
fn checks<'a>(ck: &mut Checker, a: &'a Atlas, crates: &FxHashSet<&str>) -> Unreached<'a> {
    ck.no_code = a.no_code == Some(true);
    if !ck.skip_body_hashes {
        ck.hashes = hash_checks(a, ck.no_code);
    }
    let (mut ids, base_fns) = check_base_functions(ck, &a.base, crates);
    let (edges, stale) = check_base_edges(ck, &a.base, &mut ids);
    // the replay changes the list only when there are commits
    let base_edges = (!a.commits().is_empty()).then(|| edges.clone());
    let cmds = check_base_commands(ck, &a.base, &ids);
    let mut state = Replay {
        ids,
        edges,
        stale,
        cmds,
    };
    let shas = replay_commits(ck, a, crates, &mut state);
    let Replay { ids, edges, .. } = state;
    let base_edges = base_edges.unwrap_or(edges);
    let (unreached, ()) = beside(
        || find_unreached(a, &ids, base_edges, base_fns),
        || {
            check_tests(ck, a, &ids, &shas);
            check_couplings(ck, a, &ids);
            check_policy(ck, a);
            check_ui_start(ck, a);
            check_refs(ck, a);
            if let Some(sc) = &a.statechart {
                let tests: Vec<&str> = list(&a.tests).iter().map(|t| &*t.name).collect();
                check_statechart(ck, &Chart::of_typed(sc), &|f| ids.ever(f), &tests);
            }
        },
    );
    ck.hashes = FxHashMap::default();
    unreached
}

/// Whether each function record's hash matches its code, made at once on the machine's threads,
/// by the record's address (see `super::hash_checks`).
pub(super) fn hash_checks(a: &Atlas, no_code: bool) -> FxHashMap<usize, bool> {
    let mut records: Vec<&Function> = a.base.functions.iter().collect();
    for fx in a
        .commits()
        .iter()
        .filter_map(|c| functions_delta(c.delta.as_ref()))
    {
        records.extend(list(&fx.added));
        records.extend(list(&fx.modified));
    }
    let ok = par_map(&records, 64, |f| hash_ok(Some(&f.hash), &f.code, no_code));
    records.iter().map(|&f| addr(f)).zip(ok).collect()
}

fn functions_delta(d: Option<&Delta>) -> Option<&FunctionDelta> {
    d.and_then(|d| d.functions.as_ref())
}

fn check_fn(ck: &mut Checker, f: &Function, w: &str, crates: &FxHashSet<&str>) {
    let fid = &f.id;
    for (k, v) in [
        ("id", fid),
        ("name", &f.name),
        ("file", &f.file),
        ("crate", &f.krate),
    ] {
        if v.is_empty() {
            let message = format!("{k} 없음 ({})", or_question(fid));
            ck.err("fn_field_missing", w, id(fid), message);
        }
    }
    if numeric_text(fid) {
        let message = format!("숫자로만 된 id는 쓸 수 없음 ({fid})");
        ck.err("id_numeric", w, id(fid), message);
    }
    if !f.krate.is_empty() && !crates.contains(f.krate.as_str()) {
        let message = format!("없는 crate {} ({fid})", f.krate);
        ck.err("fn_crate_unknown", w, id(fid), message);
    }
    let ok = if ck.skip_body_hashes {
        is_hex16(&f.hash)
    } else {
        match ck.hashes.get(&addr(f)) {
            Some(&ok) => ok,
            None => hash_ok(Some(&f.hash), &f.code, ck.no_code),
        }
    };
    if !ok {
        let message = format!("hash가 code와 맞지 않음 ({fid})");
        ck.err("fn_hash_mismatch", w, id(fid), message);
    }
    if blank(&f.symbol) {
        let message =
            format!("symbol 없음 ({fid}). 커밋 사이 diff는 symbol이 안정적이라는 전제로 동작함");
        ck.warn("fn_symbol_missing", w, id(fid), message);
    }
    if blank(&f.summary) {
        let message = format!("summary 없음 ({fid})");
        ck.warn("fn_summary_missing", w, id(fid), message);
    }
}

/// `from_ok` and `to_ok`: whether each end of the edge is a function now. Its kind and `conf`
/// are right by type.
fn check_edge(ck: &mut Checker, (from, to): (&str, &str), (from_ok, to_ok): (bool, bool), w: &str) {
    if !from_ok {
        let message = format!("엣지 출발 함수 없음 {from} → {to}");
        ck.err("edge_from_unknown", w, id(&format!("{from}>{to}")), message);
    }
    if !to_ok {
        let message = format!("엣지 도착 함수 없음 {from} → {to}");
        ck.err("edge_to_unknown", w, id(&format!("{from}>{to}")), message);
    }
}

fn check_cmd(ck: &mut Checker, c: &Command, ids: &Ids<'_>, w: &str) {
    let cid = &c.id;
    let fields = [
        ("id", cid),
        ("group", &c.group),
        ("verb", &c.verb),
        ("label", &c.label),
        ("root", &c.root),
    ];
    for (k, v) in fields {
        if v.is_empty() {
            let message = format!("커맨드 {k} 없음 ({})", or_question(cid));
            ck.err("cmd_field_missing", w, id(cid), message);
        }
    }
    if numeric_text(cid) {
        let message = format!("숫자로만 된 id는 쓸 수 없음 ({cid})");
        ck.err("id_numeric", w, id(cid), message);
    }
    if !c.root.is_empty() && !ids.has(&c.root) {
        let message = format!("커맨드 {cid}의 핸들러 {} 없음", c.root);
        ck.err("cmd_root_unknown", w, id(cid), message);
    }
    if blank(&c.reg) {
        let message = format!("커맨드 {cid}의 등록 위치(reg) 없음");
        ck.warn("cmd_reg_missing", w, id(cid), message);
    }
}

/// The base functions. Returns their ids and the key of each function, in order.
fn check_base_functions<'a>(
    ck: &mut Checker,
    base: &'a Base,
    crates: &FxHashSet<&str>,
) -> (Ids<'a>, Vec<u32>) {
    let mut ids = Ids::default();
    let mut base_fns: Vec<u32> = Vec::with_capacity(base.functions.len());
    for f in &base.functions {
        let k = ids.key(&f.id);
        if ids.live(k) {
            let message = format!("함수 id 중복 {}", f.id);
            ck.err("fn_duplicate", "base", id(&f.id), message);
        }
        ids.add(k);
        base_fns.push(k);
        check_fn(ck, f, "base", crates);
    }
    (ids, base_fns)
}

/// The base edges as (from, to) keys, and whether some edge names a function that is not live.
fn check_base_edges<'a>(
    ck: &mut Checker,
    base: &'a Base,
    ids: &mut Ids<'a>,
) -> (Vec<(u32, u32)>, bool) {
    let mut edges: Vec<(u32, u32)> = Vec::with_capacity(base.edges.len());
    let mut stale = false;
    for e in &base.edges {
        let (kf, kt) = (ids.key(&e.from), ids.key(&e.to));
        let ok = (ids.live(kf), ids.live(kt));
        check_edge(ck, (&e.from, &e.to), ok, "base");
        stale |= !(ok.0 && ok.1);
        edges.push((kf, kt));
    }
    (edges, stale)
}

fn check_base_commands<'a>(
    ck: &mut Checker,
    base: &'a Base,
    ids: &Ids<'_>,
) -> IndexMap<&'a str, &'a Command> {
    let mut cmds = IndexMap::new();
    for c in &base.commands {
        if cmds.contains_key(c.id.as_str()) {
            let message = format!("커맨드 id 중복 {}", c.id);
            ck.err("cmd_duplicate", "base", id(&c.id), message);
        }
        cmds.insert(c.id.as_str(), c);
        check_cmd(ck, c, ids, "base");
    }
    if cmds.is_empty() {
        no_commands(ck);
    }
    cmds
}

/// Replays the commits in order, checking each delta against the state so far. Returns the set
/// of commit shas.
fn replay_commits<'a>(
    ck: &mut Checker,
    a: &'a Atlas,
    crates: &FxHashSet<&str>,
    state: &mut Replay<'a>,
) -> FxHashSet<&'a str> {
    let mut shas = FxHashSet::default();
    shas.insert(a.base.commit.sha.as_str());
    for c in a.commits() {
        let w = format!("commit {}", or_question(&c.sha));
        let fresh = shas.insert(c.sha.as_str());
        if c.sha.is_empty() || !fresh {
            let message = "sha 없음 또는 중복".into();
            ck.err("commit_sha_invalid", &w, id(&c.sha), message);
        }
        if blank(&c.title) {
            ck.warn("commit_title_missing", &w, id(&c.sha), "title 없음".into());
        }
        for f in list(&c.files).iter().filter(|f| f.path.is_empty()) {
            let message = "files 항목 형식 (path, add, del)".into();
            ck.err("commit_files_invalid", &w, id(&f.path), message);
        }
        let d = c.delta.as_ref();
        state.apply_functions(ck, functions_delta(d), &w, crates);
        state.apply_edges(ck, d, &w);
        state.apply_commands(ck, d.and_then(|d| d.commands.as_ref()), &w);
    }
    shas
}

impl<'a> Replay<'a> {
    fn apply_functions(
        &mut self,
        ck: &mut Checker,
        fx: Option<&'a FunctionDelta>,
        w: &str,
        crates: &FxHashSet<&str>,
    ) {
        let Some(fx) = fx else { return };
        let ids = &mut self.ids;
        for f in list(&fx.added) {
            let k = ids.key(&f.id);
            if ids.live(k) {
                let message = format!("이미 있는 함수를 added로 넣음 {}", f.id);
                ck.err("delta_fn_add_exists", w, id(&f.id), message);
            }
            ids.add(k);
            check_fn(ck, f, w, crates);
        }
        for f in list(&fx.modified) {
            if !ids.has(&f.id) {
                let message = format!("없는 함수를 modified로 넣음 {}", f.id);
                ck.err("delta_fn_mod_unknown", w, id(&f.id), message);
            }
            check_fn(ck, f, w, crates);
        }
        for fid in list(&fx.removed) {
            if !ids.has(fid) {
                let message = format!("없는 함수를 removed로 넣음 {fid}");
                ck.err("delta_fn_del_unknown", w, id(fid), message);
            }
            ids.delete(fid);
        }
    }

    fn apply_edges(&mut self, ck: &mut Checker, d: Option<&'a Delta>, w: &str) {
        let Self {
            ids, edges, stale, ..
        } = self;
        let ex = d.and_then(|d| d.edges.as_ref());
        let removed = ex.map_or(&[][..], |x| list(&x.removed));
        let pairs: Vec<Option<(u32, u32)>> = (removed.iter())
            .map(|e| Some((ids.find(&e.from)?, ids.find(&e.to)?)))
            .collect();
        let fns_removed = functions_delta(d).is_some_and(|fx| !list(&fx.removed).is_empty());
        let took = drop_edges(edges, stale, fns_removed, |k| ids.live(k), &pairs);
        for (e, took) in removed.iter().zip(took) {
            if !took {
                let (from, to) = (&e.from, &e.to);
                let (eid, message) = (
                    format!("{from}>{to}"),
                    format!("없는 엣지를 removed로 넣음 {from} → {to}"),
                );
                ck.err("delta_edge_del_unknown", w, id(&eid), message);
            }
        }
        for e in ex.map_or(&[][..], |x| list(&x.added)) {
            let (kf, kt) = (ids.key(&e.from), ids.key(&e.to));
            let ok = (ids.live(kf), ids.live(kt));
            check_edge(ck, (&e.from, &e.to), ok, w);
            *stale |= !(ok.0 && ok.1);
            edges.push((kf, kt));
        }
    }

    fn apply_commands(&mut self, ck: &mut Checker, cx: Option<&'a CommandDelta>, w: &str) {
        let Self { ids, cmds, .. } = self;
        for cid in cx.map_or(&[][..], |x| list(&x.removed)) {
            if cmds.shift_remove(cid.as_str()).is_none() {
                let message = format!("없는 커맨드를 removed로 넣음 {cid}");
                ck.err("delta_cmd_del_unknown", w, id(cid), message);
            }
        }
        for cm in cx.map_or(&[][..], |x| list(&x.added)) {
            if cmds.contains_key(cm.id.as_str()) {
                let message = format!("이미 있는 커맨드를 added로 넣음 {}", cm.id);
                ck.err("delta_cmd_add_exists", w, id(&cm.id), message);
            }
            cmds.insert(cm.id.as_str(), cm);
            check_cmd(ck, cm, ids, w);
        }
        for cm in cmds.values() {
            let root = &cm.root;
            if !root.is_empty() && ids.ever(root) && !ids.has(root) {
                let message = format!("커맨드 {}의 핸들러 {root}가 사라짐", cm.id);
                ck.err("cmd_root_vanished", w, id(&cm.id), message);
            }
        }
    }
}

/// The base functions no command reaches.
fn find_unreached<'a>(
    a: &'a Atlas,
    ids: &Ids<'a>,
    arcs: Vec<(u32, u32)>,
    fn_nodes: Vec<u32>,
) -> Unreached<'a> {
    let (functions, edges) = (&a.base.functions, &a.base.edges);
    let step: Step<'a, '_> = &|i, cur, to, queue: &mut Queue<'a>| match &edges[i].ctx {
        Some(rules) => {
            let pairs = rules.iter().map(|r| (r.from.as_deref(), r.to.as_deref()));
            visit_edge_contexts(pairs, cur, |next| queue.push((to, next)));
        }
        None => queue.push((to, None)),
    };
    let graph = Graph {
        nodes: ids.fns.len(),
        arcs,
        fn_nodes,
        roots: (a.base.commands.iter())
            .filter_map(|c| ids.find(&c.root))
            .collect(),
        step: edges.iter().any(|e| e.ctx.is_some()).then_some(step),
    };
    sort_unreached(
        &graph,
        |i| functions[i].lib_trait.as_deref().filter(|t| !t.is_empty()),
        |i| functions[i].id.clone(),
    )
}

/// Checks one test record (`tests`, `base.tests`, or `commits[].delta.tests.{added,modified}`).
fn check_test_record(
    ck: &mut Checker,
    t: &Test,
    w: &str,
    (ids, shas): (&Ids<'_>, &FxHashSet<&str>),
    warn_empty: bool,
) {
    let name = &t.name;
    if name.is_empty() {
        let message = "테스트 이름 없음".into();
        ck.err("test_name_missing", w, Value::Null, message);
    }
    if let Some(since) = t.since.as_deref().filter(|s| !s.is_empty())
        && !shas.contains(since)
    {
        let message = format!("테스트 {name}: 없는 커밋 {since}");
        ck.err("test_since_unknown", w, id(name), message);
    }
    let entry = list(&t.entry);
    for f in entry.iter().filter(|f| !ids.ever(f)) {
        let message = format!("테스트 {name}: 없는 함수 {f}");
        ck.err("test_entry_unknown", w, id(name), message);
    }
    if warn_empty
        && entry.is_empty()
        && list(&t.deps).is_empty()
        && list(&t.input_files).is_empty()
        && list(&t.unresolved).is_empty()
    {
        let message = format!("테스트 {name}: entry가 비어 있어 선택될 수 없음");
        ck.warn("test_entry_empty", w, id(name), message);
    }
}

fn check_tests(ck: &mut Checker, a: &Atlas, ids: &Ids<'_>, shas: &FxHashSet<&str>) {
    for t in list(&a.tests) {
        check_test_record(ck, t, "tests", (ids, shas), true);
    }
    for t in list(&a.base.tests) {
        check_test_record(ck, t, "base", (ids, shas), false);
    }
    for c in a.commits() {
        let Some(tx) = c.delta.as_ref().and_then(|d| d.tests.as_ref()) else {
            continue;
        };
        let w = format!("commit {}", or_question(&c.sha));
        for t in list(&tx.added).iter().chain(list(&tx.modified)) {
            check_test_record(ck, t, &w, (ids, shas), false);
        }
    }
}

fn check_couplings(ck: &mut Checker, a: &Atlas, ids: &Ids<'_>) {
    for g in list(&a.couplings) {
        for f in g.functions.iter().filter(|f| !ids.ever(f)) {
            let message = format!("데이터 결합 {}: 없는 함수 {f}", g.id);
            ck.err("coupling_fn_unknown", "couplings", id(&g.id), message);
        }
    }
}

fn check_policy(ck: &mut Checker, a: &Atlas) {
    let paths = a.policy.iter().flat_map(|p| &p.full_run_paths);
    for s in paths.filter(|s| !policy_regex_ok(s)) {
        let message = format!("policy.fullRunPaths 정규식 오류 또는 허용 범위 밖: {s}");
        ck.err("policy_regex_invalid", "policy", id(s), message);
    }
}

fn check_ui_start(ck: &mut Checker, a: &Atlas) {
    let Some(st) = a.ui.as_ref().and_then(|u| u.start.as_ref()) else {
        return;
    };
    let base = &a.base;
    if let Some(cmd) = st.command.as_deref().filter(|s| !s.is_empty())
        && !base.commands.iter().any(|c| c.id == cmd)
    {
        let message = format!("ui.start.command가 base에 없음: {cmd}");
        ck.err("ui_start_cmd_unknown", "ui", id(cmd), message);
    }
    if let Some(func) = st.function.as_deref().filter(|s| !s.is_empty())
        && !base.functions.iter().any(|f| f.id == func)
    {
        let message = format!("ui.start.function이 base에 없음: {func}");
        ck.err("ui_start_fn_unknown", "ui", id(func), message);
    }
}

fn check_refs(ck: &mut Checker, a: &Atlas) {
    let Some(refs) = &a.refs else { return };
    let n = refs.symbols.len() as u64;
    if (refs.by_fn.values().flatten()).all(|u| u64::from(u.sym) < n) {
        return;
    }
    for (fn_id, uses) in js_entries(&refs.by_fn) {
        for ix in uses.iter().map(|u| u64::from(u.sym)).filter(|&ix| ix >= n) {
            let message = format!("refs.byFn.{fn_id}: 범위 밖 sym 인덱스 {ix} (symbols {n}개)");
            ck.err("ref_sym_unknown", "refs", id(fn_id), message);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{validate_atlas, validate_atlas_skip_body_hashes};
    use crate::hash::body_hash;
    use crate::schema::Atlas;
    use serde_json::json;

    #[test]
    fn skipping_the_body_hashes_leaves_every_other_check() {
        let with = |hash: &str| -> Atlas {
            serde_json::from_value(json!({
                "schema": crate::SCHEMA, "repo": {"name": "t"}, "crates": [],
                "refs": {"symbols": [], "byFn": {"b": [{"sym": 3, "access": 9}], "7": [{"sym": 1}]}},
                "base": {
                    "commit": {"sha": "s"},
                    "functions": [{"id": "f", "crate": "c", "name": "f", "file": "a.c", "line": 1,
                                   "code": "void f() {}", "hash": hash}],
                    "edges": [{"from": "f", "to": "gone", "kind": "call"}],
                    "commands": [],
                },
            }))
            .expect("typed records")
        };
        let right = with(&body_hash("void f() {}"));
        let report = validate_atlas(&right);
        assert!(report.errors.len() > 4, "{:?}", report.errors);
        assert_eq!(validate_atlas_skip_body_hashes(&right), report);

        // a wrong hash is what is not looked for; one that is no hash still is
        let mismatch = |a: &Atlas, check: fn(&Atlas) -> super::Report| {
            (check(a).errors.iter()).any(|e| e.code == "fn_hash_mismatch")
        };
        let wrong = with("0123456789abcdef");
        assert!(mismatch(&wrong, validate_atlas));
        assert!(!mismatch(&wrong, validate_atlas_skip_body_hashes));
        assert!(mismatch(&with(""), validate_atlas_skip_body_hashes));
    }
}
