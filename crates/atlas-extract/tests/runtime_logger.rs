//! Regression tests for runtime logger registration and emission edges (RCA 4 / section 1C).
//! Verifies:
//! - crate-root `log::Log` trait + `log::set_boxed_logger(Box::new(sink))` identification,
//! - product log emissions connect with inferred `dyn` edges to `<Impl as Log>::log` (reaching the
//!   underlying writer) only in the matching binary program,
//! - registration alone creates no write/log path,
//! - normal emission never connects to `Log::flush`,
//! - separate test loggers (integration tests and uncalled test helpers) and same-named
//!   macros/functions from other crates are excluded,
//! - general crate-root library trait callbacks with `Box::new(x)` also work.
use atlas_extract::index::{
    Def, Document, Index, Info, Kind, LocalInfo, LocalKind, Pos, Range, Ref, Sym,
};
use atlas_extract::workspace::{Package, Target, Workspace};
use atlas_extract::{Input, config::Config};
use atlas_model::schema::{BaseCommit, Confidence, EdgeKind, Repo};
use std::collections::{HashMap, HashSet};

const CORE_RT_SRC: &str = r#"use log::{Log, Metadata, Record};

pub struct DiskWriter;

impl DiskWriter {
    pub fn write_entry(&self) {
    }

    pub fn flush_disk(&self) {
    }
}

pub struct FileSink {
    writer: DiskWriter,
}

impl FileSink {
    pub fn open() -> Self {
        Self { writer: DiskWriter }
    }
}

impl Log for FileSink {
    fn enabled(&self, _m: &Metadata<'_>) -> bool {
        true
    }

    fn log(&self, _r: &Record<'_>) {
        self.writer.write_entry();
    }

    fn flush(&self) {
        self.writer.flush_disk();
    }
}

pub fn install_file_sink() {
    let sink = FileSink::open();
    let _ = log::set_boxed_logger(Box::new(sink));
}

pub struct TestSink;

impl Log for TestSink {
    fn enabled(&self, _m: &Metadata<'_>) -> bool {
        true
    }

    fn log(&self, _r: &Record<'_>) {
    }

    fn flush(&self) {
    }
}

pub fn install_test_capture() {
    let _ = log::set_boxed_logger(Box::new(TestSink));
}

pub struct FakeSink;

impl Log for FakeSink {
    fn enabled(&self, _m: &Metadata<'_>) -> bool {
        true
    }

    fn log(&self, _r: &Record<'_>) {
    }

    fn flush(&self) {
    }
}

pub fn install_fake_crate_logger() {
    let _ = other_log::set_boxed_logger(Box::new(FakeSink));
}

pub struct BoxedRunner;

impl runner_lib::Runner for BoxedRunner {
    fn run(&self) {
    }
}

pub fn run_crate_root_callback() {
    let r = BoxedRunner;
    runner_lib::exec_boxed(Box::new(r));
}
"#;

const ALT_RT_SRC: &str = r#"use log::{Log, Metadata, Record};

pub struct JsonSink;

impl Log for JsonSink {
    fn enabled(&self, _m: &Metadata<'_>) -> bool {
        true
    }

    fn log(&self, _r: &Record<'_>) {
    }

    fn flush(&self) {
    }
}

pub fn install_json_sink() {
    let sink = JsonSink;
    let _ = log::set_boxed_logger(Box::new(sink));
}
"#;

const APP_ALPHA_SRC: &str = r#"fn main() {
    core_rt::install_file_sink();
    core_rt::install_fake_crate_logger();
    log::info!("booting alpha");
    other_log::info!("unrelated crate macro");
}
"#;

const APP_BETA_SRC: &str = r#"fn main() {
    alt_rt::install_json_sink();
    log::warn!("booting beta");
}
"#;

const APP_SILENT_SRC: &str = r#"fn main() {
    log::info!("no logger installed");
}
"#;

