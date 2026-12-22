//! Exercise the CLI, including the frozen workspace indexer. Only the P4 transport,
//! agent and site tools are fixtures. The custom launcher is deliberately transparent.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::OnceLock,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const SOURCE: &str = "product/core/hot path.cc";
const HELPER: &str = r###"
use std::{
    env, fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Command, exit},
    thread,
    time::Duration,
};

fn read(p: impl AsRef<Path>) -> String {
    fs::read_to_string(p).unwrap()
}
fn input() -> String {
    let mut s = String::new();
    io::stdin().read_to_string(&mut s).unwrap();
    s
}
fn forbidden(name: &str) -> ! {
    fs::write(env::var("TRIPWIRE").unwrap(), name).unwrap();
    panic!("forbidden {name}")
}
fn p4(args: &[String], dir: &Path, mode: &str) {
    let a: Vec<_> = args.iter().map(String::as_str).collect();
    let a = a.strip_prefix(&["-c", "demo"]).unwrap_or(&a);
    let op = match a {
        ["-ztag", "-Mj", "info"] => "info",
        ["-ztag", "-Mj", "client", "-o"] => "client",
        ["-ztag", "-Mj", "changes", "-s", "shelved", "-c", "demo"] => "changes",
        [
            "-ztag",
            "-Mj",
            "-x",
            "-",
            op @ ("have" | "where" | "files" | "opened"),
        ] => op,
        ["-ztag", "-Mj", "-x", "-", "reconcile", "-n"] => "reconcile",
        ["-ztag", "-Mj", "-x", "-", "fstat", "-Ol", "-T", _] => "fstat",
        ["-ztag", "-G", "-x", "-", "print"] => "print",
        _ => forbidden(&args.join(" ")),
    };
    let paths = input();
    let log = dir.join("calls");
    let again = read(&log).contains("reconcile ");
    writeln!(
        fs::OpenOptions::new().append(true).open(log).unwrap(),
        "{} {}",
        op,
        paths.replace('\n', " ")
    )
    .unwrap();
    if mode == "offline" && op == "info" {
        exit(1)
    }
    let response = match op {
        "where" if !paths.starts_with("//depot/") => "scope",
        "reconcile" if again && mode == "drift" => "drift",
        _ => op,
    };
    io::stdout()
        .write_all(&fs::read(dir.join(response)).unwrap())
        .unwrap();
}
fn isolated() {
    let root = PathBuf::from(env::var("ORIGINAL").unwrap());
    assert!(
        fs::File::options()
            .write(true)
            .open(root.join(".p4config"))
            .is_err()
    );
    assert!(fs::read(PathBuf::from(env::var("HOME").unwrap()).join(".p4tickets")).is_err());
    assert_ne!(
        fs::read_link("/proc/self/ns/net").unwrap(),
        Path::new(&env::var("HOST_NET").unwrap())
    );
    assert!(std::net::TcpStream::connect(env::var("LISTENER").unwrap()).is_err());
    assert!(
        fs::File::options()
            .write(true)
            .open("shared/support/math.h")
            .is_err()
    );
}
fn main() {
    let mut a: Vec<String> = env::args().collect();
    let dir = PathBuf::from(env::var("FIXTURE").unwrap());
    let m = env::var("SCENARIO").unwrap();
    let mode = m.as_str();
    match Path::new(&a[0]).file_stem().unwrap().to_str().unwrap() {
        "git" | "cmake" => forbidden(&a[0]),
        "p4" => return p4(&a[1..], &dir, mode),
        _ => (),
    }
    if a[1] == "launch" {
        // Dispatch fixture commands in-process to keep paired trials cheap on Windows.
        if Path::new(&a[2]).file_stem().unwrap() == "fixture" {
            a.drain(..2);
        } else {
            exit(
                Command::new(&a[2])
                    .args(&a[3..])
                    .status()
                    .unwrap()
                    .code()
                    .unwrap_or(1),
            )
        }
    }
    let src = match mode {
        "modules" => "product/modA/hot path.cc",
        "adjacent" => "product/core/math.cpp",
        _ => "product/core/hot path.cc",
    };
    let other = "product/core/other.cc";
    match a[1].as_str() {
        "agent" => {
            let prompt = input();
            if mode == "isolate" {
                isolated()
            }
            assert_eq!(read("shared/support/math.h"), "// external");
            if mode == "link" {
                assert_eq!(read("product/support/math.h"), "// external");
                #[cfg(unix)]
                assert_eq!(read("shared/support/alias.h"), "// external");
                #[cfg(windows)]
                fs::remove_dir("product/support").unwrap();
                #[cfg(unix)]
                fs::remove_file("product/support").unwrap();
                return;
            }
            if mode == "unmapped" {
                fs::create_dir_all("product/local_only").unwrap();
                fs::write("product/local_only/new.cc", "changed").unwrap();
                return;
            }
            if matches!(mode, "external" | "locked" | "via-link") {
                let p = match mode {
                    "locked" => "product/public/x.h",
                    "via-link" => "product/public/alias.h",
                    _ => "shared/support/math.h",
                };
                let target = if mode == "via-link" { "shared/support/math.h" } else { p };
                let mut perm = fs::metadata(target).unwrap().permissions();
                perm.set_readonly(false);
                fs::set_permissions(target, perm).unwrap();
                fs::write(p, "changed").unwrap();
                return;
            }
            let path = if prompt.lines().next().unwrap().contains("other.cc") {
                other
            } else {
                src
            };
            let mut data = read(path);
            if mode == "crash" && data.contains("gain") && !dir.join("continue").exists() {
                fs::write(dir.join("blocked"), "round two").unwrap();
                for _ in 0..300 {
                    if dir.join("continue").exists() {
                        return;
                    }
                    thread::sleep(Duration::from_millis(50));
                }
                exit(9)
            }
            let mark = if prompt.contains("Arm slot-1-") {
                "slow"
            } else {
                "fast"
            };
            data.push_str(&format!(" // gain {mark}"));
            fs::write(path, data).unwrap();
        }
        "gen" => fs::write(
            &a[2],
            if mode == "leak" {
                format!(
                    "#include \"{}/product/public/x.h\"\n",
                    env::var("ORIGINAL").unwrap()
                )
            } else {
                "// clean".into()
            },
        )
        .unwrap(),
        "build" => {
            if mode == "isolate" {
                isolated()
            } else {
                fs::write(dir.join("built"), "yes").unwrap()
            }
            let code = read(src) + &fs::read_to_string(other).unwrap_or_default();
            let cost = 100
                - 20 * code.matches("gain fast").count()
                - 10 * code.matches("gain slow").count();
            fs::write(&a[2], cost.to_string()).unwrap();
        }
        "child" => {
            fs::write(dir.join("started"), "").unwrap();
            thread::sleep(Duration::from_secs(3));
            fs::write(dir.join("escaped"), "").unwrap();
        }
        "test" => {
            let cost = read(&a[2]);
            let changed = cost != "100";
            if changed && mode == "timeout" {
                Command::new(&a[0]).arg("child").status().unwrap();
                return;
            }
            if mode.starts_with("ctest") {
                let (first, second) = match (changed, mode) {
                    (true, "ctest-swap") => ("", "<failure/>"),
                    (true, "ctest-time") => ("<failure message='Timeout'/>", ""),
                    (true, "ctest-error") => ("<failure message='SEGFAULT'/>", ""),
                    _ => ("<failure/>", ""),
                };
                fs::write(&a[3],format!("<testsuite name='unit'><testcase name='T1'>{first}</testcase><testcase name='T2'>{second}</testcase></testsuite>")).unwrap();
                exit(8)
            }
            let report = match (changed, mode) {
                (true, "missing") => r#"{"tests":[{"name":"other","status":"pass"}]}"#,
                (true, "fail") | (true, "stack-fail") if mode == "fail" || cost == "70" => {
                    r#"{"tests":[{"name":"T1","status":"fail"}]}"#
                }
                _ => r#"{"tests":[{"name":"T1","status":"pass"}]}"#,
            };
            fs::write(&a[3], report).unwrap()
        }
        "oracle" => {
            let wrong =
                read(&a[2]) != "100" && matches!(mode, "file-equal" | "stdout-equal" | "custom");
            let out = if wrong { "wrong" } else { "ok" };
            println!("{out}");
            fs::write(&a[3], out).unwrap();
        }
        "compare" => {
            if read(&a[2]) != read(&a[3]) {
                exit(1)
            }
        }
        "measure" => {
            let mut cost = read(&a[2]);
            for p in [&a[3], &a[4]] {
                assert!(fs::metadata(p).unwrap().permissions().readonly());
                if mode == "isolate" {
                    assert!(fs::File::options().write(true).open(p).is_err())
                }
            }
            assert!(read(&a[5]).contains("oracle"));
            fs::write(&a[6], "ok").unwrap();
            if cost != "100" && a[7] == "holdout" {
                cost = "200".into()
            }
            let metrics = match (cost.as_str(), mode) {
                ("100", _) => r#"{"time_wall_clock":100,"instructions":100}"#.into(),
                (_, "nonzero") => exit(7),
                (_, "no-ins") => r#"{"time_wall_clock":50}"#.into(),
                (_, "no-wall") => r#"{"instructions":50}"#.into(),
                (_, "negative") => r#"{"time_wall_clock":-1,"instructions":50}"#.into(),
                (_, "zero") => r#"{"time_wall_clock":0,"instructions":50}"#.into(),
                (_, "nan") => r#"{"time_wall_clock":NaN,"instructions":50}"#.into(),
                _ => format!(r#"{{"time_wall_clock":{cost},"instructions":{cost}}}"#),
            };
            fs::write(&a[8], metrics).unwrap();
        }
        _ => panic!("{a:?}"),
    }
}
"###;

fn read(p: impl AsRef<Path>) -> String {
    fs::read_to_string(p).unwrap()
}
fn value(p: impl AsRef<Path>) -> Value {
    serde_json::from_str(&read(p)).unwrap()
}
fn sha(file: PathBuf) -> String {
    Sha256::digest(fs::read(file).unwrap())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn success(out: Output) -> String {
    assert!(
        out.status.success(),
        "{} {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}
fn exe(name: &str) -> String {
    format!("{name}{}", env::consts::EXE_SUFFIX)
}
fn control() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let bin = env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join(exe("repo-atlas"));
        if bin.is_file() {
            return bin;
        }
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let out = Command::new(env!("CARGO"))
            .current_dir(root)
            .args([
                "build",
                "--locked",
                "-p",
                "atlas-cli",
                "--bin",
                "repo-atlas",
                "--message-format=json",
            ])
            .output()
            .unwrap();
        success(out)
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .find_map(|v| {
                (v["target"]["name"] == "repo-atlas")
                    .then(|| v["executable"].as_str().map(PathBuf::from))
                    .flatten()
            })
            .unwrap()
    })
}
fn tool(dir: &Path) -> &'static [u8] {
    static TOOL: OnceLock<Vec<u8>> = OnceLock::new();
    TOOL.get_or_init(|| {
        let src = dir.join("fixture.rs");
        let bin = dir.join(exe("fixture"));
        fs::write(&src, HELPER).unwrap();
        success(
            Command::new("rustc")
                .arg("--edition=2024")
                .arg(src)
                .arg("-o")
                .arg(&bin)
                .output()
                .unwrap(),
        );
        fs::read(bin).unwrap()
    })
}

