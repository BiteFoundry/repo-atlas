//! fixtures/extract-generic: dyn edges follow the type arguments the program gives, and `?`
//! reaches a workspace `From` impl (BUILD-GUIDE 2.1).
use pretty_assertions::assert_eq;

mod generic_input;

fn edges() -> Vec<String> {
    let (index, ws) = generic_input::load();
    let (atlas, _) = generic_input::build(&index, &ws);
    let name = |id: &str| id.trim_start_matches("gen_demo::").replace("shapes::", "");
    atlas
        .base
        .edges
        .iter()
        .map(|e| {
            let conf = if e.conf.is_some() { "?" } else { "" };
            format!(
                "{} -> {} {}{conf}",
                name(&e.from),
                name(&e.to),
                e.kind.as_str()
            )
        })
        .collect()
}

fn from(edges: &[String], f: &str) -> Vec<String> {
    let p = format!("{f} -> ");
    let mut v: Vec<String> = edges
        .iter()
        .filter(|e| e.starts_with(&p))
        .cloned()
        .collect();
    v.sort();
    v
}

#[test]
fn a_generic_call_reaches_the_types_its_callers_give() {
    let e = edges();
    // `S` is Square from main and Circle through `twice(&impl Shape)`
    assert_eq!(
        from(&e, "total"),
        [
            "total -> <Circle as Shape>::area dyn?",
            "total -> <Square as Shape>::area dyn?",
        ]
    );
    // the field's type comes from `Holder<Square>`
    assert_eq!(
        from(&e, "Holder<T>::run"),
        ["Holder<T>::run -> <Square as Shape>::area dyn?"]
    );
}

#[test]
fn a_trait_object_and_an_unknown_type_argument_keep_every_impl() {
    let e = edges();
    assert_eq!(from(&e, "dynamic").len(), 4, "{:?}", from(&e, "dynamic"));
    // nothing tells what `T` of `impl Shape for &T` is: every impl but itself
    assert_eq!(
        from(&e, "<&T as Shape>::area"),
        [
            "<&T as Shape>::area -> <Circle as Shape>::area dyn?",
            "<&T as Shape>::area -> <Square as Shape>::area dyn?",
            "<&T as Shape>::area -> <Unused as Shape>::area dyn?",
        ]
    );
}

#[test]
fn defaulted_trait_method_reaches_default_by_call_and_overrides_by_dyn() {
    let e = edges();
    // `&dyn Shape`: default impl (`call`) plus both overrides (`dyn?`); `Unused` has no override
    assert_eq!(
        from(&e, "dynamic_label"),
        [
            "dynamic_label -> <Circle as Shape>::label dyn?",
            "dynamic_label -> <Square as Shape>::label dyn?",
            "dynamic_label -> Shape::label call",
        ]
    );
    // Square is the only receiver and overrides both defaulted methods.
    assert_eq!(
        from(&e, "generic_label"),
        ["generic_label -> <Square as Shape>::label dyn?"]
    );
    // generic `S` is only `Unused` (no override): only the default impl (`call`), no `dyn` edges
    assert_eq!(
        from(&e, "default_only_label"),
        ["default_only_label -> Shape::label call"]
    );
    // defaulted associated function (no `self`): narrowed to Square's override
    assert_eq!(
        from(&e, "scaled"),
        ["scaled -> <Square as Scale>::factor dyn?"]
    );
    // inside `Shape::summary` (default impl), `self.label()` excludes `Square` (which overrides
    // `summary`) and keeps `Circle` (which only overrides `label`)
    assert_eq!(
        from(&e, "Shape::summary"),
        [
            "Shape::summary -> <Circle as Shape>::label dyn?",
            "Shape::summary -> Shape::label call",
        ]
    );
    // when the receiver is not `self` (`other.label()`), even an impl overriding `peer_label`
    // stays reachable as `other`
    assert_eq!(
        from(&e, "Shape::peer_label"),
        [
            "Shape::peer_label -> <Circle as Shape>::label dyn?",
            "Shape::peer_label -> <Square as Shape>::label dyn?",
            "Shape::peer_label -> Shape::label call",
        ]
    );
}

