//! Checks raw atlas JSON before it goes into the viewer. A line-by-line port of
//! scripts/validate.mjs: the same input gives the same codes, in the same order, with the same
//! messages. It works on `serde_json::Value` rather than typed records so it can report fields that
//! are missing or have the wrong type. fixtures/validate/cases.json holds one case per code.

use crate::hash::body_hash;
use crate::js::{
    array, id_of, is_integer, join_item, non_empty_str, object_keys, or_question, set_key, string,
    truthy,
};
use crate::{EDGE_KINDS, SCHEMA};
use indexmap::{IndexMap, IndexSet};
use regex::Regex;
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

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
    /// Record counts in the base snapshot; empty when the base commit is missing.
    pub stats: Map<String, Value>,
}

impl Report {
    pub fn ok(&self) -> bool {
        self.errors.is_empty()
    }
}

/// Policy regexes must stay inside what JS and Rust read alike: no lookaround, backreferences or
/// inline flags. Same pattern as REGEX_UNSUPPORTED in validate.mjs.
static REGEX_UNSUPPORTED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\(\?[=!<]|\\[1-9]|\\k<|\(\?[a-z]").expect("static pattern"));
static NUMERIC_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(0|[1-9][0-9]*)$").expect("static pattern"));

/// Every field the schema knows, per record kind. Same table as FIELDS in validate.mjs.
fn fields(kind: &str) -> &'static [&'static str] {
    match kind {
        "root" => &[
            "schema",
            "repo",
            "crates",
            "base",
            "commits",
            "tests",
            "couplings",
            "policy",
            "ui",
        ],
        "repo" => &["name", "badge", "example", "version"],
        "crate" => &["id", "name"],
        "base" => &["commit", "functions", "edges", "commands"],
        "baseCommit" => &["sha", "title", "pr", "mergedAt"],
        "function" => &[
            "id", "symbol", "crate", "name", "file", "line", "summary", "keywords", "code", "hash",
            "hub", "note",
        ],
        "hub" => &["callers"],
        "edge" => &["from", "to", "kind", "cond", "via", "conf"],
        "command" => &["id", "group", "verb", "label", "root", "desc", "reg"],
        "commit" => &["sha", "title", "pr", "mergedAt", "files", "delta"],
        "file" => &["path", "add", "del"],
        "delta" => &["functions", "edges", "commands"],
        "deltaFunctions" => &["added", "modified", "removed"],
        "deltaEdges" => &["added", "removed"],
        "edgeRef" => &["from", "to"],
        "deltaCommands" => &["added", "removed"],
        "test" => &["name", "crate", "kind", "entry", "since"],
        "coupling" => &["id", "label", "functions", "note"],
        "policy" => &["fullRunPaths", "fullRunLabel"],
        "ui" => &["start", "samples", "searchPlaceholder", "catalogNote"],
        "uiStart" => &["command", "function"],
        _ => unreachable!("unknown record kind {kind}"),
    }
}

/// A JS `Set` of values.
#[derive(Default)]
struct JsSet(HashSet<String>);
impl JsSet {
    fn has(&self, v: Option<&Value>) -> bool {
        set_key(v).is_some_and(|k| self.0.contains(&k))
    }
    fn add(&mut self, v: Option<&Value>) {
        if let Some(k) = set_key(v) {
            self.0.insert(k);
        }
    }
    fn delete(&mut self, v: Option<&Value>) -> bool {
        set_key(v).is_some_and(|k| self.0.remove(&k))
    }
}

fn get<'a>(v: &'a Value, k: &str) -> Option<&'a Value> {
    v.get(k)
}

/// `v || []` followed by `for...of`: only arrays are iterated.
fn items<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    array(get(v, k))
}

struct Checker {
    errors: Vec<Issue>,
    warnings: Vec<Issue>,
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

