//! Regression tests for D6: `#[derive(...)]` calls to `Default`, `Clone`, `Ord` and `Hash`
//! connect concrete fields to manual workspace trait impls through generated MIR and report
//! resolution counts separately from the
//! original SCIP `noDefinitionDerived` diagnosis without mixing `no symbol` calls.
use atlas_common::config::Config;
use atlas_extract::Input;
use atlas_extract::implicit_drop::MirUnit;
use atlas_extract::index::{Def, Document, Index, Info, Kind, Pos, Range, Ref, Sym};
use atlas_extract::workspace::{Package, Target, Workspace};
use atlas_model::schema::{BaseCommit, Confidence, EdgeKind, Repo};
use std::collections::{HashMap, HashSet};

const SRC: &str = r#"use std::hash::Hash;

pub struct Inner;

impl Default for Inner {
    fn default() -> Self {
        inner_default_helper();
        Inner
    }
}

fn inner_default_helper() {
}

pub struct OptInner;

impl Default for OptInner {
    fn default() -> Self {
        OptInner
    }
}

pub struct PartialInner;

impl Default for PartialInner {
    fn default() -> Self {
        PartialInner
    }
}

pub struct NestedLeaf;

impl Default for NestedLeaf {
    fn default() -> Self {
        NestedLeaf
    }
}

pub struct ManualClone;

impl Clone for ManualClone {
    fn clone(&self) -> Self {
        ManualClone
    }
}

#[derive(PartialEq, Eq, PartialOrd)]
pub struct ManualOrd;

impl Ord for ManualOrd {
    fn cmp(&self, _other: &Self) -> std::cmp::Ordering {
        std::cmp::Ordering::Equal
    }
}

pub struct ManualHash;

impl std::hash::Hash for ManualHash {
    fn hash<H: std::hash::Hasher>(&self, _state: &mut H) {
    }
}

#[derive(Default)]
pub struct Outer {
    pub inner: Inner,
    pub count: usize,
}

#[derive(Default)]
pub struct OptOuter {
    pub inner: Option<OptInner>,
}

#[derive(Default)]
pub struct PartialOuter {
    pub direct: PartialInner,
    pub wrapped: ExtWrap<OptInner>,
}

#[derive(Default)]
pub struct NestedMid {
    pub leaf: NestedLeaf,
}

#[derive(Default)]
pub struct NestedOuter {
    pub mid: NestedMid,
}

#[derive(Default)]
pub struct ExtOnly {
    pub name: Option<String>,
    pub nums: Vec<u32>,
}

#[derive(Default)]
pub enum Mode {
    #[default]
    Idle,
    Active(OptInner),
}

#[derive(Clone)]
pub struct CloneOuter {
    pub field: ManualClone,
}

#[derive(Ord)]
#[derive(PartialEq, Eq, PartialOrd)]
pub enum OrdOuter {
    One(ManualOrd),
    Two,
}

#[derive(Hash)]
pub struct HashOuter {
    pub field: ManualHash,
}

#[derive(Default)]
pub struct GenOuter<T> {
    pub val: T,
}

#[derive(PartialEq)]
pub struct EqOuter {
    pub x: u32,
}

struct ExtWrap<T>(std::marker::PhantomData<T>);
impl<T> Default for ExtWrap<T> {
    fn default() -> Self { Self(std::marker::PhantomData) }
}

fn main() {
    let _ = Outer::default();
    let _ = OptOuter::default();
    let _ = PartialOuter::default();
    let _ = NestedOuter::default();
    let _ = ExtOnly::default();
    let _ = Mode::default();
    let c = CloneOuter { field: ManualClone };
    let _ = c.clone();
    let o1 = OrdOuter::Two;
    let o2 = OrdOuter::Two;
    let _ = o1.cmp(&o2);
    let h = HashOuter { field: ManualHash };
    let _ = h.hash(&mut std::hash::DefaultHasher::new());
    let _ = GenOuter::<usize>::default();
    let e1 = EqOuter { x: 1 };
    let e2 = EqOuter { x: 1 };
    let _ = e1.eq(&e2);
    let _ = mystery_from(1);
}
fn mystery_from(_: i32) {}

async fn keep_mode() -> Mode {
    let mode = Mode::default();
    std::future::pending::<()>().await;
    mode
}
"#;

fn at(src: &str, needle: &str, n: usize, skip: u32) -> Pos {
    let i = src.match_indices(needle).nth(n).expect(needle).0;
    let line = src[..i].matches('\n').count() as u32;
    let col = (i - src[..i].rfind('\n').map_or(0, |j| j + 1)) as u32 + skip;
    Pos { line, col }
}

fn sym(pkg: &str, desc: &str) -> Sym {
    format!("rust-analyzer cargo {pkg} 0.1.0 {desc}").into()
}

fn fn_def(src: &str, pkg: &str, desc: &str, needle: &str, name_skip: u32) -> Def {
    let p = at(src, needle, 0, 0);
    let from = src.find(needle).expect(needle);
    let close = from
        + src[from..]
            .find("    }\n")
            .or_else(|| src[from..].find("}\n"))
            .expect("end");
    let end_i = if src[close..].starts_with("    }\n") {
        close + 5
    } else {
        close + 1
    };
    let end_line = src[..end_i].matches('\n').count() as u32;
    let end_col = (end_i - src[..end_i].rfind('\n').map_or(0, |j| j + 1)) as u32;
    Def {
        symbol: sym(pkg, desc),
        at: Pos {
            line: p.line,
            col: p.col + name_skip,
        },
        range: Range {
            start: Pos {
                line: p.line,
                col: 0,
            },
            end: Pos {
                line: end_line,
                col: end_col,
            },
        },
    }
}

fn type_def(src: &str, pkg: &str, name: &str, start_needle: &str, end_needle: &str) -> Def {
    let start = at(src, start_needle, 0, 0);
    let kw_struct = format!("struct {name}");
    let kw_enum = format!("enum {name}");
    let name_pos = if src.contains(&kw_struct) {
        at(src, &kw_struct, 0, 7)
    } else {
        at(src, &kw_enum, 0, 5)
    };
    let from = src.find(start_needle).expect(start_needle);
    let end_i = from + src[from..].find(end_needle).expect(end_needle) + end_needle.len();
    let end_line = src[..end_i].matches('\n').count() as u32;
    let end_col = (end_i - src[..end_i].rfind('\n').map_or(0, |j| j + 1)) as u32;
    Def {
        symbol: sym(pkg, &format!("{name}#")),
        at: name_pos,
        range: Range {
            start: Pos {
                line: start.line,
                col: 0,
            },
            end: Pos {
                line: end_line,
                col: end_col,
            },
        },
    }
}

