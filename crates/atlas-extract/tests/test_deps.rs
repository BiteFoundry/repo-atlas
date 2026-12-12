//! End-to-end regression tests for:
//! 1. Serde field rename & nested serde types (with negative controls in the same file)
//! 2. Product `const`/`static`, chained constants, getter-read constants, and local shadowing
//! 3. Dev-only crate helpers & integration-test helpers (with product-graph isolation)
//! 4. Commit-scoped test history, same-name identity across crates and test targets,
//!    before/after `history::extend` (`--append`), and legacy atlas migration.
//! 5. Rust `include_str!` direct literal input-file tracking, same-basename different-directory
//!    disambiguation, per-commit/`--append` parity, JSON `inputFile` reason, and legacy compat.
use atlas_common::config::Config;
use atlas_common::history::{
    Step, assemble, extend, extend_with_tip_tests, last_snapshot, needs_legacy_test_upgrade,
};
use atlas_engine::{Engine, Reason};
use atlas_extract::Input;
use atlas_extract::index::{Def, Document, Index, Info, Kind, Pos, Range, Ref, Sym};
use atlas_extract::workspace::{Package, Target, Workspace};
use atlas_model::packed::{decode_with_code, encode};
use atlas_model::schema::{Atlas, BaseCommit, FileChange, Repo, Test, TestDep, TestDepKind};
use atlas_model::validate;
use pretty_assertions::assert_eq;

use std::collections::HashMap;

/// The atlas as a packed bundle keeps it: without the end lines and the call places, which the
/// page does not use.
fn as_packed(atlas: &Atlas) -> Atlas {
    fn strip(v: &mut serde_json::Value) {
        if let Some(record) = v.as_object_mut() {
            record.remove("endLine");
            record.remove("sites");
            record.values_mut().for_each(strip);
        } else if let Some(list) = v.as_array_mut() {
            list.iter_mut().for_each(strip);
        }
    }
    let mut v = serde_json::to_value(atlas).unwrap();
    strip(&mut v);
    Atlas::from_value(v).unwrap()
}

fn sym(pkg: &str, desc: &str) -> Sym {
    format!("rust-analyzer cargo {pkg} 0.1.0 {desc}").into()
}

fn pos_of(src: &str, needle: &str, nth: usize, skip: u32) -> Pos {
    let i = src
        .match_indices(needle)
        .nth(nth)
        .unwrap_or_else(|| panic!("missing {needle:?} #{nth} in:\n{src}"))
        .0;
    let line = src[..i].matches('\n').count() as u32;
    let col = (i - src[..i].rfind('\n').map_or(0, |j| j + 1)) as u32 + skip;
    Pos { line, col }
}

fn item_range(src: &str, start_needle: &str, end_needle: &str) -> Range {
    let from = src
        .find(start_needle)
        .unwrap_or_else(|| panic!("missing start {start_needle:?}"));
    let end_rel = src[from..]
        .find(end_needle)
        .unwrap_or_else(|| panic!("missing end {end_needle:?} after {start_needle:?}"));
    let end_idx = from + end_rel + end_needle.len();
    let start_line = src[..from].matches('\n').count() as u32;
    let start_col = (from - src[..from].rfind('\n').map_or(0, |j| j + 1)) as u32;
    let end_line = src[..end_idx].matches('\n').count() as u32;
    let end_col = (end_idx - src[..end_idx].rfind('\n').map_or(0, |j| j + 1)) as u32;
    Range {
        start: Pos {
            line: start_line,
            col: start_col,
        },
        end: Pos {
            line: end_line,
            col: end_col,
        },
    }
}

fn fn_def(src: &str, pkg: &str, prefix: &str, name: &str, start_marker: Option<&str>) -> Def {
    let needle = format!("fn {name}(");
    let fn_pos = pos_of(src, &needle, 0, 0);
    let fn_idx = src.find(&needle).unwrap_or_else(|| panic!("fn {name}"));
    let start_idx = match start_marker {
        Some(m) => src[..fn_idx]
            .rfind(m)
            .unwrap_or_else(|| panic!("marker {m:?} before {name}")),
        None => src[..fn_idx].rfind('\n').map_or(0, |i| i + 1),
    };
    let close = fn_idx + src[fn_idx..].find("}\n").expect("closing brace");
    let start_line = src[..start_idx].matches('\n').count() as u32;
    let end_line = src[..close].matches('\n').count() as u32;
    let end_col = (close - src[..close].rfind('\n').map_or(0, |j| j + 1)) as u32 + 1;
    Def {
        symbol: sym(pkg, &format!("{prefix}{name}().")),
        at: Pos {
            line: fn_pos.line,
            col: fn_pos.col + 3,
        },
        range: Range {
            start: Pos {
                line: start_line,
                col: 0,
            },
            end: Pos {
                line: end_line,
                col: end_col,
            },
        },
    }
}

fn commit_meta(sha: &str, title: &str) -> BaseCommit {
    BaseCommit {
        sha: sha.into(),
        title: Some(title.into()),
        pr: None,
        merged_at: None,
    }
}

fn extract_from(ws: &Workspace, index: &Index, files: &HashMap<&str, String>, sha: &str) -> Atlas {
    let cfg = Config::default();
    let read = |p: &str| files.get(p).cloned();
    atlas_extract::extract(&Input {
        index,
        workspace: ws,
        read: &read,
        repo: Repo {
            name: "fixture".into(),
            badge: None,
            example: None,
            version: None,
            lang: None,
        },
        commit: commit_meta(sha, sha),
        config: &cfg,
    })
    .0
}

