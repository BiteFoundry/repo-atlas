//! C8: configured registrars, app variables and messages become `Atlas.surfaces`.
use atlas_model::schema::{Atlas, EdgeKind};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::Command;

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_repo-atlas"))
}

fn write(root: &Path, rel: &str, body: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    std::fs::write(path, body).expect("write");
}

/// Builds `src/app.cpp` of the fixture; the atlas, the build's stderr and the data file.
fn build(dir: &Path) -> (Atlas, String, PathBuf) {
    let root = std::fs::canonicalize(dir).expect("canon");
    let src = root.join("src/app.cpp").display().to_string();
    let cc = json!([{
        "directory": root.display().to_string(),
        "file": src,
        "arguments": ["clang++", "-std=c++17", "-c", src]
    }]);
    let cc_path = root.join("compile_commands.json");
    std::fs::write(&cc_path, cc.to_string()).expect("write cc");
    let out = root.join("atlas-data.json");
    let output = Command::new(bin())
        .arg("build")
        .arg(&root)
        .arg("--compile-commands")
        .arg(&cc_path)
        .args(["--no-cache", "--jobs", "1", "--out"])
        .arg(&out)
        .output()
        .expect("run repo-atlas");
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "repo-atlas failed:\n{stderr}");
    let text = std::fs::read_to_string(&out).expect("read out");
    (Atlas::from_json(&text).expect("parse atlas"), stderr, out)
}

fn assert_valid(data: &Path) {
    let result = Command::new(bin())
        .arg("validate")
        .arg(data)
        .output()
        .expect("run validate");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stdout)
    );
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("atlas-cli-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn configured_surfaces_are_extracted_beside_main() {
    if atlas_cpp::libclang_available().is_err() {
        eprintln!("SKIP: libclang unavailable");
        return;
    }
    let dir = temp_dir("stage2-surfaces");
    write(
        &dir,
        "atlas.toml",
        r#"[[cpp.command_registrars]]
function = "register_*"
name_arg = 0
handler_arg = 1

[cpp.app_vars]
define_fns = ["app::define_var"]
read_fns = ["read_var"]
check_arg = 2

[cpp.messages]
emit_fns = ["emit_msg"]
"#,
    );
    write(
        &dir,
        "src/app.cpp",
        r#"typedef int (*Handler)(int);
typedef bool (*Check)(const char*);
void register_cmd(const char* name, Handler handler);
namespace app { void define_var(const char* name, int initial, Check check); }
int read_var(const char* name);
enum MsgId { MSG_START, MSG_DONE };
void emit_msg(MsgId id);
void emit_msg(const char* id);

static bool check_depth(const char*) { return true; }
static int report_cmd(int) {
    emit_msg(MSG_DONE);
    return read_var("max_depth");
}
static void warn() { emit_msg("W-001"); }

void init(const char* dynamic, int code) {
    register_cmd("report_timing", report_cmd);
    register_cmd(dynamic, report_cmd);
    app::define_var("max_depth", 3, check_depth);
    emit_msg(static_cast<MsgId>(code));
}

int main() {
    init("late", 0);
    warn();
    return 0;
}
"#,
    );
    let (atlas, stderr, data) = build(&dir);
    let id = |name: &str| {
        let found = atlas.base.functions.iter().find(|f| f.name == name);
        found
            .unwrap_or_else(|| panic!("no function {name}"))
            .id
            .clone()
    };
    let surfaces = atlas.surfaces.as_deref().expect("surfaces");
    let shown: Vec<_> = surfaces
        .iter()
        .map(|s| (&*s.kind, &*s.name, s.handlers.clone(), s.detail.as_deref()))
        .collect();
    let mut var_handlers = vec![id("check_depth"), id("init"), id("report_cmd")];
    var_handlers.sort();
    assert_eq!(
        shown,
        [
            ("app_var", "max_depth", var_handlers, Some("write_check")),
            ("message", "MSG_DONE", vec![id("report_cmd")], None),
            ("message", "W-001", vec![id("warn")], None),
            ("tcl_command", "report_timing", vec![id("report_cmd")], None),
        ]
    );
    let var = &surfaces[0];
    assert!(
        var.reg
            .as_deref()
            .is_some_and(|r| r.starts_with("src/app.cpp:"))
    );
    // the definition is the variable's site, not the read above it
    let define_line = var
        .reg
        .as_deref()
        .and_then(|r| r.rsplit_once(':'))
        .expect("reg")
        .1;
    assert_eq!(define_line, "20");

    // a write-check callback is a handler of the surface, not something the registrar calls
    let (init, check) = (id("init"), id("check_depth"));
    assert!(
        !atlas
            .base
            .edges
            .iter()
            .any(|e| e.from == init && e.to == check && e.kind == EdgeKind::Call),
        "{:#?}",
        atlas.base.edges
    );

    let commands = &atlas.base.commands;
    assert!(
        commands.iter().any(|c| c.id.starts_with("bin:")),
        "{commands:#?}"
    );
    let cmd = commands.iter().find(|c| c.verb == "CMD").expect("Tcl CMD");
    assert_eq!(
        (&*cmd.label, &cmd.root),
        ("report_timing", &id("report_cmd"))
    );

    // `register_cmd(dynamic, ..)` and `emit_msg(static_cast<MsgId>(code))`
    assert!(stderr.contains("비리터럴 등록/참조 2건"), "{stderr}");
    assert_valid(&data);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn app_vars_and_messages_without_tcl_commands_are_surfaces() {
    if atlas_cpp::libclang_available().is_err() {
        eprintln!("SKIP: libclang unavailable");
        return;
    }
    let dir = temp_dir("stage2-surfaces-no-tcl");
    write(
        &dir,
        "atlas.toml",
        r#"[cpp.app_vars]
define_fns = ["define_var"]
read_fns = ["read_var"]

[cpp.messages]
emit_fns = ["emit_msg"]
"#,
    );
    write(
        &dir,
        "src/app.cpp",
        r#"void define_var(const char* name, int initial);
int read_var(const char* name);
void emit_msg(const char* id);

static int report() {
    emit_msg("MSG_DONE");
    return read_var("depth");
}

int main() {
    define_var("depth", 3);
    return report();
}
"#,
    );
    // a Tcl script with nothing registered to reach it stays out of the graph
    write(
        &dir,
        "scripts/show.tcl",
        "proc show {} { puts depth }\nshow\n",
    );
    let (atlas, _, data) = build(&dir);
    let id = |name: &str| {
        let found = atlas.base.functions.iter().find(|f| f.name == name);
        found
            .unwrap_or_else(|| panic!("no function {name}"))
            .id
            .clone()
    };
    let shown: Vec<_> = atlas
        .surfaces
        .as_deref()
        .expect("surfaces")
        .iter()
        .map(|s| (&*s.kind, &*s.name, s.handlers.clone()))
        .collect();
    let mut var_handlers = vec![id("main"), id("report")];
    var_handlers.sort();
    assert_eq!(
        shown,
        [
            ("app_var", "depth", var_handlers),
            ("message", "MSG_DONE", vec![id("report")]),
        ]
    );
    assert!(
        !atlas
            .base
            .functions
            .iter()
            .any(|f| f.file.ends_with(".tcl"))
    );
    assert_valid(&data);
    let _ = std::fs::remove_dir_all(&dir);
}
