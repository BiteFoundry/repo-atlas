use atlas_extract::index::{Def, Document, Info, Kind, LocalInfo, LocalKind, Pos, Range, Ref, Sym};
use atlas_extract::workspace::{Package, Target};
use std::collections::HashMap;

pub(super) const CORE_RT_SRC: &str = r#"use log::{Log, Metadata, Record};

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

pub(super) const ALT_RT_SRC: &str = r#"use log::{Log, Metadata, Record};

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

pub(super) const APP_ALPHA_SRC: &str = r#"fn main() {
    core_rt::install_file_sink();
    core_rt::install_fake_crate_logger();
    log::info!("booting alpha");
    other_log::info!("unrelated crate macro");
}
"#;

pub(super) const APP_BETA_SRC: &str = r#"fn main() {
    alt_rt::install_json_sink();
    log::warn!("booting beta");
}
"#;

pub(super) const APP_SILENT_SRC: &str = r#"fn main() {
    log::info!("no logger installed");
}
"#;

pub(super) const APP_OTHER_ONLY_SRC: &str = r#"fn main() {
    core_rt::install_file_sink();
    other_log::info!("not log crate");
}
"#;

pub(super) const TEST_CAPTURE_SRC: &str = r#"use log::{Log, Metadata, Record};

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

pub(super) const REG_ONLY_MAIN_SRC: &str = r#"fn main() {
    core_rt::install_file_sink();
}
"#;

fn at(src: &str, needle: &str, n: usize, skip: u32) -> Pos {
    let i = src.match_indices(needle).nth(n).expect(needle).0;
    let line = src[..i].matches('\n').count() as u32;
    let col = (i - src[..i].rfind('\n').map_or(0, |j| j + 1)) as u32 + skip;
    Pos { line, col }
}

pub(super) fn sym(pkg: &str, desc: &str) -> String {
    format!("rust-analyzer cargo {pkg} 0.1.0 {desc}")
}

pub(super) fn log_sym(desc: &str) -> String {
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

pub(super) fn reference(src: &str, symbol: String, needle: &str, n: usize, skip: u32) -> Ref {
    Ref {
        symbol: symbol.into(),
        at: at(src, needle, n, skip),
    }
}

pub(super) fn build_core_rt_doc(symbols: &mut HashMap<Sym, Info>) -> Document {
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
        reference(CORE_RT_SRC, box_new_sym(), "Box::new(sink)", 0, 5),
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
        reference(CORE_RT_SRC, box_new_sym(), "Box::new(TestSink)", 0, 5),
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
        reference(CORE_RT_SRC, box_new_sym(), "Box::new(FakeSink)", 0, 5),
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
        (
            at(CORE_RT_SRC, "Box::new(r)", 0, 9),
            "local 2".into(),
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

pub(super) fn build_alt_rt_doc(symbols: &mut HashMap<Sym, Info>) -> Document {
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

pub(super) fn bin_doc(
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

pub(super) fn build_test_capture_doc(symbols: &mut HashMap<Sym, Info>) -> Document {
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

pub(super) fn pkg(name: &str, kind: &str, src_path: &str, deps: &[&str]) -> Package {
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
