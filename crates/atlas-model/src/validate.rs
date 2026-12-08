//! Checks raw atlas JSON before it goes into the viewer. Ported line by line from the Node
//! validator (scripts/validate.mjs, retired after the parity check; see git history): the same
//! input gives the same codes, in the same order, with the same
//! messages. It works on `serde_json::Value` rather than typed records so it can report fields that
//! are missing or have the wrong type. fixtures/validate/cases.json holds one case per code.

use crate::fx::FxHashMap;
use crate::hash::body_hash;
use crate::js::{
    JsSet, StrictKeys, array, id_of, join_item, map_key, non_empty_str, object_entries,
    or_question, strict_eq, string, truthy,
};
use crate::{EDGE_KINDS, LANGS, SCHEMA, TEST_DEP_KINDS};
use indexmap::IndexMap;
use regex::Regex;
use serde::Serialize;
use serde_json::{Map, Value};
use std::borrow::Cow;
use std::fmt::Write as _;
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

/// Policy regexes must stay inside what JS and Rust read alike: no lookaround, backreferences or
/// inline flags.
static REGEX_UNSUPPORTED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\(\?[=!<]|\\[1-9]|\\k<|\(\?[a-z]").expect("static pattern"));
static NUMERIC_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(0|[1-9][0-9]*)$").expect("static pattern"));

/// What a known field must hold.
#[derive(Clone, Copy)]
enum Ty {
    Str,
    Bool,
    /// Non-negative integer up to the given maximum
    UInt(u64),
    /// Anything; another rule checks it
    Any,
    Obj(&'static str),
    Arr(&'static Ty),
    Enum(&'static [&'static str]),
}

/// Who reports a field's absence or wrong type.
#[derive(Clone, Copy, PartialEq)]
enum Need {
    /// A specific rule (fn_field_missing, edge_kind_invalid, ...) already covers it
    Checked,
    /// May be absent or null; wrong type is field_type_invalid
    Optional,
    /// Absent or null is field_missing; wrong type is field_type_invalid
    Required,
}

use Need::{Checked, Optional, Required};

const STR: Ty = Ty::Str;
const U32: Ty = Ty::UInt(u32::MAX as u64);
const U64: Ty = Ty::UInt(u64::MAX);
const FUNCTION: Ty = Ty::Obj("function");
const EDGE: Ty = Ty::Obj("edge");
const EDGE_CTX: Ty = Ty::Obj("edgeCtx");
const CALL_SITE: Ty = Ty::Obj("callSite");
const OVERRIDE_REF: Ty = Ty::Obj("overrideRef");
const COMMAND: Ty = Ty::Obj("command");
const CRATE: Ty = Ty::Obj("crate");
const COMMIT: Ty = Ty::Obj("commit");
const FILE: Ty = Ty::Obj("file");
const EDGE_REF: Ty = Ty::Obj("edgeRef");
const TEST: Ty = Ty::Obj("test");
const TEST_DEP: Ty = Ty::Obj("testDep");
const TEST_ENTRY_CTX: Ty = Ty::Obj("testEntryCtx");
const COUPLING: Ty = Ty::Obj("coupling");
const PUBLIC_SURFACE: Ty = Ty::Obj("publicSurface");
const REF_SYMBOL: Ty = Ty::Obj("refSymbol");
const REF_KINDS: &[&str] = &["type", "field", "global", "enumerator", "macro"];
const SC_VARIABLE: Ty = Ty::Obj("scVariable");
const SC_STATE: Ty = Ty::Obj("scState");
const SC_TRANSITION: Ty = Ty::Obj("scTransition");
const SC_ACTION: Ty = Ty::Obj("scAction");
const SC_INVARIANT: Ty = Ty::Obj("scInvariant");

/// Every field the schema knows, per record kind (docs/DATA-SCHEMA.md 2~7장), in the order the
/// walk visits children. The typed records in schema.rs read exactly what passes this table.
fn fields(kind: &str) -> &'static [(&'static str, Ty, Need)] {
    match kind {
        "root" => &[
            ("schema", Ty::Any, Checked),
            ("repo", Ty::Obj("repo"), Checked),
            ("index", Ty::Obj("index"), Optional),
            ("snapshot", Ty::Obj("snapshot"), Optional),
            ("compileConfig", Ty::Obj("compileConfig"), Optional),
            ("surfaces", Ty::Arr(&PUBLIC_SURFACE), Optional),
            ("refs", Ty::Obj("refIndex"), Optional),
            ("noCode", Ty::Bool, Optional),
            ("crates", Ty::Arr(&CRATE), Required),
            ("base", Ty::Obj("base"), Checked),
            ("commits", Ty::Arr(&COMMIT), Optional),
            ("tests", Ty::Arr(&TEST), Optional),
            ("couplings", Ty::Arr(&COUPLING), Optional),
            ("policy", Ty::Obj("policy"), Optional),
            ("ui", Ty::Obj("ui"), Optional),
            ("statechart", Ty::Obj("statechart"), Optional),
        ],
        "repo" => &[
            ("name", STR, Checked),
            ("badge", STR, Optional),
            ("example", Ty::Bool, Optional),
            ("version", STR, Optional),
            ("lang", STR, Optional),
        ],
        "index" => &[
            ("features", Ty::Arr(&STR), Optional),
            ("allFeatures", Ty::Bool, Optional),
            ("noDefaultFeatures", Ty::Bool, Optional),
        ],
        "snapshot" => &[
            ("id", STR, Required),
            ("label", STR, Optional),
            ("toolVersion", STR, Optional),
        ],
        "compileConfig" => &[
            ("target", STR, Optional),
            ("stds", Ty::Arr(&STR), Optional),
            ("defines", Ty::Arr(&STR), Optional),
            ("defineSets", U32, Optional),
        ],
        "publicSurface" => &[
            ("kind", STR, Required),
            ("name", STR, Required),
            ("handlers", Ty::Arr(&STR), Optional),
            ("reg", STR, Optional),
            ("detail", STR, Optional),
        ],
        "refIndex" => &[
            ("symbols", Ty::Arr(&REF_SYMBOL), Optional),
            ("byFn", Ty::Obj("refByFn"), Optional),
        ],
        "refSymbol" => &[
            ("symbol", STR, Required),
            ("name", STR, Required),
            ("kind", Ty::Enum(REF_KINDS), Required),
            ("file", STR, Required),
            ("line", U32, Required),
        ],
        "refUse" => &[
            ("sym", U32, Required),
            ("access", Ty::UInt(3), Optional),
            ("lines", Ty::Arr(&U32), Optional),
        ],
        "crate" => &[("id", STR, Required), ("name", STR, Checked)],
        "testPackage" => &[
            ("name", STR, Required),
            ("dir", STR, Required),
            ("deps", Ty::Arr(&STR), Optional),
        ],
        "base" => &[
            ("testCoverage", Ty::Arr(&Ty::Obj("testPackage")), Optional),
            ("commit", Ty::Obj("baseCommit"), Checked),
            ("functions", Ty::Arr(&FUNCTION), Required),
            ("edges", Ty::Arr(&EDGE), Required),
            ("commands", Ty::Arr(&COMMAND), Required),
            ("tests", Ty::Arr(&TEST), Optional),
        ],
        "baseCommit" => &[
            ("sha", STR, Checked),
            ("title", STR, Optional),
            ("pr", U64, Optional),
            ("mergedAt", STR, Optional),
        ],
        "function" => &[
            ("id", STR, Checked),
            ("symbol", STR, Optional),
            ("crate", STR, Checked),
            ("name", STR, Checked),
            ("file", STR, Checked),
            ("line", U32, Checked),
            ("summary", STR, Optional),
            ("keywords", Ty::Arr(&STR), Optional),
            ("doc", STR, Optional),
            ("code", STR, Checked),
            ("hash", STR, Checked),
            ("hub", Ty::Obj("hub"), Optional),
            ("note", STR, Optional),
            ("libTrait", STR, Optional),
            ("endLine", U32, Optional),
            ("unresolvedCalls", U32, Optional),
            ("indirectCalls", U32, Optional),
            ("meta", Ty::Obj("symbolMeta"), Optional),
            ("partial", Ty::Bool, Optional),
            ("semHash", STR, Optional),
            ("semLines", U32, Optional),
            ("depHash", STR, Optional),
            ("signature", STR, Optional),
            ("metrics", Ty::Obj("functionMetrics"), Optional),
        ],
        "functionMetrics" => &[
            ("cyclomatic", U32, Required),
            ("maxNesting", U32, Required),
            ("params", U32, Required),
            ("loopDepth", U32, Optional),
        ],
        "symbolMeta" => &[
            ("access", STR, Optional),
            ("qualifiers", Ty::Arr(&STR), Optional),
            ("declSite", Ty::Obj("declSite"), Optional),
            ("overrides", Ty::Arr(&OVERRIDE_REF), Optional),
        ],
        "declSite" => &[
            ("file", STR, Required),
            ("line", U32, Required),
            ("col", U32, Optional),
        ],
        "overrideRef" => &[("symbol", STR, Required), ("name", STR, Required)],
        "hub" => &[("callers", U64, Required)],
        "edge" => &[
            ("from", STR, Checked),
            ("to", STR, Checked),
            ("kind", STR, Checked),
            ("cond", STR, Optional),
            ("via", STR, Optional),
            ("conf", STR, Checked),
            ("ctx", Ty::Arr(&EDGE_CTX), Optional),
            ("sites", Ty::Arr(&CALL_SITE), Optional),
            ("candidates", U32, Optional),
        ],
        "edgeCtx" => &[("from", STR, Optional), ("to", STR, Optional)],
        "callSite" => &[
            ("line", U32, Required),
            ("col", U32, Optional),
            ("loopDepth", U32, Optional),
        ],
        "command" => &[
            ("id", STR, Checked),
            ("group", STR, Checked),
            ("verb", STR, Checked),
            ("label", STR, Checked),
            ("root", STR, Checked),
            ("desc", STR, Optional),
            ("reg", STR, Optional),
        ],
        "commit" => &[
            ("sha", STR, Checked),
            ("title", STR, Optional),
            ("pr", U64, Optional),
            ("mergedAt", STR, Optional),
            ("files", Ty::Arr(&FILE), Optional),
            ("delta", Ty::Obj("delta"), Optional),
        ],
        "file" => &[
            ("path", STR, Checked),
            ("add", U64, Checked),
            ("del", U64, Checked),
        ],
        "delta" => &[
            ("testCoverage", Ty::Arr(&Ty::Obj("testPackage")), Optional),
            ("functions", Ty::Obj("deltaFunctions"), Optional),
            ("edges", Ty::Obj("deltaEdges"), Optional),
            ("commands", Ty::Obj("deltaCommands"), Optional),
            ("tests", Ty::Obj("deltaTests"), Optional),
        ],
        "deltaFunctions" => &[
            ("added", Ty::Arr(&FUNCTION), Optional),
            ("modified", Ty::Arr(&FUNCTION), Optional),
            ("removed", Ty::Arr(&STR), Optional),
        ],
        "deltaEdges" => &[
            ("added", Ty::Arr(&EDGE), Optional),
            ("removed", Ty::Arr(&EDGE_REF), Optional),
        ],
        "edgeRef" => &[("from", STR, Required), ("to", STR, Required)],
        "deltaCommands" => &[
            ("added", Ty::Arr(&COMMAND), Optional),
            ("removed", Ty::Arr(&STR), Optional),
        ],
        "deltaTests" => &[
            ("added", Ty::Arr(&TEST), Optional),
            ("modified", Ty::Arr(&TEST), Optional),
            ("removed", Ty::Arr(&STR), Optional),
        ],
        "test" => &[
            ("id", STR, Optional),
            ("name", STR, Checked),
            ("crate", STR, Optional),
            ("kind", STR, Optional),
            ("framework", STR, Optional),
            ("entry", Ty::Arr(&STR), Optional),
            ("deps", Ty::Arr(&TEST_DEP), Optional),
            ("entryCtx", Ty::Arr(&TEST_ENTRY_CTX), Optional),
            ("inputFiles", Ty::Arr(&STR), Optional),
            ("unresolved", Ty::Arr(&STR), Optional),
            ("since", STR, Optional),
        ],
        "testDep" => &[
            ("id", STR, Required),
            ("kind", Ty::Enum(&TEST_DEP_KINDS), Required),
            ("hash", STR, Required),
        ],
        "testEntryCtx" => &[("entry", STR, Required), ("ctx", Ty::Arr(&STR), Required)],
        "coupling" => &[
            ("id", STR, Required),
            ("label", STR, Required),
            ("functions", Ty::Arr(&STR), Required),
            ("note", STR, Optional),
        ],
        "policy" => &[
            ("fullRunPaths", Ty::Arr(&Ty::Any), Required),
            ("fullRunLabel", STR, Optional),
        ],
        "ui" => &[
            ("start", Ty::Obj("uiStart"), Optional),
            ("samples", Ty::Arr(&STR), Optional),
            ("searchPlaceholder", STR, Optional),
            ("catalogNote", STR, Optional),
        ],
        "uiStart" => &[("command", STR, Optional), ("function", STR, Optional)],
        "statechart" => &[
            ("name", STR, Required),
            ("variables", Ty::Arr(&SC_VARIABLE), Optional),
            ("states", Ty::Arr(&SC_STATE), Required),
            ("transitions", Ty::Arr(&SC_TRANSITION), Required),
            ("actions", Ty::Arr(&SC_ACTION), Required),
            ("invariants", Ty::Arr(&SC_INVARIANT), Optional),
            ("bug", Ty::Obj("scBug"), Optional),
        ],
        "scVariable" => &[("name", STR, Required), ("maps", Ty::Arr(&STR), Optional)],
        "scState" => &[
            ("id", STR, Required),
            ("label", STR, Required),
            ("init", Ty::Bool, Optional),
        ],
        "scTransition" => &[
            ("from", STR, Required),
            ("to", STR, Required),
            ("action", STR, Required),
        ],
        "scAction" => &[
            ("name", STR, Required),
            ("functions", Ty::Arr(&STR), Required),
            ("note", STR, Optional),
        ],
        "scInvariant" => &[
            ("name", STR, Required),
            ("functions", Ty::Arr(&STR), Optional),
            ("tests", Ty::Arr(&STR), Optional),
        ],
        "scBug" => &[
            ("invariant", STR, Optional),
            ("states", Ty::Arr(&STR), Required),
            ("actions", Ty::Arr(&STR), Required),
        ],
        _ => unreachable!("unknown record kind {kind}"),
    }
}

/// Whether `v` has type `ty` at the top level (array items are checked one by one).
fn shape_ok(v: &Value, ty: Ty) -> bool {
    match ty {
        Ty::Str => v.is_string(),
        Ty::Bool => v.is_boolean(),
        Ty::UInt(max) => v.as_u64().is_some_and(|n| n <= max),
        Ty::Any => true,
        Ty::Obj(_) => v.is_object(),
        Ty::Arr(_) => v.is_array(),
        Ty::Enum(allowed) => v.as_str().is_some_and(|s| allowed.contains(&s)),
    }
}

fn expected(ty: Ty) -> Cow<'static, str> {
    match ty {
        Ty::Str => Cow::Borrowed("문자열"),
        Ty::Bool => Cow::Borrowed("true 또는 false"),
        Ty::UInt(max) if max == u32::MAX as u64 => Cow::Borrowed("0 이상 4294967295 이하 정수"),
        Ty::UInt(max) if max < u32::MAX as u64 => Cow::Owned(format!("0 이상 {max} 이하 정수")),
        Ty::UInt(_) => Cow::Borrowed("0 이상 정수"),
        Ty::Any => Cow::Borrowed("값"),
        Ty::Obj(_) => Cow::Borrowed("객체"),
        Ty::Arr(_) => Cow::Borrowed("배열"),
        Ty::Enum(allowed) => Cow::Owned(format!("{} 중 하나", allowed.join(", "))),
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
    /// true when root `noCode: true` allows empty `code` with a valid 16-hex `hash` (B8).
    no_code: bool,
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
    fn check_edge(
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

    fn check_cmd(&mut self, c: &Value, fns: &Ids, w: &str) {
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

    /// One record: unknown fields, then wrong types, then missing required fields, then the
    /// children in table order.
    fn walk(&mut self, v: &Value, kind: &'static str, path: &Path<'_>, w: &str) {
        let Value::Object(m) = v else { return };
        if kind == "refByFn" {
            for (fn_id, value) in object_entries(m) {
                if !value.is_array() {
                    let p = path.field(fn_id);
                    self.err(
                        "field_type_invalid",
                        w,
                        Value::String(p.clone()),
                        format!("필드 형식 오류 {p}: 배열이어야 함"),
                    );
                    continue;
                }
                for (i, item) in value.as_array().into_iter().flatten().enumerate() {
                    if !item.is_object() {
                        let pi = Path::Item(path, fn_id, i).text();
                        self.err(
                            "field_type_invalid",
                            w,
                            Value::String(pi.clone()),
                            format!("필드 형식 오류 {pi}: 객체이어야 함"),
                        );
                        continue;
                    }
                    self.walk(item, "refUse", &Path::Item(path, fn_id, i), w);
                }
            }
            return;
        }
        let table = fields(kind);
        for (k, value) in object_entries(m) {
            let Some(&(_, ty, need)) = table.iter().find(|(name, _, _)| *name == k) else {
                let p = path.field(k);
                self.err(
                    "field_unknown",
                    w,
                    Value::String(p.clone()),
                    format!("모르는 필드 {p}"),
                );
                continue;
            };
            if need == Need::Checked || value.is_null() {
                continue;
            }
            if !shape_ok(value, ty) {
                let p = path.field(k);
                self.err(
                    "field_type_invalid",
                    w,
                    Value::String(p.clone()),
                    format!("필드 형식 오류 {p}: {}이어야 함", expected(ty)),
                );
            } else if let Ty::Arr(item) = ty {
                for (i, x) in value.as_array().into_iter().flatten().enumerate() {
                    if !shape_ok(x, *item) {
                        let pi = Path::Item(path, k, i).text();
                        self.err(
                            "field_type_invalid",
                            w,
                            Value::String(pi.clone()),
                            format!("필드 형식 오류 {pi}: {}이어야 함", expected(*item)),
                        );
                    }
                }
            }
        }
        for &(name, _, need) in table {
            if need == Need::Required && m.get(name).is_none_or(Value::is_null) {
                let p = path.field(name);
                self.err(
                    "field_missing",
                    w,
                    Value::String(p.clone()),
                    format!("필수 필드 없음 {p}"),
                );
            }
        }
        for &(name, ty, _) in table {
            if !matches!(ty, Ty::Obj(_) | Ty::Arr(Ty::Obj(_))) {
                continue;
            }
            let Some(child) = m.get(name) else { continue };
            match ty {
                Ty::Obj(sub) => {
                    let cw = if kind == "root" { child_where(name) } else { w };
                    self.walk(child, sub, &Path::Field(path, name), cw);
                }
                Ty::Arr(Ty::Obj(sub)) => {
                    for (i, x) in child.as_array().into_iter().flatten().enumerate() {
                        let commit_where;
                        let cw = if kind == "root" && name == "commits" {
                            let sha = get(x, "sha");
                            commit_where = format!(
                                "commit {}",
                                if x.is_object() && truthy(sha) {
                                    string(sha)
                                } else {
                                    "?".into()
                                }
                            );
                            &commit_where
                        } else if kind == "root" {
                            child_where(name)
                        } else {
                            w
                        };
                        self.walk(x, sub, &Path::Item(path, name, i), cw);
                    }
                }
                _ => {}
            }
        }
    }
}

fn addr(v: &Value) -> usize {
    std::ptr::from_ref(v) as usize
}

fn is_hex16(s: &str) -> bool {
    s.len() == 16 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Whether function record `f`'s `hash` is the body hash of its `code` (or a valid 16-hex hash
/// when `noCode: true` stripped `code` to `""`).
fn hash_matches(f: &Value, code: &str, no_code: bool) -> bool {
    if no_code && code.is_empty() {
        return get(f, "hash").and_then(Value::as_str).is_some_and(is_hex16);
    }
    get(f, "hash").and_then(Value::as_str) == Some(body_hash(code).as_str())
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
    records.iter().map(|f| addr(f)).zip(ok).collect()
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

/// Where a record sits, as the dotted path field issues report (`base.functions[3].hub`). The
/// walk visits every record, so the text is made only when an issue needs it.
#[derive(Clone, Copy)]
enum Path<'p> {
    Root,
    /// `parent.field`
    Field(&'p Path<'p>, &'p str),
    /// `parent.field[i]`
    Item(&'p Path<'p>, &'p str, usize),
}

impl Path<'_> {
    fn push_to(&self, out: &mut String) {
        match *self {
            Path::Root => {}
            Path::Field(parent, k) => {
                parent.push_to(out);
                if !matches!(parent, Path::Root) {
                    out.push('.');
                }
                out.push_str(k);
            }
            Path::Item(parent, k, i) => {
                Path::Field(parent, k).push_to(out);
                write!(out, "[{i}]").expect("writing to a String");
            }
        }
    }

    fn text(&self) -> String {
        let mut out = String::new();
        self.push_to(&mut out);
        out
    }

    /// The path of field `k` of this record.
    fn field(&self, k: &str) -> String {
        Path::Field(self, k).text()
    }
}

/// The `where` of issues under a root field.
fn child_where(field: &'static str) -> &'static str {
    match field {
        "repo" | "index" | "crates" => "root",
        other => other,
    }
}

/// A value used as a JS object key: `String(v)`, borrowed when it already is a string.
fn prop(v: Option<&Value>) -> Cow<'_, str> {
    match v {
        Some(Value::String(s)) => Cow::Borrowed(s),
        _ => Cow::Owned(string(v)),
    }
}

/// The number of a node text, numbering new texts in order.
fn node<'v>(nodes: &mut FxHashMap<Cow<'v, str>, u32>, text: Cow<'v, str>) -> u32 {
    let n = u32::try_from(nodes.len()).expect("fewer than 2^32 nodes");
    *nodes.entry(text).or_insert(n)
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

/// The string values of array field `k` (other items are the field walk's to report).
fn strs<'a>(v: &'a Value, k: &str) -> impl Iterator<Item = &'a str> {
    items(v, k).iter().filter_map(Value::as_str)
}

/// The state chart (docs/DATA-SCHEMA.md 11장): states, actions and the function, test and state
/// names they point at. Fields of the wrong type are left to the field walk.
fn check_statechart(ck: &mut Checker, sc: &Value, ids: &Ids<'_>, tests: &[Value]) {
    let w = "statechart";
    let id = |s: &str| Value::String(s.into());
    let mut states: Vec<&str> = Vec::new();
    let mut init = false;
    for s in items(sc, "states") {
        init |= get(s, "init") == Some(&Value::Bool(true));
        let Some(sid) = get(s, "id").and_then(Value::as_str) else {
            continue;
        };
        if states.contains(&sid) {
            ck.err(
                "sc_state_duplicate",
                w,
                id(sid),
                format!("상태 차트: 상태 id 중복 {sid}"),
            );
        }
        states.push(sid);
    }
    if !init {
        ck.warn(
            "sc_init_missing",
            w,
            Value::Null,
            "상태 차트: 시작 상태(init)가 없음. 화면은 첫 상태에서 시작함".into(),
        );
    }
    let mut actions: Vec<&str> = Vec::new();
    for a in items(sc, "actions") {
        let name = get(a, "name").and_then(Value::as_str);
        if let Some(n) = name {
            if actions.contains(&n) {
                ck.err(
                    "sc_action_duplicate",
                    w,
                    id(n),
                    format!("상태 차트: action 이름 중복 {n}"),
                );
            }
            actions.push(n);
        }
        let shown = name.unwrap_or("?");
        for f in strs(a, "functions") {
            if !ids.ever(Some(&Value::String(f.into()))) {
                ck.err(
                    "sc_fn_unknown",
                    w,
                    id(f),
                    format!("상태 차트 action {shown}: 없는 함수 {f}"),
                );
            }
        }
        if get(a, "functions").is_some_and(|f| f.as_array().is_some_and(Vec::is_empty)) {
            ck.warn(
                "sc_action_unmapped",
                w,
                id(shown),
                format!("상태 차트 action {shown}: 구현 함수가 없음"),
            );
        }
    }
    let mut edges: Vec<(&str, &str, &str)> = Vec::new();
    for t in items(sc, "transitions") {
        let (from, to, action) = (
            get(t, "from").and_then(Value::as_str),
            get(t, "to").and_then(Value::as_str),
            get(t, "action").and_then(Value::as_str),
        );
        for s in [from, to].into_iter().flatten() {
            if !states.contains(&s) {
                ck.err(
                    "sc_state_unknown",
                    w,
                    id(s),
                    format!("상태 차트 전이: 없는 상태 {s}"),
                );
            }
        }
        if let Some(a) = action
            && !actions.contains(&a)
        {
            ck.err(
                "sc_action_unknown",
                w,
                id(a),
                format!("상태 차트 전이: actions에 없는 action {a}"),
            );
        }
        if let (Some(f), Some(t), Some(a)) = (from, to, action) {
            edges.push((f, t, a));
        }
    }
    let test_names: Vec<&str> = tests
        .iter()
        .filter_map(|t| get(t, "name").and_then(Value::as_str))
        .collect();
    let mut invariants: Vec<&str> = Vec::new();
    for inv in items(sc, "invariants") {
        let name = get(inv, "name").and_then(Value::as_str);
        invariants.extend(name);
        let shown = name.unwrap_or("?");
        for f in strs(inv, "functions") {
            if !ids.ever(Some(&Value::String(f.into()))) {
                ck.err(
                    "sc_fn_unknown",
                    w,
                    id(f),
                    format!("상태 차트 규칙 {shown}: 없는 함수 {f}"),
                );
            }
        }
        for t in strs(inv, "tests") {
            if !test_names.contains(&t) {
                ck.err(
                    "sc_test_unknown",
                    w,
                    id(t),
                    format!("상태 차트 규칙 {shown}: tests에 없는 테스트 {t}"),
                );
            }
        }
    }
    if let Some(bug) = get(sc, "bug").filter(|b| b.is_object()) {
        let mut bad = |why: String| {
            ck.err(
                "sc_bug_invalid",
                w,
                Value::Null,
                format!("상태 차트 버그 경로: {why}"),
            );
        };
        if let Some(inv) = get(bug, "invariant").and_then(Value::as_str)
            && !invariants.contains(&inv)
        {
            bad(format!("invariants에 없는 규칙 {inv}"));
        }
        let (bs, ba) = (items(bug, "states"), items(bug, "actions"));
        if bs.len() != ba.len() + 1 {
            bad(format!(
                "상태 {}개와 action {}개. 상태가 action보다 하나 많아야 함",
                bs.len(),
                ba.len()
            ));
        }
        for s in strs(bug, "states") {
            if !states.contains(&s) {
                bad(format!("없는 상태 {s}"));
            }
        }
        for (i, a) in ba.iter().enumerate() {
            let step = (
                bs.get(i).and_then(Value::as_str),
                bs.get(i + 1).and_then(Value::as_str),
                a.as_str(),
            );
            if let (Some(f), Some(t), Some(a)) = step
                && !edges.contains(&(f, t, a))
            {
                bad(format!("{}번째 단계 {f} → {t} ({a})가 전이에 없음", i + 1));
            }
        }
    }
}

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
        ck.err(
            "cmd_none",
            "base",
            Value::Null,
            "외부 커맨드가 하나도 없음".into(),
        );
    }
    cmds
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
    let Replay {
        ids,
        edges,
        stale,
        cmds,
    } = state;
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
            let k = ids.key(fid);
            if ids.live(k) {
                ck.err(
                    "delta_fn_add_exists",
                    &w,
                    id_of(fid),
                    format!("이미 있는 함수를 added로 넣음 {}", string(fid)),
                );
            }
            ids.add(k);
            ck.check_fn(f, &w, crates);
        }
        for f in delta("functions", "modified") {
            let fid = get(f, "id");
            if !ids.has(fid) {
                ck.err(
                    "delta_fn_mod_unknown",
                    &w,
                    id_of(fid),
                    format!("없는 함수를 modified로 넣음 {}", string(fid)),
                );
            }
            ck.check_fn(f, &w, crates);
        }
        for id in delta("functions", "removed") {
            if !ids.has(Some(id)) {
                ck.err(
                    "delta_fn_del_unknown",
                    &w,
                    id.clone(),
                    format!("없는 함수를 removed로 넣음 {}", string(Some(id))),
                );
            }
            ids.delete(Some(id));
        }
        // Edges whose ends are no longer functions drop out. When every listed edge had both ends
        // before this commit (`stale` is false) and no function went, none can.
        if *stale || !delta("functions", "removed").is_empty() {
            edges.retain(|&(from, to)| ids.live(from) && ids.live(to));
            *stale = false;
        }
        for e in delta("edges", "removed") {
            let n = edges.len();
            if let (Some(from), Some(to)) =
                (ids.keys.find(get(e, "from")), ids.keys.find(get(e, "to")))
            {
                edges.retain(|&pair| pair != (from, to));
            }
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
            let (from, to) = (get(e, "from"), get(e, "to"));
            let (kf, kt) = (ids.key(from), ids.key(to));
            let (from_ok, to_ok) = (ids.live(kf), ids.live(kt));
            ck.check_edge(e, (from, from_ok), (to, to_ok), &w);
            *stale |= !(from_ok && to_ok);
            edges.push((kf, kt));
        }
        for id in delta("commands", "removed") {
            let k = cmds.key(Some(id));
            if cmds.map.shift_remove(&k).is_none() {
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
            let k = cmds.key(cid);
            if cmds.map.contains_key(&k) {
                ck.err(
                    "delta_cmd_add_exists",
                    &w,
                    id_of(cid),
                    format!("이미 있는 커맨드를 added로 넣음 {}", string(cid)),
                );
            }
            cmds.map.insert(k, cm);
            ck.check_cmd(cm, ids, &w);
        }
        for cm in cmds.map.values() {
            let root = get(cm, "root");
            if non_empty_str(root).is_some() && ids.ever(root) && !ids.has(root) {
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
    shas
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
fn check_tests(ck: &mut Checker, d: &Value, base: &Value, ids: &Ids<'_>, shas: &JsSet) {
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
fn check_couplings(ck: &mut Checker, d: &Value, ids: &Ids<'_>) {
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
fn check_policy(ck: &mut Checker, d: &Value) {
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
}

fn check_refs(ck: &mut Checker, d: &Value) {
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
fn check_ui_start(ck: &mut Checker, d: &Value, base: &Value) {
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

/// A method of a trait from outside the workspace (`libTrait`), if `f` has one.
fn lib_trait(f: &Value) -> Option<&str> {
    get(f, "libTrait")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

/// What the reachability walk found among the base functions that no command reaches.
struct Unreached<'a> {
    orphan: Vec<Option<&'a Value>>,
    library: usize,
    under: usize,
    traits: IndexMap<&'a str, usize>,
}

/// Walks the base call graph from the command roots, then from the library-called
/// implementations, and sorts the functions no command reaches.
fn find_unreached<'a>(
    base: &'a Value,
    ids: &Ids<'_>,
    base_edges: &[(u32, u32)],
    base_fns: &[u32],
) -> Unreached<'a> {
    let mut nodes: FxHashMap<Cow<str>, u32> = FxHashMap::default();
    let node_of: Vec<u32> = ids
        .keys
        .values()
        .iter()
        .map(|v| node(&mut nodes, prop(*v)))
        .collect();
    let by_key = ids.keys.one_text_per_key();
    // (from, to) of each base edge as nodes, and the node of each base function id
    let (arcs, fn_nodes): (Vec<(u32, u32)>, Vec<u32>) = if by_key {
        let to_node = |k: u32| {
            if k == StrictKeys::UNDEFINED {
                node_of[StrictKeys::NULL as usize]
            } else {
                node_of[k as usize]
            }
        };
        (
            base_edges
                .iter()
                .map(|&(from, to)| (node_of[from as usize], to_node(to)))
                .collect(),
            base_fns.iter().map(|&k| node_of[k as usize]).collect(),
        )
    } else {
        (
            items(base, "edges")
                .iter()
                .map(|e| {
                    let to = get(e, "to").unwrap_or(&Value::Null);
                    (
                        node(&mut nodes, prop(get(e, "from"))),
                        node(&mut nodes, prop(Some(to))),
                    )
                })
                .collect(),
            items(base, "functions")
                .iter()
                .map(|f| node(&mut nodes, prop(get(f, "id"))))
                .collect(),
        )
    };
    let edge_items = items(base, "edges");
    let has_ctx = edge_items
        .iter()
        .any(|e| get(e, "ctx").is_some_and(Value::is_array));
    // Each adjacency slot points to the original edge so its context rules remain available.
    let mut start = vec![0usize; nodes.len() + 1];
    for &(from, _) in &arcs {
        start[from as usize + 1] += 1;
    }
    for u in 0..nodes.len() {
        start[u + 1] += start[u];
    }
    let mut fill = start.clone();
    let mut outgoing = vec![0u32; arcs.len()];
    for (i, &(from, _)) in arcs.iter().enumerate() {
        let slot = &mut fill[from as usize];
        outgoing[*slot] = i as u32;
        *slot += 1;
    }
    let walk = |roots: Vec<u32>| {
        let mut seen = vec![false; nodes.len()];
        let successors = |u: u32| &outgoing[start[u as usize]..start[u as usize + 1]];
        if has_ctx {
            let mut visited = crate::fx::FxHashSet::default();
            let mut queue: Vec<_> = roots.into_iter().map(|u| (u, None)).collect();
            while let Some((u, cur)) = queue.pop() {
                if !visited.insert((u, cur)) {
                    continue;
                }
                seen[u as usize] = true;
                for &index in successors(u) {
                    let index = index as usize;
                    let to = arcs[index].1;
                    if let Some(rules) = get(&edge_items[index], "ctx").and_then(Value::as_array) {
                        let pairs = rules.iter().map(|r| {
                            (
                                get(r, "from").and_then(Value::as_str),
                                get(r, "to").and_then(Value::as_str),
                            )
                        });
                        crate::schema::visit_edge_contexts(pairs, cur, |next| {
                            queue.push((to, next))
                        });
                    } else {
                        queue.push((to, None));
                    }
                }
            }
        } else {
            let mut queue = roots;
            while let Some(u) = queue.pop() {
                if std::mem::replace(&mut seen[u as usize], true) {
                    continue;
                }
                queue.extend(successors(u).iter().map(|&i| arcs[i as usize].1));
            }
        }
        seen
    };
    let seen = walk(
        items(base, "commands")
            .iter()
            .filter_map(|c| nodes.get(prop(get(c, "root")).as_ref()).copied())
            .collect(),
    );
    let by_lib = walk(
        items(base, "functions")
            .iter()
            .zip(&fn_nodes)
            .filter(|&(f, &u)| !seen[u as usize] && lib_trait(f).is_some())
            .map(|(_, &u)| u)
            .collect(),
    );
    let mut orphan: Vec<Option<&Value>> = Vec::new();
    let (mut library, mut under) = (0usize, 0usize);
    let mut traits: IndexMap<&str, usize> = IndexMap::new();
    for (f, &u) in items(base, "functions").iter().zip(&fn_nodes) {
        if seen[u as usize] {
            continue;
        }
        match (lib_trait(f), by_lib[u as usize]) {
            (Some(t), _) => {
                library += 1;
                *traits.entry(t).or_default() += 1;
            }
            (None, true) => under += 1,
            (None, false) => orphan.push(get(f, "id")),
        }
    }
    Unreached {
        orphan,
        library,
        under,
        traits,
    }
}

/// Reports the unreachable functions (`fn_unreachable`) and the library-called ones
/// (`fn_library_called`).
fn report_unreached(ck: &mut Checker, u: Unreached<'_>) {
    let Unreached {
        orphan,
        library,
        under,
        traits,
    } = u;
    if !orphan.is_empty() {
        let shown: Vec<String> = orphan.iter().take(8).map(|v| join_item(*v)).collect();
        ck.warn(
            "fn_unreachable",
            "base",
            Value::Null,
            format!(
                "어느 커맨드에서도 닿지 않는 함수 {}개 ({}{}){}",
                orphan.len(),
                shown.join(", "),
                if orphan.len() > 8 { ", …" } else { "" },
                if library > 0 {
                    ". 라이브러리가 부르는 구현과 그 아래 함수는 따로 셈 (fn_library_called)"
                } else {
                    ""
                }
            ),
        );
    }
    if library > 0 {
        // most implementations first; a tie keeps the order the traits first appear in
        let mut top: Vec<(&str, usize)> = traits.into_iter().collect();
        top.sort_by_key(|a| std::cmp::Reverse(a.1));
        let shown: Vec<String> = top
            .iter()
            .take(5)
            .map(|(t, n)| format!("{} {n}", t.rsplit("::").next().unwrap_or(t)))
            .collect();
        ck.info(
            "fn_library_called",
            "base",
            Value::Null,
            format!(
                "어느 커맨드에서도 닿지 않는 라이브러리가 부르는 구현 {library}개, 그 구현에서만 닿는 함수 {under}개 ({}{})",
                shown.join(", "),
                if top.len() > 5 { ", …" } else { "" }
            ),
        );
    }
}

/// Record counts in the base snapshot.
fn base_stats(d: &Value, base: &Value) -> Map<String, Value> {
    let mut stats = Map::new();
    let count = |v: &Value, k: &str| Value::from(items(v, k).len());
    stats.insert("functions".into(), count(base, "functions"));
    stats.insert("edges".into(), count(base, "edges"));
    stats.insert("commands".into(), count(base, "commands"));
    stats.insert("commits".into(), count(d, "commits"));
    stats.insert("tests".into(), count(d, "tests"));
    stats.insert("couplings".into(), count(d, "couplings"));
    stats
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
        || {
            let mut w = Checker::default();
            w.walk(d, "root", &Path::Root, "root");
            w
        },
        || checks(&mut ck, d, base, base_sha, &crates),
    );
    ck.errors.extend(walked.errors);
    ck.warnings.extend(walked.warnings);
    ck.infos.extend(walked.infos);
    report_unreached(&mut ck, unreached);

    finish(ck, base_stats(d, base))
}

/// The checks of [`validate`] from the base functions to the state chart, and the functions no
/// command reaches in the base snapshot (found beside the checks after the replay).
fn checks<'a>(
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
    let base_edges = edges.clone();
    let cmds = check_base_commands(ck, base, &ids);

    let mut state = Replay {
        ids,
        edges,
        stale,
        cmds,
    };
    let shas = replay_commits(ck, d, base_sha, crates, &mut state);
    let ids = state.ids;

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
                check_statechart(ck, sc, &ids, items(d, "tests"));
            }
        },
    );
    ck.hashes = FxHashMap::default();
    unreached
}
