//! fixtures/extract-serde: functions a `#[serde(...)]` attribute names are called by the code the
//! derive writes, so they count as called by a library (BUILD-GUIDE 2.1).
use pretty_assertions::assert_eq;

mod serde_input;

#[test]
fn functions_serde_attributes_name_are_marked_as_called_by_the_derive() {
    let (index, ws) = serde_input::load();
    let (atlas, report) = serde_input::build(&index, &ws);
    let marked: Vec<(String, &str)> = atlas
        .base
        .functions
        .iter()
        .filter_map(|f| Some((f.id.replace("serde_demo::", ""), f.lib_trait.as_deref()?)))
        .collect();
    // `skip_serializing_if`, `default = "…"`, both halves of `with = "stamp"`, a method by its
    // type (`Note::is_blank`) and a function of another module (`note::lenient`); std's
    // `Vec::is_empty` and `unused` are not marked
    assert_eq!(
        marked,
        [
            ("is_zero".to_string(), "serde::Serialize"),
            ("start".to_string(), "serde::Deserialize"),
            ("stamp::serialize".to_string(), "serde::Serialize"),
            ("stamp::deserialize".to_string(), "serde::Deserialize"),
            ("note::Note::is_blank".to_string(), "serde::Serialize"),
            ("note::lenient".to_string(), "serde::Deserialize"),
        ]
    );
    // no command reaches them, but they are not among the functions nothing calls
    assert_eq!(report.unreached.library, 6);
    assert_eq!(report.unreached.nowhere, 1);
}

#[test]
fn container_serde_default_edges_positive_negative_and_diff() {
    use atlas_engine::Engine;
    use atlas_extract::index::{Def, Document, Index, Info, Kind, Pos, Range, Ref};
    use atlas_extract::workspace::{Package, Target, Workspace};
    use atlas_extract::{Input, config::Config};
    use atlas_model::schema::{
        BaseCommit, Commit, Confidence, Delta, EdgeKind, FunctionDelta, Repo,
    };
    use std::collections::HashMap;

    const SRC: &str = r#"#[derive(Deserialize)]
#[serde(default)]
pub struct Settings {
    pub retries: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self { retries: 3 }
    }
}

#[derive(Deserialize)]
pub struct Plain {
    pub count: u32,
}

impl Default for Plain {
    fn default() -> Self {
        Self { count: 1 }
    }
}

#[derive(Deserialize)]
pub struct FieldDefaultOnly {
    #[serde(default)]
    pub count: u32,
}

impl Default for FieldDefaultOnly {
    fn default() -> Self {
        Self { count: 2 }
    }
}

#[derive(Deserialize)]
#[serde(default = "custom_builder")]
pub struct CustomDefault {
    pub count: u32,
}

impl Default for CustomDefault {
    fn default() -> Self {
        Self { count: 9 }
    }
}

pub fn custom_builder() -> CustomDefault {
    CustomDefault { count: 4 }
}

pub fn load_settings(raw: &str) -> Result<Settings, serde_json::Error> {
    serde_json::from_str(raw)
}

pub fn decode_generic<T>(raw: &str) -> T {
    serde_json::from_str::<T>(raw).unwrap()
}

pub mod mod_a {
    #[derive(Deserialize)]
    #[serde(default)]
    pub struct Item {
        pub x: u32,
    }

    impl Default for Item {
        fn default() -> Self {
            Self { x: 10 }
        }
    }
}

pub mod mod_b {
    #[derive(Deserialize)]
    #[serde(default)]
    pub struct Item {
        pub x: u32,
    }

