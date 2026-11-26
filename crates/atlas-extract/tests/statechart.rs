//! fixtures/statechart-strata: the statechart files and trace.json against the hand-written
//! answer (expected.json), and one case per problem code.
use atlas_extract::statechart::{self, Files, Problem, label_lines, parse_dot, parse_spec};
use atlas_model::Atlas;
use pretty_assertions::assert_eq;
use serde_json::Value;
use std::path::PathBuf;

/// A Markdown code fence.
const FENCE: &str = "\u{60}\u{60}\u{60}";

fn fixture(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/statechart-strata")
        .join(rel)
}

fn json(rel: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(fixture(rel)).unwrap()).unwrap()
}

/// The fixture data without its chart: what the chart is made against.
fn atlas() -> Atlas {
    let mut v = json("atlas-data.json");
    v.as_object_mut().unwrap().remove("statechart");
    Atlas::from_value(v).unwrap()
}

fn files() -> Files {
    Files::read(&fixture("statechart")).unwrap()
}

type Made = Result<atlas_model::schema::Statechart, Vec<Problem>>;

fn codes(r: Made) -> Vec<&'static str> {
    r.expect_err("problems").iter().map(|p| p.code).collect()
}

#[test]
fn fixture_gives_the_hand_written_chart() {
    let sc = statechart::read_dir(&fixture("statechart"), &atlas()).unwrap();
    assert_eq!(
        serde_json::to_value(&sc).unwrap(),
        json("expected.json")["statechart"]
    );
    // and the data holds that chart
    assert_eq!(
        serde_json::to_value(&sc).unwrap(),
        json("atlas-data.json")["statechart"]
    );
}

#[test]
fn spec_parts() {
    let mut problems = Vec::new();
    let spec = parse_spec(&files().spec, None, &mut problems);
    assert!(problems.is_empty(), "{problems:?}");
    assert_eq!(spec.module, "ObjectLifecycle");
    assert_eq!(spec.variables, ["leader", "follower"]);
    assert_eq!(
        spec.actions,
        [
            "Put",
            "Replicate",
            "Delete",
            "Purge",
            "Repair",
            "Crash",
            "Expire"
        ]
    );
    assert_eq!(spec.invariants, ["TypeOK", "NoResurrection"]);
    assert_eq!(
        spec.definitions,
        [
            "vars",
            "Vals",
            "TypeOK",
            "Init",
            "Put",
            "Replicate",
            "Delete",
            "Purge",
            "Repair",
            "Crash",
            "Expire",
            "Next",
            "Spec",
            "NoResurrection"
        ]
    );
}

