use super::fixture::{as_packed, commit_meta, extract_from, fn_def, pos_of, sym};
use atlas_common::history::{
    Step, assemble, extend, extend_with_tip_tests, last_snapshot, needs_legacy_test_upgrade,
};
use atlas_engine::{Engine, Reason};
use atlas_extract::index::{Document, Index, Info, Kind, Ref};
use atlas_extract::workspace::{Package, Target, Workspace};
use atlas_model::packed::{decode_with_code, encode};
use atlas_model::schema::{Atlas, FileChange};
use atlas_model::validate;
use pretty_assertions::assert_eq;
use std::collections::HashMap;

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
