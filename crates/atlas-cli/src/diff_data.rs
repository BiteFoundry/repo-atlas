//! `repo-atlas diff-data`: two atlas files, or one and a delta over it, compared as call graphs
//! (atlas-engine's `graph_diff`).

use crate::{Failure, Format, read_graph_records};
use anyhow::{Context, bail};
use atlas_engine::{AtlasDelta, DeltaApplyOutcome, GraphDiffOptions, apply_delta, compare_graphs};
use atlas_model::{Atlas, CallGraph};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::Write;
use std::mem::ManuallyDrop;
use std::path::Path;

/// `base` with the delta in `path` applied. A delta made against another base is a usage problem
/// (exit 2).
fn apply(base: &Atlas, path: &Path) -> anyhow::Result<Atlas> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("{} 읽기 실패", path.display()))?;
    let delta: AtlasDelta = serde_json::from_str(&text)
        .with_context(|| format!("{} delta 형식 오류", path.display()))?;
    match apply_delta(base, &delta) {
        DeltaApplyOutcome::Applied { atlas, .. } => Ok(*atlas),
        DeltaApplyOutcome::Mismatch { reason } => {
            bail!(
                "{}: 이 기준에 적용할 수 없는 delta ({reason})",
                path.display()
            )
        }
    }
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