#[test]
fn serde_type_and_constant_changes_select_only_dependent_tests() {
    let build_snapshot = |rename_attr: &str, doc_edit: &str, limit_val: &str, sha: &str| -> Atlas {
        let src = format!(
            r#"pub const DEFAULT_MODE: u32 = {limit_val};
pub const DERIVED_MODE: u32 = DEFAULT_MODE + 1;
pub const UNRELATED_MODE: u32 = 99;

/// {doc_edit}
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Payload {{
    {rename_attr}pub label: String,
}}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Envelope {{
    pub payload: Payload,
}}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OtherRecord {{
    pub code: u32,
}}

pub fn current_mode() -> u32 {{
    DEFAULT_MODE
}}

pub fn main() {{
    let _ = current_mode();
}}

#[cfg(test)]
mod tests {{
    use super::*;

    #[test]
    fn checks_default_mode() {{
        assert_eq!(DEFAULT_MODE, 1);
    }}

    #[test]
    fn checks_derived_mode() {{
        assert_eq!(DERIVED_MODE, 2);
    }}

    #[test]
    fn checks_mode_via_getter() {{
        assert_eq!(current_mode(), 1);
    }}

    #[test]
    fn checks_unrelated_mode() {{
        assert_eq!(UNRELATED_MODE, 99);
    }}

    #[test]
    fn checks_shadowed_local_mode() {{
        const DEFAULT_MODE: u32 = 7;
        assert_eq!(DEFAULT_MODE, 7);
    }}

    #[test]
    fn roundtrips_payload_json() {{
        let _p: Option<Payload> = None;
    }}

    #[test]
    fn reads_payload_field_only() {{
        let p = Payload {{ label: String::new() }};
        let _ = &p.label;
    }}

    #[test]
    fn roundtrips_envelope_json() {{
        let _e: Option<Envelope> = None;
    }}

    #[test]
    fn roundtrips_other_record_json() {{
        let _o: Option<OtherRecord> = None;
    }}
}}
"#
        );

        let ws = Workspace {
            packages: vec![Package {
                name: "demo".into(),
                dir: "crates/demo".into(),
                targets: vec![Target {
                    name: "demo".into(),
                    kind: vec!["bin".into()],
                    src_path: "crates/demo/src/main.rs".into(),
                    ..Default::default()
                }],
                deps: Some(vec![]),
                dev_deps: Some(vec![]),
                ..Default::default()
            }],
        };

        let s_default = sym("demo", "DEFAULT_MODE.");
        let s_derived = sym("demo", "DERIVED_MODE.");
        let s_unrelated = sym("demo", "UNRELATED_MODE.");
        let s_payload = sym("demo", "Payload#");
        let s_payload_label = sym("demo", "Payload#label.");
        let s_envelope = sym("demo", "Envelope#");
        let s_other = sym("demo", "OtherRecord#");
        let s_getter = sym("demo", "current_mode().");

        let mut defs = vec![
            Def {
                symbol: s_default.clone(),
                at: pos_of(&src, "DEFAULT_MODE:", 0, 0),
                range: item_range(&src, "pub const DEFAULT_MODE:", ";"),
            },
            Def {
                symbol: s_derived.clone(),
                at: pos_of(&src, "DERIVED_MODE:", 0, 0),
                range: item_range(&src, "pub const DERIVED_MODE:", ";"),
            },
            Def {
                symbol: s_unrelated.clone(),
                at: pos_of(&src, "UNRELATED_MODE:", 0, 0),
                range: item_range(&src, "pub const UNRELATED_MODE:", ";"),
            },
            // Function-local shadowing constant with the same SCIP symbol as the module const.
            Def {
                symbol: s_default.clone(),
                at: pos_of(&src, "const DEFAULT_MODE: u32 = 7;", 0, 6),
                range: item_range(&src, "const DEFAULT_MODE: u32 = 7;", ";"),
            },
            Def {
                symbol: s_payload.clone(),
                at: pos_of(&src, "struct Payload", 0, 7),
                range: item_range(&src, &format!("/// {doc_edit}"), "pub label: String,\n}"),
            },
            Def {
                symbol: s_payload_label.clone(),
                at: pos_of(&src, "pub label:", 0, 4),
                range: item_range(&src, &format!("{rename_attr}pub label:"), ","),
            },
            Def {
                symbol: s_envelope.clone(),
                at: pos_of(&src, "struct Envelope", 0, 7),
                range: item_range(
                    &src,
                    "#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]\npub struct Envelope",
                    "pub payload: Payload,\n}",
                ),
            },
            Def {
                symbol: s_other.clone(),
                at: pos_of(&src, "struct OtherRecord", 0, 7),
                range: item_range(
                    &src,
                    "#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]\npub struct OtherRecord",
                    "pub code: u32,\n}",
                ),
            },
            fn_def(&src, "demo", "", "current_mode", None),
            fn_def(&src, "demo", "", "main", None),
        ];
        for tname in [
            "checks_default_mode",
            "checks_derived_mode",
            "checks_mode_via_getter",
            "checks_unrelated_mode",
            "checks_shadowed_local_mode",
            "roundtrips_payload_json",
            "reads_payload_field_only",
            "roundtrips_envelope_json",
            "roundtrips_other_record_json",
        ] {
            defs.push(fn_def(&src, "demo", "tests/", tname, Some("#[test]")));
        }

        let mut refs = vec![
            Ref {
                symbol: s_default.clone(),
                at: pos_of(&src, "DEFAULT_MODE + 1", 0, 0),
            },
            Ref {
                symbol: s_payload.clone(),
                at: pos_of(&src, "pub payload: Payload", 0, 13),
            },
            Ref {
                symbol: s_default.clone(),
                at: pos_of(&src, "    DEFAULT_MODE\n}", 0, 4),
            },
            Ref {
                symbol: s_getter.clone(),
                at: pos_of(&src, "let _ = current_mode();", 0, 8),
            },
            Ref {
                symbol: s_default.clone(),
                at: pos_of(&src, "assert_eq!(DEFAULT_MODE, 1)", 0, 11),
            },
            Ref {
                symbol: s_derived.clone(),
                at: pos_of(&src, "assert_eq!(DERIVED_MODE, 2)", 0, 11),
            },
            Ref {
                symbol: s_getter.clone(),
                at: pos_of(&src, "assert_eq!(current_mode(), 1)", 0, 11),
            },
            Ref {
                symbol: s_unrelated.clone(),
                at: pos_of(&src, "assert_eq!(UNRELATED_MODE, 99)", 0, 11),
            },
            Ref {
                symbol: s_default.clone(),
                at: pos_of(&src, "assert_eq!(DEFAULT_MODE, 7)", 0, 11),
            },
            Ref {
                symbol: s_payload.clone(),
                at: pos_of(&src, "Option<Payload>", 0, 7),
            },
            // Only a field reference (no type ref!) inside `reads_payload_field_only`.
            Ref {
                symbol: s_payload_label.clone(),
                at: pos_of(&src, "&p.label", 0, 3),
            },
            Ref {
                symbol: s_envelope.clone(),
                at: pos_of(&src, "Option<Envelope>", 0, 7),
            },
            Ref {
                symbol: s_other.clone(),
                at: pos_of(&src, "Option<OtherRecord>", 0, 7),
            },
        ];
        refs.sort_by_key(|r| r.at);

        let mut symbols = HashMap::new();
        for (s, kind) in [
            (s_default, Kind::Constant),
            (s_derived, Kind::Constant),
            (s_unrelated, Kind::Constant),
            (s_payload, Kind::Type),
            (s_payload_label, Kind::Field),
            (s_envelope, Kind::Type),
            (s_other, Kind::Type),
            (s_getter, Kind::Function),
            (sym("demo", "main()."), Kind::Function),
        ] {
            symbols.insert(
                s,
                Info {
                    kind,
                    doc: None,
                    sig: None,
                },
            );
        }
        for tname in [
            "checks_default_mode",
            "checks_derived_mode",
            "checks_mode_via_getter",
            "checks_unrelated_mode",
            "checks_shadowed_local_mode",
            "roundtrips_payload_json",
            "reads_payload_field_only",
            "roundtrips_envelope_json",
            "roundtrips_other_record_json",
        ] {
            symbols.insert(
                sym("demo", &format!("tests/{tname}().")),
                Info {
                    kind: Kind::Function,
                    doc: None,
                    sig: None,
                },
            );
        }

        let index = Index {
            documents: vec![Document {
                path: "crates/demo/src/main.rs".into(),
                defs,
                refs,
                locals: vec![],
                local_occ: vec![],
                local_info: HashMap::new(),
            }],
            symbols,
        };
        let files = HashMap::from([("crates/demo/src/main.rs", src)]);
        extract_from(&ws, &index, &files, sha)
    };

    let base = build_snapshot("", "Initial doc", "1", "a000001");
    let doc_only = build_snapshot("", "Edited doc comment only", "1", "b000002");
    let renamed = build_snapshot(
        "#[serde(rename = \"label_v2\")] ",
        "Edited doc comment only",
        "1",
        "c000003",
    );
    let const_changed = build_snapshot(
        "#[serde(rename = \"label_v2\")] ",
        "Edited doc comment only",
        "2",
        "d000004",
    );

    let full = assemble(
        base,
        vec![
            Step {
                commit: commit_meta("b000002", "doc only"),
                files: vec![],
                atlas: doc_only,
            },
            Step {
                commit: commit_meta("c000003", "serde field rename"),
                files: vec![],
                atlas: renamed,
            },
            Step {
                commit: commit_meta("d000004", "change DEFAULT_MODE"),
                files: vec![],
                atlas: const_changed,
            },
        ],
    );
    let val = validate(&serde_json::to_value(&full).unwrap());
    assert!(val.ok(), "{:?}", val.errors);

    let engine = Engine::new(&full).expect("engine");

    // 1. Doc comment edit on a serde struct selects 0 tests.
    assert!(engine.diff(0, 1).tests.is_empty());

    // 2. Adding `#[serde(rename = "label_v2")]` on `Payload.label` selects direct type users,
    //    field-only readers, and transitive Envelope users — but NOT `OtherRecord` in the same file.
    let d_serde = engine.diff(1, 2);
    let serde_sel: Vec<(&str, &Reason)> = d_serde
        .tests
        .iter()
        .map(|t| (t.name.as_str(), &t.reason))
        .collect();
    assert_eq!(
        serde_sel,
        vec![
            (
                "tests::roundtrips_payload_json",
                &Reason::Dep {
                    id: "demo::Payload".into(),
                    kind: TestDepKind::Type,
                }
            ),
            (
                "tests::reads_payload_field_only",
                &Reason::Dep {
                    id: "demo::Payload".into(),
                    kind: TestDepKind::Type,
                }
            ),
            (
                "tests::roundtrips_envelope_json",
                &Reason::Dep {
                    id: "demo::Payload".into(),
                    kind: TestDepKind::Type,
                }
            ),
        ]
    );
    assert!(
        d_serde
            .skipped
            .iter()
            .any(|t| t.name == "tests::roundtrips_other_record_json")
    );

    // 3. Changing `DEFAULT_MODE` selects direct users, chained `DERIVED_MODE` users, and
    //    getter callers — but NOT `UNRELATED_MODE` or the function-local shadowed `DEFAULT_MODE`.
    let d_const = engine.diff(2, 3);
    let const_sel: Vec<(&str, &Reason)> = d_const
        .tests
        .iter()
        .map(|t| (t.name.as_str(), &t.reason))
        .collect();
    assert_eq!(
        const_sel,
        vec![
            (
                "tests::checks_default_mode",
                &Reason::Dep {
                    id: "demo::DEFAULT_MODE".into(),
                    kind: TestDepKind::Const,
                }
            ),
            (
                "tests::checks_derived_mode",
                &Reason::Dep {
                    id: "demo::DEFAULT_MODE".into(),
                    kind: TestDepKind::Const,
                }
            ),
            (
                "tests::checks_mode_via_getter",
                &Reason::Dep {
                    id: "demo::DEFAULT_MODE".into(),
                    kind: TestDepKind::Const,
                }
            ),
        ]
    );
    assert!(
        d_const
            .skipped
            .iter()
            .any(|t| t.name == "tests::checks_unrelated_mode")
    );
    assert!(
        d_const
            .skipped
            .iter()
            .any(|t| t.name == "tests::checks_shadowed_local_mode")
    );
}

