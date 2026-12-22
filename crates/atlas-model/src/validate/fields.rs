use crate::TEST_DEP_KINDS;

/// What a known field must hold.
#[derive(Clone, Copy)]
pub(super) enum Ty {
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
pub(super) enum Need {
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
/// `refUse.access`: a bitmask of read, write and may-write.
pub(super) const REF_ACCESS: Ty = Ty::UInt(7);
const SC_VARIABLE: Ty = Ty::Obj("scVariable");
const SC_STATE: Ty = Ty::Obj("scState");
const SC_TRANSITION: Ty = Ty::Obj("scTransition");
const SC_ACTION: Ty = Ty::Obj("scAction");
const SC_INVARIANT: Ty = Ty::Obj("scInvariant");

pub(super) type Fields = &'static [(&'static str, Ty, Need)];

/// Every field the schema knows, per record kind (docs/DATA-SCHEMA.md 2~7장), in the order the
/// walk visits children. The typed records in schema.rs read exactly what passes this table.
pub(super) fn fields(kind: &str) -> Fields {
    root_fields(kind)
        .or_else(|| graph_fields(kind))
        .or_else(|| history_fields(kind))
        .or_else(|| test_fields(kind))
        .or_else(|| policy_ui_fields(kind))
        .or_else(|| chart_fields(kind))
        .unwrap_or_else(|| unreachable!("unknown record kind {kind}"))
}

fn root_fields(kind: &str) -> Option<Fields> {
    Some(match kind {
        "root" => &[
            ("schema", Ty::Any, Checked),
            ("repo", Ty::Obj("repo"), Checked),
            ("index", Ty::Obj("index"), Optional),
            ("snapshot", Ty::Obj("snapshot"), Optional),
            ("compileConfig", Ty::Obj("compileConfig"), Optional),
            ("surfaces", Ty::Arr(&PUBLIC_SURFACE), Optional),
            ("refs", Ty::Obj("refIndex"), Optional),
            ("fileHashes", Ty::Obj("fileHashes"), Optional),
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
            ("library", Ty::Bool, Optional),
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
            ("units", Ty::Arr(&STR), Optional),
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
            ("access", REF_ACCESS, Optional),
            ("lines", Ty::Arr(&U32), Optional),
        ],
        "crate" => &[("id", STR, Required), ("name", STR, Checked)],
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
        _ => return None,
    })
}

fn graph_fields(kind: &str) -> Option<Fields> {
    Some(match kind {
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
            ("unindexedCalls", U32, Optional),
            ("externalCalls", U32, Optional),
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
            ("cond", STR, Optional),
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
        _ => return None,
    })
}

fn history_fields(kind: &str) -> Option<Fields> {
    Some(match kind {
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
        _ => return None,
    })
}

fn test_fields(kind: &str) -> Option<Fields> {
    Some(match kind {
        "testPackage" => &[
            ("name", STR, Required),
            ("dir", STR, Required),
            ("deps", Ty::Arr(&STR), Optional),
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
        _ => return None,
    })
}

fn policy_ui_fields(kind: &str) -> Option<Fields> {
    Some(match kind {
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
        _ => return None,
    })
}

fn chart_fields(kind: &str) -> Option<Fields> {
    Some(match kind {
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
        _ => return None,
    })
}
