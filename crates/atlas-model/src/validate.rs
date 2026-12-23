//! Checks raw atlas JSON before it goes into the viewer. Ported line by line from the Node
//! validator (scripts/validate.mjs, retired after the parity check; see git history): the same
//! input gives the same codes, in the same order, with the same
//! messages. It works on `serde_json::Value` rather than typed records so it can report fields that
//! are missing or have the wrong type. fixtures/validate/cases.json holds one case per code.

mod chart;
mod fields;
mod file;
mod refs;
mod replay;
mod typed;
#[cfg(test)]
mod typed_tests;
mod unreached;
mod walk;

pub use file::read_validated;
pub use typed::{validate_atlas, validate_atlas_skip_body_hashes};

use crate::fx::FxHashMap;
use crate::hash::body_hash;
use crate::js::{JsSet, StrictKeys, array, id_of, non_empty_str, string, truthy};
use crate::{LANGS, SCHEMA};
use serde::Serialize;
use serde_json::{Map, Value};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Issue {
    pub code: &'static str,
    #[serde(rename = "where")]
    pub location: String,
    pub id: Value,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Report {
    pub errors: Vec<Issue>,
    pub warnings: Vec<Issue>,
    /// Facts worth a line that need no fixing (`fn_library_called`). Left out of the JSON when
    /// empty, so data without them reports as before.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub infos: Vec<Issue>,
    /// Record counts in the base snapshot; empty when the base commit is missing.
    pub stats: Map<String, Value>,
}

impl Report {
    pub fn ok(&self) -> bool {
        self.errors.is_empty()
    }
}

fn get<'a>(v: &'a Value, k: &str) -> Option<&'a Value> {
    v.get(k)
}

/// `v || []` followed by `for...of`: only arrays are iterated.
fn items<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    array(get(v, k))
}

#[derive(Default)]
struct Checker {
    errors: Vec<Issue>,
    warnings: Vec<Issue>,
    infos: Vec<Issue>,
    /// whether a function record's `hash` matches its `code`, made beforehand on the machine's
    /// threads ([`hash_checks`]); by the record's address. A record not in it is hashed when
    /// checked.
    hashes: FxHashMap<usize, bool>,
    /// true when the caller has just made each `hash` from its `code`
    /// ([`validate_atlas_skip_body_hashes`]): only its form is checked.
    skip_body_hashes: bool,
    /// true when root `noCode: true` allows empty `code` with a valid 16-hex `hash` (B8).
    no_code: bool,
    /// true when `repo.library: true` downgrades `cmd_none` from ERROR to WARN.
    library: bool,
}

impl Checker {
    fn err(&mut self, code: &'static str, location: &str, id: Value, message: String) {
        self.errors.push(Issue {
            code,
            location: location.into(),
            id,
            message,
        });
    }
    fn warn(&mut self, code: &'static str, location: &str, id: Value, message: String) {
        self.warnings.push(Issue {
            code,
            location: location.into(),
            id,
            message,
        });
    }
    fn info(&mut self, code: &'static str, location: &str, id: Value, message: String) {
        self.infos.push(Issue {
            code,
            location: location.into(),
            id,
            message,
        });
    }
}

fn addr<T>(v: &T) -> usize {
    std::ptr::from_ref(v) as usize
}