#[test]
fn dev_only_and_integration_helpers_select_callers_without_entering_product_graph() {
    let build_snapshot = |dev_helper_body: &str, it_a_helper_body: &str, sha: &str| -> Atlas {
        let app_src = r#"pub fn prod_work() -> usize {
    1
}

fn main() {
    let _ = prod_work();
}
"#
        .to_string();
        let testkit_src = format!(
            r#"pub fn parse_lines(input: &str) -> usize {{
    count_lines(input)
}}

fn count_lines(input: &str) -> usize {{
    {dev_helper_body}
}}

pub fn unrelated_kit() -> usize {{
    0
}}

#[cfg(test)]
mod tests {{
    #[test]
    fn kit_reports_line_number() {{
        assert_eq!(super::parse_lines("a\nb"), 2);
    }}

    #[test]
    fn kit_unrelated_test() {{
        assert_eq!(super::unrelated_kit(), 0);
    }}
}}
"#
        );
        let it_a_src = format!(
            r##"fn extract_heading(doc: &str) -> usize {{
    {it_a_helper_body}
}}

#[test]
fn parses_heading() {{
    assert_eq!(extract_heading("# hi"), 4);
}}

#[test]
fn ignores_helper() {{
    assert_eq!(app::prod_work(), 1);
}}
"##
        );
        let it_b_src = r##"fn extract_heading(doc: &str) -> usize {
    doc.len()
}

