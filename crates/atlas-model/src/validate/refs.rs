use super::{Checker, Ids, addr, get, hash_matches, items};
use crate::EDGE_KINDS;
use crate::js::{
    JsSet, array, id_of, non_empty_str, object_entries, or_question, strict_eq, string, truthy,
};
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

/// Policy regexes must stay inside what JS and Rust read alike: no lookaround, backreferences or
/// inline flags.
static REGEX_UNSUPPORTED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\(\?[=!<]|\\[1-9]|\\k<|\(\?[a-z]").expect("static pattern"));

/// An id of digits alone, written as a number would be: `0`, or no leading zero.
pub(super) fn numeric_text(s: &str) -> bool {
    match s.as_bytes() {
        [b'0'] => true,
        [b'1'..=b'9', rest @ ..] => rest.iter().all(u8::is_ascii_digit),
        _ => false,
    }
}

fn numeric_id(v: Option<&Value>) -> bool {
    v.and_then(Value::as_str).is_some_and(numeric_text)
}

pub(super) fn policy_regex_ok(s: &str) -> bool {
    !REGEX_UNSUPPORTED.is_match(s) && Regex::new(s).is_ok()
}

impl Checker {
    pub(super) fn check_fn(&mut self, f: &Value, w: &str, crates: &JsSet) {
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
        if !get(f, "line")
            .and_then(Value::as_u64)
            .is_some_and(|n| n <= u64::from(u32::MAX))
        {
            self.err(
                "fn_line_not_int",
                w,
                id_of(fid),
                format!("line이 0 이상 정수가 아님 ({})", string(fid)),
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
                let ok = match self.hashes.get(&addr(f)) {
                    Some(&ok) => ok,
                    None => hash_matches(f, code, self.no_code),
                };
                if !ok {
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

    /// `from` and `to`: the edge's ends, each with whether it is a function now.
    pub(super) fn check_edge(
        &mut self,
        e: &Value,
        (from, from_ok): (Option<&Value>, bool),
        (to, to_ok): (Option<&Value>, bool),
        w: &str,
    ) {
        // the texts below are made only for an issue: base.edges has 200k edges on large data
        let ends = || (string(from), string(to));
        let id = || {
            let (from, to) = ends();
            Value::String(format!("{from}>{to}"))
        };
        if !from_ok {
            let (from, to) = ends();
            self.err(
                "edge_from_unknown",
                w,
                id(),
                format!("엣지 출발 함수 없음 {from} → {to}"),
            );
        }
        if !to_ok {
            let (from, to) = ends();
            self.err(
                "edge_to_unknown",
                w,
                id(),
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
                id(),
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
            let (from, to) = ends();
            self.err(
                "edge_conf_invalid",
                w,
                id(),
                format!("conf는 inferred만 허용 ({from} → {to})"),
            );
        }
    }

    pub(super) fn check_cmd(&mut self, c: &Value, fns: &Ids, w: &str) {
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
}

/// Checks one test record (`tests`, `base.tests`, or `commits[].delta.tests.{added,modified}`).
fn check_test_record(
    ck: &mut Checker,
    t: &Value,
    w: &str,
    ids: &Ids<'_>,
    shas: &JsSet,
    warn_empty: bool,
) {
    let name = get(t, "name");
    if non_empty_str(name).is_none() {
        ck.err(
            "test_name_missing",
            w,
            Value::Null,
            "테스트 이름 없음".into(),
        );
    }
    let since = get(t, "since");
    if truthy(since) && !shas.has(since) {
        ck.err(
            "test_since_unknown",
            w,
            id_of(name),
            format!("테스트 {}: 없는 커밋 {}", string(name), string(since)),
        );
    }
    let entry = items(t, "entry");
    for id in entry {
        if !ids.ever(Some(id)) {
            ck.err(
                "test_entry_unknown",
                w,
                id_of(name),
                format!("테스트 {}: 없는 함수 {}", string(name), string(Some(id))),
            );
        }
    }
    if warn_empty
        && entry.is_empty()
        && items(t, "deps").is_empty()
        && items(t, "inputFiles").is_empty()
        && items(t, "unresolved").is_empty()
    {
        ck.warn(
            "test_entry_empty",
            w,
            id_of(name),
            format!("테스트 {}: entry가 비어 있어 선택될 수 없음", string(name)),
        );
    }
}

/// The tests: names, `since` commits and entry functions, including commit-scoped test records.
pub(super) fn check_tests(ck: &mut Checker, d: &Value, base: &Value, ids: &Ids<'_>, shas: &JsSet) {
    for t in items(d, "tests") {
        check_test_record(ck, t, "tests", ids, shas, true);
    }
    for t in items(base, "tests") {
        check_test_record(ck, t, "base", ids, shas, false);
    }
    for c in items(d, "commits") {
        let Some(tx) = get(c, "delta").and_then(|x| x.get("tests")) else {
            continue;
        };
        let w = format!("commit {}", or_question(get(c, "sha")));
        for list in ["added", "modified"] {
            for t in items(tx, list) {
                check_test_record(ck, t, &w, ids, shas, false);
            }
        }
    }
}

/// The data couplings: every function they list must exist at some point.
pub(super) fn check_couplings(ck: &mut Checker, d: &Value, ids: &Ids<'_>) {
    for g in items(d, "couplings") {
        for id in items(g, "functions") {
            if !ids.ever(Some(id)) {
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
}

/// The `policy.fullRunPaths` patterns.
pub(super) fn check_policy(ck: &mut Checker, d: &Value) {
    let policy = get(d, "policy").filter(|p| truthy(Some(p)));
    for s in policy.map(|p| items(p, "fullRunPaths")).unwrap_or(&[]) {
        if !s.as_str().is_some_and(policy_regex_ok) {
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
}

pub(super) fn check_refs(ck: &mut Checker, d: &Value) {
    let Some(refs) = get(d, "refs").filter(|r| r.is_object()) else {
        return;
    };
    let sym_len = items(refs, "symbols").len() as u64;
    let Some(by_fn) = get(refs, "byFn").and_then(Value::as_object) else {
        return;
    };
    for (fn_id, list) in object_entries(by_fn) {
        for item in array(Some(list)) {
            if let Some(ix) = get(item, "sym").and_then(Value::as_u64)
                && ix >= sym_len
            {
                ck.err(
                    "ref_sym_unknown",
                    "refs",
                    Value::String(fn_id.to_string()),
                    format!("refs.byFn.{fn_id}: 범위 밖 sym 인덱스 {ix} (symbols {sym_len}개)"),
                );
            }
        }
    }
}

/// The `ui.start` command and function must be in the base snapshot.
pub(super) fn check_ui_start(ck: &mut Checker, d: &Value, base: &Value) {
    let start = get(d, "ui")
        .filter(|u| truthy(Some(u)))
        .and_then(|u| get(u, "start"))
        .filter(|s| truthy(Some(s)));
    if let Some(st) = start {
        let cmd = get(st, "command");
        if truthy(cmd)
            && !items(base, "commands")
                .iter()
                .any(|c| strict_eq(get(c, "id"), cmd))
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
                .any(|f| strict_eq(get(f, "id"), func))
        {
            ck.err(
                "ui_start_fn_unknown",
                "ui",
                id_of(func),
                format!("ui.start.function이 base에 없음: {}", string(func)),
            );
        }
    }
}