/// Exit 0, or 1 when `--expect refactor` found a violation. The head is the `head` file, or
/// `base` with the `delta` file applied; the command line gives exactly one of the two.
pub(crate) fn run(
    base: &Path,
    head: Option<&Path>,
    delta: Option<&Path>,
    format: Format,
    renames_arg: Option<&str>,
    expect_refactor: bool,
    stdout: &mut impl Write,
) -> Result<(), Failure> {
    let o = GraphDiffOptions {
        renames: renames_arg.map(renames).transpose()?.unwrap_or_default(),
        expect_refactor,
    };
    let (base, head) = match delta {
        Some(delta) => {
            let base = if base.metadata().is_ok_and(|m| m.is_file())
                && atlas_model::binary::is_abin(base)
            {
                ManuallyDrop::new(crate::read_checked(base)?)
            } else {
                ManuallyDrop::new(read_graph_records(base)?)
            };
            let head = ManuallyDrop::new(apply(&base, delta)?);
            (CallGraph::of(&base), CallGraph::of(&head))
        }
        None => crate::read_graph_pair(base, head.context("head 파일이나 --delta가 필요")?)?,
    };
    // The process ends after this command: leave the records to it instead of freeing each string.
    let (base, head) = (ManuallyDrop::new(base), ManuallyDrop::new(head));
    // The report borrows its records from the inputs and is written straight from them.
    let d = compare_graphs(&base, &head, &o);
    match format {
        Format::Text => {
            let d = serde_json::to_value(&d).context("비교 결과")?;
            stdout.write_all(text(&d).as_bytes())
        }
        Format::Json => crate::write_pretty_line(stdout, &d),
    }
    .context("출력 실패")?;
    if d.refactor_failed() {
        return Err(Failure::Data);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::read_atlas;
    use atlas_engine::graph_diff;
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
        let code = code(run(
            base,
            Some(head),
            None,
            format,
            renames,
            expect,
            &mut out,
        ));
        (code, String::from_utf8(out).expect("UTF-8"))
    }

    fn code(r: Result<(), Failure>) -> u8 {
        match r {
            Ok(()) => 0,
            Err(Failure::Data) => 1,
            Err(Failure::Other(_)) => 2,
        }
    }

    /// The file of the delta that turns the atlas in `from` into the one in `to`.
    fn delta_file(name: &str, from: &Path, to: &Path) -> std::path::PathBuf {
        let (from, to) = (read_atlas(from).expect("from"), read_atlas(to).expect("to"));
        let delta = atlas_engine::compute_delta(&from, &to, None);
        let path = std::env::temp_dir().join(format!(
            "atlas-diff-data-{}-delta-{name}.json",
            std::process::id()
        ));
        std::fs::write(&path, serde_json::to_string(&delta).expect("delta json")).expect("write");
        path
    }

    #[test]
    fn reading_duplicate_fields_still_uses_the_last_value() {
        let path = file("duplicate", &[], &[]);
        let original = std::fs::read_to_string(&path).unwrap();
        let duplicate = original.replacen('{', r#"{"schema":"obsolete","#, 1);
        std::fs::write(&path, duplicate).unwrap();
        assert_eq!(
            read_atlas(&path).unwrap(),
            Atlas::from_json(&original).unwrap()
        );
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn large_file_pair_matches_a_full_decode_and_preserves_error_order() {
        let base = file("large-base", &[], &[("f", "a")]);
        let head = file("large-head", &["g"], &[("g", "a")]);
        let mut a = read_atlas(&base).unwrap();
        let b = read_atlas(&head).unwrap();
        a.base.functions[0].code = "line\n".repeat(65536);
        a.base.functions[0].hash = "changed".into();
        let expected = graph_diff(&a, &b, &GraphDiffOptions::default());
        let json = serde_json::to_string(&a).unwrap();
        let duplicate = json.replacen('{', r#"{"schema":"old","#, 1);
        std::fs::write(&base, duplicate).unwrap();
        let (code, out) = exit(&base, &head, Format::Json, None, false);
        assert_eq!(code, 0);
        assert_eq!(out, atlas_engine::golden::to_text(&expected));

        std::fs::write(&base, format!("{json} garbage")).unwrap();
        std::fs::write(&head, "bad").unwrap();
        let err = crate::read_graph_pair(&base, &head).unwrap_err();
        assert!(err.to_string().contains(base.to_str().unwrap()));
        std::fs::remove_file(base).unwrap();
        std::fs::remove_file(head).unwrap();
    }

    #[test]
    fn delta_gives_the_head_file_answer_and_exit_2_on_another_base() {
        let base = file("d-base", &[], &[("f", "a"), ("f", "b")]);
        let extracted = file("d-extracted", &["g"], &[("f", "g"), ("g", "a"), ("g", "b")]);
        let lost = file("d-lost", &[], &[("f", "a")]);
        let with = |delta: &Path, base: &Path, expect| {
            let mut out = Vec::new();
            let r = run(
                base,
                None,
                Some(delta),
                Format::Json,
                None,
                expect,
                &mut out,
            );
            (code(r), String::from_utf8(out).expect("UTF-8"))
        };
        let strip = |out: &str| {
            let mut d: Value = serde_json::from_str(out).expect("json");
            d["head"]["commit"] = Value::Null; // the applied head keeps the base's commit
            d
        };

        let to_extracted = delta_file("extracted", &base, &extracted);
        let (code_delta, out) = with(&to_extracted, &base, true);
        let (code_file, want) = exit(&base, &extracted, Format::Json, None, true);
        assert_eq!((code_delta, code_file), (0, 0), "{out}");
        assert_eq!(strip(&out), strip(&want));
        assert_eq!(strip(&out)["functions"]["added"][0]["id"], "g");

        let to_lost = delta_file("lost", &base, &lost);
        let (code_delta, out) = with(&to_lost, &base, true);
        assert_eq!(code_delta, 1, "{out}");
        assert_eq!(strip(&out)["refactorCheck"]["violations"][0]["to"], "b");
        assert_eq!(with(&to_lost, &base, false).0, 0);

        // made against `extracted` (4 functions), given the 3-function base; and not a delta
        let other = delta_file("other", &extracted, &lost);
        assert_eq!(with(&other, &base, true), (2, String::new()));
        assert_eq!(with(&base, &base, true).0, 2);
        for p in [base, extracted, lost, to_extracted, to_lost, other] {
            let _ = std::fs::remove_file(p);
        }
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
