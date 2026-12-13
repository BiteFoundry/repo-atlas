//! Regression tests for implicit `Debug` and `Display` edge resolution from standard formatting
//! macros (`format!`, `println!`, `write!`, including nested inside `assert!` / `assert_eq!`) and `log`,
//! covering positional `{:?}`, inline capture `{cmd:?}`, indexing `cmds[0]`, distinct type
//! controls, same-named module disambiguation, Display-only vs Debug isolation, lexical scoping,
//! and conservative handling of generics / non-std macros.
use atlas_common::config::Config;
use atlas_engine::Engine;
use atlas_extract::Input;
use atlas_extract::conditions::BuildEnv;
use atlas_extract::implicit_drop::MirUnit;
use atlas_extract::index::{
    Def, Document, Index, Info, Kind, LocalInfo, LocalKind, Pos, Range, Ref, Sym,
};
use atlas_extract::workspace::{Package, Target, Workspace};
use atlas_model::schema::{
    Atlas, BaseCommit, Commit, Confidence, Delta, EdgeKind, FunctionDelta, Repo,
};
use pretty_assertions::assert_eq;
use std::collections::HashMap;

const SRC: &str = r#"use std::fmt;

pub struct Secret;
impl Secret {
    pub fn new() -> Self {
        Secret
    }
}

pub enum Command {
    Submit { secret: Secret },
    Ping,
}

impl fmt::Debug for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Submit { .. } => f.write_str("Submit([REDACTED])"),
            Self::Ping => f.write_str("Ping"),
        }
    }
}

impl fmt::Display for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Command")
    }
}

pub struct Unrelated {
    pub label: String,
}

impl fmt::Debug for Unrelated {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label)
    }
}

pub mod mod_a {
    use std::fmt;

    pub struct Item {
        pub a: u32,
    }

    impl fmt::Debug for Item {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a")
        }
    }
}

pub mod mod_b {
    use std::fmt;

    pub struct Item {
        pub b: u32,
    }

    impl fmt::Debug for Item {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("b")
        }
    }
}

pub fn render_debug(cmd: &Command) -> String {
    log::debug!("{cmd:?}");
    format!("{cmd:?}")
}

pub fn render_generic<T: fmt::Debug>(value: &T) -> String {
    format!("{value:?}")
}

#[derive(Debug)]
pub struct Id;

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Id")
    }
}

pub struct Wrapper {
    pub id: Id,
}

pub fn log_inline(id: Id) {
    log::warn!("id={id}");
}

pub fn log_field(w: &Wrapper) {
    log::debug!("id={}", w.id);
}

pub fn log_target(cmd: Command) {
    log::error!(target: concat!("ap", "p"), "cmd={cmd:?}");
}

pub fn log_info(id: Id) {
    log::info!("{id}");
}

pub fn log_trace(id: Id) {
    log::trace!("{id}");
}

pub fn log_literal() {
    log::warn!("literal only");
}

#[derive(Debug)]
pub struct Derived;

pub fn log_derived(d: Derived) {
    log::debug!("{d:?}");
}

pub fn log_wrong_trait(id: Id) {
    log::warn!("{id:?}");
}

#[macro_export]
macro_rules! warn { ($($tt:tt)*) => {} }

pub mod my_mod {
    pub(crate) use crate::warn;
}