    fn check_fn(&mut self, f: &Value, w: &str, crates: &JsSet) {
        let fid = get(f, "id");
        for k in ["id", "name", "file", "crate"] {
            if non_empty_str(get(f, k)).is_none() {
                self.err(
                    "fn_field_missing",
                    w,
                    id_of(fid),
                    format!("{k} 없음 ({})", or_question(fid)),
                );
            }
        }
        if numeric_id(fid) {
            self.err(
                "id_numeric",
                w,
                id_of(fid),
                format!("숫자로만 된 id는 쓸 수 없음 ({})", string(fid)),
            );
        }
        if !is_integer(get(f, "line")) {
            self.err(
                "fn_line_not_int",
                w,
                id_of(fid),
                format!("line이 정수가 아님 ({})", string(fid)),
            );
        }
        if let Some(c) = non_empty_str(get(f, "crate"))
            && !crates.has(get(f, "crate"))
        {
            self.err(
                "fn_crate_unknown",
                w,
                id_of(fid),
                format!("없는 crate {c} ({})", string(fid)),
            );
        }
        match get(f, "code") {
            Some(Value::String(code)) => {
                if get(f, "hash").and_then(Value::as_str) != Some(body_hash(code).as_str()) {
                    self.err(
                        "fn_hash_mismatch",
                        w,
                        id_of(fid),
                        format!("hash가 code와 맞지 않음 ({})", string(fid)),
                    );
                }
            }
            _ => self.err(
                "fn_code_missing",
                w,
                id_of(fid),
                format!("code 없음 ({})", string(fid)),
            ),
        }
        if non_empty_str(get(f, "symbol")).is_none() {
            self.warn(
                "fn_symbol_missing",
                w,
                id_of(fid),
                format!(
                    "symbol 없음 ({}). 커밋 사이 diff는 symbol이 안정적이라는 전제로 동작함",
                    string(fid)
                ),
            );
        }
        if non_empty_str(get(f, "summary")).is_none() {
            self.warn(
                "fn_summary_missing",
                w,
                id_of(fid),
                format!("summary 없음 ({})", string(fid)),
            );
        }
    }

    fn check_edge(&mut self, e: &Value, fns: &JsSet, w: &str) {
        let (from, to) = (string(get(e, "from")), string(get(e, "to")));
        let id = Value::String(format!("{from}>{to}"));
        if !fns.has(get(e, "from")) {
            self.err(
                "edge_from_unknown",
                w,
                id.clone(),
                format!("엣지 출발 함수 없음 {from} → {to}"),
            );
        }
        if !fns.has(get(e, "to")) {
            self.err(
                "edge_to_unknown",
                w,
                id.clone(),
                format!("엣지 도착 함수 없음 {from} → {to}"),
            );
        }
        let kind = get(e, "kind");
        if !kind
            .and_then(Value::as_str)
            .is_some_and(|k| EDGE_KINDS.contains(&k))
        {
            self.err(
                "edge_kind_invalid",
                w,
                id.clone(),
                format!(
                    "엣지 종류 {} (허용: {})",
                    string(kind),
                    EDGE_KINDS.join(", ")
                ),
            );
        }
        if let Some(conf) = get(e, "conf")
            && conf.as_str() != Some("inferred")
        {
            self.err(
                "edge_conf_invalid",
                w,
                id,
                format!("conf는 inferred만 허용 ({from} → {to})"),
            );
        }
    }

    fn check_cmd(&mut self, c: &Value, fns: &JsSet, w: &str) {
        let cid = get(c, "id");
        for k in ["id", "group", "verb", "label", "root"] {
            if non_empty_str(get(c, k)).is_none() {
                self.err(
                    "cmd_field_missing",
                    w,
                    id_of(cid),
                    format!("커맨드 {k} 없음 ({})", or_question(cid)),
                );
            }
        }
        if numeric_id(cid) {
            self.err(
                "id_numeric",
                w,
                id_of(cid),
                format!("숫자로만 된 id는 쓸 수 없음 ({})", string(cid)),
            );
        }
        if let Some(root) = non_empty_str(get(c, "root"))
            && !fns.has(get(c, "root"))
        {
            self.err(
                "cmd_root_unknown",
                w,
                id_of(cid),
                format!("커맨드 {}의 핸들러 {root} 없음", string(cid)),
            );
        }
        if non_empty_str(get(c, "reg")).is_none() {
            self.warn(
                "cmd_reg_missing",
                w,
                id_of(cid),
                format!("커맨드 {}의 등록 위치(reg) 없음", string(cid)),
            );
        }
    }