#[test]
fn report_counts_inferred_edges_in_the_exported_snapshot() {
    let (index, ws) = generic_input::load();
    let (atlas, report) = generic_input::build(&index, &ws);
    let data = serde_json::to_value(&atlas).expect("atlas JSON");
    let edges = data["base"]["edges"].as_array().expect("base.edges");
    let inferred = edges.iter().filter(|e| e["conf"] == "inferred").count();
    assert_eq!(inferred, report.inferred_edges);
    assert!(
        edges
            .iter()
            .any(|e| e["kind"] == "call" && e["conf"] == "inferred")
    );
}

#[test]
fn question_mark_reaches_the_from_impl_of_the_two_error_types() {
    let e = edges();
    assert_eq!(
        from(&e, "load"),
        [
            "load -> <AppError as From<ParseError>>::from call?",
            "load -> parse call",
        ]
    );
    // the `?` is in a closure that returns Result<_, ParseError>: no conversion
    assert_eq!(from(&e, "load_later"), ["load_later -> parse call"]);
}

#[test]
fn mir_conversions_reach_only_concrete_workspace_implementations() {
    use atlas_common::config::Config;
    use atlas_extract::conditions::BuildEnv;
    use atlas_extract::implicit_drop::MirUnit;
    use atlas_extract::index::{Def, Document, Index, Info, Kind, Pos, Range, Ref, Sym};
    use atlas_extract::{Input, try_extract_with_mir};
    use atlas_model::schema::{BaseCommit, Confidence, EdgeKind, Repo};

    let src = r#"pub struct Src;
pub struct Dst;
pub struct L;
type Alias<T> = Result<T, Src>;
impl From<Src> for Dst {
    fn from(_: Src) -> Self { Dst }
}
impl From<std::io::Error> for Dst {
    fn from(_: std::io::Error) -> Self { Dst }
}
impl std::fmt::Display for L {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "L") }
}
fn fallible() -> Alias<()> { Err(Src) }
pub fn alias() -> Result<(), Dst> { fallible()?; Ok(()) }
pub fn external() -> Result<(), Dst> { std::fs::read("x")?; Ok(()) }
pub fn convert(s: Src) -> Dst { s.into() }
pub fn render(l: L) -> String { l.to_string() }
pub fn identity(s: Src) -> Src { s.into() }
pub fn same_error() -> Alias<()> { fallible()?; Ok(()) }
pub fn optional() -> Option<i32> { Some(1)?; None }
pub fn std_only() { let _: String = "x".into(); let _ = 1i32.to_string(); let _ = String::to_string(&String::new()); }
pub fn generic<L: std::fmt::Display>(l: L) -> String { l.to_string() }
pub struct Arr<const N: usize>;
impl<const N: usize> From<Arr<N>> for Dst {
    fn from(_: Arr<N>) -> Self { Dst }
}
pub fn generic_const<const N: usize>(s: Arr<N>) -> Dst { s.into() }
"#;
    let lines: Vec<_> = src.lines().collect();
    let at = |line: usize, name: &str| Pos {
        line: line as u32,
        col: lines[line].find(name).expect(name) as u32,
    };
    let sym = |name: &str| Sym::from(format!("rust-analyzer cargo demo 0.1.0 {name}"));
    let mut index = Index::default();
    let mut defs = Vec::new();
    for (line, needle, symbol, kind) in [
        (0, "Src", "Src#", Kind::Type),
        (1, "Dst", "Dst#", Kind::Type),
        (2, "L", "L#", Kind::Type),
        (5, "from", "impl#[Dst][`From<Src>`]from().", Kind::Function),
        (
            8,
            "from",
            "impl#[Dst][`From<Error>`]from().",
            Kind::Function,
        ),
        (11, "fmt", "impl#[L][Display]fmt().", Kind::Function),
        (13, "fallible", "fallible().", Kind::Function),
        (14, "alias", "alias().", Kind::Function),
        (15, "external", "external().", Kind::Function),
        (16, "convert", "convert().", Kind::Function),
        (17, "render", "render().", Kind::Function),
        (18, "identity", "identity().", Kind::Function),
        (19, "same_error", "same_error().", Kind::Function),
        (20, "optional", "optional().", Kind::Function),
        (21, "std_only", "std_only().", Kind::Function),
        (22, "generic", "generic().", Kind::Function),
        (
            25,
            "from",
            "impl#[Dst][`From<Arr<N>>`]from().",
            Kind::Function,
        ),
        (27, "generic_const", "generic_const().", Kind::Function),
    ] {
        let symbol = sym(symbol);
        index.symbols.insert(
            symbol.clone(),
            Info {
                kind,
                doc: None,
                sig: None,
            },
        );
        defs.push(Def {
            symbol,
            at: at(line, needle),
            range: Range {
                start: at(line, ""),
                end: Pos {
                    line: line as u32,
                    col: lines[line].len() as u32,
                },
            },
        });
    }
    let core_from = "rust-analyzer cargo core std convert/From#";
    let core_display = "rust-analyzer cargo core std fmt/Display#";
    let into = "rust-analyzer cargo core std convert/impl#[T][`Into<U>`]into().";
    let to_string = "rust-analyzer cargo alloc std string/impl#[T][ToString]to_string().";
    index.documents.push(Document {
        path: "src/lib.rs".into(),
        defs,
        refs: [
            (4, "From", core_from),
            (7, "From", core_from),
            (10, "Display", core_display),
            (16, "into", into),
            (17, "to_string", to_string),
            (18, "into", into),
            (21, "into", into),
            (21, "to_string", to_string),
            (22, "to_string", to_string),
            (24, "From", core_from),
            (27, "into", into),
        ]
        .into_iter()
        .map(|(line, name, symbol)| Ref {
            at: at(line, name),
            symbol: Sym::from(symbol),
        })
        .collect(),
        locals: Vec::new(),
        local_occ: Vec::new(),
        local_info: Default::default(),
    });
    let config = Config::default();
    let workspace = serde_json::from_str(r#"{"packages":[{"name":"demo","dir":"","targets":[{"name":"demo","kind":["lib"],"src_path":"src/lib.rs"}]}]}"#).expect("workspace");
    let input = Input {
        index: &index,
        workspace: &workspace,
        read: &|p| (p == "src/lib.rs").then(|| src.to_string()),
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
        config: &config,
    };
    let mut mir = String::new();
    for (header, ret, callee) in [
        ("<impl at src/lib.rs:5:1: 5:23>::from(_1: Src)", "Dst", ""),
        (
            "<impl at src/lib.rs:8:1: 8:33>::from(_1: std::io::Error)",
            "Dst",
            "",
        ),
        (
            "<impl at src/lib.rs:11:1: 11:28>::fmt(_1: &L, _2: &mut Formatter<'_>)",
            "Result<(), std::fmt::Error>",
            "",
        ),
        (
            "alias()",
            "Result<(), Dst>",
            "<Result<(), Dst> as FromResidual<Result<Infallible, Src>>>::from_residual",
        ),
        (
            "external()",
            "Result<(), Dst>",
            "<Result<(), Dst> as FromResidual<Result<Infallible, std::io::Error>>>::from_residual",
        ),
        ("convert(_1: Src)", "Dst", "<Src as Into<Dst>>::into"),
        ("render(_1: L)", "String", "<L as ToString>::to_string"),
        ("identity(_1: Src)", "Src", "<Src as Into<Src>>::into"),
        (
            "same_error()",
            "Result<(), Src>",
            "<Result<(), Src> as FromResidual<Result<Infallible, Src>>>::from_residual",
        ),
        (
            "optional()",
            "Option<i32>",
            "<Option<i32> as FromResidual<Option<Infallible>>>::from_residual",
        ),
        (
            "std_only()",
            "()",
            "<&str as Into<String>>::into;<i32 as ToString>::to_string;<String as ToString>::to_string",
        ),
        ("generic(_1: L)", "String", "<L as ToString>::to_string"),
        (
            "<impl at src/lib.rs:25:1: 25:41>::from(_1: Arr<N>)",
            "Dst",
            "",
        ),
        (
            "generic_const(_1: Arr<N>)",
            "Dst",
            "<Arr<N> as Into<Dst>>::into",
        ),
    ] {
        use std::fmt::Write as _;
        // rustc can qualify the return local even though the signature shortens its name.
        let local = if header.starts_with("<impl") && ret == "Dst" {
            "demo::Dst"
        } else {
            ret
        };
        writeln!(mir, "fn {header} -> {ret} {{\n    let mut _0: {local};").unwrap();
        for (bb, call) in callee.split(';').filter(|s| !s.is_empty()).enumerate() {
            writeln!(mir, "    bb{bb}: {{\n        _0 = {call}(move _1) -> [return: bb9, unwind continue];\n    }}").unwrap();
        }
        mir.push_str("    bb9: {\n        return;\n    }\n}\n");
    }
    let (atlas, _) = try_extract_with_mir(
        &input,
        &BuildEnv::direct(&config),
        &[MirUnit {
            package: "demo".into(),
            target_name: "demo".into(),
            root_file: "src/lib.rs".into(),
            text: mir,
        }],
    )
    .expect("atlas");
    let mut observed: Vec<_> = atlas
        .base
        .edges
        .iter()
        .map(|e| {
            assert_eq!(e.kind, EdgeKind::Call);
            assert_eq!(e.conf, Some(Confidence::Inferred));
            (e.from.as_str(), e.to.as_str(), e.via.as_deref())
        })
        .collect();
    observed.sort_unstable();
    assert_eq!(
        observed,
        [
            ("demo::alias", "demo::<Dst as From<Src>>::from", None),
            (
                "demo::convert",
                "demo::<Dst as From<Src>>::from",
                Some("into(From) Dst")
            ),
            ("demo::external", "demo::<Dst as From<Error>>::from", None),
            (
                "demo::render",
                "demo::<L as Display>::fmt",
                Some("to_string(Display) L")
            ),
        ]
    );
}