fn inventory(root: &Path) -> BTreeMap<PathBuf, (fs::Permissions, Vec<u8>)> {
    let mut files = BTreeMap::new();
    for e in fs::read_dir(root).unwrap() {
        let p = e.unwrap().path();
        let m = p.symlink_metadata().unwrap();
        let bytes = if m.is_symlink() {
            fs::read_link(&p)
                .unwrap()
                .into_os_string()
                .into_encoded_bytes()
        } else if m.is_dir() {
            files.extend(inventory(&p));
            vec![]
        } else {
            fs::read(&p).unwrap()
        };
        files.insert(p, (m.permissions(), bytes));
    }
    files
}

const CONFIG: &str = r#"
version=2
[vcs]
baseline="have"
[workspace]
state_root="@D/state"
source_subdir="product"
editable=["core/"]
readonly=["public/"]
external_inputs=["shared/support"]
[cpp]
compile_commands="@D/compile_commands.json"
path_map=["@D/work/dev={workspace}"]
no_ir=true
[execution]
sandbox="custom"
sandbox_cmd=["@T","launch"]
build={argv=["@T","build","{build_dir}/app"],cwd="{workspace}"}
release_bin="{build_dir}/app"
test={argv=["@T","test","{bin}","{test_report}"],cwd="{workspace}"}
test_format="json"
benchmark={argv=["@T","measure","{bin}","{before_bin}","{after_bin}","{workload_argv_json}","{out}","{workload}","{measure_out}"],cwd="{workspace}"}
command_timeout_seconds=30
[rsi]
max_rounds=1
candidates_per_round=1
[gate]
ab_pairs=6
[output]
directory="@D/export"
[[workloads]]
name="train"
cmd='"@T" oracle "{bin}" "{out}"'
oracle="file-equal"
"#;