#[test]
fn parses_heading() {
    assert_eq!(extract_heading("# other"), 7);
}
"##
        .to_string();

        let ws = Workspace {
            packages: vec![
                Package {
                    name: "app".into(),
                    dir: "crates/app".into(),
                    targets: vec![
                        Target {
                            name: "app".into(),
                            kind: vec!["bin".into()],
                            src_path: "crates/app/src/main.rs".into(),
                            ..Default::default()
                        },
                        Target {
                            name: "notes_a".into(),
                            kind: vec!["test".into()],
                            src_path: "crates/app/tests/notes_a.rs".into(),
                            ..Default::default()
                        },
                        Target {
                            name: "notes_b".into(),
                            kind: vec!["test".into()],
                            src_path: "crates/app/tests/notes_b.rs".into(),
                            ..Default::default()
                        },
                    ],
                    deps: Some(vec![]),
                    dev_deps: Some(vec!["kit".into()]),
                    ..Default::default()
                },
                Package {
                    name: "kit".into(),
                    dir: "crates/kit".into(),
                    targets: vec![Target {
                        name: "kit".into(),
                        kind: vec!["lib".into()],
                        src_path: "crates/kit/src/lib.rs".into(),
                        ..Default::default()
                    }],
                    deps: Some(vec![]),
                    dev_deps: Some(vec![]),
                    ..Default::default()
                },
            ],
        };

        let s_prod = sym("app", "prod_work().");
        let s_main = sym("app", "main().");
        let s_parse = sym("kit", "parse_lines().");
        let s_count = sym("kit", "count_lines().");
        let s_unrel = sym("kit", "unrelated_kit().");
        let s_kit_t1 = sym("kit", "tests/kit_reports_line_number().");
        let s_kit_t2 = sym("kit", "tests/kit_unrelated_test().");
        let s_heading = sym("app", "extract_heading().");
        let s_it_t1 = sym("app", "parses_heading().");
        let s_it_t2 = sym("app", "ignores_helper().");

        let mut symbols = HashMap::new();
        for s in [
            &s_prod, &s_main, &s_parse, &s_count, &s_unrel, &s_kit_t1, &s_kit_t2, &s_heading,
            &s_it_t1, &s_it_t2,
        ] {
            symbols.insert(
                s.clone(),
                Info {
                    kind: Kind::Function,
                    doc: None,
                    sig: None,
                },
            );
        }

        let app_doc = Document {
            path: "crates/app/src/main.rs".into(),
            defs: vec![
                fn_def(&app_src, "app", "", "prod_work", None),
                fn_def(&app_src, "app", "", "main", None),
            ],
            refs: vec![Ref {
                symbol: s_prod.clone(),
                at: pos_of(&app_src, "let _ = prod_work();", 0, 8),
            }],
            locals: vec![],
            local_occ: vec![],
            local_info: HashMap::new(),
        };
        let mut kit_refs = vec![
            Ref {
                symbol: s_count.clone(),
                at: pos_of(&testkit_src, "count_lines(input)", 0, 0),
            },
            Ref {
                symbol: s_parse.clone(),
                at: pos_of(&testkit_src, "super::parse_lines", 0, 7),
            },
            Ref {
                symbol: s_unrel.clone(),
                at: pos_of(&testkit_src, "super::unrelated_kit", 0, 7),
            },
        ];
        kit_refs.sort_by_key(|r| r.at);
        let kit_doc = Document {
            path: "crates/kit/src/lib.rs".into(),
            defs: vec![
                fn_def(&testkit_src, "kit", "", "parse_lines", None),
                fn_def(&testkit_src, "kit", "", "count_lines", None),
                fn_def(&testkit_src, "kit", "", "unrelated_kit", None),
                fn_def(
                    &testkit_src,
                    "kit",
                    "tests/",
                    "kit_reports_line_number",
                    Some("#[test]"),
                ),
                fn_def(
                    &testkit_src,
                    "kit",
                    "tests/",
                    "kit_unrelated_test",
                    Some("#[test]"),
                ),
            ],
            refs: kit_refs,
            locals: vec![],
            local_occ: vec![],
            local_info: HashMap::new(),
        };
        let mut it_a_refs = vec![
            Ref {
                symbol: s_heading.clone(),
                at: pos_of(&it_a_src, "extract_heading(\"# hi\")", 0, 0),
            },
            Ref {
                symbol: s_prod.clone(),
                at: pos_of(&it_a_src, "app::prod_work()", 0, 5),
            },
        ];
        it_a_refs.sort_by_key(|r| r.at);
        let it_a_doc = Document {
            path: "crates/app/tests/notes_a.rs".into(),
            defs: vec![
                fn_def(&it_a_src, "app", "", "extract_heading", None),
                fn_def(&it_a_src, "app", "", "parses_heading", Some("#[test]")),
                fn_def(&it_a_src, "app", "", "ignores_helper", Some("#[test]")),
            ],
            refs: it_a_refs,
            locals: vec![],
            local_occ: vec![],
            local_info: HashMap::new(),
        };
        let it_b_doc = Document {
            path: "crates/app/tests/notes_b.rs".into(),
            defs: vec![
                fn_def(&it_b_src, "app", "", "extract_heading", None),
                fn_def(&it_b_src, "app", "", "parses_heading", Some("#[test]")),
            ],
            refs: vec![Ref {
                symbol: s_heading.clone(),
                at: pos_of(&it_b_src, "extract_heading(\"# other\")", 0, 0),
            }],
            locals: vec![],
            local_occ: vec![],
            local_info: HashMap::new(),
        };

        let index = Index {
            documents: vec![app_doc, it_a_doc, it_b_doc, kit_doc],
            symbols,
        };
        let files = HashMap::from([
            ("crates/app/src/main.rs", app_src),
            ("crates/kit/src/lib.rs", testkit_src),
            ("crates/app/tests/notes_a.rs", it_a_src),
            ("crates/app/tests/notes_b.rs", it_b_src),
        ]);
        extract_from(&ws, &index, &files, sha)
    };

    let s0 = build_snapshot("input.lines().count()", "doc.len()", "a000001");
    let s1 = build_snapshot("input.lines().count() + 1", "doc.len()", "b000002");
    let s2 = build_snapshot("input.lines().count() + 1", "doc.trim().len()", "c000003");

    // Dev-only crate and integration test helpers must NOT appear in base.functions or atlas.crates.
    assert!(s0.crates.iter().all(|c| c.id != "kit"));
    assert!(
        s0.base
            .functions
            .iter()
            .all(|f| f.krate != "kit" && !f.file.contains("/tests/"))
    );

    let full = assemble(
        s0,
        vec![
            Step {
                commit: commit_meta("b000002", "change dev-only transitive helper"),
                files: vec![],
                atlas: s1,
            },
            Step {
                commit: commit_meta("c000003", "change notes_a integration helper"),
                files: vec![],
                atlas: s2,
            },
        ],
    );
    let val = validate(&serde_json::to_value(&full).unwrap());
    assert!(val.ok(), "{:?}", val.errors);

    let engine = Engine::new(&full).expect("engine");

    // 1. Changing transitive dev-only helper `kit::count_lines` selects ONLY `kit_reports_line_number`,
    //    excludes `kit_unrelated_test`, and produces 0 product command impact.
    let d_dev = engine.diff(0, 1);
    assert!(d_dev.impact.is_empty());
    assert_eq!(
        d_dev
            .tests
            .iter()
            .map(|t| (t.id.as_deref(), &t.reason))
            .collect::<Vec<_>>(),
        vec![(
            Some("kit::lib:kit::tests::kit_reports_line_number"),
            &Reason::Dep {
                id: "kit::count_lines".into(),
                kind: TestDepKind::Helper,
            }
        )]
    );

    // 2. Changing `notes_a.rs::extract_heading` selects ONLY `notes_a::parses_heading`,
    //    excludes `notes_a::ignores_helper` AND `notes_b::parses_heading` (same name in other target!).
    let d_it = engine.diff(1, 2);
    assert!(d_it.impact.is_empty());
    assert_eq!(
        d_it.tests
            .iter()
            .map(|t| (t.id.as_deref(), &t.reason))
            .collect::<Vec<_>>(),
        vec![(
            Some("app::test:notes_a::parses_heading"),
            &Reason::Dep {
                id: "app::extract_heading@crates/app/tests/notes_a.rs".into(),
                kind: TestDepKind::Helper,
            }
        )]
    );
    assert!(
        d_it.skipped
            .iter()
            .any(|t| t.id.as_deref() == Some("app::test:notes_b::parses_heading"))
    );
    assert!(
        d_it.skipped
            .iter()
            .any(|t| t.id.as_deref() == Some("app::test:notes_a::ignores_helper"))
    );
}

#[test]
fn history_append_matches_one_shot_and_preserves_prior_range_and_legacy_compat() {
    let build_repo = |a_val: u32, retarget_b: bool, add_beta: bool, sha: &str| -> Atlas {
        let alpha_call = if retarget_b {
            "super::b()"
        } else {
            "super::a()"
        };
        let alpha_src = format!(
            r#"pub fn a() -> u32 {{
    {a_val}
}}

pub fn b() -> u32 {{
    20
}}

fn main() {{
    let _ = a();
}}

#[cfg(test)]
mod tests {{
    #[test]
    fn tracks_a() {{
        assert!({alpha_call} > 0);
    }}
}}
"#
        );
        let beta_src = if add_beta {
            r#"pub fn untouched() -> u32 {
    3
}

#[cfg(test)]
mod tests {
    #[test]
    fn tracks_a() {
        assert!(super::untouched() > 0);
    }