#[test]
fn a_method_of_a_trait_from_outside_the_workspace_names_the_trait() {
    let (index, ws) = generic_input::load();
    let (atlas, report) = generic_input::build(&index, &ws);
    let marked: Vec<(String, &str)> = atlas
        .base
        .functions
        .iter()
        .filter_map(|f| Some((f.id.replace("gen_demo::", ""), f.lib_trait.as_deref()?)))
        .collect();
    // `impl From<ParseError> for AppError`, `Iterator` and `fmt::Write` are std's traits; the
    // `Shape` impls are the workspace's
    assert_eq!(
        marked,
        [
            (
                "<AppError as From<ParseError>>::from".to_string(),
                "core::convert::From"
            ),
            (
                "walk::<Countdown as Iterator>::next".to_string(),
                "core::iter::traits::iterator::Iterator"
            ),
            (
                "walk::<Upper as Write>::write_str".to_string(),
                "core::fmt::Write"
            ),
        ]
    );
    assert_eq!(report.lib_trait_functions, 3);
    // `load` reaches `from` through `?`, the std callers reach `next` and `write_str`: none of
    // them is among the unreached
    assert_eq!(report.unreached.library, 0);
}

#[test]
fn a_std_trait_calls_back_into_the_implementation_of_the_value_it_gets() {
    let e = edges();
    // `c.sum()` resolves to `Iterator::sum` in core; `c: Countdown` implements `Iterator`
    assert_eq!(
        from(&e, "walk::countdown_total"),
        ["walk::countdown_total -> walk::<Countdown as Iterator>::next dyn?"]
    );
    // `fmt::write(&mut out, ..)` is a free function of the module that declares `fmt::Write`
    assert_eq!(
        from(&e, "walk::shout"),
        ["walk::shout -> walk::<Upper as Write>::write_str dyn?"]
    );
    // the value is a call's result: its type is not written, so no edge
    assert_eq!(
        from(&e, "walk::unknown_total"),
        ["walk::unknown_total -> walk::make call"]
    );
}

