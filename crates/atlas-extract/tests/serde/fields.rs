use atlas_extract::implicit_drop::MirUnit;
use pretty_assertions::assert_eq;

#[test]
fn field_level_serde_default_named_callbacks_positive_negative_and_diff() {
    use atlas_common::config::Config;
    use atlas_engine::Engine;
    use atlas_extract::Input;
    use atlas_extract::index::{Def, Document, Index, Info, Kind, Pos, Range, Ref, Sym};
    use atlas_extract::workspace::{Package, Target, Workspace};
    use atlas_model::schema::{
        BaseCommit, Commit, Confidence, Delta, EdgeKind, FunctionDelta, Repo,
    };
    use std::collections::HashMap;

    const SRC: &str = r#"use serde::Deserialize;

const fn default_review() -> bool {
    true
}

#[derive(Deserialize)]
pub struct StatusSnapshot {
    pub enabled: bool,
    #[serde(default = "default_review")]
    pub review: bool,
}

#[derive(Deserialize)]
#[serde(default)]
pub struct Combined {
    pub count: u32,
    #[serde(default = "default_review")]
    pub review: bool,
}

impl Default for Combined {
    fn default() -> Self {
        Self { count: 1, review: false }
    }
}

#[derive(Deserialize)]
pub enum Envelope {
    Payload {
        #[serde(default = "default_review")]
        review: bool,
    },
}

#[derive(Deserialize)]
pub struct UnrelatedPayload {
    pub review: bool,
}

pub fn decode_status(raw: &str) -> Result<StatusSnapshot, serde_json::Error> {
    serde_json::from_str(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pos_from_value_missing_field() {
        let obj = serde_json::json!({"enabled": true});
        let parsed: StatusSnapshot = serde_json::from_value(obj).unwrap();
        assert!(parsed.review);
    }

    #[test]
    fn pos_from_value_explicit_field_conservative() {
        let obj = serde_json::json!({"enabled": true, "review": true});
        let parsed: StatusSnapshot = serde_json::from_value(obj).unwrap();
        assert!(parsed.review);
    }

    #[test]
    fn pos_macro_turbofish_status() {
        assert!(serde_json::from_str::<StatusSnapshot>("{}").unwrap().review);
    }

    #[test]
    fn pos_combined_links_container_and_field_defaults() {
        let c: Combined = serde_json::from_str("{}").unwrap();
        assert!(c.review);
    }

    #[test]
    fn pos_enum_variant_field_default() {
        let e: Envelope = serde_json::from_str("{}").unwrap();
        let _ = e;
    }

    #[test]
    fn neg_unrelated_type_does_not_link() {
        let u: UnrelatedPayload = serde_json::from_str("{}").unwrap();
        assert!(u.review);
    }
}
"#;

    let at = |needle: &str, n: usize, skip: u32| -> Pos {
        let i = SRC.match_indices(needle).nth(n).expect(needle).0;
        let line = SRC[..i].matches('\n').count() as u32;
        let col = (i - SRC[..i].rfind('\n').map_or(0, |j| j + 1)) as u32 + skip;
        Pos { line, col }
    };
    let sym = |desc: &str| -> Sym { format!("rust-analyzer cargo demo 0.1.0 {desc}").into() };
    let fn_def_occ = |needle: &str, occ: usize, symbol_desc: &str| -> Def {
        let from = SRC.match_indices(needle).nth(occ).expect(needle).0;
        let mut item_start = from;
        if let Some(prev_nl) = SRC[..from].rfind('\n') {
            let prev_line_start = SRC[..prev_nl].rfind('\n').map_or(0, |j| j + 1);
            if SRC[prev_line_start..prev_nl].trim() == "#[test]" {
                item_start = prev_line_start;
            }
        }
        let start_line = SRC[..item_start].matches('\n').count() as u32;
        let name_pos = at(needle, occ, 3);
        let line_start = SRC[..from].rfind('\n').map_or(0, |j| j + 1);
        let indent = SRC[line_start..].bytes().take_while(|&b| b == b' ').count();
        let close_pat = format!("\n{}}}\n", " ".repeat(indent));
        let close = from + SRC[from..].find(&close_pat).expect("end") + 1;
        let end_line = SRC[..close].matches('\n').count() as u32;
        Def {
            symbol: sym(symbol_desc),
            at: name_pos,
            range: Range {
                start: Pos {
                    line: start_line,
                    col: 0,
                },
                end: Pos {
                    line: end_line,
                    col: (indent + 1) as u32,
                },
            },
        }
    };
    let type_def = |needle: &str, skip: u32, symbol_desc: &str| -> Def {
        let p = at(needle, 0, skip);
        Def {
            symbol: sym(symbol_desc),
            at: p,
            range: Range {
                start: p,
                end: Pos {
                    line: p.line,
                    col: p.col + 4,
                },
            },
        }
    };

    let mut defs = vec![
        fn_def_occ("fn default_review()", 0, "default_review()."),
        type_def("pub struct StatusSnapshot", 11, "StatusSnapshot#"),
        type_def("pub struct Combined", 11, "Combined#"),
        fn_def_occ("fn default()", 0, "impl#[Combined][Default]default()."),
        type_def("pub enum Envelope", 9, "Envelope#"),
        type_def("pub struct UnrelatedPayload", 11, "UnrelatedPayload#"),
        fn_def_occ("fn decode_status(", 0, "decode_status()."),
        fn_def_occ(
            "fn pos_from_value_missing_field()",
            0,
            "tests/pos_from_value_missing_field().",
        ),
        fn_def_occ(
            "fn pos_from_value_explicit_field_conservative()",
            0,
            "tests/pos_from_value_explicit_field_conservative().",
        ),
        fn_def_occ(
            "fn pos_macro_turbofish_status()",
            0,
            "tests/pos_macro_turbofish_status().",
        ),
        fn_def_occ(
            "fn pos_combined_links_container_and_field_defaults()",
            0,
            "tests/pos_combined_links_container_and_field_defaults().",
        ),
        fn_def_occ(
            "fn pos_enum_variant_field_default()",
            0,
            "tests/pos_enum_variant_field_default().",
        ),
        fn_def_occ(
            "fn neg_unrelated_type_does_not_link()",
            0,
            "tests/neg_unrelated_type_does_not_link().",
        ),
    ];
    defs.sort_by_key(|d| (d.range.start, d.at));

    let from_str_sym: Sym = "rust-analyzer cargo serde_json 1.0.0 de/from_str().".into();
    let from_value_sym: Sym = "rust-analyzer cargo serde_json 1.0.0 value/from_value().".into();
    let mut refs: Vec<Ref> = Vec::new();
    for (i, _) in SRC.match_indices("serde_json::from_str") {
        let off = i + "serde_json::".len();
        let line = SRC[..off].matches('\n').count() as u32;
        let col = (off - SRC[..off].rfind('\n').map_or(0, |j| j + 1)) as u32;
        refs.push(Ref {
            symbol: from_str_sym.clone(),
            at: Pos { line, col },
        });
    }
    for (i, _) in SRC.match_indices("serde_json::from_value") {
        let off = i + "serde_json::".len();
        let line = SRC[..off].matches('\n').count() as u32;
        let col = (off - SRC[..off].rfind('\n').map_or(0, |j| j + 1)) as u32;
        refs.push(Ref {
            symbol: from_value_sym.clone(),
            at: Pos { line, col },
        });
    }
    let mut push_ty = |needle: &str, occ: usize, skip: u32, desc: &str| {
        refs.push(Ref {
            symbol: sym(desc),
            at: at(needle, occ, skip),
        });
    };
    push_ty("impl Default for Combined", 0, 17, "Combined#");
    push_ty("Result<StatusSnapshot,", 0, 7, "StatusSnapshot#");
    push_ty("let parsed: StatusSnapshot =", 0, 12, "StatusSnapshot#");
    push_ty("let parsed: StatusSnapshot =", 1, 12, "StatusSnapshot#");
    push_ty("from_str::<StatusSnapshot>", 0, 11, "StatusSnapshot#");
    push_ty("let c: Combined =", 0, 7, "Combined#");
    push_ty("let e: Envelope =", 0, 7, "Envelope#");
    push_ty("let u: UnrelatedPayload =", 0, 7, "UnrelatedPayload#");
    refs.sort_by_key(|r| r.at);

    let mut symbols = HashMap::new();
    for d in &defs {
        let kind = if d.symbol.ends_with('#') {
            Kind::Type
        } else {
            Kind::Function
        };
        symbols.insert(
            d.symbol.clone(),
            Info {
                kind,
                doc: None,
                sig: None,
            },
        );
    }
    for s in [from_str_sym, from_value_sym] {
        symbols.insert(
            s,
            Info {
                kind: Kind::Function,
                doc: None,
                sig: None,
            },
        );
    }

    let index = Index {
        documents: vec![Document {
            path: "demo/src/lib.rs".into(),
            defs,
            refs,
            locals: Vec::new(),
            local_occ: Vec::new(),
            local_info: HashMap::new(),
        }],
        symbols,
    };
    let ws = Workspace {
        packages: vec![Package {
            name: "demo".into(),
            dir: "demo".into(),
            targets: vec![Target {
                name: "demo".into(),
                kind: vec!["lib".into()],
                src_path: "demo/src/lib.rs".into(),
                optional_feature: false,
                ..Default::default()
            }],
            deps: Some(Vec::new()),
            dev_deps: Some(Vec::new()),
            ..Default::default()
        }],
    };
    let read = |p: &str| (p == "demo/src/lib.rs").then(|| SRC.to_string());
    let (atlas, _report) = atlas_extract::extract_with_mir(
        &Input {
            index: &index,
            workspace: &ws,
            read: &read,
            repo: Repo {
                name: "demo".into(),
                badge: None,
                example: None,
                version: None,
                lang: None,
                library: None,
            },
            commit: BaseCommit {
                sha: "0000000".into(),
                title: None,
                pr: None,
                merged_at: None,
            },
            config: &Config::default(),
        },
        &Default::default(),
        &[MirUnit {
            package: "demo".into(),
            target_name: "demo".into(),
            root_file: "demo/src/lib.rs".into(),
            text: include_str!("../fixtures/serde-2.mir").into(),
        }],
    );

    // Graph function `decode_status` links to `default_review` with field-default `via` label.
    let edge = atlas
        .base
        .edges
        .iter()
        .find(|e| e.from == "demo::decode_status" && e.to == "demo::default_review")
        .expect("decode_status -> default_review edge");
    assert_eq!(edge.kind, EdgeKind::Call);
    assert_eq!(edge.conf, Some(Confidence::Inferred));
    assert_eq!(
        edge.via.as_deref(),
        Some("serde(Deserialize) StatusSnapshot")
    );

    let entry_of = |name: &str| -> Vec<String> {
        let mut e = atlas
            .tests
            .as_ref()
            .expect("tests")
            .iter()
            .find(|t| t.name == name)
            .unwrap_or_else(|| panic!("missing test {name}"))
            .entry
            .clone()
            .unwrap_or_default();
        e.sort();
        e
    };

    assert_eq!(
        entry_of("tests::pos_from_value_missing_field"),
        vec!["demo::default_review"]
    );
    assert_eq!(
        entry_of("tests::pos_from_value_explicit_field_conservative"),
        vec!["demo::default_review"]
    );
    assert_eq!(
        entry_of("tests::pos_macro_turbofish_status"),
        vec!["demo::default_review"]
    );
    assert_eq!(
        entry_of("tests::pos_combined_links_container_and_field_defaults"),
        vec![
            "demo::<Combined as Default>::default",
            "demo::default_review",
        ]
    );
    assert_eq!(
        entry_of("tests::pos_enum_variant_field_default"),
        vec!["demo::default_review"]
    );
    assert!(entry_of("tests::neg_unrelated_type_does_not_link").is_empty());

    // Diff selecting only tests reaching `default_review` when `default_review` changes.
    let mut modified_atlas = atlas.clone();
    let mut f = modified_atlas
        .base
        .functions
        .iter()
        .find(|f| f.id == "demo::default_review")
        .expect("default_review")
        .clone();
    f.code = f.code.replace("true", "false");
    f.hash = atlas_model::hash::body_hash(&f.code);
    modified_atlas.commits = Some(vec![Commit {
        sha: "3333333".into(),
        title: Some("invert default_review".into()),
        pr: None,
        merged_at: None,
        files: None,
        delta: Some(Delta {
            test_coverage: None,
            functions: Some(FunctionDelta {
                added: None,
                modified: Some(vec![f]),
                removed: None,
            }),
            edges: None,
            commands: None,
            tests: None,
        }),
    }]);
    let engine = Engine::new(&modified_atlas).expect("engine");
    let diff = engine.diff(0, 1);
    let mut selected: Vec<&str> = diff.tests.iter().map(|t| t.name.as_str()).collect();
    selected.sort();
    assert_eq!(
        selected,
        vec![
            "tests::pos_combined_links_container_and_field_defaults",
            "tests::pos_enum_variant_field_default",
            "tests::pos_from_value_explicit_field_conservative",
            "tests::pos_from_value_missing_field",
            "tests::pos_macro_turbofish_status",
        ]
    );
}