    fn known(&mut self, o: Option<&Value>, kind: &str, path: &str, w: &str) {
        let Some(Value::Object(m)) = o else { return };
        let allowed = fields(kind);
        for k in object_keys(m) {
            if !allowed.contains(&k) {
                let p = if path.is_empty() {
                    k.to_string()
                } else {
                    format!("{path}.{k}")
                };
                self.err(
                    "field_unknown",
                    w,
                    Value::String(p.clone()),
                    format!("모르는 필드 {p}"),
                );
            }
        }
    }

    fn known_fn(&mut self, f: &Value, path: &str, w: &str) {
        self.known(Some(f), "function", path, w);
        if f.is_object() {
            self.known(get(f, "hub"), "hub", &format!("{path}.hub"), w);
        }
    }

    fn unknown_fields(&mut self, d: &Value, base: &Value) {
        self.known(Some(d), "root", "", "root");
        self.known(get(d, "repo"), "repo", "repo", "root");
        for (i, c) in items(d, "crates").iter().enumerate() {
            self.known(Some(c), "crate", &format!("crates[{i}]"), "root");
        }
        self.known(Some(base), "base", "base", "base");
        self.known(get(base, "commit"), "baseCommit", "base.commit", "base");
        for (i, f) in items(base, "functions").iter().enumerate() {
            self.known_fn(f, &format!("base.functions[{i}]"), "base");
        }
        for (i, e) in items(base, "edges").iter().enumerate() {
            self.known(Some(e), "edge", &format!("base.edges[{i}]"), "base");
        }
        for (i, c) in items(base, "commands").iter().enumerate() {
            self.known(Some(c), "command", &format!("base.commands[{i}]"), "base");
        }
        for (i, c) in items(d, "commits").iter().enumerate() {
            let p = format!("commits[{i}]");
            let sha = if c.is_object() && truthy(get(c, "sha")) {
                string(get(c, "sha"))
            } else {
                "?".into()
            };
            let w = format!("commit {sha}");
            self.known(Some(c), "commit", &p, &w);
            if !c.is_object() {
                continue;
            }
            for (j, f) in items(c, "files").iter().enumerate() {
                self.known(Some(f), "file", &format!("{p}.files[{j}]"), &w);
            }
            let Some(dl) = get(c, "delta") else { continue };
            self.known(Some(dl), "delta", &format!("{p}.delta"), &w);
            if !dl.is_object() {
                continue;
            }
            if let Some(fx) = get(dl, "functions") {
                self.known(
                    Some(fx),
                    "deltaFunctions",
                    &format!("{p}.delta.functions"),
                    &w,
                );
                if fx.is_object() {
                    for k in ["added", "modified"] {
                        for (j, f) in items(fx, k).iter().enumerate() {
                            self.known_fn(f, &format!("{p}.delta.functions.{k}[{j}]"), &w);
                        }
                    }
                }
            }
            if let Some(ex) = get(dl, "edges") {
                self.known(Some(ex), "deltaEdges", &format!("{p}.delta.edges"), &w);
                if ex.is_object() {
                    for (j, e) in items(ex, "added").iter().enumerate() {
                        self.known(Some(e), "edge", &format!("{p}.delta.edges.added[{j}]"), &w);
                    }
                    for (j, e) in items(ex, "removed").iter().enumerate() {
                        self.known(
                            Some(e),
                            "edgeRef",
                            &format!("{p}.delta.edges.removed[{j}]"),
                            &w,
                        );
                    }
                }
            }
            if let Some(cx) = get(dl, "commands") {
                self.known(
                    Some(cx),
                    "deltaCommands",
                    &format!("{p}.delta.commands"),
                    &w,
                );
                if cx.is_object() {
                    for (j, cm) in items(cx, "added").iter().enumerate() {
                        self.known(
                            Some(cm),
                            "command",
                            &format!("{p}.delta.commands.added[{j}]"),
                            &w,
                        );
                    }
                }
            }
        }
        for (i, t) in items(d, "tests").iter().enumerate() {
            self.known(Some(t), "test", &format!("tests[{i}]"), "tests");
        }
        for (i, g) in items(d, "couplings").iter().enumerate() {
            self.known(Some(g), "coupling", &format!("couplings[{i}]"), "couplings");
        }
        self.known(get(d, "policy"), "policy", "policy", "policy");
        self.known(get(d, "ui"), "ui", "ui", "ui");
        if let Some(ui) = get(d, "ui")
            && ui.is_object()
        {
            self.known(get(ui, "start"), "uiStart", "ui.start", "ui");
        }
    }
}