const APP_OTHER_ONLY_SRC: &str = r#"fn main() {
    core_rt::install_file_sink();
    other_log::info!("not log crate");
}
"#;

const TEST_CAPTURE_SRC: &str = r#"use log::{Log, Metadata, Record};

struct CaptureSink;

impl Log for CaptureSink {
    fn enabled(&self, _m: &Metadata<'_>) -> bool {
        true
    }

    fn log(&self, _r: &Record<'_>) {
    }

    fn flush(&self) {
    }
}

static CAPTURE: CaptureSink = CaptureSink;

#[test]
fn captures_logs() {
    let _ = log::set_logger(&CAPTURE);
    core_rt::install_test_capture();
}
"#;

const REG_ONLY_MAIN_SRC: &str = r#"fn main() {
    core_rt::install_file_sink();
}
"#;

fn at(src: &str, needle: &str, n: usize, skip: u32) -> Pos {
    let i = src.match_indices(needle).nth(n).expect(needle).0;
    let line = src[..i].matches('\n').count() as u32;
    let col = (i - src[..i].rfind('\n').map_or(0, |j| j + 1)) as u32 + skip;
    Pos { line, col }
}

fn sym(pkg: &str, desc: &str) -> String {
    format!("rust-analyzer cargo {pkg} 0.1.0 {desc}")
}

fn log_sym(desc: &str) -> String {
    format!("rust-analyzer cargo log 0.4.35 {desc}")
}

fn box_new_sym() -> String {
    "rust-analyzer cargo alloc https://github.com/rust-lang/rust/library/alloc boxed/impl#[`Box<T>`]new()."
        .into()
}

fn def(src: &str, pkg: &str, name: &str, n: usize, indent: &str, symbol: &str) -> Def {
    let needle = format!("fn {name}(");
    let name_at = at(src, &needle, n, 3);
    let from = src.match_indices(&needle).nth(n).expect(name).0;
    let close = format!("\n{indent}}}\n");
    let end = from + src[from..].find(&close).expect("end") + close.len() - 1;
    let end_line = src[..end].matches('\n').count() as u32;
    Def {
        symbol: sym(pkg, symbol).into(),
        at: name_at,
        range: Range {
            start: Pos {
                line: name_at.line,
                col: 0,
            },
            end: Pos {
                line: end_line,
                col: indent.len() as u32 + 1,
            },
        },
    }
}

fn reference(src: &str, symbol: String, needle: &str, n: usize, skip: u32) -> Ref {
    Ref {
        symbol: symbol.into(),
        at: at(src, needle, n, skip),
    }
}