#[test]
fn mir_to_string_uses_closure_bodies_and_crate_reexports() {
    use atlas_common::config::Config;
    use atlas_extract::conditions::BuildEnv;
    use atlas_extract::implicit_drop::MirUnit;
    use atlas_extract::index::{Def, Document, Index, Info, Kind, Pos, Range, Ref, Sym};
    use atlas_extract::{Input, try_extract_with_mir};
    use atlas_model::schema::{BaseCommit, Confidence, EdgeKind, Repo};
    use std::fmt::Write as _;

    let app = "\
pub struct Remote;
pub fn closures(x: Result<(), origin::Remote>) {
    let _ = x.map_err(|e| e.to_string());
    let _ = x.map_err(|e| e.kind().to_string());
}
pub fn discarded(x: [origin::Remote; 1]) {
    let _ = x.into_iter().map(|e| e.to_string());
}
pub fn reexported(x: facade::api::Remote) -> String { x.to_string() }
pub fn ambiguous(x: facade::api::Remote) -> String { x.to_string() }
";
    let facade = "pub extern crate origin as api;";
    let origin = "\
pub struct Remote;
pub struct Tag;
impl std::fmt::Display for Remote {
    fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { Ok(()) }
}
impl std::fmt::Display for Tag {
    fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { Ok(()) }
}
impl Remote { pub fn kind(&self) -> Tag { Tag } }
";
    let at = |src: &str, line: u32, needle: &str| Pos {
        line,
        col: src
            .lines()
            .nth(line as usize)
            .unwrap()
            .find(needle)
            .unwrap() as u32,
    };
    let line_end = |src: &str, line| Pos {
        line,
        col: src.lines().nth(line as usize).unwrap().len() as u32,
    };
    let mut index = Index::default();
    for (pkg, src, items) in [
        (
            "app",
            app,
            &[
                (0, 0, "Remote", "Remote#", Kind::Type),
                (1, 4, "closures", "closures().", Kind::Function),
                (5, 7, "discarded", "discarded().", Kind::Function),
                (8, 8, "reexported", "reexported().", Kind::Function),
                (9, 9, "ambiguous", "ambiguous().", Kind::Function),
            ][..],
        ),
        ("facade", facade, &[][..]),
        (
            "origin",
            origin,
            &[
                (0, 0, "Remote", "Remote#", Kind::Type),
                (1, 1, "Tag", "Tag#", Kind::Type),
                (3, 3, "fmt", "impl#[Remote][Display]fmt().", Kind::Function),
                (6, 6, "fmt", "impl#[Tag][Display]fmt().", Kind::Function),
            ][..],
        ),
    ] {
        let defs = items
            .iter()
            .map(|&(line, end, needle, path, kind)| {
                let symbol = Sym::from(format!("rust-analyzer cargo {pkg} 0.1.0 {path}"));
                index.symbols.insert(
                    symbol.clone(),
                    Info {
                        kind,
                        doc: None,
                        sig: None,
                    },
                );
                Def {
                    at: at(src, line, needle),
                    symbol,
                    range: Range {
                        start: at(src, line, ""),
                        end: line_end(src, end),
                    },
                }
            })
            .collect();
        let to_string = "rust-analyzer cargo alloc std string/impl#[T][ToString]to_string().";
        let display = "rust-analyzer cargo core std fmt/Display#";
        let refs: &[(u32, &str, &str)] = if pkg == "app" {
            &[
                (2, "to_string", to_string),
                (3, "to_string", to_string),
                (6, "to_string", to_string),
                (
                    6,
                    "map(",
                    "rust-analyzer cargo core std iter/Iterator#map().",
                ),
                (8, "to_string", to_string),
                (9, "to_string", to_string),
            ]
        } else if pkg == "origin" {
            &[(2, "Display", display), (5, "Display", display)]
        } else {
            &[]
        };
        index.documents.push(Document {
            path: format!("{pkg}/src/lib.rs"),
            defs,
            refs: refs
                .iter()
                .map(|&(line, needle, symbol)| Ref {
                    at: at(src, line, needle),
                    symbol: Sym::from(symbol),
                })
                .collect(),
            locals: Vec::new(),
            local_occ: Vec::new(),
            local_info: Default::default(),
        });
    }
    let workspace = serde_json::from_str(r#"{"packages":[
        {"name":"app","dir":"app","deps":["facade","origin"],"targets":[{"name":"app","kind":["lib"],"src_path":"app/src/lib.rs"}]},
        {"name":"facade","dir":"facade","deps":["origin"],"targets":[{"name":"facade","kind":["lib"],"src_path":"facade/src/lib.rs"}]},
        {"name":"origin","dir":"origin","deps":[],"targets":[{"name":"origin","kind":["lib"],"src_path":"origin/src/lib.rs"}]}
    ]}"#).unwrap();
    let config = Config::default();
    let input = Input {
        index: &index,
        workspace: &workspace,
        read: &|p| match p {
            "app/src/lib.rs" => Some(app.into()),
            "facade/src/lib.rs" => Some(facade.into()),
            "origin/src/lib.rs" => Some(origin.into()),
            _ => None,
        },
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
        config: &config,
    };
    let closure = |owner, n, line| {
        let col = at(app, line, "|e|").col + 1;
        let line = line + 1;
        format!(
            "{owner}::{{closure#{n}}}(_1: {{closure@app/src/lib.rs:{line}:{col}: {line}:{}}}, _2: origin::Remote)",
            col + 3
        )
    };
    let mut app_mir = String::new();
    for (head, receiver) in [
        ("closures(_1: Result<(), origin::Remote>)".into(), ""),
        (closure("closures", 0, 2), "origin::Remote"),
        (closure("closures", 1, 3), "Tag"),
        ("discarded(_1: [origin::Remote; 1])".into(), ""),
        (closure("discarded", 0, 6), "origin::Remote"),
        (
            "reexported(_1: facade::origin::Remote)".into(),
            "facade::origin::Remote",
        ),
        ("ambiguous(_1: Remote)".into(), "Remote"),
    ] {
        writeln!(app_mir, "fn {head} -> () {{").unwrap();
        if !receiver.is_empty() {
            writeln!(app_mir, "    bb0: {{\n        _0 = <{receiver} as ToString>::to_string(move _1) -> [return: bb1, unwind continue];\n    }}").unwrap();
        }
        app_mir.push_str("    bb1: {\n        return;\n    }\n}\n");
    }
    let origin_mir = "\
fn <impl at origin/src/lib.rs:3:1: 3:35>::fmt(_1: &Remote, _2: &mut Formatter<'_>) -> Result<(), Error> {
    bb0: {
        return;
    }
}
fn <impl at origin/src/lib.rs:6:1: 6:32>::fmt(_1: &Tag, _2: &mut Formatter<'_>) -> Result<(), Error> {
    bb0: {
        return;
    }
}
";
    let units = [("app", app_mir), ("origin", origin_mir.into())].map(|(pkg, text)| MirUnit {
        package: pkg.into(),
        target_name: pkg.into(),
        root_file: format!("{pkg}/src/lib.rs"),
        text,
    });
    let (atlas, _) = try_extract_with_mir(&input, &BuildEnv::direct(&config), &units).unwrap();
    let mut observed: Vec<_> = atlas
        .base
        .edges
        .iter()
        .filter_map(|edge| {
            let receiver = edge.via.as_deref()?.strip_prefix("to_string(Display) ")?;
            assert_eq!(edge.kind, EdgeKind::Call);
            assert_eq!(edge.conf, Some(Confidence::Inferred));
            assert_eq!(edge.cond, None);
            Some((edge.from.as_str(), edge.to.as_str(), receiver))
        })
        .collect();
    observed.sort_unstable();
    assert_eq!(
        observed,
        [
            (
                "app::closures",
                "origin::<Remote as Display>::fmt",
                "Remote"
            ),
            ("app::closures", "origin::<Tag as Display>::fmt", "Tag"),
            (
                "app::reexported",
                "origin::<Remote as Display>::fmt",
                "Remote"
            ),
        ]
    );
}