    #[test]
    fn new_unique() {
        assert!(super::untouched() > 0);
    }
}
"#
            .to_string()
        } else {
            r#"pub fn untouched() -> u32 {
    3
}
"#
            .to_string()
        };

        let ws = Workspace {
            packages: vec![
                Package {
                    name: "alpha".into(),
                    dir: "crates/alpha".into(),
                    targets: vec![Target {
                        name: "alpha".into(),
                        kind: vec!["bin".into()],
                        src_path: "crates/alpha/src/main.rs".into(),
                        ..Default::default()
                    }],
                    deps: Some(vec![]),
                    dev_deps: Some(vec![]),
                    ..Default::default()
                },
                Package {
                    name: "beta".into(),
                    dir: "crates/beta".into(),
                    targets: vec![Target {
                        name: "beta".into(),
                        kind: vec!["lib".into()],
                        src_path: "crates/beta/src/lib.rs".into(),
                        ..Default::default()
                    }],
                    deps: Some(vec![]),
                    dev_deps: Some(vec![]),
                    ..Default::default()
                },
            ],
        };

        let s_a = sym("alpha", "a().");
        let s_b = sym("alpha", "b().");
        let s_main = sym("alpha", "main().");
        let s_at = sym("alpha", "tests/tracks_a().");
        let s_u = sym("beta", "untouched().");
        let s_bt1 = sym("beta", "tests/tracks_a().");
        let s_bt2 = sym("beta", "tests/new_unique().");

        let mut symbols = HashMap::new();
        for s in [&s_a, &s_b, &s_main, &s_at, &s_u, &s_bt1, &s_bt2] {
            symbols.insert(
                s.clone(),
                Info {
                    kind: Kind::Function,
                    doc: None,
                    sig: None,
                },
            );
        }

        let mut alpha_refs = vec![
            Ref {
                symbol: s_a.clone(),
                at: pos_of(&alpha_src, "let _ = a();", 0, 8),
            },
            Ref {
                symbol: if retarget_b { s_b.clone() } else { s_a.clone() },
                at: pos_of(&alpha_src, alpha_call, 0, 7),
            },
        ];
        alpha_refs.sort_by_key(|r| r.at);
        let alpha_doc = Document {
            path: "crates/alpha/src/main.rs".into(),
            defs: vec![
                fn_def(&alpha_src, "alpha", "", "a", None),
                fn_def(&alpha_src, "alpha", "", "b", None),
                fn_def(&alpha_src, "alpha", "", "main", None),
                fn_def(&alpha_src, "alpha", "tests/", "tracks_a", Some("#[test]")),
            ],
            refs: alpha_refs,
            locals: vec![],
            local_occ: vec![],
            local_info: HashMap::new(),
        };

        let mut beta_defs = vec![fn_def(&beta_src, "beta", "", "untouched", None)];
        let mut beta_refs = vec![];
        if add_beta {
            beta_defs.push(fn_def(
                &beta_src,
                "beta",
                "tests/",
                "tracks_a",
                Some("#[test]"),
            ));
            beta_defs.push(fn_def(
                &beta_src,
                "beta",
                "tests/",
                "new_unique",
                Some("#[test]"),
            ));
            beta_refs.push(Ref {
                symbol: s_u.clone(),
                at: pos_of(&beta_src, "super::untouched()", 0, 7),
            });
            beta_refs.push(Ref {
                symbol: s_u.clone(),
                at: pos_of(&beta_src, "super::untouched()", 1, 7),
            });
            beta_refs.sort_by_key(|r| r.at);
        }
        let beta_doc = Document {
            path: "crates/beta/src/lib.rs".into(),
            defs: beta_defs,
            refs: beta_refs,
            locals: vec![],
            local_occ: vec![],
            local_info: HashMap::new(),
        };

        let index = Index {
            documents: vec![alpha_doc, beta_doc],
            symbols,
        };
        let files = HashMap::from([
            ("crates/alpha/src/main.rs", alpha_src),
            ("crates/beta/src/lib.rs", beta_src),
        ]);
        extract_from(&ws, &index, &files, sha)
    };

    let snap_a = build_repo(10, false, false, "a000001");
    let snap_b = build_repo(11, false, false, "b000002");
    let snap_c = build_repo(11, true, true, "c000003");

    // Build A..B, inspect A..B before append.
    let ab = assemble(
        snap_a.clone(),
        vec![Step {
            commit: commit_meta("b000002", "B modifies a"),
            files: vec![],
            atlas: snap_b.clone(),
        }],
    );
    let diff_before_append = Engine::new(&ab).unwrap().diff(0, 1);
    assert_eq!(diff_before_append.tests.len(), 1);
    assert_eq!(
        diff_before_append.tests[0].id.as_deref(),
        Some("alpha::bin:alpha::tests::tracks_a")
    );
    assert_eq!(
        diff_before_append.tests[0].reason,
        Reason::Call {
            function: "alpha::a".into(),
            d: 1
        }
    );

    // Append C through JSON serialization (exactly like `build --append`).
    let ab_json: Atlas = serde_json::from_str(&serde_json::to_string(&ab).unwrap()).unwrap();
    let prev = last_snapshot(&ab_json);
    let appended = extend(
        ab_json,
        prev,
        vec![Step {
            commit: commit_meta("c000003", "C retargets alpha test and adds beta tests"),
            files: vec![],
            atlas: snap_c.clone(),
        }],
    );

    // One-shot A..C must match incremental `--append` byte-for-byte.
    let one_shot = assemble(
        snap_a,
        vec![
            Step {
                commit: commit_meta("b000002", "B modifies a"),
                files: vec![],
                atlas: snap_b.clone(),
            },
            Step {
                commit: commit_meta("c000003", "C retargets alpha test and adds beta tests"),
                files: vec![],
                atlas: snap_c.clone(),
            },
        ],
    );
    assert_eq!(
        serde_json::to_string_pretty(&appended).unwrap(),
        serde_json::to_string_pretty(&one_shot).unwrap()
    );
    assert!(validate(&serde_json::to_value(&appended).unwrap()).ok());

    // Packed round-trip preserves exact diffs.
    let (structure, code) = encode(&appended);
    let unpacked = decode_with_code(&structure, &code).unwrap();
    assert_eq!(unpacked, as_packed(&appended));

    // A..B after append must match A..B before append identically.
    let eng_after = Engine::new(&appended).unwrap();
    let diff_after_append = eng_after.diff(0, 1);
    assert_eq!(diff_after_append.tests, diff_before_append.tests);
    assert_eq!(diff_after_append.skipped, diff_before_append.skipped);

    // B..C selects BOTH new beta tests (including same-name `tests::tracks_a`) and skips alpha's.
    let diff_bc = eng_after.diff(1, 2);
    assert_eq!(
        diff_bc
            .tests
            .iter()
            .map(|t| (t.id.as_deref(), &t.reason))
            .collect::<Vec<_>>(),
        vec![
            (Some("beta::lib:beta::tests::tracks_a"), &Reason::New),
            (Some("beta::lib:beta::tests::new_unique"), &Reason::New),
        ]
    );
    assert_eq!(
        diff_bc
            .skipped
            .iter()
            .map(|t| t.id.as_deref())
            .collect::<Vec<_>>(),
        vec![Some("alpha::bin:alpha::tests::tracks_a")]
    );

    // True legacy atlas (`base.tests: None`, `delta.tests: None`, AND `tests[].id: None`, `deps: None`)
    // appended with C upgrades alpha's identity without marking it NEW — both via `extend` and via
    // `extend_with_tip_tests`.
    let mut legacy = ab.clone();
    legacy.base.tests = None;
    legacy.base.test_coverage = None;
    for c in legacy.commits.iter_mut().flatten() {
        if let Some(d) = &mut c.delta {
            d.tests = None;
        }
    }
    for t in legacy.tests.iter_mut().flatten() {
        t.id = None;
        t.deps = None;
    }
    assert!(needs_legacy_test_upgrade(&legacy));

    for tip_override in [None, snap_b.tests.as_deref()] {
        let legacy_prev = last_snapshot(&legacy);
        let legacy_ext = extend_with_tip_tests(
            legacy.clone(),
            legacy_prev,
            tip_override,
            vec![Step {
                commit: commit_meta("c000003", "C on legacy"),
                files: vec![],
                atlas: snap_c.clone(),
            }],
        );
        assert!(validate(&serde_json::to_value(&legacy_ext).unwrap()).ok());
        let eng_legacy = Engine::new(&legacy_ext).unwrap();
        // Old A..B still selects alpha's `tests::tracks_a` once.
        let d_ab = eng_legacy.diff(0, 1);
        let mut expected = diff_before_append.tests.clone();
        let mut old_record = expected[0].record.clone();
        if tip_override.is_none() {
            old_record.deps = None;
        }
        expected[0].record = &old_record;
        assert_eq!(d_ab.tests, expected);
        assert!(d_ab.skipped.is_empty());
        // B..C selects ONLY beta's two new tests; alpha's existing test is skipped, NOT NEW.
        let d_bc = eng_legacy.diff(1, 2);
        assert_eq!(
            d_bc.tests
                .iter()
                .map(|t| (t.id.as_deref(), &t.reason))
                .collect::<Vec<_>>(),
            vec![
                (Some("beta::lib:beta::tests::tracks_a"), &Reason::New),
                (Some("beta::lib:beta::tests::new_unique"), &Reason::New),
            ]
        );
        assert_eq!(
            d_bc.skipped
                .iter()
                .map(|t| t.id.as_deref())
                .collect::<Vec<_>>(),
            vec![Some("alpha::bin:alpha::tests::tracks_a")]
        );
        // Older revisions (commit A) never get fabricated `deps`.
        assert!(
            legacy_ext
                .base
                .tests
                .iter()
                .flatten()
                .all(|t| t.deps.is_none())
        );
    }
}