fn build_core_rt_doc(symbols: &mut HashMap<Sym, Info>) -> Document {
    let mut defs = vec![
        def(
            CORE_RT_SRC,
            "core-rt",
            "write_entry",
            0,
            "    ",
            "impl#[DiskWriter]write_entry().",
        ),
        def(
            CORE_RT_SRC,
            "core-rt",
            "flush_disk",
            0,
            "    ",
            "impl#[DiskWriter]flush_disk().",
        ),
        def(
            CORE_RT_SRC,
            "core-rt",
            "open",
            0,
            "    ",
            "impl#[FileSink]open().",
        ),
        def(
            CORE_RT_SRC,
            "core-rt",
            "enabled",
            0,
            "    ",
            "impl#[FileSink][Log]enabled().",
        ),
        def(
            CORE_RT_SRC,
            "core-rt",
            "log",
            0,
            "    ",
            "impl#[FileSink][Log]log().",
        ),
        def(
            CORE_RT_SRC,
            "core-rt",
            "flush",
            0,
            "    ",
            "impl#[FileSink][Log]flush().",
        ),
        def(
            CORE_RT_SRC,
            "core-rt",
            "install_file_sink",
            0,
            "",
            "install_file_sink().",
        ),
        def(
            CORE_RT_SRC,
            "core-rt",
            "enabled",
            1,
            "    ",
            "impl#[TestSink][Log]enabled().",
        ),
        def(
            CORE_RT_SRC,
            "core-rt",
            "log",
            1,
            "    ",
            "impl#[TestSink][Log]log().",
        ),
        def(
            CORE_RT_SRC,
            "core-rt",
            "flush",
            1,
            "    ",
            "impl#[TestSink][Log]flush().",
        ),
        def(
            CORE_RT_SRC,
            "core-rt",
            "install_test_capture",
            0,
            "",
            "install_test_capture().",
        ),
        def(
            CORE_RT_SRC,
            "core-rt",
            "enabled",
            2,
            "    ",
            "impl#[FakeSink][Log]enabled().",
        ),
        def(
            CORE_RT_SRC,
            "core-rt",
            "log",
            2,
            "    ",
            "impl#[FakeSink][Log]log().",
        ),
        def(
            CORE_RT_SRC,
            "core-rt",
            "flush",
            2,
            "    ",
            "impl#[FakeSink][Log]flush().",
        ),
        def(
            CORE_RT_SRC,
            "core-rt",
            "install_fake_crate_logger",
            0,
            "",
            "install_fake_crate_logger().",
        ),
        def(
            CORE_RT_SRC,
            "core-rt",
            "run",
            0,
            "    ",
            "impl#[BoxedRunner][Runner]run().",
        ),
        def(
            CORE_RT_SRC,
            "core-rt",
            "run_crate_root_callback",
            0,
            "",
            "run_crate_root_callback().",
        ),
    ];
    defs.sort_by_key(|d| (d.range.start, d.at));

    for d in &defs {
        symbols.insert(
            d.symbol.clone(),
            Info {
                kind: if d.symbol.contains("impl#") {
                    Kind::Method
                } else {
                    Kind::Function
                },
                doc: None,
                sig: None,
            },
        );
    }
    for ty in ["FileSink#", "TestSink#", "FakeSink#", "BoxedRunner#"] {
        symbols.insert(
            sym("core-rt", ty).into(),
            Info {
                kind: Kind::Type,
                doc: None,
                sig: None,
            },
        );
    }

    let mut refs = vec![
        reference(CORE_RT_SRC, log_sym("Log#"), "impl Log for FileSink", 0, 5),
        reference(
            CORE_RT_SRC,
            sym("core-rt", "FileSink#"),
            "impl Log for FileSink",
            0,
            13,
        ),
        reference(
            CORE_RT_SRC,
            sym("core-rt", "impl#[DiskWriter]write_entry()."),
            "write_entry()",
            0,
            0,
        ),
        reference(
            CORE_RT_SRC,
            sym("core-rt", "impl#[DiskWriter]flush_disk()."),
            "flush_disk()",
            0,
            0,
        ),
        reference(
            CORE_RT_SRC,
            sym("core-rt", "FileSink#"),
            "FileSink::open()",
            0,
            0,
        ),
        reference(
            CORE_RT_SRC,
            sym("core-rt", "impl#[FileSink]open()."),
            "FileSink::open()",
            0,
            10,
        ),
        reference(
            CORE_RT_SRC,
            log_sym("set_boxed_logger()."),
            "log::set_boxed_logger(Box::new(sink))",
            0,
            5,
        ),
        reference(
            CORE_RT_SRC,
            box_new_sym(),
            "Box::new(sink)",
            0,
            5,
        ),
        reference(CORE_RT_SRC, log_sym("Log#"), "impl Log for TestSink", 0, 5),
        reference(
            CORE_RT_SRC,
            sym("core-rt", "TestSink#"),
            "impl Log for TestSink",
            0,
            13,
        ),
        reference(
            CORE_RT_SRC,
            log_sym("set_boxed_logger()."),
            "log::set_boxed_logger(Box::new(TestSink))",
            0,
            5,
        ),
        reference(
            CORE_RT_SRC,
            box_new_sym(),
            "Box::new(TestSink)",
            0,
            5,
        ),
        reference(
            CORE_RT_SRC,
            sym("core-rt", "TestSink#"),
            "Box::new(TestSink)",
            0,
            9,
        ),
        reference(CORE_RT_SRC, log_sym("Log#"), "impl Log for FakeSink", 0, 5),
        reference(
            CORE_RT_SRC,
            sym("core-rt", "FakeSink#"),
            "impl Log for FakeSink",
            0,
            13,
        ),
        reference(
            CORE_RT_SRC,
            sym("other-log", "set_boxed_logger()."),
            "other_log::set_boxed_logger(Box::new(FakeSink))",
            0,
            11,
        ),
        reference(
            CORE_RT_SRC,
            box_new_sym(),
            "Box::new(FakeSink)",
            0,
            5,
        ),
        reference(
            CORE_RT_SRC,
            sym("core-rt", "FakeSink#"),
            "Box::new(FakeSink)",
            0,
            9,
        ),
        reference(
            CORE_RT_SRC,
            sym("runner-lib", "Runner#"),
            "impl runner_lib::Runner for BoxedRunner",
            0,
            17,
        ),
        reference(
            CORE_RT_SRC,
            sym("core-rt", "BoxedRunner#"),
            "impl runner_lib::Runner for BoxedRunner",
            0,
            28,
        ),
        reference(
            CORE_RT_SRC,
            sym("runner-lib", "exec_boxed()."),
            "runner_lib::exec_boxed(Box::new(r))",
            0,
            12,
        ),
        reference(CORE_RT_SRC, box_new_sym(), "Box::new(r)", 0, 5),
    ];
    refs.sort_by_key(|r| r.at);

    let mut local_occ: Vec<(Pos, Sym, bool)> = vec![
        (at(CORE_RT_SRC, "let sink =", 0, 4), "local 1".into(), true),
        (
            at(CORE_RT_SRC, "Box::new(sink)", 0, 9),
            "local 1".into(),
            false,
        ),
        (at(CORE_RT_SRC, "let r =", 0, 4), "local 2".into(), true),
        (at(CORE_RT_SRC, "Box::new(r)", 0, 9), "local 2".into(), false),
    ];
    local_occ.sort();
    let locals: Vec<Pos> = local_occ.iter().map(|(p, _, _)| *p).collect();
    let mut local_info = HashMap::new();
    local_info.insert(
        "local 1".into(),
        LocalInfo {
            kind: LocalKind::Variable,
            sig: Some("let sink: FileSink".into()),
        },
    );
    local_info.insert(
        "local 2".into(),
        LocalInfo {
            kind: LocalKind::Variable,
            sig: Some("let r: BoxedRunner".into()),
        },
    );

    Document {
        path: "core-rt/src/lib.rs".into(),
        defs,
        refs,
        locals,
        local_occ,
        local_info,
    }
}