pub fn log_same_name(id: Id) {
    my_mod::warn!("id={id}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pos_positional_debug() {
        let cmd = Command::Ping;
        let out = format!("{:?}", cmd);
        assert_eq!(out, "Ping");
    }

    #[test]
    fn pos_inline_capture_preserves_other_entry() {
        let secret = Secret::new();
        let cmd = Command::Submit { secret };
        let out = format!("{cmd:?}");
        assert!(out.contains("[REDACTED]"));
    }

    #[test]
    fn pos_indexed_array_inside_assert() {
        let cmds = [Command::Ping];
        assert!(format!("{:?}", cmds[0]).contains("Ping"));
        assert_eq!(format!("{:#?}", &cmds[0]), "Ping");
    }

    #[test]
    fn pos_indexed_vec_and_named_arg() {
        let vec_cmds: Vec<Command> = vec![Command::Ping];
        let out = format!("{item:x?}", item = vec_cmds[0]);
        assert!(!out.is_empty());
    }

    #[test]
    fn pos_disambiguates_same_named_modules_in_same_fn() {
        let a = mod_a::Item { a: 1 };
        let b = mod_b::Item { b: 2 };
        let out = format!("{a:?}");
        let _ = b;
        assert_eq!(out, "a");
    }

    #[test]
    fn pos_scoped_shadowing_uses_visible_binding() {
        {
            let cmd = Unrelated { label: String::new() };
            let _ = cmd;
        }
        let cmd = Command::Ping;
        let out = format!("{cmd:?}");
        assert_eq!(out, "Ping");
    }

    #[test]
    fn neg_distinct_type_debug_only_links_unrelated() {
        let item = Unrelated { label: String::new() };
        let out = format!("{:?}", item);
        assert!(out.is_empty());
    }

    #[test]
    fn neg_display_only_does_not_link_debug() {
        let cmd = Command::Ping;
        let out = format!("{}", cmd);
        let out2 = format!("{cmd}");
        assert_eq!(out, out2);
    }

    #[test]
    fn neg_range_slice_and_user_macro_do_not_link() {
        let cmds = [Command::Ping];
        let _ = format!("{:?}", &cmds[0..1]);
        let _ = my_fmt!("{:?}", cmds[0]);
    }
}
"#;

fn at(needle: &str, n: usize, skip: u32) -> Pos {
    let i = SRC.match_indices(needle).nth(n).expect(needle).0 + skip as usize;
    let line = SRC[..i].matches('\n').count() as u32;
    let col = (i - SRC[..i].rfind('\n').map_or(0, |j| j + 1)) as u32;
    Pos { line, col }
}

fn sym(pkg: &str, desc: &str) -> Sym {
    format!("rust-analyzer cargo {pkg} 0.1.0 {desc}").into()
}

fn fn_def(needle: &str, occ: usize, symbol_desc: &str) -> Def {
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
        symbol: sym("demo", symbol_desc),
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
}

fn type_def(needle: &str, occ: usize, skip: u32, symbol_desc: &str) -> Def {
    let p = at(needle, occ, skip);
    Def {
        symbol: sym("demo", symbol_desc),
        at: p,
        range: Range {
            start: p,
            end: Pos {
                line: p.line,
                col: p.col + 4,
            },
        },
    }
}

type LogCase = (
    &'static str,
    &'static str,
    &'static str,
    Option<(&'static str, &'static str)>,
);

