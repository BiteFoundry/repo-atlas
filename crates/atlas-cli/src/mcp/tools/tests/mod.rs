mod coverage;
mod freshness;
mod graph;
mod paths;
mod protocol;

use super::*;
use atlas_engine::Engine;
use atlas_model::schema::{BaseCommit, Repo};
use std::path::PathBuf;

fn fixture(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(rel)
}

fn read(rel: &str) -> Value {
    let text = std::fs::read_to_string(fixture(rel)).expect(rel);
    serde_json::from_str(&text).expect(rel)
}

/// The tools on the last snapshot, as `mcp::run` serves them.
fn with_view<R>(atlas: &Atlas, f: impl FnOnce(&View<'_>) -> R) -> R {
    let engine = Engine::new(atlas).expect("engine");
    let view = engine.view(engine.history().len() - 1);
    f(&view)
}

fn ok(r: ToolCallResult) -> Value {
    match r {
        ToolCallResult::Ok(v) => v,
        other => panic!("not Ok: {other:?}"),
    }
}

fn tool_error(r: ToolCallResult) -> String {
    match r {
        ToolCallResult::ToolError(m) => m,
        other => panic!("not ToolError: {other:?}"),
    }
}

/// Functions named after the last `::` part of their id, in crate `app`.
fn small(ids: &[&str], edges: Value, commands: &[(&str, &str)]) -> Atlas {
    let functions: Vec<Value> = ids
        .iter()
        .map(|id| {
            json!({"id": id, "crate": "app", "name": id.rsplit("::").next(), "file": "src/lib.rs",
                       "line": 1, "code": "", "hash": ""})
        })
        .collect();
    let commands: Vec<Value> = commands
            .iter()
            .map(|(id, root)| json!({"id": id, "group": "bin", "verb": "RUN", "label": id, "root": root}))
            .collect();
    Atlas::from_value(json!({
            "schema": atlas_model::SCHEMA,
            "repo": {"name": "t"},
            "crates": [{"id": "app", "name": "app"}],
            "base": {"commit": {"sha": "abc"}, "functions": functions, "edges": edges, "commands": commands},
        }))
        .expect("atlas")
}

/// atlas-engine's context case: `nested` goes on to `BgImpl::run` only in the product context
/// (c0) and to `InlineImpl::run` only in the driver context (c1).
fn context_atlas() -> Atlas {
    small(
        &[
            "app::prod_main",
            "app::driver_entry",
            "app::dispatch",
            "app::nested",
            "app::BgImpl::run",
            "app::InlineImpl::run",
        ],
        json!([
            {"from": "app::prod_main", "to": "app::dispatch", "kind": "spawn", "ctx": [{"to": "c0"}]},
            {"from": "app::driver_entry", "to": "app::dispatch", "kind": "call", "ctx": [{"to": "c1"}]},
            {"from": "app::dispatch", "to": "app::nested", "kind": "call",
             "ctx": [{"from": "c0", "to": "c0"}, {"from": "c1", "to": "c1"}]},
            {"from": "app::nested", "to": "app::BgImpl::run", "kind": "dyn", "conf": "inferred",
             "ctx": [{"from": "c0"}]},
            {"from": "app::nested", "to": "app::InlineImpl::run", "kind": "dyn", "conf": "inferred",
             "ctx": [{"from": "c1"}]},
        ]),
        &[("bin:prod", "app::prod_main")],
    )
}

/// An atlas of the function records given (crate app), with edges and no command.
fn records(functions: Value, edges: Value) -> Atlas {
    Atlas::from_value(json!({
        "schema": atlas_model::SCHEMA,
        "repo": {"name": "t"},
        "crates": [{"id": "app", "name": "app"}],
        "base": {"commit": {"sha": "abc"}, "functions": functions, "edges": edges, "commands": []},
    }))
    .expect("atlas")
}

fn record(id: &str, symbol: &str, code: &str) -> Value {
    json!({"id": id, "symbol": symbol, "crate": "app", "name": id.split('(').next(), "file": "src/a.cc",
               "line": 3, "code": code, "hash": "h"})
}

/// `Impl::run` and `Mid::run` override the pure virtual `Base::run`, which has no record;
/// `Leaf::run` overrides `Mid::run`.
fn override_atlas() -> Atlas {
    let overrides = |symbol: &str, name: &str| json!([{"symbol": symbol, "name": name}]);
    let mut run = record(
        "Impl::run()",
        "c:@S@Impl@F@run#",
        "void Impl::run()\n    const override\n{ go(); }",
    );
    run["endLine"] = json!(5);
    run["unresolvedCalls"] = json!(0);
    run["indirectCalls"] = json!(0);
    run["unindexedCalls"] = json!(0);
    run["meta"] = json!({"access": "public", "qualifiers": ["virtual", "const"],
                             "overrides": overrides("c:@S@Base@F@run#", "Base::run")});
    let mut mid = record("Mid::run()", "c:@S@Mid@F@run#", "void Mid::run() {}");
    mid["meta"] = json!({"overrides": overrides("c:@S@Base@F@run#", "Base::run")});
    let mut leaf = record("Leaf::run()", "c:@S@Leaf@F@run#", "void Leaf::run() {}");
    leaf["unresolvedCalls"] = json!(2);
    leaf["indirectCalls"] = json!(0);
    leaf["meta"] = json!({"overrides": overrides("c:@S@Mid@F@run#", "Mid::run")});
    let over = |n: u32, arg: &str| {
        record(
            &format!("over({arg})"),
            &format!("c:@F@over#{n}"),
            &format!("int over({arg} a)\n{{ return 0; }}"),
        )
    };
    records(
        json!([run, mid, leaf, over(1, "int"), over(2, "double")]),
        json!([]),
    )
}

/// The fields `keys` (space-separated) of `v`, as one array.
fn pick(v: &Value, keys: &str) -> Value {
    keys.split_whitespace().map(|k| v[k].clone()).collect()
}