    impl Default for Item {
        fn default() -> Self {
            Self { x: 20 }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pos_let_annotation_expect() {
        let cfg: Settings = serde_json::from_str("{}").expect("valid");
        assert_eq!(cfg.retries, 3);
    }

    #[test]
    fn pos_turbofish() {
        let cfg = serde_json::from_str::<Settings>("{}").unwrap();
        assert_eq!(cfg.retries, 3);
    }

    #[test]
    fn pos_macro_turbofish() {
        assert_eq!(serde_json::from_str::<Settings>("{}").unwrap().retries, 3);
    }

    #[test]
    fn pos_result_and_option_annotations() {
        let r: Result<Settings, serde_json::Error> = serde_json::from_str("{}");
        let o: Option<Settings> = serde_json::from_str("{}").ok();
        assert!(r.is_ok() && o.is_some());
    }

    #[test]
    fn pos_custom_default_fn_not_trait() {
        let c: CustomDefault = serde_json::from_str("{}").unwrap();
        assert_eq!(c.count, 4);
    }

    #[test]
    fn pos_disambiguates_same_named_structs() {
        let a: mod_a::Item = serde_json::from_str("{}").unwrap();
        assert_eq!(a.x, 10);
    }

    #[test]
    fn neg_no_serde_default_attr() {
        let p: Plain = serde_json::from_str("{}").unwrap();
        assert_eq!(p.count, 1);
    }

    #[test]
    fn neg_field_level_default_only() {
        let f: FieldDefaultOnly = serde_json::from_str("{}").unwrap();
        assert_eq!(f.count, 2);
    }

    #[test]
    fn neg_unclear_target_type() {
        let v = serde_json::from_str("{}").unwrap();
        let _u = serde_json::from_str::<_>("{}").unwrap();
        let _s: Settings = serde_json::from_str("{}").map(|_p: Plain| Settings { retries: 0 }).unwrap();
        let _ = v;
    }
}
"#;