fn build_alt_rt_doc(symbols: &mut HashMap<Sym, Info>) -> Document {
    let mut defs = vec![
        def(
            ALT_RT_SRC,
            "alt-rt",
            "enabled",
            0,
            "    ",
            "impl#[JsonSink][Log]enabled().",
        ),
        def(
            ALT_RT_SRC,
            "alt-rt",
            "log",
            0,
            "    ",
            "impl#[JsonSink][Log]log().",
        ),
        def(
            ALT_RT_SRC,
            "alt-rt",
            "flush",
            0,
            "    ",
            "impl#[JsonSink][Log]flush().",
        ),
        def(
            ALT_RT_SRC,
            "alt-rt",
            "install_json_sink",
            0,
            "",
            "install_json_sink().",
        ),
    ];
    defs.sort_by_key(|d| (d.range.start, d.at));
    for d in &defs {
        symbols.insert(
            d.symbol.clone(),
            Info {
                kind: if d.symbol.contains("impl#") {
                    Kind::Method
                } else {
                    Kind::Function
                },
                doc: None,
                sig: None,
            },
        );
    }
    symbols.insert(
        sym("alt-rt", "JsonSink#").into(),
        Info {
            kind: Kind::Type,
            doc: None,
            sig: None,
        },
    );

    let mut refs = vec![
        reference(ALT_RT_SRC, log_sym("Log#"), "impl Log for JsonSink", 0, 5),
        reference(
            ALT_RT_SRC,
            sym("alt-rt", "JsonSink#"),
            "impl Log for JsonSink",
            0,
            13,
        ),
        reference(
            ALT_RT_SRC,
            log_sym("set_boxed_logger()."),
            "log::set_boxed_logger(Box::new(sink))",
            0,
            5,
        ),
        reference(ALT_RT_SRC, box_new_sym(), "Box::new(sink)", 0, 5),
    ];
    refs.sort_by_key(|r| r.at);

    let mut local_occ: Vec<(Pos, Sym, bool)> = vec![
        (at(ALT_RT_SRC, "let sink =", 0, 4), "local 1".into(), true),
        (
            at(ALT_RT_SRC, "Box::new(sink)", 0, 9),
            "local 1".into(),
            false,
        ),
    ];
    local_occ.sort();
    let locals: Vec<Pos> = local_occ.iter().map(|(p, _, _)| *p).collect();
    let mut local_info = HashMap::new();
    local_info.insert(
        "local 1".into(),
        LocalInfo {
            kind: LocalKind::Variable,
            sig: Some("let sink: JsonSink".into()),
        },
    );

    Document {
        path: "alt-rt/src/lib.rs".into(),
        defs,
        refs,
        locals,
        local_occ,
        local_info,
    }
}