#[test]
fn observed_generic_call_excludes_another_vtable_target() {
    let (index, workspace) = generic_input::load();
    let file = std::env::temp_dir().join(format!("atlas-generic-vtable-{}.ll", std::process::id()));
    let src = "crates/gen-demo/src";
    let ir = format!(
        r#"
@vtable.0 = private constant [1 x ptr] [ptr @circle]
define void @total() !dbg !1 {{
  call void @square(), !dbg !11
}}
define void @dynamic() !dbg !2 {{
  call void %method(), !dbg !12
}}
define void @square() !dbg !3 {{
}}
define void @circle() !dbg !4 {{
}}
!1 = !DISubprogram(name: "total", file: !5, line: 22)
!2 = !DISubprogram(name: "dynamic", file: !5, line: 32)
!3 = !DISubprogram(name: "area", file: !6, line: 32)
!4 = !DISubprogram(name: "area", file: !6, line: 50)
!5 = !DIFile(filename: "{src}/main.rs", directory: "")
!6 = !DIFile(filename: "{src}/shapes.rs", directory: "")
!7 = distinct !DICompileUnit(language: DW_LANG_Rust, file: !5)
!11 = !DILocation(line: 23, scope: !1)
!12 = !DILocation(line: 33, scope: !2)
"#
    );
    std::fs::write(&file, ir).unwrap();
    let input = atlas_common::mono_ir::Input {
        workspace: generic_input::dir(),
        files: vec![file.clone()],
        complete: true,
        expected_targets: 1,
    };
    let (atlas, _) = generic_input::build_with_ir(&index, &workspace, Some(&input));
    std::fs::remove_file(file).unwrap();
    let targets = |name: &str| {
        atlas
            .base
            .edges
            .iter()
            .filter(|e| e.from == format!("gen_demo::{name}") && e.kind.as_str() == "dyn")
            .map(|e| e.to.as_str())
            .collect::<Vec<_>>()
    };
    assert_eq!(targets("dynamic").len(), 2);
    assert_eq!(
        targets("total"),
        ["gen_demo::shapes::<Square as Shape>::area"]
    );
}
