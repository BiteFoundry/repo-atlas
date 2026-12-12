use super::fixture::{commit_meta, extract_from, fn_def, item_range, pos_of, sym};
use atlas_common::history::{Step, assemble};
use atlas_engine::{Engine, Reason};
use atlas_extract::index::{Def, Document, Index, Info, Kind, Ref};
use atlas_extract::workspace::{Package, Target, Workspace};
use atlas_model::schema::{Atlas, TestDepKind};
use atlas_model::validate;
use pretty_assertions::assert_eq;
use std::collections::HashMap;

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