fn build() -> (atlas_model::Atlas, atlas_extract::BuildReport) {
    let mut symbols = HashMap::new();
    let mut add_sym = |s: Sym, kind: Kind| {
        symbols.insert(
            s,
            Info {
                kind,
                doc: None,
                sig: None,
            },
        );
    };

    for ty in [
        "Inner",
        "OptInner",
        "PartialInner",
        "NestedLeaf",
        "ManualClone",
        "ManualOrd",
        "ManualHash",
        "Outer",
        "OptOuter",
        "PartialOuter",
        "NestedMid",
        "NestedOuter",
        "ExtOnly",
        "Mode",
        "CloneOuter",
        "OrdOuter",
        "HashOuter",
        "GenOuter",
        "EqOuter",
    ] {
        add_sym(sym("app", &format!("{ty}#")), Kind::Type);
    }

    // External std types and traits
    let core_option: Sym = "rust-analyzer cargo core 1.0.0 option/Option#".into();
    let alloc_string: Sym = "rust-analyzer cargo alloc 1.0.0 string/String#".into();
    let alloc_vec: Sym = "rust-analyzer cargo alloc 1.0.0 vec/Vec#".into();
    let ext_wrap: Sym = "rust-analyzer cargo third_party 1.0.0 ExtWrap#".into();
    let core_default: Sym = "rust-analyzer cargo core 1.0.0 default/Default#".into();
    let core_clone: Sym = "rust-analyzer cargo core 1.0.0 clone/Clone#".into();
    let core_ord: Sym = "rust-analyzer cargo core 1.0.0 cmp/Ord#".into();
    let core_hash: Sym = "rust-analyzer cargo core 1.0.0 hash/Hash#".into();
    for s in [
        &core_option,
        &alloc_string,
        &alloc_vec,
        &ext_wrap,
        &core_default,
        &core_clone,
        &core_ord,
        &core_hash,
    ] {
        add_sym(s.clone(), Kind::Type);
    }

    // Defined functions & manual impls
    add_sym(
        sym("app", "impl#[Inner][Default]default()."),
        Kind::StaticMethod,
    );
    add_sym(sym("app", "inner_default_helper()."), Kind::Function);
    add_sym(
        sym("app", "impl#[OptInner][Default]default()."),
        Kind::StaticMethod,
    );
    add_sym(
        sym("app", "impl#[PartialInner][Default]default()."),
        Kind::StaticMethod,
    );
    add_sym(
        sym("app", "impl#[NestedLeaf][Default]default()."),
        Kind::StaticMethod,
    );
    add_sym(
        sym("app", "impl#[ManualClone][Clone]clone()."),
        Kind::Method,
    );
    add_sym(sym("app", "impl#[ManualOrd][Ord]cmp()."), Kind::Method);
    add_sym(sym("app", "impl#[ManualHash][Hash]hash()."), Kind::Method);
    add_sym(sym("app", "main()."), Kind::Function);
    add_sym(sym("app", "keep_mode()."), Kind::Function);

    // Derived impl symbols (no definitions in SCIP!)
    let derived_syms = [
        ("Outer", "Default", "default", Kind::StaticMethod),
        ("OptOuter", "Default", "default", Kind::StaticMethod),
        ("PartialOuter", "Default", "default", Kind::StaticMethod),
        ("NestedOuter", "Default", "default", Kind::StaticMethod),
        ("ExtOnly", "Default", "default", Kind::StaticMethod),
        ("Mode", "Default", "default", Kind::StaticMethod),
        ("CloneOuter", "Clone", "clone", Kind::Method),
        ("OrdOuter", "Ord", "cmp", Kind::Method),
        ("HashOuter", "Hash", "hash", Kind::Method),
        ("`GenOuter<T>`", "Default", "default", Kind::StaticMethod),
        ("EqOuter", "PartialEq", "eq", Kind::Method),
    ];
    for (ty, tr, m, k) in derived_syms {
        add_sym(sym("app", &format!("impl#[{ty}][{tr}]{m}().")), k);
    }

    let mut defs = vec![
        type_def(
            SRC,
            "app",
            "Inner",
            "pub struct Inner;",
            "pub struct Inner;",
        ),
        fn_def(
            SRC,
            "app",
            "impl#[Inner][Default]default().",
            "fn default() -> Self {\n        inner_default_helper();",
            3,
        ),
        fn_def(
            SRC,
            "app",
            "inner_default_helper().",
            "fn inner_default_helper() {",
            3,
        ),
        type_def(
            SRC,
            "app",
            "OptInner",
            "pub struct OptInner;",
            "pub struct OptInner;",
        ),
        fn_def(
            SRC,
            "app",
            "impl#[OptInner][Default]default().",
            "fn default() -> Self {\n        OptInner",
            3,
        ),
        type_def(
            SRC,
            "app",
            "PartialInner",
            "pub struct PartialInner;",
            "pub struct PartialInner;",
        ),
        fn_def(
            SRC,
            "app",
            "impl#[PartialInner][Default]default().",
            "fn default() -> Self {\n        PartialInner",
            3,
        ),
        type_def(
            SRC,
            "app",
            "NestedLeaf",
            "pub struct NestedLeaf;",
            "pub struct NestedLeaf;",
        ),
        fn_def(
            SRC,
            "app",
            "impl#[NestedLeaf][Default]default().",
            "fn default() -> Self {\n        NestedLeaf",
            3,
        ),
        type_def(
            SRC,
            "app",
            "ManualClone",
            "pub struct ManualClone;",
            "pub struct ManualClone;",
        ),
        fn_def(
            SRC,
            "app",
            "impl#[ManualClone][Clone]clone().",
            "fn clone(&self) -> Self {",
            3,
        ),
        type_def(
            SRC,
            "app",
            "ManualOrd",
            "pub struct ManualOrd;",
            "pub struct ManualOrd;",
        ),
        fn_def(
            SRC,
            "app",
            "impl#[ManualOrd][Ord]cmp().",
            "fn cmp(&self, _other: &Self)",
            3,
        ),
        type_def(
            SRC,
            "app",
            "ManualHash",
            "pub struct ManualHash;",
            "pub struct ManualHash;",
        ),
        fn_def(
            SRC,
            "app",
            "impl#[ManualHash][Hash]hash().",
            "fn hash<H: std::hash::Hasher>",
            3,
        ),
        type_def(
            SRC,
            "app",
            "Outer",
            "#[derive(Default)]\npub struct Outer",
            "    pub count: usize,\n}",
        ),
        type_def(
            SRC,
            "app",
            "OptOuter",
            "#[derive(Default)]\npub struct OptOuter",
            "    pub inner: Option<OptInner>,\n}",
        ),
        type_def(
            SRC,
            "app",
            "PartialOuter",
            "#[derive(Default)]\npub struct PartialOuter",
            "    pub wrapped: ExtWrap<OptInner>,\n}",
        ),
        type_def(
            SRC,
            "app",
            "NestedMid",
            "#[derive(Default)]\npub struct NestedMid",
            "    pub leaf: NestedLeaf,\n}",
        ),
        type_def(
            SRC,
            "app",
            "NestedOuter",
            "#[derive(Default)]\npub struct NestedOuter",
            "    pub mid: NestedMid,\n}",
        ),
        type_def(
            SRC,
            "app",
            "ExtOnly",
            "#[derive(Default)]\npub struct ExtOnly",
            "    pub nums: Vec<u32>,\n}",
        ),
        type_def(
            SRC,
            "app",
            "Mode",
            "#[derive(Default)]\npub enum Mode",
            "    Active(OptInner),\n}",
        ),
        type_def(
            SRC,
            "app",
            "CloneOuter",
            "#[derive(Clone)]\npub struct CloneOuter",
            "    pub field: ManualClone,\n}",
        ),
        type_def(
            SRC,
            "app",
            "OrdOuter",
            "#[derive(Ord)]\n#[derive(PartialEq, Eq, PartialOrd)]\npub enum OrdOuter",
            "    Two,\n}",
        ),
        type_def(
            SRC,
            "app",
            "HashOuter",
            "#[derive(Hash)]\npub struct HashOuter",
            "    pub field: ManualHash,\n}",
        ),
        type_def(
            SRC,
            "app",
            "GenOuter",
            "#[derive(Default)]\npub struct GenOuter<T>",
            "    pub val: T,\n}",
        ),
        type_def(
            SRC,
            "app",
            "EqOuter",
            "#[derive(PartialEq)]\npub struct EqOuter",
            "    pub x: u32,\n}",
        ),
        fn_def(SRC, "app", "main().", "fn main() {", 3),
        fn_def(SRC, "app", "keep_mode().", "async fn keep_mode()", 9),
    ];
    defs.sort_by_key(|d| (d.range.start, d.at));

    let mut refs = vec![
        // Impl block headers (trait + self type refs)
        Ref {
            symbol: core_default.clone(),
            at: at(SRC, "impl Default for Inner", 0, 5),
        },
        Ref {
            symbol: sym("app", "Inner#"),
            at: at(SRC, "impl Default for Inner", 0, 17),
        },
        Ref {
            symbol: sym("app", "inner_default_helper()."),
            at: at(SRC, "inner_default_helper();", 0, 0),
        },
        Ref {
            symbol: core_default.clone(),
            at: at(SRC, "impl Default for OptInner", 0, 5),
        },
        Ref {
            symbol: sym("app", "OptInner#"),
            at: at(SRC, "impl Default for OptInner", 0, 17),
        },
        Ref {
            symbol: core_default.clone(),
            at: at(SRC, "impl Default for PartialInner", 0, 5),
        },
        Ref {
            symbol: sym("app", "PartialInner#"),
            at: at(SRC, "impl Default for PartialInner", 0, 17),
        },
        Ref {
            symbol: core_default.clone(),
            at: at(SRC, "impl Default for NestedLeaf", 0, 5),
        },
        Ref {
            symbol: sym("app", "NestedLeaf#"),
            at: at(SRC, "impl Default for NestedLeaf", 0, 17),
        },
        Ref {
            symbol: core_clone,
            at: at(SRC, "impl Clone for ManualClone", 0, 5),
        },
        Ref {
            symbol: sym("app", "ManualClone#"),
            at: at(SRC, "impl Clone for ManualClone", 0, 15),
        },
        Ref {
            symbol: core_ord,
            at: at(SRC, "impl Ord for ManualOrd", 0, 5),
        },
        Ref {
            symbol: sym("app", "ManualOrd#"),
            at: at(SRC, "impl Ord for ManualOrd", 0, 13),
        },
        Ref {
            symbol: core_hash,
            at: at(SRC, "impl std::hash::Hash for ManualHash", 0, 16),
        },
        Ref {
            symbol: sym("app", "ManualHash#"),
            at: at(SRC, "impl std::hash::Hash for ManualHash", 0, 25),
        },
        // Field type refs in derived structs/enums
        Ref {
            symbol: sym("app", "Inner#"),
            at: at(SRC, "pub inner: Inner,", 0, 11),
        },
        Ref {
            symbol: core_option.clone(),
            at: at(SRC, "pub inner: Option<OptInner>,", 0, 11),
        },
        Ref {
            symbol: sym("app", "OptInner#"),
            at: at(SRC, "pub inner: Option<OptInner>,", 0, 18),
        },
        Ref {
            symbol: sym("app", "PartialInner#"),
            at: at(SRC, "pub direct: PartialInner,", 0, 12),
        },
        Ref {
            symbol: ext_wrap,
            at: at(SRC, "pub wrapped: ExtWrap<OptInner>,", 0, 13),
        },
        Ref {
            symbol: sym("app", "OptInner#"),
            at: at(SRC, "pub wrapped: ExtWrap<OptInner>,", 0, 21),
        },
        Ref {
            symbol: sym("app", "NestedLeaf#"),
            at: at(SRC, "pub leaf: NestedLeaf,", 0, 10),
        },
        Ref {
            symbol: sym("app", "NestedMid#"),
            at: at(SRC, "pub mid: NestedMid,", 0, 9),
        },
        Ref {
            symbol: core_option,
            at: at(SRC, "pub name: Option<String>,", 0, 10),
        },
        Ref {
            symbol: alloc_string,
            at: at(SRC, "pub name: Option<String>,", 0, 17),
        },
        Ref {
            symbol: alloc_vec,
            at: at(SRC, "pub nums: Vec<u32>,", 0, 10),
        },
        Ref {
            symbol: sym("app", "OptInner#"),
            at: at(SRC, "Active(OptInner),", 0, 7),
        },
        Ref {
            symbol: sym("app", "ManualClone#"),
            at: at(SRC, "pub field: ManualClone,", 0, 11),
        },
        Ref {
            symbol: sym("app", "ManualOrd#"),
            at: at(SRC, "One(ManualOrd),", 0, 4),
        },
        Ref {
            symbol: sym("app", "ManualHash#"),
            at: at(SRC, "pub field: ManualHash,", 0, 11),
        },
        // Call sites in main()
        Ref {
            symbol: sym("app", "impl#[Outer][Default]default()."),
            at: at(SRC, "Outer::default()", 0, 7),
        },
        Ref {
            symbol: sym("app", "impl#[OptOuter][Default]default()."),
            at: at(SRC, "OptOuter::default()", 0, 10),
        },
        Ref {
            symbol: sym("app", "impl#[PartialOuter][Default]default()."),
            at: at(SRC, "PartialOuter::default()", 0, 14),
        },
        Ref {
            symbol: sym("app", "impl#[NestedOuter][Default]default()."),
            at: at(SRC, "NestedOuter::default()", 0, 13),
        },
        Ref {
            symbol: sym("app", "impl#[ExtOnly][Default]default()."),
            at: at(SRC, "ExtOnly::default()", 0, 9),
        },
        Ref {
            symbol: sym("app", "impl#[Mode][Default]default()."),
            at: at(SRC, "Mode::default()", 0, 6),
        },
        Ref {
            symbol: sym("app", "impl#[Mode][Default]default()."),
            at: at(SRC, "Mode::default()", 1, 6),
        },
        Ref {
            symbol: "rust-analyzer cargo core 1.0.0 future/pending().".into(),
            at: at(SRC, "pending::<()>()", 0, 0),
        },
        Ref {
            symbol: sym("app", "impl#[CloneOuter][Clone]clone()."),
            at: at(SRC, "c.clone()", 0, 2),
        },
        Ref {
            symbol: sym("app", "impl#[OrdOuter][Ord]cmp()."),
            at: at(SRC, "o1.cmp(&o2)", 0, 3),
        },
        Ref {
            symbol: sym("app", "impl#[HashOuter][Hash]hash()."),
            at: at(SRC, "h.hash(&mut std::hash::DefaultHasher::new())", 0, 2),
        },
        Ref {
            symbol: sym("app", "impl#[`GenOuter<T>`][Default]default()."),
            at: at(SRC, "GenOuter::<usize>::default()", 0, 19),
        },
        Ref {
            symbol: sym("app", "impl#[EqOuter][PartialEq]eq()."),
            at: at(SRC, "e1.eq(&e2)", 0, 3),
        },
        Ref {
            symbol: "rust-analyzer cargo std 1.0.0 hash/DefaultHasher#new().".into(),
            at: at(SRC, "DefaultHasher::new()", 0, 15),
        },
        // Intentionally NO ref for `mystery_from(1)` -> counts as `no_symbol`, NOT derived!
    ];
    refs.sort_by_key(|r| r.at);

    let documents = vec![Document {
        path: "crates/app/src/main.rs".into(),
        defs,
        refs,
        locals: Vec::new(),
        local_occ: Vec::new(),
        local_info: HashMap::new(),
    }];

    let ws = Workspace {
        packages: vec![Package {
            name: "app".into(),
            dir: "crates/app".into(),
            description: None,
            targets: vec![Target {
                name: "app".into(),
                kind: vec!["bin".into()],
                src_path: "crates/app/src/main.rs".into(),
                optional_feature: false,
                ..Default::default()
            }],
            deps: Some(Vec::new()),
            dev_deps: Some(Vec::new()),
            ..Default::default()
        }],
    };

    let read = |p: &str| (p == "crates/app/src/main.rs").then(|| SRC.to_string());
    atlas_extract::extract_with_mir(
        &Input {
            index: &Index { documents, symbols },
            workspace: &ws,
            read: &read,
            repo: Repo {
                name: "derive-demo".into(),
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
        },
        &Default::default(),
        &[MirUnit {
            package: "app".into(),
            target_name: "app".into(),
            root_file: "crates/app/src/main.rs".into(),
            text: include_str!("fixtures/derive-1.mir").into(),
        }],
    )
}

#[test]
fn derived_calls_link_concrete_field_impls_and_report_unresolved_reasons() {
    let (atlas, report) = build();

    // Schema validation passes with zero errors.
    let val = atlas_model::validate(&serde_json::to_value(&atlas).expect("json"));
    assert!(val.ok(), "{:?}", val.errors);

    let find_edge = |from: &str, to: &str| {
        atlas
            .base
            .edges
            .iter()
            .find(|e| e.from == from && e.to == to)
    };

    // 1. Positive Default / Clone / Ord / Hash / nested derive / partial derive edges
    for (to, expected_via) in [
        ("app::<Inner as Default>::default", "derive(Default) Outer"),
        (
            "app::<PartialInner as Default>::default",
            "derive(Default) PartialOuter",
        ),
        (
            "app::<NestedLeaf as Default>::default",
            "derive(Default) NestedOuter",
        ),
        (
            "app::<ManualClone as Clone>::clone",
            "derive(Clone) CloneOuter",
        ),
        ("app::<ManualOrd as Ord>::cmp", "derive(Ord) OrdOuter"),
        ("app::<ManualHash as Hash>::hash", "derive(Hash) HashOuter"),
    ] {
        let e = find_edge("app::main", to).unwrap_or_else(|| panic!("missing edge to {to}"));
        assert_eq!(e.kind, EdgeKind::Call);
        assert_eq!(e.conf, Some(Confidence::Inferred));
        assert_eq!(e.via.as_deref(), Some(expected_via));
    }

    // 2. Negative Option<OptInner> and enum #[default] unit variant must NOT link OptInner::default
    assert!(
        find_edge("app::main", "app::<OptInner as Default>::default").is_none(),
        "Option<OptInner>::default() and #[default] unit variant must not link OptInner::default"
    );

    // 3. Command reachability: Inner::default + helper + other linked impls are reached;
    // OptInner::default stays unreached from bin:app (classified under library because Default is std).
    let history = atlas_model::History::new(&atlas);
    let view = atlas_engine::View::new(history.snapshot(0));
    let u = view.unreached();
    let unreached_all: HashSet<&str> = u
        .library
        .iter()
        .chain(&u.under_library)
        .chain(&u.nowhere)
        .copied()
        .collect();
    assert!(!unreached_all.contains("app::<Inner as Default>::default"));
    assert!(!unreached_all.contains("app::inner_default_helper"));
    assert!(!unreached_all.contains("app::<NestedLeaf as Default>::default"));
    assert!(!unreached_all.contains("app::<ManualClone as Clone>::clone"));
    assert!(!unreached_all.contains("app::<ManualOrd as Ord>::cmp"));
    assert!(!unreached_all.contains("app::<ManualHash as Hash>::hash"));
    assert!(unreached_all.contains("app::<OptInner as Default>::default"));

    // 4. Original SCIP diagnosis stays intact and separate from derivedCalls resolution;
    // `mystery_from` stays in `no_symbol` and never enters `no_definition_derived` or `derived_calls`.
    assert_eq!(report.call_sites.no_symbol, 1);
    assert_eq!(report.call_sites.no_definition, 12);
    assert_eq!(report.call_sites.no_definition_derived, 12);

    let dc = &report.derived_calls;
    assert_eq!(dc.total, 12);
    assert_eq!(dc.total, report.call_sites.no_definition_derived);
    assert_eq!(dc.resolved + dc.partial + dc.unresolved, dc.total);
    assert_eq!(dc.resolved, 12);
    assert_eq!(dc.partial, 0);
    assert_eq!(dc.unresolved, 0);
    assert_eq!(dc.linked, 6);
    assert!(dc.unresolved_reasons.is_empty());
    assert!(dc.unresolved_sites.is_empty());

    // Raw vs derived breakdown separates raw SCIP no_definition from post-resolution derived calls.
    let br = &report.unresolved_call_breakdown;
    assert_eq!(br.raw_no_definition, 12);
    assert_eq!(br.raw_no_definition_derived, 12);
    assert_eq!(br.raw_no_definition_other, 0);
    assert_eq!(br.derived_resolved, 12);
    assert_eq!(br.derived_remaining, 0);
    assert_eq!(br.no_symbol, 1);
    assert_eq!(br.no_symbol_inactive_cfg, 0);
    assert_eq!(br.no_symbol_other, 1);
    assert_eq!(br.remaining_after_derived, 1);
    assert!(
        dc.unresolved_sites
            .iter()
            .all(|s| !s.contains("mystery_from")),
        "no_symbol call must not appear in derivedCalls.unresolvedSites: {:?}",
        dc.unresolved_sites
    );

    // 5. Inferred edge count matches base.edges
    let inferred_count = atlas
        .base
        .edges
        .iter()
        .filter(|e| e.conf == Some(Confidence::Inferred))
        .count();
    assert_eq!(report.inferred_edges, inferred_count);
}

#[test]
fn derived_calls_disambiguate_modules_and_follow_compiler_resolved_aliases() {
    let src = r#"mod a {
    pub struct Dup;

    impl Default for Dup {
        fn default() -> Self {
            Dup
        }
    }
}

mod b {
    pub struct Dup;

    impl Default for Dup {
        fn default() -> Self {
            Dup
        }
    }
}

pub type DupAlias = a::Dup;

#[derive(Default)]
pub struct MacroGenerated;

#[derive(Default)]
pub struct UseA {
    pub d: a::Dup,
}

#[derive(Default)]
pub struct UseAlias {
    pub d: DupAlias,
}

#[derive(Default)]
pub struct UseMissing {
    pub m: MacroGenerated,
}

fn main() {
    let _ = UseA::default();
    let _ = UseAlias::default();
    let _ = UseMissing::default();
}
"#;

    let mut symbols = HashMap::new();
    let mut add_sym = |s: Sym, kind: Kind| {
        symbols.insert(
            s,
            Info {
                kind,
                doc: None,
                sig: None,
            },
        );
    };
    let core_default: Sym = "rust-analyzer cargo core 1.0.0 default/Default#".into();
    add_sym(core_default.clone(), Kind::Trait);
    for s in [
        "a/Dup#",
        "b/Dup#",
        "DupAlias#",
        "MacroGenerated#",
        "UseA#",
        "UseAlias#",
        "UseMissing#",
    ] {
        add_sym(sym("app", s), Kind::Type);
    }
    add_sym(
        sym("app", "a/impl#[Dup][Default]default()."),
        Kind::StaticMethod,
    );
    add_sym(
        sym("app", "b/impl#[Dup][Default]default()."),
        Kind::StaticMethod,
    );
    add_sym(sym("app", "main()."), Kind::Function);
    for ty in ["UseA", "UseAlias", "UseMissing"] {
        add_sym(
            sym("app", &format!("impl#[{ty}][Default]default().")),
            Kind::StaticMethod,
        );
    }

    let dup_a_at = at(src, "pub struct Dup;", 0, 11);
    let dup_b_at = at(src, "pub struct Dup;", 1, 11);
    let alias_at = at(src, "pub type DupAlias", 0, 9);
    let fn_a_start = at(src, "fn default() -> Self {", 0, 0);
    let fn_b_start = at(src, "fn default() -> Self {", 1, 0);

    let mut defs = vec![
        Def {
            symbol: sym("app", "a/Dup#"),
            at: dup_a_at,
            range: Range {
                start: Pos {
                    line: dup_a_at.line,
                    col: 0,
                },
                end: Pos {
                    line: dup_a_at.line,
                    col: 19,
                },
            },
        },
        Def {
            symbol: sym("app", "a/impl#[Dup][Default]default()."),
            at: Pos {
                line: fn_a_start.line,
                col: fn_a_start.col + 3,
            },
            range: Range {
                start: Pos {
                    line: fn_a_start.line,
                    col: 0,
                },
                end: Pos {
                    line: fn_a_start.line + 2,
                    col: 9,
                },
            },
        },
        Def {
            symbol: sym("app", "b/Dup#"),
            at: dup_b_at,
            range: Range {
                start: Pos {
                    line: dup_b_at.line,
                    col: 0,
                },
                end: Pos {
                    line: dup_b_at.line,
                    col: 19,
                },
            },
        },
        Def {
            symbol: sym("app", "b/impl#[Dup][Default]default()."),
            at: Pos {
                line: fn_b_start.line,
                col: fn_b_start.col + 3,
            },
            range: Range {
                start: Pos {
                    line: fn_b_start.line,
                    col: 0,
                },
                end: Pos {
                    line: fn_b_start.line + 2,
                    col: 9,
                },
            },
        },
        Def {
            symbol: sym("app", "DupAlias#"),
            at: alias_at,
            range: Range {
                start: Pos {
                    line: alias_at.line,
                    col: 0,
                },
                end: Pos {
                    line: alias_at.line,
                    col: 27,
                },
            },
        },
        type_def(
            src,
            "app",
            "MacroGenerated",
            "pub struct MacroGenerated;",
            "pub struct MacroGenerated;",
        ),
        type_def(
            src,
            "app",
            "UseA",
            "#[derive(Default)]\npub struct UseA",
            "    pub d: a::Dup,\n}",
        ),
        type_def(
            src,
            "app",
            "UseAlias",
            "#[derive(Default)]\npub struct UseAlias",
            "    pub d: DupAlias,\n}",
        ),
        type_def(
            src,
            "app",
            "UseMissing",
            "#[derive(Default)]\npub struct UseMissing",
            "    pub m: MacroGenerated,\n}",
        ),
        fn_def(src, "app", "main().", "fn main() {", 3),
    ];
    defs.sort_by_key(|d| (d.range.start, d.at));

    let mut refs = vec![
        Ref {
            symbol: core_default.clone(),
            at: at(src, "impl Default for Dup", 0, 5),
        },
        Ref {
            symbol: sym("app", "a/Dup#"),
            at: at(src, "impl Default for Dup", 0, 17),
        },
        Ref {
            symbol: core_default,
            at: at(src, "impl Default for Dup", 1, 5),
        },
        Ref {
            symbol: sym("app", "b/Dup#"),
            at: at(src, "impl Default for Dup", 1, 17),
        },
        Ref {
            symbol: sym("app", "a/Dup#"),
            at: at(src, "pub d: a::Dup,", 0, 10),
        },
        Ref {
            symbol: sym("app", "DupAlias#"),
            at: at(src, "pub d: DupAlias,", 0, 7),
        },
        Ref {
            symbol: sym("app", "MacroGenerated#"),
            at: at(src, "pub m: MacroGenerated,", 0, 7),
        },
        Ref {
            symbol: sym("app", "impl#[UseA][Default]default()."),
            at: at(src, "UseA::default()", 0, 6),
        },
        Ref {
            symbol: sym("app", "impl#[UseAlias][Default]default()."),
            at: at(src, "UseAlias::default()", 0, 10),
        },
        Ref {
            symbol: sym("app", "impl#[UseMissing][Default]default()."),
            at: at(src, "UseMissing::default()", 0, 12),
        },
    ];
    refs.sort_by_key(|r| r.at);

    let ws = Workspace {
        packages: vec![Package {
            name: "app".into(),
            dir: "crates/app".into(),
            description: None,
            targets: vec![Target {
                name: "app".into(),
                kind: vec!["bin".into()],
                src_path: "crates/app/src/main.rs".into(),
                optional_feature: false,
                ..Default::default()
            }],
            deps: Some(Vec::new()),
            dev_deps: Some(Vec::new()),
            ..Default::default()
        }],
    };
    let read = |p: &str| (p == "crates/app/src/main.rs").then(|| src.to_string());
    let (atlas, report) = atlas_extract::extract_with_mir(
        &Input {
            index: &Index {
                documents: vec![Document {
                    path: "crates/app/src/main.rs".into(),
                    defs,
                    refs,
                    locals: Vec::new(),
                    local_occ: Vec::new(),
                    local_info: HashMap::new(),
                }],
                symbols,
            },
            workspace: &ws,
            read: &read,
            repo: Repo {
                name: "derive-mod-demo".into(),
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
        },
        &Default::default(),
        &[MirUnit {
            package: "app".into(),
            target_name: "app".into(),
            root_file: "crates/app/src/main.rs".into(),
            text: include_str!("fixtures/derive-2.mir").into(),
        }],
    );

    assert!(
        atlas
            .base
            .edges
            .iter()
            .any(|e| e.from == "app::main" && e.to == "app::a::<Dup as Default>::default")
    );
    assert!(
        !atlas
            .base
            .edges
            .iter()
            .any(|e| e.to == "app::b::<Dup as Default>::default")
    );
    assert_eq!(report.derived_calls.total, 3);
    assert_eq!(report.derived_calls.resolved, 3);
    assert_eq!(report.derived_calls.partial, 0);
    assert_eq!(report.derived_calls.unresolved, 0);
    assert!(report.derived_calls.unresolved_reasons.is_empty());
}

#[test]
fn derive_wrapper_semantics_type_identity_and_raw_vs_derived_breakdown() {
    let src = r#"use std::sync::Arc;

pub struct Inner;

impl Clone for Inner {
    fn clone(&self) -> Self {
        Inner
    }
}

impl Default for Inner {
    fn default() -> Self {
        Inner
    }
}

pub mod shadow {
    pub struct Option<T>(pub T);
    pub struct Box<T>(pub T);
    impl Clone for Option<super::Inner> {
        fn clone(&self) -> Self { Self(super::Inner) }
    }
    impl Default for Box<super::Inner> {
        fn default() -> Self { Self(super::Inner) }
    }
}

#[derive(Clone)]
pub struct OptClone {
    pub value: Option<Inner>,
}

#[derive(Clone)]
pub struct ArcClone {
    pub value: Arc<Inner>,
}

#[derive(Default)]
pub struct BoxDefault {
    pub value: Box<Inner>,
}

#[derive(Default)]
pub struct EmptyDefault {
    pub opt: Option<Inner>,
    pub list: Vec<Inner>,
}

#[derive(Clone)]
pub struct ShadowOptClone {
    pub value: shadow::Option<Inner>,
}

#[derive(Default)]
pub struct ShadowBoxDefault {
    pub value: shadow::Box<Inner>,
}

fn clone_option(v: &OptClone) {
    let _ = v.clone();
}

fn clone_arc(v: &ArcClone) {
    let _ = v.clone();
}

fn default_box() {
    let _ = BoxDefault::default();
}

fn default_empty() {
    let _ = EmptyDefault::default();
}

fn clone_shadow_option(v: &ShadowOptClone) {
    let _ = v.clone();
}

fn default_shadow_box() {
    let _ = ShadowBoxDefault::default();
}

fn main() {
    clone_option(&OptClone { value: Some(Inner) });
    clone_arc(&ArcClone { value: Arc::new(Inner) });
    default_box();
    default_empty();
    clone_shadow_option(&ShadowOptClone { value: shadow::Option(Inner) });
    default_shadow_box();
    #[cfg(not(windows))]
    {
        inactive_platform_call();
    }
    #[cfg(any())]
    { definitely_inactive(); }
    #[cfg(all())]
    { definitely_active(); }
    mystery_call();
}
fn definitely_active() {}
fn mystery_call() {}
"#;

    let mut symbols = HashMap::new();
    let mut add_sym = |s: Sym, kind: Kind| {
        symbols.insert(
            s,
            Info {
                kind,
                doc: None,
                sig: None,
            },
        );
    };

    let core_option: Sym = "rust-analyzer cargo core 1.0.0 option/Option#".into();
    let alloc_box: Sym = "rust-analyzer cargo alloc 1.0.0 boxed/Box#".into();
    let alloc_vec: Sym = "rust-analyzer cargo alloc 1.0.0 vec/Vec#".into();
    let alloc_arc: Sym = "rust-analyzer cargo alloc 1.0.0 sync/Arc#".into();
    let core_clone: Sym = "rust-analyzer cargo core 1.0.0 clone/Clone#".into();
    let core_default: Sym = "rust-analyzer cargo core 1.0.0 default/Default#".into();
    for s in [
        &core_option,
        &alloc_box,
        &alloc_vec,
        &alloc_arc,
        &core_clone,
        &core_default,
    ] {
        add_sym(s.clone(), Kind::Type);
    }

    for desc in [
        "Inner#",
        "shadow/Option#",
        "shadow/Box#",
        "OptClone#",
        "ArcClone#",
        "BoxDefault#",
        "EmptyDefault#",
        "ShadowOptClone#",
        "ShadowBoxDefault#",
    ] {
        add_sym(sym("app", desc), Kind::Type);
    }
    for (desc, kind) in [
        ("impl#[Inner][Clone]clone().", Kind::Method),
        ("impl#[Inner][Default]default().", Kind::StaticMethod),
        ("clone_option().", Kind::Function),
        ("clone_arc().", Kind::Function),
        ("default_box().", Kind::Function),
        ("default_empty().", Kind::Function),
        ("clone_shadow_option().", Kind::Function),
        ("default_shadow_box().", Kind::Function),
        ("main().", Kind::Function),
        // Derived impls (no definitions in SCIP!)
        ("impl#[OptClone][Clone]clone().", Kind::Method),
        ("impl#[ArcClone][Clone]clone().", Kind::Method),
        ("impl#[BoxDefault][Default]default().", Kind::StaticMethod),
        ("impl#[EmptyDefault][Default]default().", Kind::StaticMethod),
        ("impl#[ShadowOptClone][Clone]clone().", Kind::Method),
        (
            "impl#[ShadowBoxDefault][Default]default().",
            Kind::StaticMethod,
        ),
    ] {
        add_sym(sym("app", desc), kind);
    }

    let mut defs = vec![
        type_def(
            src,
            "app",
            "Inner",
            "pub struct Inner;",
            "pub struct Inner;",
        ),
        fn_def(
            src,
            "app",
            "impl#[Inner][Clone]clone().",
            "fn clone(&self) -> Self {",
            3,
        ),
        fn_def(
            src,
            "app",
            "impl#[Inner][Default]default().",
            "fn default() -> Self {",
            3,
        ),
        Def {
            symbol: sym("app", "shadow/Option#"),
            at: at(src, "pub struct Option<T>", 0, 11),
            range: Range {
                start: at(src, "pub struct Option<T>", 0, 0),
                end: at(src, "pub struct Option<T>(pub T);", 0, 28),
            },
        },
        Def {
            symbol: sym("app", "shadow/Box#"),
            at: at(src, "pub struct Box<T>", 0, 11),
            range: Range {
                start: at(src, "pub struct Box<T>", 0, 0),
                end: at(src, "pub struct Box<T>(pub T);", 0, 25),
            },
        },
        type_def(
            src,
            "app",
            "OptClone",
            "#[derive(Clone)]\npub struct OptClone",
            "Option<Inner>,\n}",
        ),
        type_def(
            src,
            "app",
            "ArcClone",
            "#[derive(Clone)]\npub struct ArcClone",
            "Arc<Inner>,\n}",
        ),
        type_def(
            src,
            "app",
            "BoxDefault",
            "#[derive(Default)]\npub struct BoxDefault",
            "Box<Inner>,\n}",
        ),
        type_def(
            src,
            "app",
            "EmptyDefault",
            "#[derive(Default)]\npub struct EmptyDefault",
            "Vec<Inner>,\n}",
        ),
        type_def(
            src,
            "app",
            "ShadowOptClone",
            "#[derive(Clone)]\npub struct ShadowOptClone",
            "shadow::Option<Inner>,\n}",
        ),
        type_def(
            src,
            "app",
            "ShadowBoxDefault",
            "#[derive(Default)]\npub struct ShadowBoxDefault",
            "shadow::Box<Inner>,\n}",
        ),
        fn_def(src, "app", "clone_option().", "fn clone_option(", 3),
        fn_def(src, "app", "clone_arc().", "fn clone_arc(", 3),
        fn_def(src, "app", "default_box().", "fn default_box(", 3),
        fn_def(src, "app", "default_empty().", "fn default_empty(", 3),
        fn_def(
            src,
            "app",
            "clone_shadow_option().",
            "fn clone_shadow_option(",
            3,
        ),
        fn_def(
            src,
            "app",
            "default_shadow_box().",
            "fn default_shadow_box(",
            3,
        ),
        {
            let p = at(src, "fn main() {", 0, 0);
            let end_line = at(src, "fn definitely_active", 0, 0).line - 1;
            Def {
                symbol: sym("app", "main()."),
                at: Pos {
                    line: p.line,
                    col: p.col + 3,
                },
                range: Range {
                    start: Pos {
                        line: p.line,
                        col: 0,
                    },
                    end: Pos {
                        line: end_line,
                        col: 1,
                    },
                },
            }
        },
    ];
    defs.sort_by_key(|d| (d.range.start, d.at));

    let mut refs = vec![
        // Impl headers
        Ref {
            symbol: core_clone,
            at: at(src, "impl Clone for Inner", 0, 5),
        },
        Ref {
            symbol: sym("app", "Inner#"),
            at: at(src, "impl Clone for Inner", 0, 15),
        },
        Ref {
            symbol: core_default,
            at: at(src, "impl Default for Inner", 0, 5),
        },
        Ref {
            symbol: sym("app", "Inner#"),
            at: at(src, "impl Default for Inner", 0, 17),
        },
        // Field type refs (distinguishing core/alloc std symbols from workspace shadow::Option / shadow::Box!)
        Ref {
            symbol: core_option.clone(),
            at: at(src, "pub value: Option<Inner>,", 0, 11),
        },
        Ref {
            symbol: sym("app", "Inner#"),
            at: at(src, "pub value: Option<Inner>,", 0, 18),
        },
        Ref {
            symbol: alloc_arc,
            at: at(src, "pub value: Arc<Inner>,", 0, 11),
        },
        Ref {
            symbol: sym("app", "Inner#"),
            at: at(src, "pub value: Arc<Inner>,", 0, 15),
        },
        Ref {
            symbol: alloc_box,
            at: at(src, "pub value: Box<Inner>,", 0, 11),
        },
        Ref {
            symbol: sym("app", "Inner#"),
            at: at(src, "pub value: Box<Inner>,", 0, 15),
        },
        Ref {
            symbol: core_option,
            at: at(src, "pub opt: Option<Inner>,", 0, 9),
        },
        Ref {
            symbol: sym("app", "Inner#"),
            at: at(src, "pub opt: Option<Inner>,", 0, 16),
        },
        Ref {
            symbol: alloc_vec,
            at: at(src, "pub list: Vec<Inner>,", 0, 10),
        },
        Ref {
            symbol: sym("app", "Inner#"),
            at: at(src, "pub list: Vec<Inner>,", 0, 14),
        },
        Ref {
            symbol: sym("app", "shadow/Option#"),
            at: at(src, "shadow::Option<Inner>,", 0, 8),
        },
        Ref {
            symbol: sym("app", "Inner#"),
            at: at(src, "shadow::Option<Inner>,", 0, 15),
        },
        Ref {
            symbol: sym("app", "shadow/Box#"),
            at: at(src, "shadow::Box<Inner>,", 0, 8),
        },
        Ref {
            symbol: sym("app", "Inner#"),
            at: at(src, "shadow::Box<Inner>,", 0, 12),
        },
        // Derived calls
        Ref {
            symbol: sym("app", "impl#[OptClone][Clone]clone()."),
            at: at(src, "v.clone();", 0, 2),
        },
        Ref {
            symbol: sym("app", "impl#[ArcClone][Clone]clone()."),
            at: at(src, "v.clone();", 1, 2),
        },
        Ref {
            symbol: sym("app", "impl#[BoxDefault][Default]default()."),
            at: at(src, "BoxDefault::default()", 0, 12),
        },
        Ref {
            symbol: sym("app", "impl#[EmptyDefault][Default]default()."),
            at: at(src, "EmptyDefault::default()", 0, 14),
        },
        Ref {
            symbol: sym("app", "impl#[ShadowOptClone][Clone]clone()."),
            at: at(src, "v.clone();", 2, 2),
        },
        Ref {
            symbol: sym("app", "impl#[ShadowBoxDefault][Default]default()."),
            at: at(src, "ShadowBoxDefault::default()", 0, 18),
        },
        // Calls from main
        Ref {
            symbol: sym("app", "clone_option()."),
            at: at(src, "clone_option(&", 0, 0),
        },
        Ref {
            symbol: sym("app", "clone_arc()."),
            at: at(src, "clone_arc(&", 0, 0),
        },
        Ref {
            symbol: sym("app", "default_box()."),
            at: at(src, "default_box();", 0, 0),
        },
        Ref {
            symbol: sym("app", "default_empty()."),
            at: at(src, "default_empty();", 0, 0),
        },
        Ref {
            symbol: sym("app", "clone_shadow_option()."),
            at: at(src, "clone_shadow_option(&", 0, 0),
        },
        Ref {
            symbol: sym("app", "default_shadow_box()."),
            at: at(src, "default_shadow_box();", 0, 0),
        },
        // External Arc::new and constructor refs in main so they do not count as no_symbol
        Ref {
            symbol: "rust-analyzer cargo core 1.0.0 option/Option#Some#".into(),
            at: at(src, "Some(Inner)", 0, 0),
        },
        Ref {
            symbol: sym("app", "shadow/Option#"),
            at: at(src, "shadow::Option(Inner)", 0, 8),
        },
        Ref {
            symbol: "rust-analyzer cargo alloc 1.0.0 sync/impl#[`Arc<T>`]new().".into(),
            at: at(src, "Arc::new(", 0, 5),
        },
        // Intentionally NO symbol for `inactive_platform_call()` (inside `#[cfg(not(windows))]`)
        // and NO symbol for `mystery_call()` (un-gated).
    ];
    refs.sort_by_key(|r| r.at);

    let ws = Workspace {
        packages: vec![Package {
            name: "app".into(),
            dir: "crates/app".into(),
            description: None,
            targets: vec![Target {
                name: "app".into(),
                kind: vec!["bin".into()],
                src_path: "crates/app/src/main.rs".into(),
                optional_feature: false,
                ..Default::default()
            }],
            deps: Some(Vec::new()),
            dev_deps: Some(Vec::new()),
            ..Default::default()
        }],
    };
    let read = |p: &str| (p == "crates/app/src/main.rs").then(|| src.to_string());
    let (atlas, report) = atlas_extract::extract_with_mir(
        &Input {
            index: &Index {
                documents: vec![Document {
                    path: "crates/app/src/main.rs".into(),
                    defs,
                    refs,
                    locals: Vec::new(),
                    local_occ: Vec::new(),
                    local_info: HashMap::new(),
                }],
                symbols,
            },
            workspace: &ws,
            read: &read,
            repo: Repo {
                name: "wrapper-demo".into(),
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
        },
        &Default::default(),
        &[MirUnit {
            package: "app".into(),
            target_name: "app".into(),
            root_file: "crates/app/src/main.rs".into(),
            text: include_str!("fixtures/derive-3.mir").into(),
        }],
    );

    let has_edge = |from: &str, to: &str| {
        atlas
            .base
            .edges
            .iter()
            .any(|e| e.from == from && e.to == to)
    };

    // Positive delegating std wrappers recover exact inner manual impl edges.
    assert!(has_edge(
        "app::clone_option",
        "app::<Inner as Clone>::clone"
    ));
    assert!(has_edge(
        "app::default_box",
        "app::<Inner as Default>::default"
    ));

    // Negative non-delegating std wrappers (Arc::clone, Option/Vec::default) emit NO inner edge.
    assert!(!has_edge("app::clone_arc", "app::<Inner as Clone>::clone"));
    assert!(!has_edge(
        "app::default_empty",
        "app::<Inner as Default>::default"
    ));

    // Type-identity controls: workspace `shadow::Option` and `shadow::Box` are NOT treated as
    // standard library wrappers and emit no inner edge.
    assert!(!has_edge(
        "app::clone_shadow_option",
        "app::<Inner as Clone>::clone"
    ));
    assert!(!has_edge(
        "app::default_shadow_box",
        "app::<Inner as Default>::default"
    ));

    let dc = &report.derived_calls;
    assert_eq!(dc.total, 6);
    assert_eq!(dc.resolved, 6);
    assert_eq!(dc.partial, 0);
    assert_eq!(dc.unresolved, 0);
    assert_eq!(dc.linked, 2); // OptClone, BoxDefault
    assert!(dc.unresolved_reasons.is_empty());

    // Raw SCIP vs post-resolution breakdown separates derived resolution and inactive cfg.
    let br = &report.unresolved_call_breakdown;
    assert_eq!(report.unresolved_calls, 10); // raw: 6 no_definition + 4 no_symbol
    assert_eq!(br.raw_no_definition, 6);
    assert_eq!(br.raw_no_definition_derived, 6);
    assert_eq!(br.raw_no_definition_other, 0);
    assert_eq!(br.derived_resolved, 6);
    assert_eq!(br.derived_remaining, 0);
    assert_eq!(br.no_symbol, 4);
    assert_eq!(br.no_symbol_inactive_cfg, 1);
    assert_eq!(br.no_symbol_unknown_cfg, 1);
    assert_eq!(br.no_symbol_other, 2);
    assert_eq!(br.remaining_after_derived, 4);
}