#[test]
fn legacy_upgrade_never_matches_by_name_alone_handles_ambiguity_and_preserves_older_revs() {
    let make_base = |tests: Vec<Test>, sha: &str| -> Atlas {
        let mut a = Atlas {
            schema: atlas_model::SCHEMA.into(),
            repo: Repo {
                name: "legacy-edge".into(),
                badge: None,
                example: None,
                version: None,
                lang: None,
            },
            index: None,
            snapshot: None,
            compile_config: None,
            surfaces: None,
            refs: None,
            no_code: None,
            crates: vec![atlas_model::schema::Crate {
                id: "alpha".into(),
                name: "alpha".into(),
            }],
            base: atlas_model::schema::Base {
                test_coverage: None,
                commit: commit_meta(sha, sha),
                functions: vec![
                    atlas_model::schema::Function {
                        id: "alpha::f1".into(),
                        symbol: Some("rust-analyzer cargo alpha 0.1.0 f1().".into()),
                        krate: "alpha".into(),
                        name: "f1".into(),
                        file: "alpha/src/lib.rs".into(),
                        line: 1,
                        summary: None,
                        keywords: None,
                        doc: None,
                        hash: atlas_model::hash::body_hash("pub fn f1() {}"),
                        code: "pub fn f1() {}".into(),
                        hub: None,
                        note: None,
                        lib_trait: None,
                        end_line: None,
                        unresolved_calls: None,
                        indirect_calls: None,
                        meta: None,
                        partial: None,
                        sem_hash: None,
                        sem_lines: None,
                        dep_hash: None,
                        signature: None,
                        metrics: None,
                    },
                    atlas_model::schema::Function {
                        id: "alpha::f2".into(),
                        symbol: Some("rust-analyzer cargo alpha 0.1.0 f2().".into()),
                        krate: "alpha".into(),
                        name: "f2".into(),
                        file: "alpha/src/lib.rs".into(),
                        line: 2,
                        summary: None,
                        keywords: None,
                        doc: None,
                        hash: atlas_model::hash::body_hash("pub fn f2() {}"),
                        code: "pub fn f2() {}".into(),
                        hub: None,
                        note: None,
                        lib_trait: None,
                        end_line: None,
                        unresolved_calls: None,
                        indirect_calls: None,
                        meta: None,
                        partial: None,
                        sem_hash: None,
                        sem_lines: None,
                        dep_hash: None,
                        signature: None,
                        metrics: None,
                    },
                ],
                edges: vec![],
                commands: vec![atlas_model::schema::Command {
                    id: "cmd:f1".into(),
                    group: "CLI".into(),
                    verb: "CLI".into(),
                    label: "f1".into(),
                    root: "alpha::f1".into(),
                    desc: None,
                    reg: None,
                }],
                tests: None,
            },
            commits: Some(vec![atlas_model::schema::Commit {
                sha: "b000002".into(),
                title: Some("B".into()),
                pr: None,
                merged_at: None,
                files: Some(vec![]),
                delta: Some(atlas_model::schema::Delta {
                    test_coverage: None,
                    functions: None,
                    edges: None,
                    commands: None,
                    tests: None,
                }),
            }]),
            tests: Some(tests),
            couplings: None,
            policy: None,
            ui: None,
            statechart: None,
        };
        a.base.commit.sha = "a000001".into();
        a
    };

    let t = |id: Option<&str>,
             name: &str,
             krate: Option<&str>,
             kind: &str,
             entry: &[&str],
             deps: Vec<TestDep>,
             since: Option<&str>|
     -> Test {
        Test {
            id: id.map(String::from),
            name: name.into(),
            krate: krate.map(String::from),
            kind: Some(kind.into()),
            framework: None,
            entry_ctx: None,
            entry: Some(entry.iter().map(|s| (*s).to_string()).collect()),
            deps: (!deps.is_empty()).then_some(deps),
            unresolved: None,
            input_files: None,
            since: since.map(String::from),
        }
    };

    // 1. Legacy test with `crate: None` must NEVER be matched by name alone.
    let legacy_no_crate = make_base(
        vec![t(None, "smoke", None, "단위", &["alpha::f1"], vec![], None)],
        "a000001",
    );
    let mut step_c = make_base(
        vec![t(
            Some("alpha::lib:alpha::smoke"),
            "smoke",
            Some("alpha"),
            "단위",
            &["alpha::f1"],
            vec![],
            None,
        )],
        "c000003",
    );
    step_c.commits = None;
    let prev = last_snapshot(&legacy_no_crate);
    let out = extend_with_tip_tests(
        legacy_no_crate,
        prev,
        step_c.tests.as_deref(),
        vec![Step {
            commit: commit_meta("c000003", "C"),
            files: vec![],
            atlas: step_c.clone(),
        }],
    );
    assert_eq!(out.base.tests.as_ref().unwrap()[0].id, None);

    // 2. Same-crate multi-target addition at C:
    //    At B only `lib:alpha::smoke` existed; at C `bin:alpha::smoke` is added.
    //    - With tip re-index at B: `lib` matches cleanly, only `bin` is NEW.
    //    - Without tip re-index: ambiguous (1 legacy vs 2 in C) -> conservatively not guessed.
    let legacy_one = make_base(
        vec![t(
            None,
            "smoke",
            Some("alpha"),
            "단위",
            &["alpha::f1"],
            vec![],
            None,
        )],
        "a000001",
    );
    let mut tip_b = vec![t(
        Some("alpha::lib:alpha::smoke"),
        "smoke",
        Some("alpha"),
        "단위",
        &["alpha::f1"],
        vec![TestDep {
            id: "alpha::LIMIT".into(),
            kind: TestDepKind::Const,
            hash: atlas_model::hash::body_hash("pub const LIMIT: u32 = 1;"),
        }],
        None,
    )];
    tip_b[0].input_files = Some(vec!["cases.txt".into()]);
    let mut step_c_two = make_base(
        vec![
            t(
                Some("alpha::lib:alpha::smoke"),
                "smoke",
                Some("alpha"),
                "단위",
                &["alpha::f1"],
                vec![TestDep {
                    id: "alpha::LIMIT".into(),
                    kind: TestDepKind::Const,
                    hash: atlas_model::hash::body_hash("pub const LIMIT: u32 = 2;"),
                }],
                None,
            ),
            t(
                Some("alpha::bin:alpha::smoke"),
                "smoke",
                Some("alpha"),
                "단위",
                &["alpha::f2"],
                vec![],
                None,
            ),
        ],
        "c000003",
    );
    step_c_two.commits = None;

    // 2a. With tip re-index: base (A) gets NO fabricated deps, A..B has 0 false selections,
    //     B..C detects `lib` via real observed const change (`LIMIT`) and `bin` as `New`!
    let with_tip = extend_with_tip_tests(
        legacy_one.clone(),
        last_snapshot(&legacy_one),
        Some(&tip_b),
        vec![Step {
            commit: commit_meta("c000003", "C adds bin smoke and updates LIMIT"),
            files: vec![],
            atlas: step_c_two.clone(),
        }],
    );
    assert!(validate(&serde_json::to_value(&with_tip).unwrap()).ok());
    assert_eq!(
        with_tip.base.tests.as_ref().unwrap()[0].id.as_deref(),
        Some("alpha::lib:alpha::smoke")
    );
    assert_eq!(
        with_tip.base.tests.as_ref().unwrap()[0].deps,
        None,
        "must not fabricate deps onto older base revision A"
    );
    let eng_tip = Engine::new(&with_tip).unwrap();
    assert!(
        with_tip.base.tests.as_ref().unwrap()[0]
            .input_files
            .is_none()
    );
    let at_tip = eng_tip.history().snapshot(1);
    assert_eq!(
        at_tip.tests.unwrap().values().next().unwrap().input_files,
        tip_b[0].input_files
    );
    assert!(
        eng_tip.diff(0, 1).tests.is_empty(),
        "A..B must not falsely select from observed tip B deps"
    );
    assert_eq!(
        eng_tip
            .diff(1, 2)
            .tests
            .iter()
            .map(|x| (x.id.as_deref(), &x.reason))
            .collect::<Vec<_>>(),
        vec![
            (
                Some("alpha::lib:alpha::smoke"),
                &Reason::Dep {
                    id: "alpha::LIMIT".into(),
                    kind: TestDepKind::Const,
                }
            ),
            (Some("alpha::bin:alpha::smoke"), &Reason::New),
        ]
    );

    // 2b. Without tip re-index: 1 legacy test vs 2 candidates in C is ambiguous -> not guessed.
    let without_tip = extend(
        legacy_one.clone(),
        last_snapshot(&legacy_one),
        vec![Step {
            commit: commit_meta("c000003", "C without tip"),
            files: vec![],
            atlas: step_c_two,
        }],
    );
    assert_eq!(without_tip.base.tests.as_ref().unwrap()[0].id, None);

    // 3. Two existing integration targets with the same name at B:
    //    - Distinct entries disambiguate 1-to-1 when tip-reindexed.
    //    - Identical entries remain ambiguous and are NOT guessed.
    let legacy_two_distinct = make_base(
        vec![
            t(
                None,
                "smoke",
                Some("alpha"),
                "통합",
                &["alpha::f1"],
                vec![],
                None,
            ),
            t(
                None,
                "smoke",
                Some("alpha"),
                "통합",
                &["alpha::f2"],
                vec![],
                Some("b000002"),
            ),
        ],
        "a000001",
    );
    let tip_two_distinct = vec![
        t(
            Some("alpha::test:one::smoke"),
            "smoke",
            Some("alpha"),
            "통합",
            &["alpha::f1"],
            vec![],
            None,
        ),
        t(
            Some("alpha::test:two::smoke"),
            "smoke",
            Some("alpha"),
            "통합",
            &["alpha::f2"],
            vec![],
            None,
        ),
    ];
    let mut step_c_same_two = make_base(tip_two_distinct.clone(), "c000003");
    step_c_same_two.commits = None;
    let resolved_two = extend_with_tip_tests(
        legacy_two_distinct.clone(),
        last_snapshot(&legacy_two_distinct),
        Some(&tip_two_distinct),
        vec![Step {
            commit: commit_meta("c000003", "C noop"),
            files: vec![],
            atlas: step_c_same_two,
        }],
    );
    let eng_two = Engine::new(&resolved_two).unwrap();
    // Neither existing test is falsely marked NEW in B..C, and `two` remains NEW in A..B.
    assert!(eng_two.diff(1, 2).tests.is_empty());
    assert_eq!(
        eng_two
            .diff(0, 1)
            .tests
            .iter()
            .map(|x| (x.id.as_deref(), &x.reason))
            .collect::<Vec<_>>(),
        vec![(Some("alpha::test:two::smoke"), &Reason::New)]
    );

    let legacy_two_ambig = make_base(
        vec![
            t(
                None,
                "smoke",
                Some("alpha"),
                "통합",
                &["alpha::f1"],
                vec![],
                None,
            ),
            t(
                None,
                "smoke",
                Some("alpha"),
                "통합",
                &["alpha::f1"],
                vec![],
                Some("b000002"),
            ),
        ],
        "a000001",
    );
    let tip_two_ambig = vec![
        t(
            Some("alpha::test:one::smoke"),
            "smoke",
            Some("alpha"),
            "통합",
            &["alpha::f1"],
            vec![],
            None,
        ),
        t(
            Some("alpha::test:two::smoke"),
            "smoke",
            Some("alpha"),
            "통합",
            &["alpha::f1"],
            vec![],
            None,
        ),
    ];
    let mut step_c_ambig = make_base(tip_two_ambig.clone(), "c000003");
    step_c_ambig.commits = None;
    let ambig_out = extend_with_tip_tests(
        legacy_two_ambig.clone(),
        last_snapshot(&legacy_two_ambig),
        Some(&tip_two_ambig),
        vec![Step {
            commit: commit_meta("c000003", "C ambig"),
            files: vec![],
            atlas: step_c_ambig,
        }],
    );
    assert!(
        ambig_out
            .base
            .tests
            .iter()
            .flatten()
            .all(|x| x.id.is_none()),
        "ambiguous legacy tests with identical crate/kind/name/entry must not be guessed"
    );
}