fn bin_doc(
    path: &str,
    pkg: &str,
    src: &str,
    refs: Vec<Ref>,
    symbols: &mut HashMap<Sym, Info>,
) -> Document {
    let d = def(src, pkg, "main", 0, "", "main().");
    symbols.insert(
        d.symbol.clone(),
        Info {
            kind: Kind::Function,
            doc: None,
            sig: None,
        },
    );
    let mut refs = refs;
    refs.sort_by_key(|r| r.at);
    Document {
        path: path.into(),
        defs: vec![d],
        refs,
        locals: Vec::new(),
        local_occ: Vec::new(),
        local_info: HashMap::new(),
    }
}

fn build_test_capture_doc(symbols: &mut HashMap<Sym, Info>) -> Document {
    let mut defs = vec![
        def(
            TEST_CAPTURE_SRC,
            "app-alpha",
            "enabled",
            0,
            "    ",
            "impl#[CaptureSink][Log]enabled().",
        ),
        def(
            TEST_CAPTURE_SRC,
            "app-alpha",
            "log",
            0,
            "    ",
            "impl#[CaptureSink][Log]log().",
        ),
        def(
            TEST_CAPTURE_SRC,
            "app-alpha",
            "flush",
            0,
            "    ",
            "impl#[CaptureSink][Log]flush().",
        ),
        def(
            TEST_CAPTURE_SRC,
            "app-alpha",
            "captures_logs",
            0,
            "",
            "captures_logs().",
        ),
    ];
    defs.sort_by_key(|d| (d.range.start, d.at));
    for d in &defs {
        symbols.insert(
            d.symbol.clone(),
            Info {
                kind: if d.symbol.contains("impl#") {
                    Kind::Method
                } else {
                    Kind::Function
                },
                doc: None,
                sig: None,
            },
        );
    }
    symbols.insert(
        sym("app-alpha", "CaptureSink#").into(),
        Info {
            kind: Kind::Type,
            doc: None,
            sig: None,
        },
    );
    symbols.insert(
        sym("app-alpha", "CAPTURE.").into(),
        Info {
            kind: Kind::Static,
            doc: None,
            sig: Some("static CAPTURE: CaptureSink".into()),
        },
    );
    let mut refs = vec![
        reference(
            TEST_CAPTURE_SRC,
            log_sym("Log#"),
            "impl Log for CaptureSink",
            0,
            5,
        ),
        reference(
            TEST_CAPTURE_SRC,
            sym("app-alpha", "CaptureSink#"),
            "impl Log for CaptureSink",
            0,
            13,
        ),
        reference(
            TEST_CAPTURE_SRC,
            log_sym("set_logger()."),
            "log::set_logger(&CAPTURE)",
            0,
            5,
        ),
        reference(
            TEST_CAPTURE_SRC,
            sym("app-alpha", "CAPTURE."),
            "&CAPTURE",
            0,
            1,
        ),
        reference(
            TEST_CAPTURE_SRC,
            sym("core-rt", "install_test_capture()."),
            "install_test_capture()",
            0,
            0,
        ),
    ];
    refs.sort_by_key(|r| r.at);
    Document {
        path: "app-alpha/tests/capture.rs".into(),
        defs,
        refs,
        locals: Vec::new(),
        local_occ: Vec::new(),
        local_info: HashMap::new(),
    }
}

