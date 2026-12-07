//! `repo-atlas diff-data`: two atlas files compared as call graphs (atlas-engine's `graph_diff`).

use crate::{Failure, Format};
use anyhow::Context;
use atlas_engine::{GraphDiffOptions, graph_diff};
use atlas_model::Atlas;
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

/// The atlas in `path`. A file that does not read is a usage problem (exit 2), not a finding.
pub(crate) fn read_atlas(path: &Path) -> anyhow::Result<Atlas> {
    Atlas::from_value(crate::read_json(path)?)
        .with_context(|| format!("{} 데이터 읽기 실패", path.display()))
}

/// `--renames`: a JSON object of old → new symbol or id, written out or in a file.
fn renames(arg: &str) -> anyhow::Result<BTreeMap<String, String>> {
    let text = if arg.trim_start().starts_with('{') {
        arg.to_string()
    } else {
        std::fs::read_to_string(arg).with_context(|| format!("{arg} 읽기 실패"))?
    };
    serde_json::from_str(&text).context("--renames는 {\"옛 symbol/id\": \"새 symbol/id\"} JSON")
}

/// One listed function, edge, command or violation on a line.
fn line(v: &Value) -> String {
    let s = |k: &str| v[k].as_str().unwrap_or_default();
    if let Some(id) = v.as_str() {
        id.into()
    } else if v.get("command").is_some() {
        format!(
            "{} +{} -{}",
            s("command"),
            v["addedCount"],
            v["removedCount"]
        )
    } else if v.get("from").is_some() {
        format!("{} -> {} ({}{})", s("from"), s("to"), s("kind"), s("only"))
    } else {
        format!("{} ({}:{})", s("id"), s("file"), v["line"])
    }
}

fn text(d: &Value) -> String {
    let mut out = String::new();
    for side in ["base", "head"] {
        let h = &d[side];
        let id = h["snapshot"]["id"]
            .as_str()
            .or(h["commit"].as_str())
            .unwrap_or("?");
        out.push_str(&format!(
            "{side} {id}: 함수 {}, 엣지 {}, 파일 {}, crates {}\n",
            h["functionCount"], h["edgeCount"], h["fileCount"], h["crates"]
        ));
    }
    out.push_str(&format!(
        "공통 파일 {}, 메타데이터만 바뀐 엣지 {}\n",
        d["commonFileCount"], d["edgeMetadataChanged"]
    ));
    let mut list = |name: String, items: &Value| {
        let items = items.as_array().map(Vec::as_slice).unwrap_or_default();
        out.push_str(&format!("{name} {}\n", items.len()));
        items
            .iter()
            .for_each(|v| out.push_str(&format!("  {}\n", line(v))));
    };
    for group in ["functions", "edges", "commands"] {
        for (k, items) in d[group].as_object().into_iter().flatten() {
            list(format!("{group}.{k}"), items);
        }
    }
    if let Some(check) = d.get("refactorCheck") {
        list("refactorCheck.violations".into(), &check["violations"]);
        let verdict = if check["ok"] == true { "PASS" } else { "FAIL" };
        out.push_str(&format!(
            "refactorCheck {verdict}: {}\n",
            check["checked"].as_str().unwrap_or_default()
        ));
    }
    out
}