#[test]
fn direct_include_str_selects_only_the_reader_across_history() {
    const SOURCE: &str = r#"fn main() {
}
#[test]
fn reads_input() {
    assert_eq!(include_str!("../data/value.rs"), "old");
}
#[test]
fn independent() {
    assert_eq!(1, 1);
}
"#;
    const OTHER: &str = "fn untouched() {\n}\n";
    let source_path = "src/main.rs";
    let names = ["main", "reads_input", "independent"];
    let ws = Workspace {
        packages: vec![Package {
            name: "demo".into(),
            dir: String::new(),
            targets: vec![Target {
                name: "demo".into(),
                kind: vec!["bin".into()],
                src_path: source_path.into(),
                ..Default::default()
            }],
            ..Default::default()
        }],
    };
    let index = Index {
        documents: vec![
            Document {
                path: source_path.into(),
                defs: names
                    .iter()
                    .map(|n| fn_def(SOURCE, "demo", "", n, (*n != "main").then_some("#[test]")))
                    .collect(),
                refs: vec![Ref {
                    symbol: "rust-analyzer cargo core stdlib macros/builtin/include_str!".into(),
                    at: pos_of(SOURCE, "include_str!", 0, 0),
                }],
                locals: vec![],
                local_occ: vec![],
                local_info: HashMap::new(),
            },
            Document {
                path: "other/value.rs".into(),
                defs: vec![fn_def(OTHER, "demo", "", "untouched", None)],
                refs: vec![],
                locals: vec![],
                local_occ: vec![],
                local_info: HashMap::new(),
            },
        ],
        symbols: names
            .iter()
            .chain(&["untouched"])
            .map(|n| {
                (
                    sym("demo", &format!("{n}().")),
                    Info {
                        kind: Kind::Function,
                        doc: None,
                        sig: None,
                    },
                )
            })
            .collect(),
    };
    let snapshot = |sha, included: &str, sibling: &str| {
        let files = HashMap::from([
            (source_path, SOURCE.to_string()),
            ("data/value.rs", included.to_string()),
            ("other/value.rs", format!("{OTHER}// {sibling}")),
        ]);
        extract_from(&ws, &index, &files, sha)
    };
    let step = |sha, path: &str, included: &str, sibling: &str| Step {
        commit: commit_meta(sha, sha),
        files: vec![FileChange {
            path: path.into(),
            add: 1,
            del: 1,
        }],
        atlas: snapshot(sha, included, sibling),
    };
    let base = snapshot("a000001", "old", "old");
    let tests = base.tests.as_ref().unwrap();
    let reader = tests
        .iter()
        .find(|t| t.name.ends_with("reads_input"))
        .unwrap();
    assert_eq!(reader.input_files.as_ref().unwrap(), &["data/value.rs"]);
    let independent = tests
        .iter()
        .find(|t| t.name.ends_with("independent"))
        .unwrap();
    assert!(independent.input_files.as_ref().unwrap().is_empty());

    let unrelated = || step("b000002", "other/value.rs", "old", "new");
    let relevant = || step("c000003", "data/value.rs", "new", "new");
    let full = assemble(base.clone(), vec![unrelated(), relevant()]);
    let partial = assemble(base.clone(), vec![unrelated()]);
    let tip = last_snapshot(&partial);
    let appended = extend(partial, tip, vec![relevant()]);
    assert_eq!(full, appended);
    let (structure, code) = encode(&full);
    assert_eq!(
        decode_with_code(&structure, &code).unwrap(),
        as_packed(&full)
    );

    let eng = Engine::new(&full).unwrap();
    assert!(eng.diff(0, 1).tests.is_empty());
    let hit = eng.diff(1, 2);
    assert_eq!(hit.tests.len(), 1);
    assert_eq!(hit.tests[0].id, reader.id);
    assert_eq!(
        hit.tests[0].reason,
        Reason::InputFile {
            path: "data/value.rs".into()
        }
    );
    assert_eq!(hit.skipped.len(), 1);
    assert_eq!(hit.skipped[0].id, independent.id);

    let mut legacy = serde_json::to_value(&base).unwrap();
    for test in legacy["tests"].as_array_mut().unwrap() {
        test.as_object_mut().unwrap().remove("inputFiles");
    }
    let legacy = Atlas::from_value(legacy).unwrap();
    assert!(
        legacy
            .tests
            .unwrap()
            .iter()
            .all(|t| t.input_files.is_none())
    );
}

