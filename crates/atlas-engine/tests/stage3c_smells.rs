//! Structural smells (C10: `smells`) over small hand-made atlases: one test per detector, then
//! the filters and the ordering.

use atlas_engine::{
    Engine, SmellItem, SmellKind, SmellOptions, SmellSeverity, SmellsResult, build_refs_index,
    compute_static_metrics, smells,
};
use atlas_model::Atlas;
use atlas_model::schema::{RefIndex, RefKind, RefSymbol, RefUse};

use serde_json::{Value, json};

/// Function `id` of crate `core` at line 1 of `file`, with a hash of its own; `extra` replaces
/// fields (`endLine` gives the line count).
fn func(id: &str, file: &str, extra: Value) -> Value {
    let mut f = json!({"id": id, "crate": "core", "name": id, "file": file, "line": 1,
        "code": format!("void {id}() {{}}"), "hash": format!("h-{id}")});
    for (k, v) in extra.as_object().expect("object") {
        f[k] = v.clone();
    }
    f
}

fn call(from: &str, to: &str) -> Value {
    json!({"from": from, "to": to, "kind": "call"})
}

/// `top` adds top-level fields (`tests`, `couplings`, `surfaces`).
fn atlas(functions: Vec<Value>, edges: Vec<Value>, commands: Value, top: Value) -> Atlas {
    let mut doc = json!({
        "schema": atlas_model::SCHEMA, "repo": {"name": "t"},
        "crates": [{"id": "core", "name": "core"}, {"id": "ui", "name": "ui"}],
        "base": {"commit": {"sha": "c0"}, "functions": functions, "edges": edges,
            "commands": commands},
    });
    for (k, v) in top.as_object().expect("object") {
        doc[k] = v.clone();
    }
    Atlas::from_value(doc).expect("atlas")
}

fn plain(functions: Vec<Value>, edges: Vec<Value>) -> Atlas {
    atlas(functions, edges, json!([]), json!({}))
}

fn run(a: &Atlas, opts: &SmellOptions) -> SmellsResult {
    let engine = Engine::new(a).expect("engine");
    let view = engine.view(0);
    let index = build_refs_index(a);
    smells(
        a,
        &view,
        &compute_static_metrics(a, &view),
        Some(&index),
        opts,
    )
}

fn only(a: &Atlas, kind: SmellKind) -> Vec<SmellItem> {
    let opts = SmellOptions {
        kind: Some(kind),
        ..SmellOptions::default()
    };
    run(a, &opts).items
}

fn targets(items: &[SmellItem]) -> Vec<&str> {
    items.iter().map(|i| i.target.as_str()).collect()
}

const HIGH: SmellSeverity = SmellSeverity::High;
const MEDIUM: SmellSeverity = SmellSeverity::Medium;
const LOW: SmellSeverity = SmellSeverity::Low;

/// `n` callers of `to` named `<to>_c<i>`, spread over `files` files and both crates.
fn callers(to: &str, n: usize, files: usize, functions: &mut Vec<Value>, edges: &mut Vec<Value>) {
    for i in 0..n {
        let id = format!("{to}_c{i}");
        let file = format!("src/{to}/f{}.cpp", i % files);
        let krate = if i % 2 == 0 { "core" } else { "ui" };
        functions.push(func(&id, &file, json!({"crate": krate})));
        edges.push(call(&id, to));
    }
}

#[path = "stage3c_smells/loops.rs"]
mod loops;
#[path = "stage3c_smells/scope.rs"]
mod scope;
#[path = "stage3c_smells/structure.rs"]
mod structure;