fn pkg(name: &str, kind: &str, src_path: &str, deps: &[&str]) -> Package {
    Package {
        name: name.into(),
        dir: name.into(),
        description: None,
        targets: vec![Target {
            name: name.replace('-', "_"),
            kind: vec![kind.into()],
            src_path: src_path.into(),
            optional_feature: false,
            ..Default::default()
        }],
        deps: Some(deps.iter().map(|s| (*s).to_string()).collect()),
        dev_deps: Some(Vec::new()),
        ..Default::default()
    }
}

#[test]
fn runtime_logger_connects_in_matching_program_without_flush_or_test_leakage() {
    let mut symbols = HashMap::new();
    let documents = vec![
        build_core_rt_doc(&mut symbols),
        build_alt_rt_doc(&mut symbols),
        bin_doc(
            "app-alpha/src/main.rs",
            "app-alpha",
            APP_ALPHA_SRC,
            vec![
                reference(
                    APP_ALPHA_SRC,
                    sym("core-rt", "install_file_sink()."),
                    "install_file_sink()",
                    0,
                    0,
                ),
                reference(
                    APP_ALPHA_SRC,
                    sym("core-rt", "install_fake_crate_logger()."),
                    "install_fake_crate_logger()",
                    0,
                    0,
                ),
                reference(
                    APP_ALPHA_SRC,
                    log_sym("macros/info!"),
                    "log::info!",
                    0,
                    5,
                ),
                reference(
                    APP_ALPHA_SRC,
                    sym("other-log", "macros/info!"),
                    "other_log::info!",
                    0,
                    11,
                ),
            ],
            &mut symbols,
        ),
        build_test_capture_doc(&mut symbols),
        bin_doc(
            "app-beta/src/main.rs",
            "app-beta",
            APP_BETA_SRC,
            vec![
                reference(
                    APP_BETA_SRC,
                    sym("alt-rt", "install_json_sink()."),
                    "install_json_sink()",
                    0,
                    0,
                ),
                reference(
                    APP_BETA_SRC,
                    log_sym("macros/warn!"),
                    "log::warn!",
                    0,
                    5,
                ),
            ],
            &mut symbols,
        ),
        bin_doc(
            "app-silent/src/main.rs",
            "app-silent",
            APP_SILENT_SRC,
            vec![reference(
                APP_SILENT_SRC,
                log_sym("macros/info!"),
                "log::info!",
                0,
                5,
            )],
            &mut symbols,
        ),
        bin_doc(
            "app-other-only/src/main.rs",
            "app-other-only",
            APP_OTHER_ONLY_SRC,
            vec![
                reference(
                    APP_OTHER_ONLY_SRC,
                    sym("core-rt", "install_file_sink()."),
                    "install_file_sink()",
                    0,
                    0,
                ),
                reference(
                    APP_OTHER_ONLY_SRC,
                    sym("other-log", "macros/info!"),
                    "other_log::info!",
                    0,
                    11,
                ),
            ],
            &mut symbols,
        ),
    ];

    let ws = Workspace {
        packages: vec![
            pkg("alt-rt", "lib", "alt-rt/src/lib.rs", &[]),
            pkg("app-alpha", "bin", "app-alpha/src/main.rs", &["core-rt"]),
            pkg(
                "app-beta",
                "bin",
                "app-beta/src/main.rs",
                &["core-rt", "alt-rt"],
            ),
            pkg(
                "app-other-only",
                "bin",
                "app-other-only/src/main.rs",
                &["core-rt"],
            ),
            pkg("app-silent", "bin", "app-silent/src/main.rs", &["core-rt"]),
            pkg("core-rt", "lib", "core-rt/src/lib.rs", &[]),
        ],
    };
    let index = Index { documents, symbols };
    let read = |p: &str| match p {
        "core-rt/src/lib.rs" => Some(CORE_RT_SRC.to_string()),
        "alt-rt/src/lib.rs" => Some(ALT_RT_SRC.to_string()),
        "app-alpha/src/main.rs" => Some(APP_ALPHA_SRC.to_string()),
        "app-alpha/tests/capture.rs" => Some(TEST_CAPTURE_SRC.to_string()),
        "app-beta/src/main.rs" => Some(APP_BETA_SRC.to_string()),
        "app-silent/src/main.rs" => Some(APP_SILENT_SRC.to_string()),
        "app-other-only/src/main.rs" => Some(APP_OTHER_ONLY_SRC.to_string()),
        _ => None,
    };

    let (atlas, _) = atlas_extract::extract(&Input {
        index: &index,
        workspace: &ws,
        read: &read,
        repo: Repo {
            name: "log-demo".into(),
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

    let edge = |from: &str, to: &str| {
        atlas
            .base
            .edges
            .iter()
            .find(|e| e.from == from && e.to == to)
    };
    let reachable_from = |root: &str| -> HashSet<String> {
        let mut seen = HashSet::from([root.to_string()]);
        let mut stack = vec![root.to_string()];
        while let Some(u) = stack.pop() {
            for e in atlas.base.edges.iter().filter(|e| e.from == u) {
                if seen.insert(e.to.clone()) {
                    stack.push(e.to.clone());
                }
            }
        }
        seen
    };

    // 1. Positive: app_alpha::main -> <FileSink as Log>::log (dyn, inferred) -> DiskWriter::write_entry
    let alpha_log = edge("app_alpha::main", "core_rt::<FileSink as Log>::log")
        .expect("app_alpha::main should connect to FileSink::log");
    assert_eq!(alpha_log.kind, EdgeKind::Dyn);
    assert_eq!(alpha_log.conf, Some(Confidence::Inferred));
    assert_eq!(alpha_log.via.as_deref(), Some("log::info!"));

    let alpha_reach = reachable_from("app_alpha::main");
    assert!(alpha_reach.contains("core_rt::DiskWriter::write_entry"));

    // 2. Negative: normal emission must never connect to flush, and registration itself must not
    // create edges to log/enabled/flush.
    assert!(edge("app_alpha::main", "core_rt::<FileSink as Log>::flush").is_none());
    assert!(!alpha_reach.contains("core_rt::<FileSink as Log>::flush"));
    assert!(!alpha_reach.contains("core_rt::DiskWriter::flush_disk"));
    assert!(edge("core_rt::install_file_sink", "core_rt::<FileSink as Log>::log").is_none());
    assert!(edge("core_rt::install_file_sink", "core_rt::<FileSink as Log>::flush").is_none());

    // 3. Negative: test loggers (integration test CaptureSink and uncalled TestSink) and
    // other-crate FakeSink must not be connected from app_alpha::main.
    assert!(edge("app_alpha::main", "core_rt::<TestSink as Log>::log").is_none());
    assert!(edge("app_alpha::main", "core_rt::<FakeSink as Log>::log").is_none());
    assert!(!alpha_reach.iter().any(|f| f.contains("CaptureSink")));
    assert!(!alpha_reach.iter().any(|f| f.contains("TestSink")));
    assert!(!alpha_reach.iter().any(|f| f.contains("FakeSink")));

    // 4. Program isolation: app_beta connects only to JsonSink::log (not FileSink::log),
    // app_alpha does not connect to JsonSink::log, app_silent connects to neither.
    assert!(edge("app_alpha::main", "alt_rt::<JsonSink as Log>::log").is_none());
    let beta_log = edge("app_beta::main", "alt_rt::<JsonSink as Log>::log")
        .expect("app_beta::main should connect to JsonSink::log");
    assert_eq!(beta_log.kind, EdgeKind::Dyn);
    assert_eq!(beta_log.conf, Some(Confidence::Inferred));
    assert!(edge("app_beta::main", "core_rt::<FileSink as Log>::log").is_none());
    assert!(edge("app_silent::main", "core_rt::<FileSink as Log>::log").is_none());
    assert!(edge("app_silent::main", "alt_rt::<JsonSink as Log>::log").is_none());

    // 5. Negative: other_log::info! in a program that registered FileSink does not emit a log edge.
    assert!(edge("app_other_only::main", "core_rt::<FileSink as Log>::log").is_none());

    // 6. Positive: non-log crate-root library trait callback with Box::new(r) still works.
    let cb = edge(
        "core_rt::run_crate_root_callback",
        "core_rt::<BoxedRunner as Runner>::run",
    )
    .expect("crate-root library callback with Box::new should connect");
    assert_eq!(cb.kind, EdgeKind::Dyn);
    assert_eq!(cb.conf, Some(Confidence::Inferred));
}

#[test]
fn logger_registration_only_creates_no_write_path() {
    let mut symbols = HashMap::new();
    let documents = vec![
        build_core_rt_doc(&mut symbols),
        bin_doc(
            "app-reg-only/src/main.rs",
            "app-reg-only",
            REG_ONLY_MAIN_SRC,
            vec![reference(
                REG_ONLY_MAIN_SRC,
                sym("core-rt", "install_file_sink()."),
                "install_file_sink()",
                0,
                0,
            )],
            &mut symbols,
        ),
    ];
    let ws = Workspace {
        packages: vec![
            pkg(
                "app-reg-only",
                "bin",
                "app-reg-only/src/main.rs",
                &["core-rt"],
            ),
            pkg("core-rt", "lib", "core-rt/src/lib.rs", &[]),
        ],
    };
    let index = Index { documents, symbols };
    let read = |p: &str| match p {
        "core-rt/src/lib.rs" => Some(CORE_RT_SRC.to_string()),
        "app-reg-only/src/main.rs" => Some(REG_ONLY_MAIN_SRC.to_string()),
        _ => None,
    };

    let (atlas, _) = atlas_extract::extract(&Input {
        index: &index,
        workspace: &ws,
        read: &read,
        repo: Repo {
            name: "reg-only".into(),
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

    assert!(
        atlas
            .base
            .edges
            .iter()
            .all(|e| e.to != "core_rt::<FileSink as Log>::log"
                && e.to != "core_rt::<FileSink as Log>::flush"
                && e.to != "core_rt::<FileSink as Log>::enabled"),
        "registration without emission must not create incoming edges to FileSink Log methods: {:?}",
        atlas.base.edges
    );
    let mut seen = HashSet::from(["app_reg_only::main".to_string()]);
    let mut stack = vec!["app_reg_only::main".to_string()];
    while let Some(u) = stack.pop() {
        for e in atlas.base.edges.iter().filter(|e| e.from == u) {
            if seen.insert(e.to.clone()) {
                stack.push(e.to.clone());
            }
        }
    }
    assert!(!seen.contains("core_rt::<FileSink as Log>::log"));
    assert!(!seen.contains("core_rt::<FileSink as Log>::flush"));
    assert!(!seen.contains("core_rt::DiskWriter::write_entry"));
    assert!(!seen.contains("core_rt::DiskWriter::flush_disk"));
}