#[test]
fn transitive_include_inputs_select_every_code_has_a_case_on_mutation_and_removal() {
    const SOURCE: &str = r#"fn main() {
}
#[cfg(test)]
fn read_codes() -> &'static str {
    include_str!("registry.rs")
}
#[cfg(test)]
fn fixture() -> (&'static str, &'static [u8]) {
    (read_codes(), include_bytes!("../data/expected.bin"))
}
#[test]
fn every_code_has_a_case() {
    assert!(!fixture().0.is_empty());
}
#[test]
fn dynamic_input() {
    let _ = include_str!(concat!(env!("OUT_DIR"), "/cases.txt"));
}
"#;
    const REGISTRY: &str = "fn known() {\n}\n";
    let src = "src/main.rs";
    let ws = Workspace {
        packages: vec![Package {
            name: "demo".into(),
            targets: vec![Target {
                name: "demo".into(),
                kind: vec!["bin".into()],
                src_path: src.into(),
                ..Default::default()
            }],
            ..Default::default()
        }],
    };
    let names = [
        "main",
        "read_codes",
        "fixture",
        "every_code_has_a_case",
        "dynamic_input",
    ];
    let document = |path: &str, defs, refs| Document {
        path: path.into(),
        defs,
        refs,
        locals: vec![],
        local_occ: vec![],
        local_info: HashMap::new(),
    };
    let snapshot = |sha, source: &str, registry: Option<&str>| {
        let index = Index {
            documents: vec![document(
                src,
                names
                    .iter()
                    .map(|n| {
                        fn_def(
                            source,
                            "demo",
                            "",
                            n,
                            match *n {
                                "main" => None,
                                "read_codes" | "fixture" => Some("#[cfg(test)]"),
                                _ => Some("#[test]"),
                            },
                        )
                    })
                    .collect(),
                vec![
                    Ref {
                        symbol: sym("demo", "read_codes()."),
                        at: pos_of(source, "read_codes()", 1, 0),
                    },
                    Ref {
                        symbol: sym("demo", "fixture()."),
                        at: pos_of(source, "fixture()", 1, 0),
                    },
                ],
            )]
            .into_iter()
            .chain(registry.map(|r| {
                document(
                    "src/registry.rs",
                    vec![fn_def(r, "demo", "", "known", None)],
                    vec![],
                )
            }))
            .collect(),
            symbols: names
                .iter()
                .chain(&["known"])
                .map(|name| {
                    (
                        sym("demo", &format!("{name}().")),
                        Info {
                            kind: Kind::Function,
                            doc: None,
                            sig: None,
                        },
                    )
                })
                .collect(),
        };
        let files = [(src, source.to_owned())]
            .into_iter()
            .chain(registry.map(|r| ("src/registry.rs", r.to_owned())))
            .collect();
        extract_from(&ws, &index, &files, sha)
    };

    let base = snapshot("a000001", SOURCE, Some(REGISTRY));
    let test = |name: &str| {
        base.tests
            .as_ref()
            .unwrap()
            .iter()
            .find(|t| t.name == name)
            .unwrap()
    };
    assert_eq!(
        test("every_code_has_a_case")
            .input_files
            .as_deref()
            .unwrap(),
        ["data/expected.bin", "src/registry.rs"]
    );
    let opaque = test("dynamic_input");
    assert!(opaque.entry.as_ref().unwrap().is_empty());
    assert!(opaque.unresolved.as_ref().unwrap()[0].contains("include_str! path"));
    assert!(validate(&serde_json::to_value(&base).unwrap()).ok());

    let changed = |path: &str, add, del| FileChange {
        path: path.into(),
        add,
        del,
    };
    let mutation = Step {
        commit: commit_meta("b000002", "Change the registry outside any function"),
        files: vec![changed("src/registry.rs", 1, 0)],
        atlas: snapshot(
            "b000002",
            SOURCE,
            Some(&format!("{REGISTRY}// extra entry")),
        ),
    };
    let deletion = Step {
        commit: commit_meta("c000003", "Move the registry"),
        files: vec![
            changed("src/registry.rs", 0, 2),
            changed("src/new-registry.rs", 2, 0),
        ],
        atlas: snapshot(
            "c000003",
            &SOURCE.replace("registry.rs", "new-registry.rs"),
            None,
        ),
    };
    let atlas = assemble(base, vec![mutation, deletion]);
    let engine = Engine::new(&atlas).unwrap();
    for (before, after) in [(0, 1), (1, 2)] {
        let diff = engine.diff(before, after);
        let selected = diff
            .tests
            .iter()
            .find(|t| t.name == "every_code_has_a_case")
            .unwrap();
        assert!(matches!(
            selected.reason,
            Reason::InputFile { .. } | Reason::Dep { .. }
        ));
        assert!(!diff.skipped.iter().any(|t| t.name == selected.name));
    }
}

#[test]
fn colliding_test_ids_follow_document_order() {
    let paths = ["src/a.rs", "src/b.rs", "src/c.rs"];
    let workspace = Workspace {
        packages: vec![Package {
            name: "demo".into(),
            targets: vec![Target {
                name: "demo".into(),
                kind: vec!["lib".into()],
                src_path: "src/lib.rs".into(),
                ..Default::default()
            }],
            ..Default::default()
        }],
    };
    let inputs = ["a.txt", "b.txt", "c.txt"];
    let mut index = Index::default();
    let mut files = HashMap::new();
    for (path, input) in paths.into_iter().zip(inputs) {
        let source = format!("#[test]\nfn check() {{ let _ = include_str!(\"{input}\"); }}\n");
        let def = fn_def(&source, "demo", "", "check", Some("#[test]"));
        index.symbols.insert(
            def.symbol.clone(),
            Info {
                kind: Kind::Function,
                doc: None,
                sig: None,
            },
        );
        index.documents.push(Document {
            path: path.into(),
            defs: vec![def],
            refs: vec![],
            locals: vec![],
            local_occ: vec![],
            local_info: HashMap::new(),
        });
        files.insert(path, source);
    }
    let atlas = extract_from(&workspace, &index, &files, "a000001");
    let tests = atlas.tests.as_ref().unwrap();
    for (test, input) in tests.iter().zip(inputs) {
        assert_eq!(
            test.input_files.as_ref().unwrap(),
            &[format!("src/{input}")]
        );
    }
    let ids: Vec<_> = tests.iter().map(|t| t.id.as_deref().unwrap()).collect();
    assert_eq!(
        ids,
        [
            "demo::lib:demo::check",
            "demo::lib:demo::check#2",
            "demo::lib:demo::check#3"
        ]
    );
}