#[test]
fn format_macro_implicit_debug_edges_controls_and_diff() {
    let log_cases = [
        (
            "log_inline",
            "log::warn!",
            "(id: Id)",
            Some(("Id", "Display")),
        ),
        (
            "log_field",
            "log::debug!",
            "(w: &Wrapper)",
            Some(("Id", "Display")),
        ),
        (
            "log_target",
            "log::error!",
            "(cmd: Command)",
            Some(("Command", "Debug")),
        ),
        (
            "log_info",
            "log::info!",
            "(id: Id)",
            Some(("Id", "Display")),
        ),
        (
            "log_trace",
            "log::trace!",
            "(id: Id)",
            Some(("Id", "Display")),
        ),
        ("log_literal", "log::warn!", "()", None),
        ("log_derived", "log::debug!", "(d: Derived)", None),
        ("log_wrong_trait", "log::warn!", "(id: Id)", None),
        ("log_same_name", "my_mod::warn!", "(id: Id)", None),
    ];
    let mut defs = vec![
        type_def("pub struct Secret;", 0, 11, "Secret#"),
        fn_def("fn new()", 0, "impl#[Secret]new()."),
        type_def("pub enum Command", 0, 9, "Command#"),
        fn_def(
            "fn fmt(&self, f: &mut fmt::Formatter<'_>)",
            0,
            "impl#[Command][Debug]fmt().",
        ),
        fn_def(
            "fn fmt(&self, f: &mut fmt::Formatter<'_>)",
            1,
            "impl#[Command][Display]fmt().",
        ),
        type_def("pub struct Unrelated", 0, 11, "Unrelated#"),
        fn_def(
            "fn fmt(&self, f: &mut fmt::Formatter<'_>)",
            2,
            "impl#[Unrelated][Debug]fmt().",
        ),
        type_def("pub struct Item", 0, 11, "mod_a/Item#"),
        fn_def(
            "fn fmt(&self, f: &mut fmt::Formatter<'_>)",
            3,
            "mod_a/impl#[Item][Debug]fmt().",
        ),
        type_def("pub struct Item", 1, 11, "mod_b/Item#"),
        fn_def(
            "fn fmt(&self, f: &mut fmt::Formatter<'_>)",
            4,
            "mod_b/impl#[Item][Debug]fmt().",
        ),
        fn_def("fn render_debug(", 0, "render_debug()."),
        fn_def("fn render_generic<", 0, "render_generic()."),
        type_def("pub struct Id;", 0, 11, "Id#"),
        type_def("pub struct Derived;", 0, 11, "Derived#"),
        type_def("pub struct Wrapper", 0, 11, "Wrapper#"),
        fn_def(
            "fn fmt(&self, f: &mut fmt::Formatter<'_>)",
            5,
            "impl#[Id][Display]fmt().",
        ),
        fn_def(
            "fn pos_positional_debug()",
            0,
            "tests/pos_positional_debug().",
        ),
        fn_def(
            "fn pos_inline_capture_preserves_other_entry()",
            0,
            "tests/pos_inline_capture_preserves_other_entry().",
        ),
        fn_def(
            "fn pos_indexed_array_inside_assert()",
            0,
            "tests/pos_indexed_array_inside_assert().",
        ),
        fn_def(
            "fn pos_indexed_vec_and_named_arg()",
            0,
            "tests/pos_indexed_vec_and_named_arg().",
        ),
        fn_def(
            "fn pos_disambiguates_same_named_modules_in_same_fn()",
            0,
            "tests/pos_disambiguates_same_named_modules_in_same_fn().",
        ),
        fn_def(
            "fn pos_scoped_shadowing_uses_visible_binding()",
            0,
            "tests/pos_scoped_shadowing_uses_visible_binding().",
        ),
        fn_def(
            "fn neg_distinct_type_debug_only_links_unrelated()",
            0,
            "tests/neg_distinct_type_debug_only_links_unrelated().",
        ),
        fn_def(
            "fn neg_display_only_does_not_link_debug()",
            0,
            "tests/neg_display_only_does_not_link_debug().",
        ),
        fn_def(
            "fn neg_range_slice_and_user_macro_do_not_link()",
            0,
            "tests/neg_range_slice_and_user_macro_do_not_link().",
        ),
    ];
    defs.extend(
        log_cases
            .iter()
            .map(|(name, _, _, _)| fn_def(&format!("fn {name}("), 0, &format!("{name}()."))),
    );
    defs.sort_by_key(|d| (d.range.start, d.at));

    let format_macro_sym: Sym =
        "rust-analyzer cargo alloc https://github.com/rust-lang/rust/library/alloc macros/format!"
            .into();
    let user_macro_sym: Sym = sym("demo", "my_fmt!");
    let id_field = sym("demo", "Wrapper#id.");
    let core_debug: Sym =
        "rust-analyzer cargo core https://github.com/rust-lang/rust/library/core fmt/Debug#".into();
    let core_display: Sym =
        "rust-analyzer cargo core https://github.com/rust-lang/rust/library/core fmt/Display#"
            .into();
    let alloc_vec: Sym =
        "rust-analyzer cargo alloc https://github.com/rust-lang/rust/library/alloc vec/Vec#".into();

    let mut refs: Vec<Ref> = SRC
        .match_indices("format!(")
        .map(|(i, _)| {
            let line = SRC[..i].matches('\n').count() as u32;
            let col = (i - SRC[..i].rfind('\n').map_or(0, |j| j + 1)) as u32;
            Ref {
                symbol: format_macro_sym.clone(),
                at: Pos { line, col },
            }
        })
        .collect();
    refs.push(Ref {
        symbol: user_macro_sym.clone(),
        at: at("my_fmt!(", 0, 0),
    });

    // Impl header refs (trait + self type).
    let mut push_ref = |needle: &str, occ: usize, skip: u32, symbol: Sym| {
        refs.push(Ref {
            symbol,
            at: at(needle, occ, skip),
        });
    };
    push_ref("impl fmt::Debug for Command", 0, 10, core_debug.clone());
    push_ref(
        "impl fmt::Debug for Command",
        0,
        20,
        sym("demo", "Command#"),
    );
    push_ref("impl fmt::Display for Command", 0, 10, core_display.clone());
    push_ref("impl fmt::Display for Id", 0, 10, core_display.clone());
    push_ref("impl fmt::Display for Id", 0, 22, sym("demo", "Id#"));
    push_ref("pub id: Id,", 0, 8, sym("demo", "Id#"));
    push_ref("w.id);", 0, 2, id_field.clone());
    push_ref(
        "impl fmt::Display for Command",
        0,
        22,
        sym("demo", "Command#"),
    );
    push_ref("impl fmt::Debug for Unrelated", 0, 10, core_debug.clone());
    push_ref(
        "impl fmt::Debug for Unrelated",
        0,
        20,
        sym("demo", "Unrelated#"),
    );
    push_ref("impl fmt::Debug for Item", 0, 10, core_debug.clone());
    push_ref(
        "impl fmt::Debug for Item",
        0,
        20,
        sym("demo", "mod_a/Item#"),
    );
    push_ref("impl fmt::Debug for Item", 1, 10, core_debug.clone());
    push_ref(
        "impl fmt::Debug for Item",
        1,
        20,
        sym("demo", "mod_b/Item#"),
    );

    // Signature, annotation, and constructor refs.
    push_ref("cmd: &Command", 0, 6, sym("demo", "Command#"));
    push_ref(
        "log::debug!(\"{cmd:?}\")",
        0,
        5,
        "rust-analyzer cargo log 0.4.35 macros/debug!".into(),
    );
    push_ref("Secret::new()", 0, 8, sym("demo", "impl#[Secret]new()."));
    for (occ, _) in SRC.match_indices("Command::Ping").enumerate() {
        push_ref("Command::Ping", occ, 0, sym("demo", "Command#"));
    }
    push_ref("Command::Submit", 0, 0, sym("demo", "Command#"));
    push_ref("Vec<Command>", 0, 0, alloc_vec.clone());
    push_ref("Vec<Command>", 0, 4, sym("demo", "Command#"));
    push_ref("mod_a::Item { a: 1 }", 0, 7, sym("demo", "mod_a/Item#"));
    push_ref("mod_b::Item { b: 2 }", 0, 7, sym("demo", "mod_b/Item#"));
    for (occ, _) in SRC.match_indices("Unrelated { label").enumerate() {
        push_ref("Unrelated { label", occ, 0, sym("demo", "Unrelated#"));
    }
    for (name, path, param, _) in log_cases {
        let (pkg, mac) = path.split_once("::").unwrap();
        let symbol = if pkg == "log" {
            format!("rust-analyzer cargo log 0.4.35 macros/{mac}").into()
        } else {
            sym("demo", "warn!")
        };
        let heading = format!("fn {name}{param} {{\n    {path}");
        push_ref(&heading, 0, (heading.len() - mac.len()) as u32, symbol);
        if let Some((_, ty)) = param.split_once(": ") {
            let ty = ty.trim_end_matches(')').trim_start_matches('&');
            let signature = format!("fn {name}{param}");
            push_ref(
                &signature,
                0,
                (signature.len() - ty.len() - 1) as u32,
                sym("demo", &format!("{ty}#")),
            );
        }
    }
    refs.sort_by_key(|r| r.at);

    // Local occurrences & signatures matching rust-analyzer scip (including NO local_occ inside
    // inline capture format strings!).
    let mut local_occ: Vec<(Pos, Sym, bool)> = Vec::new();
    let mut local_info: HashMap<Sym, LocalInfo> = HashMap::new();
    let mut next_local = 0usize;
    let mut add_local = |def_pos: Pos, uses: &[Pos], kind: LocalKind, sig: &str| {
        let s: Sym = format!("local {next_local}").into();
        next_local += 1;
        local_occ.push((def_pos, s.clone(), true));
        for &u in uses {
            local_occ.push((u, s.clone(), false));
        }
        local_info.insert(
            s,
            LocalInfo {
                kind,
                sig: Some(sig.to_string()),
            },
        );
    };

    // render_debug(cmd: &Command) — inline capture `{cmd:?}` has NO use occ
    add_local(
        at("fn render_debug(cmd: &Command)", 0, 16),
        &[],
        LocalKind::Param,
        "cmd: &Command",
    );
    // render_generic<T>(value: &T)
    add_local(
        at("fn render_generic<T: fmt::Debug>(value: &T)", 0, 33),
        &[],
        LocalKind::Param,
        "value: &T",
    );
    // pos_positional_debug
    add_local(
        at("let cmd = Command::Ping;", 0, 4),
        &[at("format!(\"{:?}\", cmd)", 0, 16)],
        LocalKind::Variable,
        "let cmd: Command",
    );
    // pos_inline_capture_preserves_other_entry (NO use occ inside `"{cmd:?}"`)
    add_local(
        at("let cmd = Command::Submit", 0, 4),
        &[],
        LocalKind::Variable,
        "let cmd: Command",
    );
    // pos_indexed_array_inside_assert
    add_local(
        at("let cmds = [Command::Ping];", 0, 4),
        &[
            at("format!(\"{:?}\", cmds[0])", 0, 16),
            at("format!(\"{:#?}\", &cmds[0])", 0, 18),
        ],
        LocalKind::Variable,
        "let cmds: [Command; 1]",
    );
    // pos_indexed_vec_and_named_arg
    add_local(
        at("let vec_cmds: Vec<Command>", 0, 4),
        &[at("item = vec_cmds[0]", 0, 7)],
        LocalKind::Variable,
        "let vec_cmds: Vec<Command, Global>",
    );
    // pos_disambiguates_same_named_modules_in_same_fn (both `a` and `b` have short sig `Item`!)
    add_local(
        at("let a = mod_a::Item", 0, 4),
        &[],
        LocalKind::Variable,
        "let a: Item",
    );
    add_local(
        at("let b = mod_b::Item", 0, 4),
        &[],
        LocalKind::Variable,
        "let b: Item",
    );
    // pos_scoped_shadowing_uses_visible_binding
    add_local(
        at("let cmd = Unrelated { label", 0, 4),
        &[],
        LocalKind::Variable,
        "let cmd: Unrelated",
    );
    add_local(
        at("let cmd = Command::Ping;", 1, 4),
        &[],
        LocalKind::Variable,
        "let cmd: Command",
    );
    // neg_distinct_type_debug_only_links_unrelated
    add_local(
        at("let item = Unrelated { label", 0, 4),
        &[at("format!(\"{:?}\", item)", 0, 16)],
        LocalKind::Variable,
        "let item: Unrelated",
    );
    // neg_display_only_does_not_link_debug
    add_local(
        at("let cmd = Command::Ping;", 2, 4),
        &[at("format!(\"{}\", cmd)", 0, 14)],
        LocalKind::Variable,
        "let cmd: Command",
    );
    // neg_range_slice_and_user_macro_do_not_link
    add_local(
        at("let cmds = [Command::Ping];", 1, 4),
        &[
            at("format!(\"{:?}\", &cmds[0..1])", 0, 17),
            at("my_fmt!(\"{:?}\", cmds[0])", 0, 16),
        ],
        LocalKind::Variable,
        "let cmds: [Command; 1]",
    );
    for (name, _, param, _) in log_cases {
        if param != "()" {
            let uses = if name == "log_field" {
                vec![at("w.id);", 0, 0)]
            } else {
                Vec::new()
            };
            add_local(
                at(&format!("fn {name}{param}"), 0, (name.len() + 4) as u32),
                &uses,
                LocalKind::Param,
                &param[1..param.len() - 1],
            );
        }
    }
    local_occ.sort_by_key(|(p, _, _)| *p);
    let locals: Vec<Pos> = local_occ.iter().map(|(p, _, _)| *p).collect();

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
    for (s, kind) in [
        (format_macro_sym, Kind::Other),
        (user_macro_sym, Kind::Other),
        (core_debug, Kind::Trait),
        (core_display, Kind::Trait),
        (alloc_vec, Kind::Type),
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

    symbols.insert(
        id_field,
        Info {
            kind: Kind::Field,
            doc: None,
            sig: Some("id: Id".into()),
        },
    );

    let index = Index {
        documents: vec![Document {
            path: "demo/src/lib.rs".into(),
            defs,
            refs,
            locals,
            local_occ,
            local_info,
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
    let input = Input {
        index: &index,
        workspace: &ws,
        read: &read,
        repo: Repo {
            name: "fmt-demo".into(),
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
    };
    let mir = MirUnit {
        package: "demo".into(),
        target_name: "demo".into(),
        root_file: "demo/src/lib.rs".into(),
        text: include_str!("fixtures/fmt_macro.mir").into(),
    };
    let (atlas, _report) = atlas_extract::extract_with_mir(&input, &BuildEnv::default(), &[mir]);

    assert_render_edges(&atlas);
    assert_log_edges(&atlas, &log_cases);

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

    assert_positive_entries(entry_of);
    assert_negative_entries(entry_of);
    assert_debug_diff(&atlas);
}

fn assert_render_edges(atlas: &Atlas) {
    // Graph function `render_debug` links to `Command::fmt` (inferred call), while generic
    // `render_generic<T>` stays conservative with zero edges.
    let render_edge = atlas
        .base
        .edges
        .iter()
        .find(|e| e.from == "demo::render_debug" && e.to == "demo::<Command as Debug>::fmt")
        .expect("render_debug -> Command::fmt edge");
    assert_eq!(render_edge.kind, EdgeKind::Call);
    assert_eq!(render_edge.conf, Some(Confidence::Inferred));
    assert_eq!(render_edge.via.as_deref(), Some("fmt(Debug) Command"));
    assert!(
        atlas
            .base
            .edges
            .iter()
            .all(|e| e.from != "demo::render_generic"),
        "generic formatter must not link to concrete Debug impls"
    );
}

fn assert_log_edges(atlas: &Atlas, log_cases: &[LogCase]) {
    let mut actual_log_edges = Vec::new();
    let mut expected_log_edges = Vec::new();
    for &(name, _, _, expected) in log_cases {
        let from = format!("demo::{name}");
        for e in atlas.base.edges.iter().filter(|e| e.from == from) {
            assert_eq!(e.kind, EdgeKind::Call, "{name}");
            assert_eq!(e.conf, Some(Confidence::Inferred), "{name}");
            actual_log_edges.push((name, e.to.clone(), e.via.clone()));
        }
        if let Some((ty, tr)) = expected {
            expected_log_edges.push((
                name,
                format!("demo::<{ty} as {tr}>::fmt"),
                Some(format!("fmt({tr}) {ty}")),
            ));
        }
    }
    assert_eq!(actual_log_edges, expected_log_edges);
}

fn assert_positive_entries(entry_of: impl Fn(&str) -> Vec<String>) {
    assert_eq!(
        entry_of("tests::pos_positional_debug"),
        vec!["demo::<Command as Debug>::fmt"]
    );
    // Inline capture preserves existing `Secret::new` entry alongside `<Command as Debug>::fmt`.
    assert_eq!(
        entry_of("tests::pos_inline_capture_preserves_other_entry"),
        vec!["demo::<Command as Debug>::fmt", "demo::Secret::new"]
    );
    assert_eq!(
        entry_of("tests::pos_indexed_array_inside_assert"),
        vec!["demo::<Command as Debug>::fmt"]
    );
    assert_eq!(
        entry_of("tests::pos_indexed_vec_and_named_arg"),
        vec!["demo::<Command as Debug>::fmt"]
    );
    // Same-named structs in two modules inside the same function: ONLY `mod_a::Item`.
    assert_eq!(
        entry_of("tests::pos_disambiguates_same_named_modules_in_same_fn"),
        vec!["demo::mod_a::<Item as Debug>::fmt"]
    );
    // Out-of-scope inner `Unrelated` binding ignored; visible `Command` binding linked.
    assert_eq!(
        entry_of("tests::pos_scoped_shadowing_uses_visible_binding"),
        vec!["demo::<Command as Debug>::fmt"]
    );
}

fn assert_negative_entries(entry_of: impl Fn(&str) -> Vec<String>) {
    // Distinct type control: ONLY `Unrelated::fmt`, never `Command::fmt`.
    assert_eq!(
        entry_of("tests::neg_distinct_type_debug_only_links_unrelated"),
        vec!["demo::<Unrelated as Debug>::fmt"]
    );
    // Display-only format: links ONLY `Display::fmt`, NEVER `Debug::fmt`.
    assert_eq!(
        entry_of("tests::neg_display_only_does_not_link_debug"),
        vec!["demo::<Command as Display>::fmt"]
    );
    // Range slice and non-std user macro stay empty.
    assert!(entry_of("tests::neg_range_slice_and_user_macro_do_not_link").is_empty());
}

fn assert_debug_diff(atlas: &Atlas) {
    // End-to-end Engine::diff when only `<Command as Debug>::fmt` changes.
    let mut modified_atlas = atlas.clone();
    let mut f = modified_atlas
        .base
        .functions
        .iter()
        .find(|f| f.id == "demo::<Command as Debug>::fmt")
        .expect("Command Debug::fmt")
        .clone();
    f.code = f.code.replace("[REDACTED]", "[MASKED]");
    f.hash = atlas_model::hash::body_hash(&f.code);
    modified_atlas.commits = Some(vec![Commit {
        sha: "2222222".into(),
        title: Some("change Command Debug::fmt".into()),
        pr: None,
        merged_at: None,
        files: None,
        delta: Some(Delta {
            test_coverage: None,
            tests: None,
            functions: Some(FunctionDelta {
                added: None,
                modified: Some(vec![f]),
                removed: None,
            }),
            edges: None,
            commands: None,
        }),
    }]);
    let engine = Engine::new(&modified_atlas).expect("engine");
    let diff = engine.diff(0, 1);
    let mut selected: Vec<&str> = diff.tests.iter().map(|t| t.name.as_str()).collect();
    selected.sort();
    assert_eq!(
        selected,
        vec![
            "tests::pos_indexed_array_inside_assert",
            "tests::pos_indexed_vec_and_named_arg",
            "tests::pos_inline_capture_preserves_other_entry",
            "tests::pos_positional_debug",
            "tests::pos_scoped_shadowing_uses_visible_binding",
        ]
    );
}