    let at = |needle: &str, n: usize, skip: u32| -> Pos {
        let i = SRC.match_indices(needle).nth(n).expect(needle).0;
        let line = SRC[..i].matches('\n').count() as u32;
        let col = (i - SRC[..i].rfind('\n').map_or(0, |j| j + 1)) as u32 + skip;
        Pos { line, col }
    };
    let sym =
        |pkg: &str, desc: &str| -> String { format!("rust-analyzer cargo {pkg} 0.1.0 {desc}") };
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
            symbol: sym("demo", symbol_desc).into(),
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
    let type_def = |needle: &str, occ: usize, skip: u32, symbol_desc: &str| -> Def {
        let p = at(needle, occ, skip);
        Def {
            symbol: sym("demo", symbol_desc).into(),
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
        type_def("pub struct Settings", 0, 11, "Settings#"),
        type_def("pub struct Plain", 0, 11, "Plain#"),
        type_def("pub struct FieldDefaultOnly", 0, 11, "FieldDefaultOnly#"),
        type_def("pub struct CustomDefault", 0, 11, "CustomDefault#"),
        type_def("pub struct Item", 0, 11, "mod_a/Item#"),
        type_def("pub struct Item", 1, 11, "mod_b/Item#"),
        fn_def_occ("fn default()", 0, "impl#[Settings][Default]default()."),
        fn_def_occ("fn default()", 1, "impl#[Plain][Default]default()."),
        fn_def_occ(
            "fn default()",
            2,
            "impl#[FieldDefaultOnly][Default]default().",
        ),
        fn_def_occ("fn default()", 3, "impl#[CustomDefault][Default]default()."),
        fn_def_occ("fn custom_builder()", 0, "custom_builder()."),
        fn_def_occ("fn load_settings(", 0, "load_settings()."),
        fn_def_occ("fn decode_generic<", 0, "decode_generic()."),
        fn_def_occ("fn default()", 4, "mod_a/impl#[Item][Default]default()."),
        fn_def_occ("fn default()", 5, "mod_b/impl#[Item][Default]default()."),
        fn_def_occ(
            "fn pos_let_annotation_expect()",
            0,
            "tests/pos_let_annotation_expect().",
        ),
        fn_def_occ("fn pos_turbofish()", 0, "tests/pos_turbofish()."),
        fn_def_occ(
            "fn pos_macro_turbofish()",
            0,
            "tests/pos_macro_turbofish().",
        ),
        fn_def_occ(
            "fn pos_result_and_option_annotations()",
            0,
            "tests/pos_result_and_option_annotations().",
        ),
        fn_def_occ(
            "fn pos_custom_default_fn_not_trait()",
            0,
            "tests/pos_custom_default_fn_not_trait().",
        ),
        fn_def_occ(
            "fn pos_disambiguates_same_named_structs()",
            0,
            "tests/pos_disambiguates_same_named_structs().",
        ),
        fn_def_occ(
            "fn neg_no_serde_default_attr()",
            0,
            "tests/neg_no_serde_default_attr().",
        ),
        fn_def_occ(
            "fn neg_field_level_default_only()",
            0,
            "tests/neg_field_level_default_only().",
        ),
        fn_def_occ(
            "fn neg_unclear_target_type()",
            0,
            "tests/neg_unclear_target_type().",
        ),
    ];
    defs.sort_by_key(|d| (d.range.start, d.at));

    let from_str_sym: atlas_extract::index::Sym =
        "rust-analyzer cargo serde_json 1.0.0 de/from_str().".into();
    let mut refs: Vec<Ref> = SRC
        .match_indices("serde_json::from_str")
        .map(|(i, _)| {
            let off = i + "serde_json::".len();
            let line = SRC[..off].matches('\n').count() as u32;
            let col = (off - SRC[..off].rfind('\n').map_or(0, |j| j + 1)) as u32;
            Ref {
                symbol: from_str_sym.clone(),
                at: Pos { line, col },
            }
        })
        .collect();
    // Type references in impl headers, signatures, annotations, and turbofish.
    let mut push_ty_ref = |needle: &str, occ: usize, skip: u32, desc: &str| {
        refs.push(Ref {
            symbol: sym("demo", desc).into(),
            at: at(needle, occ, skip),
        });
    };
    push_ty_ref("impl Default for Settings", 0, 17, "Settings#");
    push_ty_ref("impl Default for Plain", 0, 17, "Plain#");
    push_ty_ref(
        "impl Default for FieldDefaultOnly",
        0,
        17,
        "FieldDefaultOnly#",
    );
    push_ty_ref("impl Default for CustomDefault", 0, 17, "CustomDefault#");
    push_ty_ref("impl Default for Item", 0, 17, "mod_a/Item#");
    push_ty_ref("impl Default for Item", 1, 17, "mod_b/Item#");
    push_ty_ref("Result<Settings,", 0, 7, "Settings#");
    push_ty_ref("let cfg: Settings =", 0, 9, "Settings#");
    push_ty_ref("from_str::<Settings>", 0, 11, "Settings#");
    push_ty_ref("from_str::<Settings>", 1, 11, "Settings#");
    push_ty_ref("Result<Settings,", 1, 7, "Settings#");
    push_ty_ref("Option<Settings>", 0, 7, "Settings#");
    push_ty_ref("let c: CustomDefault =", 0, 7, "CustomDefault#");
    push_ty_ref("let a: mod_a::Item =", 0, 14, "mod_a/Item#");
    push_ty_ref("let p: Plain =", 0, 7, "Plain#");
    push_ty_ref("let f: FieldDefaultOnly =", 0, 7, "FieldDefaultOnly#");
    push_ty_ref("let _s: Settings =", 0, 8, "Settings#");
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
    symbols.insert(
        from_str_sym,
        Info {
            kind: Kind::Function,
            doc: None,
            sig: None,
        },
    );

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
    let (atlas, _report) = atlas_extract::extract(&Input {
        index: &index,
        workspace: &ws,
        read: &read,
        repo: Repo {
            name: "demo".into(),
            badge: None,
            example: None,
            version: None,
            lang: None,
        },
        commit: BaseCommit {
            sha: "0000000".into(),
            title: None,
            pr: None,
            merged_at: None,
        },
        config: &Config::default(),
    });

    // Product function returning `Result<Settings, _>` gets an inferred `call` edge to `Settings::default`.
    let load_edge = atlas
        .base
        .edges
        .iter()
        .find(|e| e.from == "demo::load_settings" && e.to == "demo::<Settings as Default>::default")
        .expect("load_settings -> Settings::default edge");
    assert_eq!(load_edge.kind, EdgeKind::Call);
    assert_eq!(load_edge.conf, Some(Confidence::Inferred));

    // Generic `decode_generic<T>` must NOT link to any struct's default.
    assert!(
        atlas
            .base
            .edges
            .iter()
            .all(|e| e.from != "demo::decode_generic"),
        "generic decoder unexpectedly got edges: {:?}",
        atlas
            .base
            .edges
            .iter()
            .filter(|e| e.from == "demo::decode_generic")
            .collect::<Vec<_>>()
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

    for t in [
        "tests::pos_let_annotation_expect",
        "tests::pos_turbofish",
        "tests::pos_macro_turbofish",
        "tests::pos_result_and_option_annotations",
    ] {
        assert_eq!(
            entry_of(t),
            vec!["demo::<Settings as Default>::default"],
            "positive test {t}"
        );
    }
    // Container-level `#[serde(default = "custom_builder")]` links to `custom_builder`, NOT `CustomDefault::default`.
    assert_eq!(
        entry_of("tests::pos_custom_default_fn_not_trait"),
        vec!["demo::custom_builder"]
    );
    // Same-named structs in different modules are disambiguated by SCIP symbol.
    assert_eq!(
        entry_of("tests::pos_disambiguates_same_named_structs"),
        vec!["demo::mod_a::<Item as Default>::default"]
    );
    // Negative cases: no attribute, field-level default only, unclear/generic/mapped target type.
    for t in [
        "tests::neg_no_serde_default_attr",
        "tests::neg_field_level_default_only",
        "tests::neg_unclear_target_type",
    ] {
        assert!(
            entry_of(t).is_empty(),
            "negative test {t} unexpectedly had entries: {:?}",
            entry_of(t)
        );
    }

    // Verify `atlas_engine::Engine::diff` when only `Settings::default` changes.
    let mut modified_atlas = atlas.clone();
    let mut f = modified_atlas
        .base
        .functions
        .iter()
        .find(|f| f.id == "demo::<Settings as Default>::default")
        .expect("Settings::default")
        .clone();
    f.code = f.code.replace("retries: 3", "retries: 5");
    f.hash = atlas_model::hash::body_hash(&f.code);
    modified_atlas.commits = Some(vec![Commit {
        sha: "1111111".into(),
        title: Some("change Settings::default".into()),
        pr: None,
        merged_at: None,
        files: None,
        delta: Some(Delta {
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
            "tests::pos_let_annotation_expect",
            "tests::pos_macro_turbofish",
            "tests::pos_result_and_option_annotations",
            "tests::pos_turbofish",
        ]
    );
}

#[test]
fn field_level_serde_default_named_callbacks_positive_negative_and_diff() {
    use atlas_engine::Engine;
    use atlas_extract::index::{Def, Document, Index, Info, Kind, Pos, Range, Ref, Sym};
    use atlas_extract::workspace::{Package, Target, Workspace};
    use atlas_extract::{Input, config::Config};
    use atlas_model::schema::{
        BaseCommit, Commit, Confidence, Delta, EdgeKind, FunctionDelta, Repo,
    };
    use std::collections::HashMap;

    const SRC: &str = r#"const fn default_review() -> bool {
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
        let parsed: StatusSnapshot = serde_json::from_value(obj).unwrap();
        assert!(parsed.review);
    }

    #[test]
    fn pos_from_value_explicit_field_conservative() {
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
    let (atlas, _report) = atlas_extract::extract(&Input {
        index: &index,
        workspace: &ws,
        read: &read,
        repo: Repo {
            name: "demo".into(),
            badge: None,
            example: None,
            version: None,
            lang: None,
        },
        commit: BaseCommit {
            sha: "0000000".into(),
            title: None,
            pr: None,
            merged_at: None,
        },
        config: &Config::default(),
    });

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
        Some("serde(field default = \"default_review\") StatusSnapshot")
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