fn is_hex16(s: &str) -> bool {
    s.len() == 16 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Whether function record `f`'s `hash` is the body hash of its `code` (or a valid 16-hex hash
/// when `noCode: true` stripped `code` to `""`).
fn hash_matches(f: &Value, code: &str, no_code: bool) -> bool {
    hash_ok(get(f, "hash").and_then(Value::as_str), code, no_code)
}

/// [`hash_matches`] of a record whose `hash` is `hash`.
fn hash_ok(hash: Option<&str>, code: &str, no_code: bool) -> bool {
    if no_code && code.is_empty() {
        return hash.is_some_and(is_hex16);
    }
    hash == Some(body_hash(code).as_str())
}

/// The threads to use: one where the platform has none to give (WebAssembly).
fn threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

/// `f` of each item, in order, on the machine's threads: they take chunks of `chunk` items as
/// they become free.
fn par_map<T: Sync, R: Send>(items: &[T], chunk: usize, f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let chunks: Vec<&[T]> = items.chunks(chunk.max(1)).collect();
    let n = threads().min(chunks.len());
    if n <= 1 {
        return items.iter().map(f).collect();
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut done: Vec<(usize, Vec<R>)> = std::thread::scope(|s| {
        let workers: Vec<_> = (0..n)
            .map(|_| {
                s.spawn(|| {
                    let mut mine = Vec::new();
                    loop {
                        let k = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(c) = chunks.get(k) else { break mine };
                        mine.push((k, c.iter().map(&f).collect()));
                    }
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().expect("a validate thread"))
            .collect()
    });
    done.sort_unstable_by_key(|(k, _)| *k);
    done.into_iter().flat_map(|(_, r)| r).collect()
}

/// `a` on another thread while `b` runs on this one; one after the other without threads.
fn beside<A: Send, B>(a: impl FnOnce() -> A + Send, b: impl FnOnce() -> B) -> (A, B) {
    if threads() <= 1 {
        let b = b();
        return (a(), b);
    }
    std::thread::scope(|s| {
        let a = s.spawn(a);
        let b = b();
        (a.join().expect("a validate thread"), b)
    })
}

/// Whether each function record's hash matches its code, for the base functions and the commits'
/// added and modified ones: the body hash is most of [`Checker::check_fn`]'s time on large data,
/// and each record's is its own, so they are made at once on the machine's threads.
fn hash_checks(d: &Value, base: &Value, no_code: bool) -> FxHashMap<usize, bool> {
    let mut records: Vec<&Value> = items(base, "functions").iter().collect();
    for c in items(d, "commits") {
        for list in ["added", "modified"] {
            let fx = get(c, "delta").and_then(|x| x.get("functions"));
            records.extend(array(fx.and_then(|x| x.get(list))));
        }
    }
    let ok = par_map(&records, 64, |f| match get(f, "code") {
        Some(Value::String(code)) => hash_matches(f, code, no_code),
        _ => true,
    });
    records.iter().map(|&f| addr(f)).zip(ok).collect()
}

/// Function ids by their `===` key: which are in the snapshot now (`fns`) and which were in any
/// snapshot so far (`ever`). For JSON values a JS `Set` (SameValueZero) and `===` agree, since
/// there is no NaN; an object or array id gets a key nothing else finds, as a `Set` never finds a
/// fresh object.
#[derive(Default)]
struct Ids<'a> {
    keys: StrictKeys<'a>,
    fns: Vec<bool>,
    ever: Vec<bool>,
}

impl<'a> Ids<'a> {
    fn key(&mut self, v: Option<&'a Value>) -> u32 {
        let k = self.keys.key(v);
        let n = self.keys.values().len();
        self.fns.resize(n, false);
        self.ever.resize(n, false);
        k
    }
    /// Whether the function with key `k` is in the snapshot now
    fn live(&self, k: u32) -> bool {
        self.fns[k as usize]
    }
    fn add(&mut self, k: u32) {
        self.fns[k as usize] = true;
        self.ever[k as usize] = true;
    }
    /// `fns.has(v)`
    fn has(&self, v: Option<&Value>) -> bool {
        self.keys.find(v).is_some_and(|k| self.live(k))
    }
    /// `ever.has(v)`
    fn ever(&self, v: Option<&Value>) -> bool {
        self.keys.find(v).is_some_and(|k| self.ever[k as usize])
    }
    /// `fns.delete(v)`
    fn delete(&mut self, v: Option<&Value>) {
        if let Some(k) = self.keys.find(v) {
            self.fns[k as usize] = false;
        }
    }
}

/// Starts a report from the checker's findings.
fn finish(ck: Checker, stats: Map<String, Value>) -> Report {
    Report {
        errors: ck.errors,
        warnings: ck.warnings,
        infos: ck.infos,
        stats,
    }
}

/// The root fields: `schema`, `repo.name` and `repo.lang`.
fn check_root_fields(ck: &mut Checker, d: &Value) {
    let schema = get(d, "schema");
    if schema.and_then(Value::as_str) != Some(SCHEMA) {
        ck.err(
            "schema_mismatch",
            "root",
            Value::Null,
            format!("schema가 {SCHEMA}가 아님: {}", string(schema)),
        );
    }
    let repo = get(d, "repo");
    if !truthy(repo) || non_empty_str(repo.and_then(|r| get(r, "name"))).is_none() {
        ck.err(
            "repo_name_missing",
            "root",
            Value::Null,
            "repo.name 없음".into(),
        );
    }
    // a string the screens do not know (a wrong type is field_type_invalid)
    if let Some(Value::String(lang)) = repo.and_then(|r| get(r, "lang"))
        && !LANGS.contains(&lang.as_str())
    {
        ck.err(
            "repo_lang_invalid",
            "root",
            Value::String(lang.clone()),
            format!("repo.lang이 {}가 아님: {lang}", LANGS.join(", ")),
        );
    }
    ck.library = repo
        .and_then(|r| get(r, "library"))
        .and_then(Value::as_bool)
        == Some(true);
}

/// The `crates` list: duplicate and nameless crates. Returns the set of crate ids.
fn check_crates(ck: &mut Checker, d: &Value) -> JsSet {
    let mut crates = JsSet::default();
    for c in items(d, "crates") {
        let cid = get(c, "id");
        if crates.has(cid) {
            ck.err(
                "crate_duplicate",
                "root",
                id_of(cid),
                format!("crate id 중복: {}", string(cid)),
            );
        }
        crates.add(cid);
        if non_empty_str(get(c, "name")).is_none() {
            ck.err(
                "crate_name_missing",
                "root",
                id_of(cid),
                format!("crate 이름 없음: {}", string(cid)),
            );
        }
    }
    crates
}

/// Finds `base` and its commit sha. Reports `base_commit_missing` and gives `None` without them.
fn base_commit<'a>(ck: &mut Checker, d: &'a Value) -> Option<(&'a Value, &'a str)> {
    let base = get(d, "base").filter(|b| truthy(Some(b)));
    let commit = base
        .and_then(|b| get(b, "commit"))
        .filter(|c| truthy(Some(c)));
    let (Some(base), Some(base_sha)) = (base, commit.and_then(|c| non_empty_str(get(c, "sha"))))
    else {
        ck.err(
            "base_commit_missing",
            "base",
            Value::Null,
            "base.commit.sha 없음".into(),
        );
        return None;
    };
    Some((base, base_sha))
}

/// Record counts in the base snapshot.
fn base_stats(d: &Value, base: &Value) -> Map<String, Value> {
    let count = |v: &Value, k: &str| items(v, k).len();
    stats([
        count(base, "functions"),
        count(base, "edges"),
        count(base, "commands"),
        count(d, "commits"),
        count(d, "tests"),
        count(d, "couplings"),
    ])
}

/// The stats of a report: the base functions, edges and commands, then the commits, tests and
/// couplings.
fn stats(counts: [usize; 6]) -> Map<String, Value> {
    let names = [
        "functions",
        "edges",
        "commands",
        "commits",
        "tests",
        "couplings",
    ];
    (names.into_iter().zip(counts))
        .map(|(k, n)| (k.to_string(), Value::from(n)))
        .collect()
}

/// Checks one atlas document. Never panics on malformed input.
pub fn validate(d: &Value) -> Report {
    let mut ck = Checker::default();

    check_root_fields(&mut ck, d);
    let crates = check_crates(&mut ck, d);
    let Some((base, base_sha)) = base_commit(&mut ck, d) else {
        return finish(ck, Map::new());
    };

    // the field walk reads the document alone: it runs beside the other checks, and its issues
    // go where it stands in the order (after the state chart's, before the unreached functions')
    let (walked, unreached) = beside(
        || walk::walk_fields(d),
        || replay::checks(&mut ck, d, base, base_sha, &crates),
    );
    ck.errors.extend(walked.errors);
    ck.warnings.extend(walked.warnings);
    ck.infos.extend(walked.infos);
    unreached::report_unreached(&mut ck, unreached);

    finish(ck, base_stats(d, base))
}
