//! C7: Tcl scripts matched by `[tcl] test_globs` become tests, not graph functions.
use atlas_model::schema::Atlas;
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
fn tcl_test_scripts_become_tests_with_handler_entries() {
    if atlas_cpp::libclang_available().is_err() {
        eprintln!("SKIP: libclang unavailable");
        return;
    }
    let dir = temp_dir("stage2-tcl-tests");
    write(
        &dir,
        "atlas.toml",
        "[tcl]\ntest_globs = [\"tests/**/*.tcl\"]\n",
    );
    write(
        &dir,
        "src/app.cpp",
        r#"struct Tcl_Interp;
struct Tcl_Obj;
typedef int (*Handler)(void*, Tcl_Interp*, int, Tcl_Obj* const[]);
void Tcl_CreateObjCommand(Tcl_Interp*, const char*, Handler, void*, void*);
static int run_cmd(void*, Tcl_Interp*, int, Tcl_Obj* const[]) { return 0; }
static int load_cmd(void*, Tcl_Interp*, int, Tcl_Obj* const[]) { return 0; }
static int save_cmd(void*, Tcl_Interp*, int, Tcl_Obj* const[]) { return 0; }
static int idle_cmd(void*, Tcl_Interp*, int, Tcl_Obj* const[]) { return 0; }
int App_Init(Tcl_Interp* interp) {
    Tcl_CreateObjCommand(interp, "run", run_cmd, nullptr, nullptr);
    Tcl_CreateObjCommand(interp, "load_design", load_cmd, nullptr, nullptr);
    Tcl_CreateObjCommand(interp, "save_design", save_cmd, nullptr, nullptr);
    Tcl_CreateObjCommand(interp, "idle", idle_cmd, nullptr, nullptr);
    return 0;
}
int main() { return App_Init(nullptr); }
"#,
    );
    write(&dir, "scripts/app.tcl", "proc start {} { run }\nstart\n");
    write(
        &dir,
        "tests/smoke.tcl",
        r#"load_design top
if {[info exists env(FULL)]} {
    run
}
foreach name {a b} {
    save_design $name
}
puts done
"#,
    );
    let (atlas, _, data) = build(&dir);
    let functions = &atlas.base.functions;
    assert!(functions.iter().any(|f| f.file == "scripts/app.tcl"));
    assert!(!functions.iter().any(|f| f.file == "tests/smoke.tcl"));
    let id = |name: &str| {
        let found = functions.iter().find(|f| f.name == name);
        found
            .unwrap_or_else(|| panic!("no function {name}"))
            .id
            .clone()
    };
    let tests = atlas.tests.as_deref().expect("tests");
    let test = tests
        .iter()
        .find(|t| t.name == "tests/smoke")
        .expect("smoke test");
    let mut entry = vec![id("load_cmd"), id("run_cmd"), id("save_cmd")];
    entry.sort();
    assert_eq!(test.entry.as_deref(), Some(entry.as_slice()));
    assert_eq!(test.framework.as_deref(), Some("tcl"));
    assert_eq!(
        test.input_files.as_deref(),
        Some(&["tests/smoke.tcl".to_owned()][..])
    );
    assert_valid(&data);
    let _ = std::fs::remove_dir_all(&dir);
}