/// Exit 0, or 1 when `--expect refactor` found a violation.
pub(crate) fn run(
    base: &Path,
    head: &Path,
    format: Format,
    renames_arg: Option<&str>,
    expect_refactor: bool,
    stdout: &mut impl Write,
) -> Result<(), Failure> {
    let o = GraphDiffOptions {
        renames: renames_arg.map(renames).transpose()?.unwrap_or_default(),
        expect_refactor,
    };
    let d = graph_diff(&read_atlas(base)?, &read_atlas(head)?, &o);
    let shown = match format {
        Format::Text => text(&d),
        Format::Json => crate::json_value_pretty(&d) + "\n",
    };
    stdout.write_all(shown.as_bytes()).context("출력 실패")?;
    if d["refactorCheck"]["ok"] == false {
        return Err(Failure::Data);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// An atlas file of functions f, a, b (and `extra`) with the edges `(from, to)`.
    fn file(name: &str, extra: &[&str], edges: &[(&str, &str)]) -> std::path::PathBuf {
        let functions: Vec<Value> = (["f", "a", "b"].iter().chain(extra))
            .map(|id| {
                json!({"id": id, "crate": "app", "name": id, "file": "src/a.cc", "line": 1,
                       "code": "void x() {}", "hash": "h"})
            })
            .collect();
        let edges: Vec<Value> = (edges.iter())
            .map(|(from, to)| json!({"from": from, "to": to, "kind": "call"}))
            .collect();
        let atlas = json!({
            "schema": atlas_model::SCHEMA, "repo": {"name": "t"}, "crates": [{"id": "app", "name": "app"}],
            "base": {"commit": {"sha": name}, "functions": functions, "edges": edges, "commands": []},
        });
        let path = std::env::temp_dir().join(format!(
            "atlas-diff-data-{}-{name}.json",
            std::process::id()
        ));
        std::fs::write(&path, atlas.to_string()).expect("write atlas");
        path
    }

    /// The exit code `main` gives, and what was printed.
    fn exit(
        base: &Path,
        head: &Path,
        format: Format,
        renames: Option<&str>,
        expect: bool,
    ) -> (u8, String) {
        let mut out = Vec::new();
        let code = match run(base, head, format, renames, expect, &mut out) {
            Ok(()) => 0,
            Err(Failure::Data) => 1,
            Err(Failure::Other(_)) => 2,
        };
        (code, String::from_utf8(out).expect("UTF-8"))
    }

    #[test]
    fn exit_codes_are_0_pass_1_violation_2_unreadable() {
        let base = file("base", &[], &[("f", "a"), ("f", "b")]);
        let extracted = file("extracted", &["g"], &[("f", "g"), ("g", "a"), ("g", "b")]);
        let renamed = file("renamed", &["c"], &[("f", "c"), ("f", "b")]);
        let lost = file("lost", &[], &[("f", "a")]);

        let (code, out) = exit(&base, &extracted, Format::Json, None, true);
        let d: Value = serde_json::from_str(&out).expect("json");
        assert_eq!(
            (code, &d["refactorCheck"]["ok"]),
            (0, &json!(true)),
            "{out}"
        );
        assert_eq!(d["functions"]["added"][0]["id"], "g");
        // a → c: a violation until --renames names it, inline or from a file
        assert_eq!(exit(&base, &renamed, Format::Text, None, true).0, 1);
        assert_eq!(
            exit(&base, &renamed, Format::Text, Some(r#"{"a": "c"}"#), true).0,
            0
        );
        let map = std::env::temp_dir().join(format!(
            "atlas-diff-data-{}-renames.json",
            std::process::id()
        ));
        std::fs::write(&map, r#"{"a": "c"}"#).expect("write renames");
        assert_eq!(exit(&base, &renamed, Format::Text, map.to_str(), true).0, 0);

        let (code, out) = exit(&base, &lost, Format::Text, None, true);
        assert_eq!(code, 1);
        for want in [
            "base base: 함수 3, 엣지 2, 파일 1, crates [\"app\"]\n",
            "edges.removed 1\n  f -> b (call)\n",
            "functions.semanticOnly 2\n  f (src/a.cc:1)\n  b (src/a.cc:1)\n",
            "refactorCheck.violations 1\n  f -> b (base)\nrefactorCheck FAIL: call-graph (direct edges)\n",
        ] {
            assert!(out.contains(want), "{want}\n{out}");
        }
        // without --expect a difference is not a failure
        assert_eq!(exit(&base, &lost, Format::Text, None, false).0, 0);

        let missing = std::env::temp_dir().join("atlas-diff-data-no-such-file.json");
        assert_eq!(exit(&base, &missing, Format::Text, None, true).0, 2);
        assert_eq!(exit(&map, &base, Format::Text, None, false).0, 2);
        assert_eq!(
            exit(&base, &lost, Format::Text, Some("{not json"), false).0,
            2
        );
        for p in [base, extracted, renamed, lost, map] {
            let _ = std::fs::remove_file(p);
        }
    }
}