#[test]
fn spec_comments_strings_cfg_and_local() {
    let tla = r#"---- MODULE M ----
VARIABLE x
VARIABLES y,
          z
(* Hidden == x' = 1   (* nested *) still a comment *)
\* Fake == x' = 2
LOCAL Inc(n) == x' = x + n /\ UNCHANGED <<y, z>>
Name == "it's not a prime"
Keep == UNCHANGED <<x, y, z>>
f[i \in 1..3] == i
Next == \E n \in 1..2: Inc(n)
  \/ Keep
====
After == x' = 9
"#;
    let cfg = "INIT Init\nNEXT Next\nINVARIANTS\n  Name\n  Keep\nPROPERTY P\n";
    let mut problems = Vec::new();
    let spec = parse_spec(tla, Some(cfg), &mut problems);
    assert_eq!(spec.variables, ["x", "y", "z"]);
    assert_eq!(spec.actions, ["Inc", "Keep"]);
    assert_eq!(spec.definitions, ["Inc", "Name", "Keep", "f", "Next"]);
    assert_eq!(spec.invariants, ["Name", "Keep"]);
    assert!(problems.is_empty(), "{problems:?}");
    // an invariant that is not defined, and no MODULE line
    let mut problems = Vec::new();
    parse_spec("VARIABLE x\n\\* INVARIANT Gone\n", None, &mut problems);
    let got: Vec<&str> = problems.iter().map(|p| p.code).collect();
    assert_eq!(got, ["tla_module_missing", "tla_invariant_unknown"]);
}

#[test]
fn dot_reading() {
    let dot = parse_dot(&files().dot).unwrap();
    assert_eq!(dot.nodes.len(), 6, "the legend's nodes are left out");
    assert_eq!(dot.edges.len(), 9);
    let text = r#"/* header */
# preprocessor line
digraph "G" {
  graph [rankdir=LR]; node [shape=box]
  a [label="one" + " two"]; b:p1:n -> c -> a [label=Go]
  // a comment
  d [label=<<b>html</b>>, style="rounded,filled"]
  subgraph cluster_x { e -> -5 [label="Stop(n)"] }
  subgraph cluster_legend { Go [style=filled] }
  rank = same
}"#;
    let d = parse_dot(text).unwrap();
    let ids: Vec<&str> = d.nodes.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(ids, ["a", "b", "c", "d", "e", "-5"]);
    assert_eq!(d.nodes[0].1, [("label".to_string(), "one two".to_string())]);
    assert_eq!(d.nodes[3].1[0].1, "<b>html</b>");
    let edges: Vec<(&str, &str)> = d
        .edges
        .iter()
        .map(|(a, b, _)| (a.as_str(), b.as_str()))
        .collect();
    assert_eq!(edges, [("b", "c"), ("c", "a"), ("e", "-5")]);
    for bad in [
        "digraph {",
        "graph { a -> }",
        "digraph { \"open }",
        "digraph { a } b",
        "digraph { a -> { b } }",
        "flow { }",
    ] {
        let e = parse_dot(bad).expect_err(bad);
        assert_eq!(e.code, "dot_syntax", "{bad}");
    }
}

#[test]
fn labels() {
    assert_eq!(
        label_lines(r#"/\\ x = \"a\"\n/\\ y = <<1,\n  2>>\l"#),
        [r#"x = "a""#, "y = <<1, 2>>"]
    );
    assert_eq!(label_lines("plain"), ["plain"]);
}

/// The fixture files with one of them changed.
fn with(change: impl FnOnce(&mut Files)) -> Made {
    let mut f = files();
    change(&mut f);
    statechart::build(&f, &atlas())
}

#[test]
fn dot_problems() {
    assert_eq!(
        codes(with(
            |f| f.dot = f.dot.replace("label=\"Crash\"", "label=\"Explode\"")
        )),
        ["dot_action_unknown"]
    );
    assert_eq!(
        codes(with(|f| f.dot = f.dot.replace("[label=\"Crash\",", "["))),
        ["dot_label_missing"]
    );
    assert_eq!(codes(with(|f| f.dot = "digraph {".into())), ["dot_syntax"]);
}

#[test]
fn trace_problems() {
    let trace = |edit: &dyn Fn(&mut Value)| {
        with(|f| {
            let mut v: Value = serde_json::from_str(&f.trace).unwrap();
            edit(&mut v);
            f.trace = v.to_string();
        })
    };
    assert_eq!(
        codes(trace(&|v| v["actions"]["Put"][1] = "engine_put_v2".into())),
        ["trace_fn_unknown"]
    );
    assert_eq!(
        codes(trace(
            &|v| v["invariants"]["TypeOK"][0] = "no_such_test".into()
        )),
        ["trace_fn_unknown"]
    );
    assert_eq!(
        codes(trace(
            &|v| v["actions"]["Teleport"] = serde_json::json!(["purge"])
        )),
        ["trace_action_unknown"]
    );
    assert_eq!(
        codes(trace(
            &|v| v["variables"]["clock"] = serde_json::json!(["x"])
        )),
        ["trace_variable_unknown"]
    );
    assert_eq!(
        codes(trace(
            &|v| v["invariants"]["Safe"] = serde_json::json!(["purge"])
        )),
        ["trace_invariant_unknown"]
    );
    for broken in [
        serde_json::json!({"action": {}}),
        serde_json::json!({"actions": {"Put": "put_object"}}),
        serde_json::json!({"actions": {"Put": {"functions": ["put_object"], "sure": true}}}),
        serde_json::json!({"variables": {"leader": [1]}}),
        serde_json::json!([]),
    ] {
        assert_eq!(
            codes(trace(&|v| *v = broken.clone())),
            ["trace_json"],
            "{broken}"
        );
    }
    assert_eq!(codes(with(|f| f.trace = "{".into())), ["trace_json"]);
    // an action left out of trace.json has no functions; that is a report, not a problem
    let sc = trace(&|v| {
        v["actions"].as_object_mut().unwrap().remove("Delete");
    })
    .unwrap();
    assert_eq!(sc.actions[2].name, "Delete");
    assert!(sc.actions[2].functions.is_empty());
}

#[test]
fn symbols_resolve_to_ids() {
    let symbol = "rust-analyzer cargo strata-api 0.9.0 routes/objects/put_object().";
    let atlas = atlas();
    let put = atlas
        .base
        .functions
        .iter()
        .find(|x| x.id == "put_object")
        .unwrap();
    assert_eq!(put.symbol.as_deref(), Some(symbol));
    let sc = with(|f| {
        f.trace = f.trace.replace("\"put_object\"", &format!("\"{symbol}\""));
    });
    assert_eq!(sc.unwrap().actions[0].functions[0], "put_object");
}

#[test]
fn bug_paths() {
    let report = files().report.unwrap();
    // the same path written as one line of actions
    let sc = with(|f| {
        f.report = Some("## 버그 경로\n\n버그 경로: Put -> Replicate → Delete, Purge\n".into())
    })
    .unwrap();
    let want = json("expected.json")["statechart"]["bug"]["states"].clone();
    assert_eq!(
        serde_json::to_value(&sc.bug.as_ref().unwrap().states).unwrap(),
        want
    );
    assert_eq!(sc.bug.unwrap().invariant, None);
    // no report, or a report without a path
    assert_eq!(with(|f| f.report = None).unwrap().bug, None);
    assert_eq!(
        with(|f| f.report = Some("# 결과\n위반 없음\n".into()))
            .unwrap()
            .bug,
        None
    );
    // a state the graph does not have
    assert_eq!(
        codes(with(|f| f.report = Some(
            report.replace("/\\ leader = \"tomb\"", "/\\ leader = \"gone\"")
        ))),
        ["bug_state_unknown"]
    );
    // a step that is no transition: Purge named where Delete happened
    assert_eq!(
        codes(with(
            |f| f.report = Some(report.replace("State 4: <Delete", "State 4: <Purge"))
        )),
        ["bug_step_unknown"]
    );
    assert_eq!(
        codes(with(
            |f| f.report = Some("버그 경로: Put -> Delete\n".into())
        )),
        ["bug_step_unknown"]
    );
    assert_eq!(
        codes(with(|f| f.report = Some(
            report.replace("Invariant NoResurrection", "Invariant Liveness")
        ))),
        ["bug_invariant_unknown"]
    );
    // a trace that ends in a loop back stops there
    let end = format!("{FENCE}\n\n## 고칠 곳");
    let looped = report.replace(&end, &format!("\n6: Back to state 3\n{end}"));
    assert_ne!(looped, report);
    let bug = with(|f| f.report = Some(looped)).unwrap().bug.unwrap();
    assert_eq!(bug.actions.len(), 4);
}

#[test]
fn missing_files() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("statechart-empty");
    std::fs::create_dir_all(&dir).unwrap();
    let got: Vec<&str> = Files::read(&dir)
        .unwrap_err()
        .iter()
        .map(|p| p.code)
        .collect();
    assert_eq!(
        got,
        ["sc_file_missing", "sc_file_missing", "sc_file_missing"]
    );
}