fn numeric_id(v: Option<&Value>) -> bool {
    v.and_then(Value::as_str)
        .is_some_and(|s| NUMERIC_ID.is_match(s))
}

fn policy_regex_ok(s: &Value) -> bool {
    match s.as_str() {
        Some(s) => !REGEX_UNSUPPORTED.is_match(s) && Regex::new(s).is_ok(),
        None => false,
    }
}

/// Checks one atlas document. Never panics on malformed input.
pub fn validate(d: &Value) -> Report {
    let mut ck = Checker {
        errors: Vec::new(),
        warnings: Vec::new(),
    };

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
        return Report {
            errors: ck.errors,
            warnings: ck.warnings,
            stats: Map::new(),
        };
    };

    let mut fns = JsSet::default();
    let mut ever = JsSet::default();
    for f in items(base, "functions") {
        let fid = get(f, "id");
        if fns.has(fid) {
            ck.err(
                "fn_duplicate",
                "base",
                id_of(fid),
                format!("함수 id 중복 {}", string(fid)),
            );
        }
        fns.add(fid);
        ever.add(fid);
        ck.check_fn(f, "base", &crates);
    }
    let mut edges: Vec<&Value> = Vec::new();
    for e in items(base, "edges") {
        ck.check_edge(e, &fns, "base");
        edges.push(e);
    }
    // JS Map: re-setting a key keeps its place, deleting and setting again moves it to the end
    let mut cmds: IndexMap<String, &Value> = IndexMap::new();
    let mut cmd_key_seq = 0usize;
    let mut cmd_key = |v: Option<&Value>| {
        set_key(v).unwrap_or_else(|| {
            cmd_key_seq += 1;
            format!("\u{0}obj{cmd_key_seq}")
        })
    };
    for c in items(base, "commands") {
        let cid = get(c, "id");
        let k = cmd_key(cid);
        if cmds.contains_key(&k) {
            ck.err(
                "cmd_duplicate",
                "base",
                id_of(cid),
                format!("커맨드 id 중복 {}", string(cid)),
            );
        }
        cmds.insert(k, c);
        ck.check_cmd(c, &fns, "base");
    }
    if cmds.is_empty() {
        ck.err(
            "cmd_none",
            "base",
            Value::Null,
            "외부 커맨드가 하나도 없음".into(),
        );
    }

    // replay commits in order, the same way the engine does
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
                || !is_integer(get(f, "add"))
                || !is_integer(get(f, "del"))
            {
                ck.err(
                    "commit_files_invalid",
                    &w,
                    id_of(get(f, "path")),
                    "files 항목 형식 (path, add, del)".into(),
                );
            }
        }
        // `c.delta || {}` and so on: get() on anything that is not an object finds nothing, like JS
        let delta = |a: &str, b: &str| {
            array(
                get(c, "delta")
                    .and_then(|x| x.get(a))
                    .and_then(|x| x.get(b)),
            )
        };
        for f in delta("functions", "added") {
            let fid = get(f, "id");
            if fns.has(fid) {
                ck.err(
                    "delta_fn_add_exists",
                    &w,
                    id_of(fid),
                    format!("이미 있는 함수를 added로 넣음 {}", string(fid)),
                );
            }
            fns.add(fid);
            ever.add(fid);
            ck.check_fn(f, &w, &crates);
        }
        for f in delta("functions", "modified") {
            let fid = get(f, "id");
            if !fns.has(fid) {
                ck.err(
                    "delta_fn_mod_unknown",
                    &w,
                    id_of(fid),
                    format!("없는 함수를 modified로 넣음 {}", string(fid)),
                );
            }
            ck.check_fn(f, &w, &crates);
        }
        for id in delta("functions", "removed") {
            if !fns.has(Some(id)) {
                ck.err(
                    "delta_fn_del_unknown",
                    &w,
                    id.clone(),
                    format!("없는 함수를 removed로 넣음 {}", string(Some(id))),
                );
            }
            fns.delete(Some(id));
        }
        edges.retain(|e| fns.has(get(e, "from")) && fns.has(get(e, "to")));
        for e in delta("edges", "removed") {
            let n = edges.len();
            let same = |a: Option<&Value>, b: Option<&Value>| {
                set_key(a).is_some() && set_key(a) == set_key(b)
            };
            edges.retain(|x| {
                !(same(get(x, "from"), get(e, "from")) && same(get(x, "to"), get(e, "to")))
            });
            if edges.len() == n {
                let (from, to) = (string(get(e, "from")), string(get(e, "to")));
                ck.err(
                    "delta_edge_del_unknown",
                    &w,
                    Value::String(format!("{from}>{to}")),
                    format!("없는 엣지를 removed로 넣음 {from} → {to}"),
                );
            }
        }
        for e in delta("edges", "added") {
            ck.check_edge(e, &fns, &w);
            edges.push(e);
        }
        for id in delta("commands", "removed") {
            if cmds.shift_remove(&cmd_key(Some(id))).is_none() {
                ck.err(
                    "delta_cmd_del_unknown",
                    &w,
                    id.clone(),
                    format!("없는 커맨드를 removed로 넣음 {}", string(Some(id))),
                );
            }
        }
        for cm in delta("commands", "added") {
            let cid = get(cm, "id");
            let k = cmd_key(cid);
            if cmds.contains_key(&k) {
                ck.err(
                    "delta_cmd_add_exists",
                    &w,
                    id_of(cid),
                    format!("이미 있는 커맨드를 added로 넣음 {}", string(cid)),
                );
            }
            cmds.insert(k, cm);
            ck.check_cmd(cm, &fns, &w);
        }
        for cm in cmds.values() {
            let root = get(cm, "root");
            if non_empty_str(root).is_some() && ever.has(root) && !fns.has(root) {
                let cid = get(cm, "id");
                ck.err(
                    "cmd_root_vanished",
                    &w,
                    id_of(cid),
                    format!("커맨드 {}의 핸들러 {}가 사라짐", string(cid), string(root)),
                );
            }
        }
    }

    for t in items(d, "tests") {
        let name = get(t, "name");
        if non_empty_str(name).is_none() {
            ck.err(
                "test_name_missing",
                "tests",
                Value::Null,
                "테스트 이름 없음".into(),
            );
        }
        let since = get(t, "since");
        if truthy(since) && !shas.has(since) {
            ck.err(
                "test_since_unknown",
                "tests",
                id_of(name),
                format!("테스트 {}: 없는 커밋 {}", string(name), string(since)),
            );
        }
        let entry = items(t, "entry");
        for id in entry {
            if !ever.has(Some(id)) {
                ck.err(
                    "test_entry_unknown",
                    "tests",
                    id_of(name),
                    format!("테스트 {}: 없는 함수 {}", string(name), string(Some(id))),
                );
            }
        }
        if entry.is_empty() {
            ck.warn(
                "test_entry_empty",
                "tests",
                id_of(name),
                format!("테스트 {}: entry가 비어 있어 선택될 수 없음", string(name)),
            );
        }
    }
    for g in items(d, "couplings") {
        for id in items(g, "functions") {
            if !ever.has(Some(id)) {
                let gid = get(g, "id");
                ck.err(
                    "coupling_fn_unknown",
                    "couplings",
                    id_of(gid),
                    format!(
                        "데이터 결합 {}: 없는 함수 {}",
                        string(gid),
                        string(Some(id))
                    ),
                );
            }
        }
    }
    let policy = get(d, "policy").filter(|p| truthy(Some(p)));
    for s in policy.map(|p| items(p, "fullRunPaths")).unwrap_or(&[]) {
        if !policy_regex_ok(s) {
            ck.err(
                "policy_regex_invalid",
                "policy",
                Value::String(string(Some(s))),
                format!(
                    "policy.fullRunPaths 정규식 오류 또는 허용 범위 밖: {}",
                    string(Some(s))
                ),
            );
        }
    }
    let start = get(d, "ui")
        .filter(|u| truthy(Some(u)))
        .and_then(|u| get(u, "start"))
        .filter(|s| truthy(Some(s)));
    if let Some(st) = start {
        let same =
            |a: Option<&Value>, b: Option<&Value>| set_key(a).is_some() && set_key(a) == set_key(b);
        let cmd = get(st, "command");
        if truthy(cmd)
            && !items(base, "commands")
                .iter()
                .any(|c| same(get(c, "id"), cmd))
        {
            ck.err(
                "ui_start_cmd_unknown",
                "ui",
                id_of(cmd),
                format!("ui.start.command가 base에 없음: {}", string(cmd)),
            );
        }
        let func = get(st, "function");
        if truthy(func)
            && !items(base, "functions")
                .iter()
                .any(|f| same(get(f, "id"), func))
        {
            ck.err(
                "ui_start_fn_unknown",
                "ui",
                id_of(func),
                format!("ui.start.function이 base에 없음: {}", string(func)),
            );
        }
    }

    ck.unknown_fields(d, base);

    // functions that no command reaches in the base snapshot (JS object keys: ids as text)
    let mut adj: HashMap<String, Vec<&Value>> = HashMap::new();
    for e in items(base, "edges") {
        adj.entry(string(get(e, "from")))
            .or_default()
            .push(get(e, "to").unwrap_or(&Value::Null));
    }
    let mut seen: IndexSet<String> = IndexSet::new();
    let mut q: Vec<Option<&Value>> = items(base, "commands")
        .iter()
        .map(|c| get(c, "root"))
        .collect();
    while let Some(u) = q.pop() {
        let key = string(u);
        if !seen.insert(key.clone()) {
            continue;
        }
        if let Some(next) = adj.get(&key) {
            q.extend(next.iter().map(|v| Some(*v)));
        }
    }
    let orphan: Vec<Option<&Value>> = items(base, "functions")
        .iter()
        .map(|f| get(f, "id"))
        .filter(|id| !seen.contains(&string(*id)))
        .collect();
    if !orphan.is_empty() {
        let shown: Vec<String> = orphan.iter().take(8).map(|v| join_item(*v)).collect();
        ck.warn(
            "fn_unreachable",
            "base",
            Value::Null,
            format!(
                "어느 커맨드에서도 닿지 않는 함수 {}개 ({}{})",
                orphan.len(),
                shown.join(", "),
                if orphan.len() > 8 { ", …" } else { "" }
            ),
        );
    }

    let mut stats = Map::new();
    let count = |v: &Value, k: &str| Value::from(items(v, k).len());
    stats.insert("functions".into(), count(base, "functions"));
    stats.insert("edges".into(), count(base, "edges"));
    stats.insert("commands".into(), count(base, "commands"));
    stats.insert("commits".into(), count(d, "commits"));
    stats.insert("tests".into(), count(d, "tests"));
    stats.insert("couplings".into(), count(d, "couplings"));
    Report {
        errors: ck.errors,
        warnings: ck.warnings,
        stats,
    }
}