struct Project {
    analysis: &'static str,
    dir: PathBuf,
    root: PathBuf,
    mode: String,
    config: String,
}
fn slash(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}
impl Project {
    fn new(mode: &str) -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let raw = env::temp_dir().join(format!(
            "w5-{}-{}-{}",
            NEXT.fetch_add(1, Ordering::Relaxed),
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&raw).unwrap();
        let real = raw.canonicalize().unwrap();
        let dir = real
            .to_str()
            .and_then(|s| s.strip_prefix(r"\\?\"))
            .map(PathBuf::from)
            .unwrap_or(real);
        let root = dir.join("work/dev");
        for sub in [
            "bin",
            "home",
            "work/dev/product/core",
            "work/dev/product/public",
            "work/dev/shared/support",
        ] {
            fs::create_dir_all(dir.join(sub)).unwrap()
        }
        for name in ["git", "cmake", "p4", "fixture"] {
            let path = dir.join("bin").join(exe(name));
            fs::write(&path, tool(&dir)).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        fs::write(dir.join("home/.p4tickets"), "private").unwrap();
        fs::write(root.join(".p4config"), "P4CLIENT=demo\n").unwrap();
        fs::write(root.join("shared/support/math.h"), "// external").unwrap();
        fs::write(root.join("product/public/x.h"), "// API").unwrap();
        let mut entries = vec![];
        let mut names = vec![match mode {
            "modules" => MOD_A,
            "adjacent" => "product/core/math.cpp",
            _ => SOURCE,
        }];
        if mode.starts_with("stack") {
            names.push("product/core/other.cc")
        }
        for (i, name) in names.iter().enumerate() {
            let code = format!(
                "int sum{i}(int n) {{\r\n  int s=0;\r\n  for(int j=0;j<n;j++) s+=j;\r\n  return s;\r\n}}\r\nint hot{i}(int n) {{\r\n  int v=0;\r\n  for(int i=0;i<n;i++) v+=sum{i}(i);\r\n  return v;\r\n}}"
            );
            let code = if i == 0 {
                format!("{code}\r\nint main() {{ return hot0(3); }}")
            } else {
                code
            };
            fs::create_dir_all(root.join(name).parent().unwrap()).unwrap();
            fs::write(root.join(name), code).unwrap();
            entries.push(json!({"directory":slash(&root),"file":slash(&root.join(name)),"arguments":["clang++","-c",name]}));
        }
        fs::write(
            dir.join("compile_commands.json"),
            json!(entries).to_string(),
        )
        .unwrap();
        let config = CONFIG
            .replace(
                "{build_dir}/",
                if cfg!(windows) {
                    r"{build_dir}\\"
                } else {
                    "{build_dir}/"
                },
            )
            .replace("@T", &slash(&dir.join("bin").join(exe("fixture"))))
            .replace("@D", &slash(&dir));
        let p = Self {
            analysis: "product",
            dir,
            root,
            config,
            mode: mode.into(),
        };
        p.responses(names);
        p
    }
    fn responses(&self, mut names: Vec<&str>) {
        let save = |name: &str, v: Value| fs::write(self.dir.join(name), v.to_string()).unwrap();
        save(
            "info",
            json!({"clientName":"demo","userName":"u","serverAddress":"localhost:1666"}),
        );
        save(
            "client",
            json!({"Root":self.root,"Options":"noallwrite noclobber","LineEnd":"unix","View0":"//depot/product/... //demo/product/..."}),
        );
        save(
            "scope",
            json!({"depotFile":"//depot/product/...","path":self.root.join("product/...")}),
        );
        save("changes", json!({"change":"71","status":"shelved"}));
        save(
            "drift",
            json!({"action":"edit","depotFile":format!("//depot/{SOURCE}")}),
        );
        let mut rows = BTreeMap::new();
        for op in [
            "calls",
            "have",
            "files",
            "fstat",
            "opened",
            "reconcile",
            "where",
        ] {
            rows.insert(op, String::new());
        }
        let mut push = |op, v: Value| {
            let s = rows.get_mut(op).unwrap();
            s.push_str(&v.to_string());
            s.push('\n')
        };
        let mut print = Vec::new();
        let adjacent = self.mode == "adjacent";
        let mixed = self.mode == "mixed" || adjacent;
        let dirty = self.mode == "dirty";
        if adjacent {
            names.extend([
                "product/core/math.c",
                "product/public/open.h",
                "product/core/local.cc",
            ]);
        } else if mixed {
            names.extend(["product/core/open.cc", "product/public/data.bin"])
        }
        if dirty {
            names.extend([
                "product/core/edit.cc",
                "product/core/delete.cc",
                "product/core/move.cc",
            ])
        }
        if self.mode != "modules" {
            names.push("product/public/x.h");
        }
        for (i, name) in names.iter().enumerate() {
            let depot = format!("//depot/{name}");
            let path = self.root.join(name);
            let rev = (i + 1).to_string();
            let ty = if name.ends_with(".bin") {
                "binary"
            } else {
                "text"
            };
            let row = json!({"depotFile":depot,"path":path,"clientFile":format!("//demo/{name}"),"haveRev":rev});
            push("have", row.clone());
            push("where", row);
            push(
                "files",
                json!({"depotFile":depot,"rev":rev,"type":ty,"action":"edit"}),
            );
            push(
                "fstat",
                json!({"depotFile":depot,"haveRev":rev,"headRev":"12","headType":ty}),
            );
            if self.mode == "overlay" && i == 0 {
                push("where", json!({"depotFile":"+//alt/hot.cc","path":path}));
            }
            if i > 0 && i < names.len() - 1 && (mixed || dirty) {
                if mixed && !(adjacent && i == 3) {
                    fs::write(path, "pending").unwrap();
                    push(
                        "opened",
                        json!({"depotFile":depot,"clientFile":format!("//demo/{name}"),"action":"edit","change":if i==1{"default"}else{"42"}}),
                    );
                } else {
                    if i == 1 || adjacent {
                        fs::write(path, "local").unwrap()
                    }
                    push(
                        "reconcile",
                        json!({"depotFile":depot,"action":(if adjacent {"edit"}else{["","edit","delete","move/delete"][i]})}),
                    );
                }
                let data: &[u8] = if ty == "binary" {
                    b"\xff\0\xfe"
                } else {
                    b"// depot\n"
                };
                for fields in [
                    vec![
                        ("code", "stat"),
                        ("depotFile", &depot),
                        ("rev", &rev),
                        ("type", ty),
                    ],
                    vec![("code", ty), ("data", "")],
                ] {
                    print.push(b'{');
                    for (key, v) in fields {
                        for b in [
                            key.as_bytes(),
                            if key == "data" { data } else { v.as_bytes() },
                        ] {
                            print.push(b's');
                            print.extend((b.len() as u32).to_le_bytes());
                            print.extend(b);
                        }
                    }
                    print.push(b'0')
                }
            }
        }
        if dirty {
            for name in ["core/new.cc", "generated.tmp"] {
                let path = self.root.join("product").join(name);
                fs::write(&path, "local").unwrap();
                push("reconcile", json!({"path":path,"action":"add"}));
            }
        }
        if self.mode == "denied" {
            push(
                "fstat",
                json!({"severity":3,"generic":6,"data":"permission denied"}),
            )
        }
        for (k, v) in rows {
            fs::write(self.dir.join(k), v).unwrap();
        }
        fs::write(self.dir.join("print"), print).unwrap();
    }
    fn cmd(&self, action: &str, args: &[&str]) -> Command {
        fs::write(self.dir.join("cfg.toml"), &self.config).unwrap();
        let mut c = Command::new(env!("CARGO_BIN_EXE_atlas-harness"));
        c.current_dir(&self.dir).arg(action);
        if action == "report" {
            c.arg(self.dir.join("state"));
        } else {
            c.arg(self.root.join(self.analysis))
                .args(["--config", "cfg.toml"]);
        }
        if action == "run" {
            c.args(["--agent-cmd", "fixture agent", "--control-bin"])
                .arg(control());
        }
        let path = env::join_paths(
            std::iter::once(self.dir.join("bin"))
                .chain(env::split_paths(&env::var_os("PATH").unwrap())),
        )
        .unwrap();
        c.env("PATH", path)
            .env("HOME", self.dir.join("home"))
            .env("P4CONFIG", ".p4config")
            .env("P4TICKETS", self.dir.join("home/.p4tickets"))
            .env("TRIPWIRE", self.dir.join("forbidden"))
            .env("SCENARIO", &self.mode)
            .env("ORIGINAL", slash(&self.root))
            .env("FIXTURE", &self.dir)
            .args(args);
        c
    }
    fn execute(&self, mut c: Command) -> Output {
        let before = inventory(&self.root);
        let o = c.output().unwrap();
        assert_eq!(before, inventory(&self.root));
        assert!(
            !self.dir.join("forbidden").exists(),
            "{}",
            read(self.dir.join("forbidden"))
        );
        o
    }
    fn run(&self) {
        success(self.execute(self.cmd("run", &["--vcs", "p4"])));
    }
    fn private(&self) -> PathBuf {
        fs::read_dir(self.dir.join("state/runs"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path()
            .join("private")
    }
    fn report(&self) -> Value {
        value(self.dir.join("export/report.json"))
    }
    fn chain(&self, n: usize) {
        let report = self.report();
        assert_eq!(report["chain"].as_array().unwrap().len(), n + 1, "{report}");
    }
}
#[test]
fn a02_mixed_have_and_opened_files() {
    let p = Project::new("mixed");
    p.run();
    p.chain(1);
    let m = value(p.dir.join("export/baseline.json"));
    assert_eq!(m["p4Verified"], true);
    assert_eq!(m["files"][0]["headRev"], 12);
    for (name, rev) in [("core/open.cc", 2), ("public/data.bin", 3)] {
        assert!(
            m["effectiveReadonly"]
                .as_array()
                .unwrap()
                .contains(&json!(name))
        );
        assert!(
            m["files"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["analysisRel"] == name && f["haveRev"] == rev)
        );
        for op in ["files", "fstat", "print"] {
            assert!(
                read(p.dir.join("calls"))
                    .lines()
                    .any(|l| l.starts_with(op)
                        && l.contains(&format!("//depot/product/{name}#{rev}")))
            );
        }
    }
    let src = p.private().join("snapshots/s0/src/product");
    assert_eq!(read(src.join("core/open.cc")), "// depot\n");
    assert_eq!(
        fs::read(src.join("public/data.bin")).unwrap(),
        [255, 0, 254]
    );
    assert!(p.private().join("work-host/s0/build-report.json").is_file());
    let slot = p.report()["rows"][1]["slot"].as_str().unwrap().to_owned();
    assert!(
        p.private()
            .join("work-host")
            .join(slot)
            .join("attempt-1/update-report.json")
            .is_file()
    );
}

// Snapshot directories are sealed by the harness. Restore directory traversal for teardown.
impl Drop for Project {
    fn drop(&mut self) {
        fn unseal(dir: &Path) {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
            }
            for e in fs::read_dir(dir).unwrap() {
                let p = e.unwrap().path();
                let m = p.symlink_metadata().unwrap();
                if m.is_dir() {
                    unseal(&p)
                }
                #[cfg(windows)]
                if m.is_file() && m.permissions().readonly() {
                    let mut perms = m.permissions();
                    // This branch clears the Windows read-only file attribute.
                    #[allow(clippy::permissions_set_readonly_false)]
                    perms.set_readonly(false);
                    fs::set_permissions(p, perms).unwrap()
                }
            }
        }
        if !std::thread::panicking() {
            unseal(&self.dir);
            fs::remove_dir_all(&self.dir).unwrap();
        }
    }
}
fn failure(out: Output, why: &str) {
    let msg = format!(
        "{} {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !out.status.success() && msg.contains(why),
        "expected {why}: {msg}"
    )
}
impl Project {
    fn reject(&self, why: &str) {
        self.run();
        self.chain(0);
        let report = self.report();
        let row = &report["rows"][1];
        assert_eq!(row["outcome"], "reject", "{report}");
        assert!(
            row["reason"].as_str().unwrap().contains(why),
            "{}: expected {why}, got {row}",
            self.mode
        );
    }
    fn resume(&self) {
        success(self.execute(self.cmd("run", &["--vcs", "p4", "--resume"])));
    }
    fn prepared(&mut self) {
        self.config = self.config.replace(
            "baseline=\"have\"",
            &format!(
                "baseline=\"prepared\"\nprepared_dir=\"{}\"",
                slash(&self.root)
            ),
        );
    }
}
#[test]
fn a01_plan_readonly_and_full() {
    let p = Project::new("plan");
    for full in [false, true] {
        for format in ["json", "text"] {
            let mut c = p.cmd("plan", &["--format", format]);
            if full {
                c.arg("--full");
            }
            let result = success(p.execute(c));
            assert!(!p.dir.join("state").exists() && !p.dir.join("export").exists());
            let status = if full { "checked" } else { "unknown" };
            if format == "text" {
                assert!(result.contains(status) && result.contains("analysisRoot"));
                continue;
            }
            let v: Value = serde_json::from_str(&result).unwrap();
            assert_eq!(v["activeRoot"], json!(p.root.canonicalize().unwrap()));
            assert_eq!(
                v["analysisRoot"],
                json!(p.root.join("product").canonicalize().unwrap())
            );
            assert_eq!(v["buildRoot"], "{workspace}");
            assert_eq!(v["view"], json!(["//depot/product/... //demo/product/..."]));
            assert_eq!(v["editable"], json!(["core/"]));
            assert_eq!(v["readonly"], json!(["public/"]));
            assert_eq!(v["externalInputs"], json!(["shared/support"]));
            assert_eq!(
                v["writeScope"],
                json!([
                    format!("{}/state", slash(&p.dir)),
                    format!("{}/export", slash(&p.dir))
                ])
            );
            assert_eq!(v["p4Verified"], true);
            assert_eq!(v["unopenedChanges"]["status"], status);
            assert_eq!(v["baseline"]["reconcileHash"].is_string(), full);
            assert_eq!(read(p.dir.join("calls")).contains("reconcile "), full);
        }
    }
}
#[test]
fn a03_unopened_changes_shelves_and_drift() {
    let mut p = Project::new("dirty");
    let rejected = p.execute(p.cmd("run", &[]));
    assert!(
        String::from_utf8_lossy(&rejected.stderr).contains(r#"shelvesDetected: ["71"]"#),
        "{}",
        String::from_utf8_lossy(&rejected.stderr)
    );
    failure(rejected, "unopened edit");
    p.config = p
        .config
        .replace("[vcs]", "[vcs]\nunopened_changes=\"restore-have\"");
    p.run();
    p.chain(1);
    let m = value(p.dir.join("export/baseline.json"));
    assert_eq!(m["shelvesDetected"], json!(["71"]));
    let root = p
        .dir
        .join("state/runs")
        .join(p.report()["runId"].as_str().unwrap())
        .join("private/snapshots/s0/src/product");
    for name in ["edit", "delete", "move"] {
        assert_eq!(read(root.join(format!("core/{name}.cc"))), "// depot\n");
    }
    for name in ["core/new.cc", "generated.tmp"] {
        assert!(!root.join(name).exists());
    }

    // Simulate an independent editor via the server's second preview, without touching the client.
    let d = Project::new("drift");
    failure(
        d.execute(d.cmd("run", &[])),
        "reconcile -n changed during collection",
    );
    assert!(!d.private().join("snapshots/s0/src").exists());
}
#[test]
fn a04_symlinks_external_inputs_and_isolation() {
    let p = Project::new("external");
    p.reject("read-only edit");
    let p = Project::new("link");
    #[cfg(windows)]
    if let Err(e) =
        std::os::windows::fs::symlink_dir(r"..\shared\support", p.root.join("product/support"))
    {
        if e.raw_os_error() == Some(1314) {
            eprintln!("symlink privilege unavailable");
            return;
        }
        panic!("{e}");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("../shared/support", p.root.join("product/support")).unwrap();
        std::os::unix::fs::symlink("math.h", p.root.join("shared/support/alias.h")).unwrap();
    }
    p.reject("link, type or executable bit changed");
}
#[cfg(target_os = "linux")]
#[test]
fn a04_bwrap_kernel_isolation() {
    match Command::new("bwrap")
        .args([
            "--unshare-net",
            "--unshare-pid",
            "--ro-bind",
            "/",
            "/",
            "/bin/true",
        ])
        .output()
    {
        Ok(out) if out.status.success() => {}
        Ok(out) => {
            eprintln!(
                "bwrap unavailable on this kernel/host: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
            return;
        }
        Err(e) => {
            eprintln!("bwrap not installed: {e}");
            return;
        }
    }
    let mut p = Project::new("isolate");
    let bin = slash(&p.dir.join("bin"));
    p.config = p.config.replace(
        "sandbox=\"custom\"",
        &format!("sandbox=\"bwrap\"\nro_paths=[\"{bin}\"]"),
    );
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut cmd = p.cmd("run", &[]);
    cmd.env("HOST_NET", fs::read_link("/proc/self/ns/net").unwrap())
        .env("LISTENER", listener.local_addr().unwrap().to_string());
    success(p.execute(cmd));
    p.chain(1);
}
#[test]
fn a05_cdb_rsp_msvc_and_generated_header_leaks() {
    for (mode, why) in [
        ("directory", "CDB entry 0: directory: original source path"),
        ("file", "CDB entry 0: file: original source path"),
        ("/I", "CDB entry 0: /I: original source path"),
        ("/FI", "CDB entry 0: /FI: original source path"),
        ("rsp", "absent.rsp"),
        ("leak", "generated.h:1"),
        ("clean", ""),
    ] {
        let mut p = Project::new(mode);
        let db = p.dir.join("compile_commands.json");
        let mut entries = value(&db);
        let r = slash(&p.root);
        let fixture = slash(&p.dir.join("bin").join(exe("fixture")));
        let sep = if cfg!(windows) { r"\\" } else { "/" };
        p.config = p.config.replace(
            "[cpp]",
            &format!("[cpp]\ngen_cmd=[\"{fixture}\",\"gen\",\"{{gen_dir}}{sep}generated.h\"]"),
        );
        if mode == "directory" || mode == "file" {
            p.config = p
                .config
                .replace(&format!("{r}={{workspace}}"), "/dummy={workspace}");
            if mode == "file" {
                entries[0]["directory"] = json!(slash(&p.dir));
            }
        } else {
            fs::write(
                p.root.join("outer.rsp"),
                if mode == "rsp" {
                    "@absent.rsp"
                } else {
                    "@inner.rsp"
                },
            )
            .unwrap();
            fs::write(
                p.root.join("inner.rsp"),
                format!("/I\"{r}/product/public\" /FI\"{r}/product/public/x.h\""),
            )
            .unwrap();
            entries[0]["arguments"] = json!(["clang-cl", "/c", "@outer.rsp", SOURCE]);
            if mode.starts_with('/') {
                // Map only the TU. Leave the nested include path pointing at the client.
                p.config = p.config.replace(
                    &format!("{r}={{workspace}}"),
                    &format!("{r}/product/core={{workspace}}/product/core"),
                );
                entries[0]["directory"] = json!(slash(&p.dir));
                fs::write(p.dir.join("outer.rsp"), "@inner.rsp").unwrap();
                fs::write(
                    p.dir.join("inner.rsp"),
                    format!("{mode}\"{r}/product/public/x.h\""),
                )
                .unwrap();
            }
        }
        fs::write(db, entries.to_string()).unwrap();
        if mode == "clean" {
            p.run();
            let dir = p.private().join("snapshots/s0/cdb");
            let args = value(dir.join("compile_commands.json"));
            let rsp = read(&args[0]["arguments"][2].as_str().unwrap()[1..]);
            assert!(
                rsp.contains("/I")
                    && rsp.contains("/FI")
                    && rsp.contains("snapshots")
                    && !rsp.contains(&r),
                "{rsp}"
            );
            assert!(p.dir.join("built").exists());
        } else {
            failure(p.execute(p.cmd("run", &[])), why);
            assert!(!p.dir.join("built").exists());
        }
    }
}
#[test]
fn a06_beam_tournament_and_stacking() {
    for mode in ["tournament", "stack", "stack-fail"] {
        let p = Project::new(mode);
        success(p.execute(p.cmd("run", &["--beam-width", "2", "--limit", "2"])));
        p.chain(if mode == "stack" { 2 } else { 1 });
        let r = p.report();
        let rows = r["rows"].as_array().unwrap();
        assert_eq!(rows[1]["stack"], false);
        let patch = read(p.dir.join("export/accepted.patch"));
        assert!(patch.contains("gain fast"));
        assert_eq!(patch.contains("gain slow"), mode == "stack");
        let mut original = 0;
        for item in fs::read_dir(p.private().join("work-host")).unwrap() {
            let row = item.unwrap().path().join("attempt-1/row.json");
            if row.exists() && value(row)["parentId"] == r["s0SnapshotId"] {
                original += 1;
            }
        }
        assert_eq!(original, 2);
        if mode == "tournament" {
            assert_eq!(rows.len(), 2)
        } else {
            assert_eq!(rows[2]["stack"], true);
            assert_eq!(rows[2]["parentId"], rows[1]["snapshotId"]);
            assert_eq!(
                rows[2]["outcome"],
                if mode == "stack" { "commit" } else { "reject" }
            );
        }
    }
}

#[test]
fn a07a_crash_after_promote_before_ledger_and_resume() {
    let p = Project::new("ledger");
    p.run();
    let private = p.private();
    let fingerprint = read(private.join("run_fingerprint.json"));
    let current = value(private.join("current.json"));
    assert_eq!(current["chain"], json!(["s0", "s1"]));
    let log = private.join("log.jsonl");
    let ledger = read(&log);
    fs::write(&log, format!("{}\n", ledger.lines().next().unwrap())).unwrap();
    // Restore the checkpoint before the round was marked complete.
    fs::write(
        private.join("budget.json"),
        r#"{"elapsedSeconds":1,"round":1}"#,
    )
    .unwrap();
    for _ in 0..2 {
        p.resume();
        assert_eq!(read(&log), ledger);
        assert_eq!(value(private.join("current.json")), current);
        assert_eq!(read(private.join("run_fingerprint.json")), fingerprint);
    }
}

#[test]
fn a07b_round2_failure_resume_and_patch_verify() {
    for name in ["current", ".bundles", "accepted.patch"] {
        let p = Project::new("collision");
        let output = p.dir.join("export");
        fs::create_dir(&output).unwrap();
        if name == ".bundles" {
            fs::create_dir(output.join(name)).unwrap()
        } else {
            fs::write(output.join(name), "mine").unwrap()
        }
        let before = inventory(&output);
        failure(p.execute(p.cmd("run", &[])), "export");
        assert_eq!(inventory(&output), before);
        assert!(!p.dir.join("state").exists());
    }
    let mut p = Project::new("crash");
    p.config = p.config.replace("max_rounds=1", "max_rounds=2");
    let output = p.dir.join("export");
    fs::create_dir(&output).unwrap();
    fs::write(output.join("mine"), "keep").unwrap();
    let before = inventory(&p.root);
    let mut child = p.cmd("run", &["--vcs", "p4"]).spawn().unwrap();
    let start = std::time::Instant::now();
    while !p.dir.join("blocked").exists() {
        assert!(child.try_wait().unwrap().is_none(), "run ended before R2");
        if start.elapsed() > Duration::from_secs(90) {
            child.kill().unwrap();
            panic!("no R2")
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    fs::write(p.dir.join("continue"), "").unwrap();
    assert_eq!(before, inventory(&p.root));
    let private = p.private();
    assert_eq!(
        value(private.join("current.json"))["chain"],
        json!(["s0", "s1"])
    );
    let budget = private.join("budget.json");
    let mut saved = value(&budget);
    assert_eq!(saved["round"], 2);
    saved["elapsedSeconds"] = json!(123);
    fs::write(&budget, saved.to_string()).unwrap();
    p.resume();
    p.chain(2);
    assert!(value(budget)["elapsedSeconds"].as_u64().unwrap() >= 123);
    assert_eq!(read(output.join("mine")), "keep");
    assert_eq!(
        value(output.join("baseline.json")),
        value(private.join("baseline.json"))
    );
    let changes = value(output.join("changes.json"));
    assert_eq!(changes.as_array().unwrap().len(), 1);
    let e = &changes[0];
    assert_eq!(e["path"], SOURCE);
    assert_eq!(e["action"], "edit");
    assert_eq!(e["depotFile"], format!("//depot/{SOURCE}"));
    assert_eq!(e["haveRev"], 1);
    assert_eq!(e["acceptedRound"], 2);
    assert_eq!(
        e["acceptedCandidate"],
        p.report()["rows"][2]["candidate"]["id"]
    );
    let snap = |n| private.join(format!("snapshots/s{n}/src")).join(SOURCE);
    assert_eq!(e["beforeSha256"], sha(snap(0)));
    assert_eq!(e["afterSha256"], sha(snap(2)));
    for fmt in ["md", "json"] {
        let text = success(p.execute(p.cmd("report", &["--format", fmt])));
        assert_eq!(
            text.trim(),
            read(output.join(format!("report.{fmt}"))).trim()
        );
    }
    // finish() already requires byte-for-byte equality with patch::apply_patch before publishing.
    let patch = output.join("accepted.patch");
    let text = read(&patch);
    assert!(
        text.contains("\r\n")
            && text.contains("No newline at end of file")
            && text.contains(SOURCE)
    );
    #[cfg(unix)]
    if Command::new("patch").arg("--version").output().is_ok() {
        let check = p.dir.join("check");
        fs::create_dir_all(check.join("product/core")).unwrap();
        fs::write(check.join(SOURCE), fs::read(snap(0)).unwrap()).unwrap();
        for flags in [vec!["--dry-run"], vec![]] {
            success(
                Command::new("patch")
                    .current_dir(&check)
                    .args(flags)
                    .args(["-p1", "-i"])
                    .arg(&patch)
                    .output()
                    .unwrap(),
            );
        }
        assert_eq!(sha(check.join(SOURCE)), sha(snap(2)));
    }
}
#[test]
fn a08_named_test_diff_and_ctest_anomalies() {
    for (mode, why) in [
        ("ctest-swap", "T2"),
        ("ctest-time", "timeouts: [("),
        ("ctest-error", "errors: [("),
        ("ctest-same", ""),
    ] {
        let mut p = Project::new(mode);
        p.config = p
            .config
            .replace("test_format=\"json\"", "test_format=\"ctest\"");
        if why.is_empty() {
            p.run();
            p.chain(1)
        } else {
            p.reject(why)
        }
        let tests = value(p.private().join("baseline/tests.json"));
        assert_eq!(tests["tests"][0]["name"], "T1");
        assert_eq!(tests["tests"][0]["status"], "fail");
    }
}
#[test]
fn a09_oracle_holdout_and_strict_measurement() {
    for (mode, why) in [
        ("file-equal", "first difference"),
        ("stdout-equal", "first difference"),
        ("custom", "Compare failed"),
        ("holdout", "holdout check failed"),
        ("no-ins", "missing locked instructions"),
        ("no-wall", "missing time_wall_clock"),
        ("negative", "invalid time_wall_clock"),
        ("zero", "invalid time_wall_clock"),
        ("nan", "expected value"),
        ("nonzero", "Measure failed"),
    ] {
        let mut p = Project::new(mode);
        p.prepared();
        if mode == "stdout-equal" || mode == "custom" {
            p.config = p.config.replace("file-equal", mode)
        }
        if mode == "custom" {
            p.config += &format!(
                "\ncomparator=[\"{}\",\"compare\",\"{{expected}}\",\"{{actual}}\"]\ncomparator_version=\"1\"\n",
                slash(&p.dir.join("bin").join(exe("fixture")))
            );
        }
        if mode == "holdout" {
            let w = p
                .config
                .split_once("[[workloads]]")
                .unwrap()
                .1
                .replace("train", "holdout");
            p.config += &format!("\n[[workloads]]{w}\nholdout=true\n");
        }
        p.reject(why);
        assert_eq!(
            value(p.private().join("baseline/metrics.json"))["train"],
            true
        );
        assert!(read(p.dir.join("calls")).is_empty());
    }
}
#[test]
fn a10_custom_non_cmake_wrapper_and_timeout() {
    let mut p = Project::new("prepared");
    p.prepared();
    p.config = p.config.replace("max_rounds=1", "max_rounds=2");
    p.run();
    p.chain(2);
    assert_eq!(p.report()["p4Verified"], false);
    assert!(read(p.dir.join("calls")).is_empty());
    for (mode, why) in [
        ("fail", "new_failures: [("),
        ("missing", "missing: [("),
        ("timeout", "timed out"),
    ] {
        let mut p = Project::new(mode);
        p.prepared();
        if mode == "timeout" {
            p.config = p.config.replace("seconds=30", "seconds=1");
        }
        p.reject(why);
        if mode == "timeout" {
            assert_eq!(p.report()["rows"][1]["tainted"], true);
            assert!(p.dir.join("started").exists());
            std::thread::sleep(Duration::from_secs(3));
            assert!(!p.dir.join("escaped").exists());
        }
    }
}
#[test]
fn a11_p4_errors_permissions_overlay_and_ambiguity() {
    for (mode, why) in [
        ("offline", "p4 info failed"),
        ("denied", "p4 fstat"),
        ("overlay", "ambiguous P4 overlay at"),
        ("git", "ambiguous Git + P4"),
        ("submitted", "submitted unsupported"),
    ] {
        let mut p = Project::new(mode);
        if mode == "git" {
            fs::create_dir(p.root.join(".git")).unwrap()
        }
        if mode == "submitted" {
            p.config = p.config.replace("\"have\"", "\"submitted\"");
        }
        let out = p.execute(p.cmd("plan", &["--full", "--vcs", "auto"]));
        if mode == "denied" {
            let error = String::from_utf8_lossy(&out.stderr);
            assert!(
                error.contains("severity 3") && error.contains("//depot/product/"),
                "{error}"
            );
        }
        failure(out, why);
        assert!(!p.dir.join("state").exists());
    }
}

#[test]
fn a12_existing_git_suite_regression() {
    // Reuse the actual Git tests unchanged even when CI selects only the p4_rsi module.
    let tests = [
        "ratchet::resume_continues_the_last_run_past_its_commit_and_report_prints_the_table",
        "rsi::resume_preserves_goldens_refreshes_stale_metrics_and_restores_both_budgets",
        "rsi::reprofile_changes_the_hotspot_and_an_empty_round_stops_the_loop",
    ];
    let result = success(
        Command::new(env::current_exe().unwrap())
            .arg("--exact")
            .args(tests)
            .output()
            .unwrap(),
    );
    assert!(result.contains("3 passed"), "{result}");
}

/// Seed only a brand new loopback server. Never use a machine's default P4 connection.
#[test]
fn optional_real_p4d_smoke() {
    use std::{io::Write, net::TcpListener, process::Stdio};
    let find = |name: &str| {
        env::split_paths(&env::var_os("PATH").unwrap())
            .map(|d| d.join(exe(name)))
            .find(|p| p.is_file())
    };
    let (Some(p4), Some(p4d)) = (find("p4"), find("p4d")) else {
        eprintln!("skipping local Perforce smoke: p4 and p4d required");
        return;
    };
    let mut p = Project::new("local");
    p.config = p.config.replace("max_rounds=1", "max_rounds=0");
    fs::remove_file(p.dir.join("bin").join(exe("p4"))).unwrap();
    let db = p.dir.join("db");
    fs::create_dir(&db).unwrap();
    let addr = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let port = addr.to_string();
    struct Server(std::process::Child);
    impl Drop for Server {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let configure = |c: &mut Command| {
        for (key, _) in env::vars_os() {
            if key.to_string_lossy().to_ascii_uppercase().starts_with("P4") {
                c.env_remove(key);
            }
        }
        c.env("P4PORT", &port)
            .env("P4CLIENT", "demo")
            .env("P4USER", "tester")
            .env("P4CONFIG", "__disabled__")
            .env("P4TICKETS", p.dir.join("tickets"))
            .env("P4TRUST", p.dir.join("trust"))
            .env("HOME", p.dir.join("home"));
    };
    let mut server = Command::new(p4d);
    configure(&mut server);
    let mut server = Server(
        server
            .current_dir(&db)
            .arg("-r")
            .arg(&db)
            .args(["-p", &port])
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let cli = || {
        let mut cmd = Command::new(&p4);
        configure(&mut cmd);
        cmd.current_dir(&p.root)
            .args(["-p", &port, "-u", "tester", "-c", "demo"]);
        cmd
    };
    for _ in 0..100 {
        assert!(server.0.try_wait().unwrap().is_none());
        if cli().arg("info").output().unwrap().status.success() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(server.0.try_wait().unwrap().is_none());
    success(cli().arg("info").output().unwrap());
    let mut form = cli()
        .args(["client", "-i"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        form.stdin.take().unwrap(),
        "Client: demo\nRoot: {}\nLineEnd: unix\nView:\n\t//depot/product/... //demo/product/...",
        p.root.display()
    )
    .unwrap();
    success(form.wait_with_output().unwrap());
    success(
        cli()
            .args(["add", SOURCE, "product/public/x.h"])
            .output()
            .unwrap(),
    );
    success(
        cli()
            .args(["submit", "-d", "local test fixture"])
            .output()
            .unwrap(),
    );
    for action in ["plan", "run"] {
        let mut cmd = p.cmd(action, &["--vcs", "p4"]);
        configure(&mut cmd);
        if action == "plan" {
            cmd.args(["--full", "--format", "json"]);
        }
        let out = success(p.execute(cmd));
        if action == "plan" {
            assert_eq!(
                serde_json::from_str::<Value>(&out).unwrap()["p4Verified"],
                true
            );
        }
    }
    assert_eq!(p.report()["p4Verified"], true);
}

impl Project {
    fn mapping(&self, rules: &[&str]) {
        let mut spec = value(self.dir.join("client"));
        let mut rows = String::new();
        for (i, rule) in rules.iter().enumerate() {
            let rel = rule.trim_start_matches(['-', '+', '&']);
            let sign = &rule[..rule.len() - rel.len()];
            let depot = format!("{sign}//depot/product/{rel}");
            spec[format!("View{i}")] = json!(format!("\"{depot}\" \"//demo/product/{rel}\""));
            rows.push_str(&format!(
                "{}\n",
                json!({"depotFile":depot,"path":self.root.join("product").join(rel)})
            ));
        }
        fs::write(self.dir.join("client"), spec.to_string()).unwrap();
        fs::write(self.dir.join("scope"), rows).unwrap();
    }

    fn plan(&self, args: &[&str], ok: bool) -> Value {
        let mut cmd = self.cmd("plan", &["--format", "json"]);
        cmd.args(args);
        let out = self.execute(cmd);
        let stdout = String::from_utf8(out.stdout).unwrap();
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert_eq!(out.status.success(), ok, "{stdout} {stderr}");
        assert!(!self.dir.join("state").exists() && !self.dir.join("export").exists());
        if args.contains(&"--redact") {
            for raw in [
                "demo",
                "corp_secret",
                "localhost",
                "//depot",
                "product",
                "hot path",
                "/support",
                "shared",
                "math.h",
                "compile_commands",
                "fixture",
                "w5-",
                "private space",
                "alias.h",
            ] {
                assert!(
                    !stdout.contains(raw) && !stderr.contains(raw),
                    "{raw}: {stdout} {stderr}"
                );
            }
        }
        let v: Value = serde_json::from_str(&stdout).unwrap();
        if !ok {
            assert!(v["diagnostics"][0]["code"].is_string());
            if args.contains(&"--redact") {
                assert!(stderr.contains(v["diagnostics"][0]["field"].as_str().unwrap()));
            }
        }
        v
    }
    fn modules() -> Self {
        let mut p = Project::new("modules");
        p.config = p.config.replace("core/", "modA/");
        p
    }
    fn check_batches(&self, op: &str, expected: &[&str]) {
        let calls = read(self.dir.join("calls"));
        let batches = calls
            .lines()
            .filter_map(|s| s.strip_prefix(&format!("{op} ")))
            .map(str::trim_end)
            .collect::<Vec<_>>();
        let expected = expected
            .iter()
            .map(|rel| slash(&self.root.join("product").join(rel)))
            .collect::<Vec<_>>()
            .join(" ");
        // Initial snapshot, consistency check and final drift inspection.
        assert_eq!(batches, [&expected; 3], "{calls}");
    }
}

#[test]
fn s1_direct_mapped_root() {
    let p = Project::new("plan");
    for args in [&[][..], &["--full"]] {
        let v = p.plan(args, true);
        assert_eq!(v["mapping"]["status"], "mapped");
        assert_eq!(v["mapping"]["directRootMapped"], true);
        assert_eq!(v["mapping"], v["baseline"]["mapping"]);
        assert_eq!(v["unopenedChanges"]["scope"], v["mapping"]["queryScopes"]);
    }
}

const MOD_A: &str = "product/modA/hot path.cc";
fn revisions(v: &Value) -> BTreeMap<String, (String, u64)> {
    v["baseline"]["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| {
            Some((
                f["workspaceRel"].as_str()?.to_owned(),
                (f["depotFile"].as_str()?.to_owned(), f["haveRev"].as_u64()?),
            ))
        })
        .collect()
}

#[test]
fn s2_partial_parent_submodules() {
    let mut p = Project::modules();
    fs::create_dir(p.root.join("product/modB")).unwrap();
    fs::write(p.root.join("product/modB/b.cc"), "// b").unwrap();
    p.responses(vec![MOD_A, "product/modB/b.cc"]);
    let scopes = ["modA/...", "modB/..."];
    p.mapping(&scopes);
    let fast = p.plan(&[], true);
    assert_eq!(fast["mapping"]["directRootMapped"], false);
    assert_eq!(fast["mapping"]["queryScopes"].as_array().unwrap().len(), 2);
    let full = p.plan(&["--full"], true);
    assert_eq!(fast["mapping"], full["mapping"]);
    let files = revisions(&full);
    assert_eq!(files.len(), 2);
    assert_eq!(
        files["product/modB/b.cc"],
        ("//depot/product/modB/b.cc".into(), 2)
    );
    p.analysis = "product/modA";
    p.config = p.config.replace(
        "source_subdir=\"product\"",
        "source_subdir=\"product/modA\"",
    );
    p.responses(vec![MOD_A]);
    p.mapping(&scopes[..1]);
    let direct = p.plan(&["--full"], true);
    assert_eq!(direct["mapping"]["directRootMapped"], true);
    assert_eq!(files[MOD_A], revisions(&direct)[MOD_A]);
    p.analysis = "product";
    p.config = p.config.replace("product/modA\"", "product\"");
    p.responses(vec![MOD_A, "product/modB/b.cc"]);
    p.mapping(&scopes);
    p.run();
    for op in ["have", "opened", "reconcile"] {
        p.check_batches(op, &scopes);
    }
}

fn link(target: &str, path: PathBuf, dir: bool) -> bool {
    #[cfg(windows)]
    let result = if dir {
        std::os::windows::fs::symlink_dir(target.replace('/', "\\"), path)
    } else {
        std::os::windows::fs::symlink_file(target.replace('/', "\\"), path)
    };
    #[cfg(unix)]
    let result = {
        let _ = dir;
        std::os::unix::fs::symlink(target, path)
    };
    if cfg!(windows)
        && result
            .as_ref()
            .is_err_and(|e| e.raw_os_error() == Some(1314))
    {
        eprintln!("symlink privilege unavailable");
        return false;
    }
    result.unwrap();
    true
}

#[test]
fn s3_single_file_exclude_reinclusion_and_local_dir() {
    let p = Project::modules();
    let root = p.root.join("product");
    for dir in ["modA/src/gen", "local_only"] {
        fs::create_dir_all(root.join(dir)).unwrap();
        fs::write(root.join(dir).join("ignored.h"), "ignored").unwrap();
        link("../../../outside", root.join(dir).join("outside.h"), false);
    }
    for file in ["single.h", "modA/src/gen/keep.h"] {
        fs::write(root.join(file), "// mapped").unwrap();
    }
    p.responses(vec![
        MOD_A,
        "product/single.h",
        "product/modA/src/gen/keep.h",
    ]);
    p.mapping(&[
        "modA/...",
        "-modA/src/gen/...",
        "modA/src/gen/keep.h",
        "single.h",
    ]);
    let files = revisions(&p.plan(&["--full"], true));
    assert_eq!(files.len(), 3);
    assert!(
        files.contains_key("product/single.h") && files.contains_key("product/modA/src/gen/keep.h")
    );
    fs::write(p.dir.join("calls"), "").unwrap();
    p.run();
    p.chain(1);
    for op in ["have", "opened"] {
        p.check_batches(op, &["modA/...", "single.h"]);
    }
    p.check_batches(
        "reconcile",
        &["modA/hot path.cc", "modA/src/gen/keep.h", "single.h"],
    );
    let src = p.private().join("snapshots/s0/src/product");
    assert!(!src.join("local_only").exists() && !src.join("modA/src/gen/ignored.h").exists());
}

#[test]
fn s4_error_diagnostics_and_zero_have() {
    for (mode, code, status) in [
        ("unmapped", "p4_unmapped", "unmapped"),
        ("offline", "p4_connection", "indeterminate"),
        ("protect", "p4_permission", "indeterminate"),
        ("generic", "p4_permission", "indeterminate"),
        ("ditto", "p4_unsupported_view", "indeterminate"),
        ("wild", "p4_unsupported_view", "indeterminate"),
        ("plus", "p4_unsupported_view", "indeterminate"),
        ("spec", "p4_unsupported_view", "indeterminate"),
        ("empty", "p4_no_have_files", "mapped"),
        ("denied", "p4_permission", "mapped"),
        ("unknown", "p4_indeterminate", "indeterminate"),
    ] {
        let p = Project::new(mode);
        let scope = p.dir.join("scope");
        match mode {
            "unmapped" => {
                fs::write(scope, r#"{"severity":3,"data":"not in client view"}"#).unwrap()
            }
            "protect" => fs::write(
                scope,
                r#"{"severity":2,"generic":17,"data":"no permission for operation"}"#,
            )
            .unwrap(),
            "generic" => fs::write(scope, r#"{"severity":3,"generic":6,"data":"denied"}"#).unwrap(),
            "ditto" => p.mapping(&["&..."]),
            "wild" => p.mapping(&["*.cc"]),
            "plus" | "spec" => {
                p.mapping(&["...", "+..."]);
                for file in ["client", "scope"] {
                    let path = p.dir.join(file);
                    let sign = if mode == "spec" && file == "scope" {
                        ""
                    } else {
                        "+"
                    };
                    fs::write(
                        &path,
                        read(&path).replace("+//depot", &format!("{sign}//other")),
                    )
                    .unwrap();
                }
            }
            "empty" => fs::write(p.dir.join("have"), "").unwrap(),
            "unknown" => fs::write(scope, "").unwrap(),
            _ => (),
        }
        let v = p.plan(&["--full"], false);
        assert_eq!(v["diagnostics"][0]["code"], code, "{mode} {v}");
        assert_eq!(v["mapping"]["status"], status, "{mode} {v}");
        if mode == "empty" {
            assert_eq!(v["diagnostics"][0]["field"], "vcs.have");
        }
    }
}

#[test]
fn s5_per_module_revs_opened_unopened_and_adjacent_names() {
    let mut p = Project::new("adjacent");
    p.mapping(&["core/...", "public/..."]);
    let preview = p.dir.join("reconcile");
    let edit = read(&preview);
    let new = p.root.join("product/core/new.cc");
    fs::write(&new, "unopened").unwrap();
    let add = json!({"path":new,"action":"add"});
    fs::write(&preview, add.to_string()).unwrap();
    let v = p.plan(&["--full"], false);
    assert_eq!(v["diagnostics"][0]["code"], "unopened_changes");
    assert_eq!(v["diagnostics"][0]["details"]["action"], "add");
    assert_eq!(v["mapping"]["status"], "mapped");
    fs::write(preview, format!("{edit}{add}")).unwrap();
    let v = p.plan(&["--full"], false);
    assert_eq!(
        v["diagnostics"][0]["details"]["shelvesDetected"],
        json!(["71"])
    );
    assert_eq!(v["diagnostics"][0]["details"]["action"], "edit");
    p.config = p
        .config
        .replace("[vcs]", "[vcs]\nunopened_changes=\"restore-have\"");
    let server = || ["have", "opened", "changes", "reconcile"].map(|file| read(p.dir.join(file)));
    let before = server();
    let plan = p.plan(&["--full"], true);
    let revs = revisions(&plan);
    assert_eq!(revs["product/core/math.c"].1, 2);
    assert_eq!(revs["product/public/open.h"].1, 3);
    assert_eq!(
        plan["baseline"]["readonlyFiles"],
        json!(["core/local.cc", "core/math.c", "public/open.h"])
    );
    p.run();
    p.chain(1);
    assert_eq!(before, server());
    let snap = p.private().join("snapshots/s1/src/product");
    assert_eq!(read(snap.join("core/math.c")), "// depot\n");
    assert_eq!(read(snap.join("core/local.cc")), "// depot\n");
    assert!(read(snap.join("core/math.cpp")).contains("gain"));
    assert!(!snap.join("core/new.cc").exists());
}

#[test]
fn s6_external_link_batch_diagnostics_and_readonly_links() {
    let mut p = Project::new("links");
    let root = p.root.join("product");
    if !link("../../", p.root.join("bridge"), true) {
        return;
    }
    assert!(link("../bridge/secret", root.join("escape"), false));
    assert!(link("shared/support", p.root.join("alias"), true));
    p.config = p
        .config
        .replace("[\"shared/support\"]", "[\"shared/support\",\"alias\"]");
    let new = root.join("core/new.cc");
    fs::write(&new, "new").unwrap();
    fs::write(
        p.dir.join("reconcile"),
        json!({"action":"add","path":new}).to_string(),
    )
    .unwrap();
    let v = p.plan(&["--full"], false);
    let items = v["diagnostics"][0]["details"]["items"].as_array().unwrap();
    assert!(
        items
            .iter()
            .any(|i| i["reason"] == "external_input_root_is_symlink")
    );
    let escape = items
        .iter()
        .find(|i| i["logicalPath"] == "product/escape")
        .unwrap();
    assert_eq!(escape["reason"], "intermediate_symlink_escapes_workspace");
    assert_eq!(escape["intermediateLinks"][0]["path"], "bridge");
    assert!(escape["finalTarget"].is_string());
    for i in 0..53 {
        assert!(link(
            "../../outside",
            root.join(format!("escape{i}")),
            false
        ));
    }
    let v = p.plan(&["--full"], false);
    assert_eq!(v["mapping"]["status"], "mapped");
    let d = &v["diagnostics"][0];
    assert_eq!(d["code"], "external_link");
    assert_eq!(d["details"]["shown"], 50);
    assert_eq!(d["details"]["items"].as_array().unwrap().len(), 50);
    assert!(d["details"]["omittedDetails"].as_u64().unwrap() > 0);
    assert_eq!(d["details"]["truncated"], true);
    failure(p.execute(p.cmd("run", &[])), "invalid links");
    let p = Project::new("via-link");
    assert!(link(
        "../../shared/support/math.h",
        p.root.join("product/public/alias.h"),
        false
    ));
    let v = p.plan(&["--full"], true);
    assert!(
        v["readonly"]
            .as_array()
            .unwrap()
            .contains(&json!("public/alias.h"))
    );
    p.reject("read-only edit");
}

#[test]
fn s7_partial_parent_two_round_run_and_patch_verify() {
    let mut p = Project::new("partial");
    let scopes = ["core/...", "public/..."];
    p.mapping(&scopes);
    p.config = p.config.replace("max_rounds=1", "max_rounds=2");
    let plan = p.plan(&["--full"], true);
    assert_eq!(plan["mapping"]["directRootMapped"], false);
    p.run();
    p.chain(2);
    let export = p.dir.join("export");
    assert_eq!(
        plan["mapping"],
        value(export.join("baseline.json"))["mapping"]
    );
    let changes = value(export.join("changes.json"));
    assert_eq!(changes.as_array().unwrap().len(), 1);
    assert_eq!(changes[0]["path"], SOURCE);
    assert_eq!(changes[0]["acceptedRound"], 2);
    let snapshots = p.private().join("snapshots");

    assert_eq!(
        changes[0]["afterSha256"],
        sha(snapshots.join("s2/src").join(SOURCE))
    );
    // finish() checks the built-in patch application on every platform.
    #[cfg(unix)]
    if Command::new("patch").arg("--version").output().is_ok() {
        let check = p.dir.join("check");
        fs::create_dir_all(check.join("product/core")).unwrap();
        fs::copy(snapshots.join("s0/src").join(SOURCE), check.join(SOURCE)).unwrap();
        success(
            Command::new("patch")
                .current_dir(&check)
                .args(["--binary", "-p1", "-i"])
                .arg(export.join("accepted.patch"))
                .output()
                .unwrap(),
        );
        assert_eq!(changes[0]["afterSha256"], sha(check.join(SOURCE)));
    }
    for (mode, reason) in [
        ("locked", "read-only edit"),
        ("unmapped", "creation, deletion"),
    ] {
        let p = Project::new(mode);
        p.mapping(&scopes);
        p.reject(reason);
    }
}

#[test]
fn r1_plan_redact_stdout_and_stderr() {
    let mut p = Project::new("mixed");
    p.config = p.config.replace("train", "corp_secret_wl").replace(
        &format!("{}/export", slash(&p.dir)),
        "{state}/corp_secret_output",
    );
    p.mapping(&["...", "private space/..."]);
    fs::write(
        p.dir.join("info"),
        r#"{"clientName":"demo","userName":"corp_secret_user","serverAddress":"localhost:1666"}"#,
    )
    .unwrap();
    let files = p.dir.join("files");
    fs::write(&files, read(&files).replace("\"binary\"", "\"symlink\"")).unwrap();
    let linked = link(
        "../../shared/support/math.h",
        p.root.join("product/public/alias.h"),
        false,
    );
    for args in [&["--redact"][..], &["--full", "--redact"]] {
        let v = p.plan(args, true);
        assert_eq!(v["redacted"], true);
        assert_eq!(v["mapping"], v["baseline"]["mapping"]);
        assert_eq!(v["mapping"]["queryScopes"], v["unopenedChanges"]["scope"]);
        assert_eq!(v["activeRoot"], "<CLIENT_ROOT>");
        assert_eq!(v["output"]["directory"], v["writeScope"][1]);
        assert!(
            v["writeScope"][1]
                .as_str()
                .unwrap()
                .starts_with("<STATE_ROOT>/seg")
        );
        assert_eq!(v["workloads"][0]["name"], "wl1");
        assert_eq!(v["view"], v["baseline"]["client"]["view"]);
        assert!(
            v["view"][1]
                .as_str()
                .unwrap()
                .contains("/... //<P4_CLIENT>/")
        );
        if args.contains(&"--full") {
            let m = &v["baseline"];
            let raw = p.plan(&["--full"], true);
            assert_eq!(m["haveHash"], raw["baseline"]["haveHash"]);
            let path = &m["uncheckedRestoredSymlinks"][0];
            assert!(path.as_str().unwrap().ends_with(".bin"));
            assert!(
                m["files"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|f| f["workspaceRel"] == *path && f["fileType"] == "symlink")
            );
            if linked {
                let (key, target) = m["symlinks"].as_object().unwrap().iter().next().unwrap();
                assert!(key.ends_with(".h"));
                assert!(target.as_str().unwrap().starts_with(&format!(
                    "../../{}/",
                    v["externalInputs"][0].as_str().unwrap()
                )));
            }
        }
    }
    if linked {
        assert!(link(
            "../../corp_secret_dir/alias.h",
            p.root.join("product/secret"),
            false
        ));
        let v = p.plan(&["--full", "--redact"], false);
        assert_eq!(v["diagnostics"][0]["code"], "external_link");
        assert!(
            v["diagnostics"][0]["details"]["items"][0]["linkTarget"]
                .as_str()
                .unwrap()
                .starts_with("../../seg")
        );
    }
    p.mapping(&["&..."]);
    let v = p.plan(&["--redact"], false);
    assert_eq!(v["diagnostics"][0]["code"], "p4_unsupported_view");
    p.config = p.config.replace("file-equal", "custom");
    let v = p.plan(&["--redact"], false);
    assert_eq!(v["diagnostics"][0]["field"], "workloads.wl1.comparator");
    assert_eq!(
        v["diagnostics"][1]["field"],
        "workloads.wl1.comparator_version"
    );
    p.config = "corp_secret_toml = [".into();
    p.plan(&["--redact"], false);
    let cmd = p.cmd("plan", &["--redact", "--format", "json"]);
    fs::remove_file(p.dir.join("cfg.toml")).unwrap();
    let out = p.execute(cmd);
    assert!(!out.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["redacted"],
        true
    );
    assert!(!String::from_utf8_lossy(&out.stderr).contains("cfg.toml"));
}
