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
    let client = if mode == "corp" { "corp_secret_client" } else { "demo" };
    let a = a.strip_prefix(&["-c", client]).unwrap_or(&a);
    let op = match a {
        ["-ztag", "-Mj", "info"] => "info",
        ["-ztag", "-Mj", "client", "-o"] => "client",
        ["-ztag", "-Mj", "changes", "-s", "shelved", "-c", c] if *c == client => "changes",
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
        "where" if paths.trim_end().ends_with("/...") => "scope",
        "reconcile" if again && mode == "drift" => "drift",
        _ => op,
    };
    if response == "where" && dir.join("where-filter").exists() {
        for row in read(dir.join("where")).lines() {
            if paths.lines().any(|d| row.contains(&format!("\"depotFile\":\"{d}\""))) {
                println!("{row}");
            }
        }
    } else {
        io::stdout().write_all(&fs::read(dir.join(response)).unwrap()).unwrap();
    }
    if response == "where" && dir.join("where-exit").exists() {
        exit(1);
    }
}
fn isolated() {
    #[cfg(unix)] {
        use std::os::unix::fs::FileTypeExt;
        let dir=PathBuf::from(env::var("FIXTURE").unwrap());
        for path in ["bin/p4","bin/middle/p4","bin/multi/p4","single/p4"] {
            assert!(fs::metadata(dir.join(path)).unwrap().file_type().is_char_device(),"{path}");
        }
    }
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
    if mode=="probe" && matches!(a[1].as_str(),"build"|"update") && a[0].ends_with(&format!("repo-atlas{}",env::consts::EXE_SUFFIX)) {
        if a[2]=="--help" {
            if env::current_exe().unwrap().parent().unwrap()==dir.join("bin") || dir.join("legacy").exists() {return}
            println!("--base-report");
            return;
        }
        exit(Command::new(env::var_os("REAL_CONTROL").unwrap()).args(&a[1..]).status().unwrap().code().unwrap());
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
        "cdb" => {
            let db=if read(src).matches("gain fast").count()==1 {"expanded.json"} else {"compile_commands.json"};
            fs::copy(dir.join(db),&a[2]).unwrap();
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
            if mode=="build-error" {exit(6)}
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
            if mode=="runner-error" {exit(5)}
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
            if mode=="measure-error" {exit(4)}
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
pub(super) fn control() -> &'static Path {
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
        if !matches!(self.mode.as_str(), "modules" | "union") {
            names.push("product/public/x.h");
        }
        for (i, name) in names.iter().enumerate() {
            let depot = format!("//depot/{name}");
            let path = self.root.join(name);
            let rev = if self.mode == "union" {
                UNION.iter().find(|(_, file, _)| file == name).unwrap().2
            } else {
                i + 1
            }
            .to_string();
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
            if !args.contains(&"--baseline-only") && !args.contains(&"--agent-cmd") {
                c.args(["--agent-cmd", "fixture agent"]);
            }
            if !args.contains(&"--control-bin") {
                c.arg("--control-bin").arg(control());
            }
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
    let single = slash(&p.dir.join("single"));
    fs::create_dir(&single).unwrap();
    fs::copy(p.dir.join("bin/p4"), p.dir.join("single/p4")).unwrap();
    std::os::unix::fs::symlink("../single", p.dir.join("bin/middle")).unwrap();
    fs::create_dir(p.dir.join("bin/multi")).unwrap();
    std::os::unix::fs::symlink("../hop", p.dir.join("bin/multi/p4")).unwrap();
    std::os::unix::fs::symlink("../single/p4", p.dir.join("bin/hop")).unwrap();
    p.config = p.config.replace(
        "sandbox=\"custom\"",
        &format!("sandbox=\"bwrap\"\nro_paths=[\"{bin}\",\"{single}/p4\"]\nenv={{PATH=\"{bin}:{bin}/middle:{bin}/multi:{single}:/usr/bin:/bin\"}}"),
    );
    assert_eq!(
        p.plan(CHECK, true)["readiness"]["sandbox"]["status"],
        "pass"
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
        c.env_remove("PWD")
            .env("P4PORT", &port)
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
    let set_view = |rules: &[&str]| {
        let mut form = cli()
            .args(["client", "-i"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = form.stdin.take().unwrap();
        let root = p.root.display();
        writeln!(input, "Client: demo\nRoot: {root}\nLineEnd: unix\nView:").unwrap();
        for rule in rules {
            writeln!(input, "\t//depot/product/{rule} //demo/product/{rule}").unwrap();
        }
        drop(input);
        success(form.wait_with_output().unwrap());
    };
    let perforce = |args: &[&str]| success(cli().args(args).output().unwrap());
    let run = |p: &Project| {
        let mut cmd = p.cmd("run", &["--vcs", "p4"]);
        configure(&mut cmd);
        success(p.execute(cmd));
    };
    let plan = |p: &Project, args: &[&str], ok| {
        let mut cmd = p.cmd("plan", &["--vcs", "p4", "--format", "json"]);
        configure(cmd.args(args));
        let endpoint = format!(":{}", addr.port());
        Project::plan_json(p.execute(cmd), args, ok, &[&port, &endpoint])
    };
    set_view(&["..."]);
    perforce(&["add", SOURCE, "product/public/x.h"]);
    perforce(&["submit", "-d", "local test fixture"]);
    assert_eq!(plan(&p, FULL, true)["p4Verified"], true);
    run(&p);
    assert_eq!(p.report()["p4Verified"], true);

    perforce(&["sync", "product/public/x.h#none"]);
    set_view(&["core/...", "group/model/...", ".clang-format"]);
    let model = "product/group/model/m.cc";
    let format = "product/.clang-format";
    let path = p.root.join(model);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "// revision one\n").unwrap();
    fs::write(p.root.join(format), "IndentWidth: 4\n").unwrap();
    perforce(&["add", model, format]);
    perforce(&["submit", "-d", "partial view"]);
    let clean = plan(&p, FULL, true);
    partial(&clean);
    assert_eq!(
        revisions(&clean),
        BTreeMap::from([SOURCE, model, format].map(|f| (f.into(), (format!("//depot/{f}"), 1))))
    );
    perforce(&["edit", model]);
    fs::write(&path, "// revision two\n").unwrap();
    perforce(&["submit", "-d", "advance model"]);
    perforce(&["sync", &format!("{model}#1")]);
    let empty = path.with_file_name("empty.txt");
    fs::write(&empty, "").unwrap();
    fs::set_permissions(&path, empty.metadata().unwrap().permissions()).unwrap();
    let config = p.config.clone();
    for action in ["edit", "delete"] {
        if action == "edit" {
            fs::write(&path, "// unopened edit\n").unwrap();
        } else {
            fs::remove_file(&path).unwrap();
        }
        let preview = perforce(&["-ztag", "-Mj", "reconcile", "-n", "product/group/model/..."]);
        let rows = json_lines(&preview);
        for (level, msg) in [(1, "must sync/resolve #2"), (34, "empty, assuming text.")] {
            assert!(
                rows.iter()
                    .any(|r| r["level"] == level && r["data"].as_str().unwrap().contains(msg)),
                "{preview}"
            );
        }
        let state = || [perforce(&["have"]), perforce(&["opened"])];
        let before = state();
        p.config = config.replace("/export\"", &format!("/export-{action}\""));
        let err = plan(&p, FULL, false);
        check_error(&err, "unopened_changes", "mapped");
        assert_eq!(err["diagnostics"][0]["details"]["action"], action);
        p.config = restore_have(&p.config);
        partial(&plan(&p, REDACT, true));
        run(&p);
        let report = value(p.dir.join(format!("export-{action}/report.json")));
        let id = report["runId"].as_str().unwrap();
        let snapshot = p
            .dir
            .join(format!("state/runs/{id}/private/snapshots/s0/src"));
        assert_eq!(read(snapshot.join(model)), "// revision one\n");
        assert_eq!(state(), before);
    }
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
        assert!(!self.dir.join("state").exists() && !self.dir.join("export").exists());
        Self::plan_json(out, args, ok, &[])
    }

    fn plan_json(out: Output, args: &[&str], ok: bool, secrets: &[&str]) -> Value {
        let stdout = String::from_utf8(out.stdout).unwrap();
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert_eq!(out.status.success(), ok, "{stdout} {stderr}");
        let v: Value = serde_json::from_str(&stdout).unwrap();
        if args.contains(&"--redact") {
            assert_eq!(v["redacted"], true);
            for raw in [
                "tester",
                "127.0.0.1",
                "modA",
                "keep.h",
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
            ]
            .into_iter()
            .chain(secrets.iter().copied())
            {
                assert!(
                    !stdout.contains(raw) && !stderr.contains(raw),
                    "{raw}: {stdout} {stderr}"
                );
            }
        }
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

pub(super) fn link(target: &str, path: PathBuf, dir: bool) -> bool {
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

const UNION: [(&str, &str, usize); 5] = [
    ("core/...", SOURCE, 7),
    ("group/model/...", "product/group/model/m.cc", 4),
    ("group/include/...", "product/group/include/i.h", 12),
    ("group/api/...", "product/group/api/a.h", 3),
    (".clang-format", "product/.clang-format", 8),
];
const FULL: &[&str] = &["--full"];
const REDACT: &[&str] = &["--full", "--redact"];

const UNRESOLVED: &str = "p4_local_path_unresolved";
const INDETERMINATE: &str = "p4_indeterminate";

fn restore_have(config: &str) -> String {
    config.replace("[vcs]", "[vcs]\nunopened_changes=\"restore-have\"")
}

fn json_lines(text: &str) -> Vec<Value> {
    text.lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect()
}

fn check_error(v: &Value, code: &str, status: &str) {
    assert_eq!(v["diagnostics"][0]["code"], code, "{v}");
    assert_eq!(v["mapping"]["status"], status, "{v}");
    assert_ne!(v["p4Verified"], true);
    assert_ne!(v["baseline"]["p4Verified"], true);
}

fn partial(v: &Value) {
    assert_eq!(v["mapping"]["status"], "mapped");
    assert_eq!(v["mapping"]["directRootMapped"], false);
    assert_eq!(v["baseline"]["p4Verified"], true);
}

impl Project {
    fn rows(&self, op: &str) -> Vec<Value> {
        json_lines(&read(self.dir.join(op)))
    }
    fn reply(&self, op: &str, rows: &[Value]) {
        let text = rows.iter().map(|r| format!("{r}\n")).collect::<String>();
        fs::write(self.dir.join(op), text).unwrap();
    }
    fn mapped_error(&self, code: &str) -> Value {
        let v = self.plan(FULL, false);
        check_error(&v, code, "mapped");
        v["diagnostics"][0]["details"].clone()
    }
}

#[test]
fn r1_v053_partial_view_clean_full_union() {
    let mut p = Project::new("union");
    for (_, file, _) in UNION {
        let path = p.root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "// synced").unwrap();
    }
    p.responses(UNION.iter().map(|r| r.1).collect());
    p.mapping(&UNION.map(|r| r.0));
    fs::write(p.dir.join("where-filter"), "").unwrap();
    let all = p.plan(FULL, true);
    partial(&all);
    let mappings = p.rows("where");
    let mut union = BTreeMap::new();
    let config = p.config.clone();
    for (scope, file, rev) in UNION {
        p.analysis = file.rsplit_once('/').unwrap().0;
        p.config = config.replace("\"product\"", &format!("\"{}\"", p.analysis));
        p.responses(vec![file]);
        p.mapping(&[scope]);
        p.reply("where", &mappings);
        let one = revisions(&p.plan(FULL, true));
        assert_eq!(one[file], (format!("//depot/{file}"), rev as u64));
        union.extend(one);
    }
    assert_eq!(revisions(&all), union);
}

#[test]
fn r2_v053_command_shapes_and_info_records() {
    let mut p = Project::new("stack");
    let src = p.root.join(SOURCE);
    let notice = |level: i32, data: &str| json!({"level":level,"data":data});
    let empty = p.root.join("product/public/empty.txt");
    fs::write(&empty, "").unwrap();
    let preview = [
        notice(1, "//depot/a - must sync/resolve #2 before submitting"),
        json!({"severity":1,"clientFile":src,"action":"edit"}),
        notice(34, "/ws/empty.txt - empty, assuming text."),
        json!({"clientFile": empty,"action":"add"}),
        json!({"code":"info","data":"server notice"}),
        notice(34, "/ws/no permission.txt - empty, assuming text."),
    ];
    p.reply("reconcile", &preview);
    assert_eq!(p.mapped_error("unopened_changes")["action"], "edit");
    p.config = restore_have(&p.config);
    let v = p.plan(FULL, true);
    assert_eq!(v["baseline"]["readonlyFiles"], json!(["core/hot path.cc"]));
    let unknown = "Client 'ws' unknown - use 'client' command to create it.";
    p.reply("reconcile", &[notice(1, unknown)]);
    p.mapped_error("p4_connection");
    for row in [
        json!({"level":1,"generic":6,"data":"denied"}),
        notice(1, "//d/a - permission denied - contact administrator"),
    ] {
        p.reply("reconcile", &[row]);
        p.mapped_error("p4_permission");
    }
    let unmapped = "//depot/x - not in client view";
    for row in [
        json!({"code":"info","severity":1,"data":unmapped}),
        json!({"severity":2,"generic":4,"data":"no file(s) to reconcile"}),
        json!({"severity":2,"generic":0,"data":"exclusive lock"}),
        json!({"code":"text","data":"x"}),
    ] {
        p.reply("reconcile", &[row]);
        p.mapped_error(INDETERMINATE);
    }
    for op in ["reconcile", "opened", "have"] {
        p.responses(vec![SOURCE]);
        p.reply(op, &[notice(1, unmapped)]);
        p.mapped_error(INDETERMINATE);
    }

    p.responses(vec![SOURCE, "product/core/other.cc"]);
    fs::write(p.dir.join("where-filter"), "").unwrap();
    let mut have = p.rows("have");
    have[1]["clientFile"] = have[1].as_object_mut().unwrap().remove("path").unwrap();
    have[2] = json!({"depotFile":have[2]["depotFile"],"haveRev":3});
    p.reply("have", &have);
    let mut stat = p.rows("fstat");
    stat[0]["clientFile"] = json!(src);
    p.reply("fstat", &stat);
    assert_eq!(revisions(&p.plan(FULL, true)).len(), 3);
    stat[0]["clientFile"] = have[1]["clientFile"].clone();
    p.reply("fstat", &stat);
    let d = p.mapped_error(UNRESOLVED);
    assert_eq!(d["stage"], "collect_fstat");
    assert_eq!(d["command"], "fstat");
}

#[test]
fn r3_v053_unresolved_local_path_diagnostics() {
    let p = Project::new("plan");
    // Reverse depot order so verify_where must report the original have index.
    let mut have = p.rows("have");
    have.reverse();
    let [a, b] = [&have[0], &have[1]];
    let depot = |r: &Value| json!({"depotFile":r["depotFile"],"haveRev":r["haveRev"]});
    let missing = json!({"severity":3,"data":format!("//depot/{SOURCE} - not in client view")});
    let unmap = json!({"depotFile":b["depotFile"],"path":b["path"],"unmap":""});
    let second = json!({"depotFile":b["depotFile"],"path":p.root.join("product/public/y.h")});
    let check_b = |stage| {
        let d = p.mapped_error(UNRESOLVED);
        assert_eq!(d["stage"], stage);
        assert_eq!(d["recordIndex"], 1);
        assert_eq!(d["depotFile"], b["depotFile"]);
        assert_eq!(d["mappingResolved"], true);
    };
    let batch = [depot(a), depot(b)];
    p.reply("have", &batch);
    p.reply("where", &[a.clone(), missing.clone()]);
    check_b("collect_have");
    let log = read(p.dir.join("calls"));
    let batch_line = log
        .lines()
        .find(|l| l.starts_with("where //depot/"))
        .unwrap();
    assert!(batch_line.contains(SOURCE) && batch_line.contains("public/x.h"));
    let exit = p.dir.join("where-exit");
    fs::write(&exit, "").unwrap();
    check_b("collect_have");
    fs::remove_file(exit).unwrap();
    let mixed = [a.clone(), b.clone(), unmap.clone(), missing.clone()];
    p.reply("where", &mixed);
    check_b("collect_have");
    for extra in [unmap, second] {
        p.reply("where", &[a.clone(), b.clone(), extra]);
        p.reply("have", &batch);
        check_b("collect_have");
        p.reply("have", &have);
        check_b("verify_where");
    }
    let c_path = p.root.join("product/core/c.cc");
    let c = json!({"depotFile":"//depot/product/core/c.cc","path":c_path,"haveRev":1});
    let overlay = json!({"depotFile":"+//other/c.cc","path":c["path"]});
    p.reply("have", &[depot(a), depot(b), depot(&c)]);
    p.reply("where", &[a.clone(), missing, c, overlay]);
    p.mapped_error("p4_unsupported_view");

    p.reply("where", &have);
    p.reply("have", &have);
    for mut row in [
        json!({"path":a["path"],"clientFile":b["clientFile"]}),
        json!({"path":123}),
        json!({"path":""}),
        json!({"clientFile":p.dir.join("outside.cc")}),
        json!({"clientFile":"//demo/other/a.cc"}),
    ] {
        row["depotFile"] = a["depotFile"].clone();
        row["action"] = json!("edit");
        p.reply("opened", &[row]);
        assert_eq!(p.mapped_error(UNRESOLVED)["stage"], "collect_opened");
    }
    p.reply("opened", &[json!({"data":"unexpected"})]);
    let d = p.mapped_error(UNRESOLVED);
    assert_eq!(d["recordKind"], "message");
    assert_eq!(d["presentFields"], json!(["data"]));
    for mut row in [json!({}), json!({"action":42}), json!({"action":"unknown"})] {
        row["clientFile"] = a["clientFile"].clone();
        p.reply("opened", &[row]);
        for args in [&[][..], FULL] {
            let v = p.plan(args, false);
            check_error(&v, INDETERMINATE, "mapped");
            assert_eq!(v["diagnostics"][0]["details"]["stage"], "collect_opened");
        }
    }
    p.reply("opened", &[]);
    let add = json!({"action":"add","clientFile":b["path"]});
    p.reply("reconcile", &[add]);
    assert_eq!(p.mapped_error(INDETERMINATE)["stage"], "collect_reconcile");
}

#[test]
fn r4_v053_post_mapping_preserves_mapping_not_config_invalid() {
    let mut p = Project::new("plan");
    p.mapping(&["core/...", "public/..."]);
    let good = p.plan(FULL, true);
    partial(&good);
    for key in ["rules", "queryScopes"] {
        assert_eq!(good["mapping"][key].as_array().unwrap().len(), 2);
    }
    let check = |p: &Project, code: &str, status: &str, stage: &str| {
        let v = p.plan(FULL, false);
        check_error(&v, code, status);
        if status == "mapped" {
            assert_eq!(v["mapping"], good["mapping"]);
        }
        let d = &v["diagnostics"][0]["details"];
        assert_eq!(d["stage"], stage);
        assert_eq!(d["mappingResolved"], status == "mapped");
    };
    let invalid = |op: &str, rows: &[Value]| {
        let original = p.rows(op);
        p.reply(op, rows);
        check(&p, INDETERMINATE, "mapped", &format!("collect_{op}"));
        p.reply(op, &original);
    };
    for (op, key) in [
        ("have", "haveRev"),
        ("files", "rev"),
        ("files", "type"),
        ("fstat", "headRev"),
    ] {
        let mut rows = p.rows(op);
        rows[1].as_object_mut().unwrap().remove(key);
        invalid(op, &rows);
    }
    for op in ["opened", "reconcile"] {
        invalid(op, &[json!({"path":p.root.join(SOURCE)})]);
    }
    p.config = p.config.replace("shared/support", "shared/missing");
    check(&p, "baseline_inspection_failed", "mapped", "walk_workspace");
    p.reply("scope", &[json!({"generic":6,"data":"denied"})]);
    check(&p, "p4_permission", "indeterminate", "discover_mapping");
    let mut root = value(p.dir.join("client"));
    root["Root"] = json!(p.dir.join("home"));
    p.reply("client", &[root]);
    check(&p, "p4_unmapped", "unmapped", "connect");
    let info = json!({"userName":"u","serverAddress":"localhost"});
    p.reply("info", &[info]);
    check(&p, INDETERMINATE, "indeterminate", "connect");
    p.analysis = "missing";
    check(&p, "baseline_inspection_failed", "indeterminate", "connect");
    let mut p = Project::new("plan");
    p.config = "version = [".into();
    check_error(&p.plan(FULL, false), "config_invalid", "indeterminate");
}

#[test]
fn r5_v053_opened_edit_and_stale_have_invariants() {
    for action in ["edit", "delete"] {
        let mut p = Project::new("adjacent");
        p.mapping(&["core/...", "public/..."]);
        let path = p.root.join("product/core/local.cc");
        if action == "delete" {
            fs::remove_file(&path).unwrap();
        }
        p.reply("reconcile", &[
            json!({"level":1,"data":"//depot/product/core/local.cc - must sync/resolve #12 before submitting"}),
            json!({"clientFile":path,"action":action}),
        ]);
        let server = || ["have", "opened", "reconcile"].map(|op| read(p.dir.join(op)));
        let before = server();
        assert_eq!(p.mapped_error("unopened_changes")["action"], action);
        p.config = restore_have(&p.config).replace("max_rounds=1", "max_rounds=0");
        let plan = p.plan(FULL, true);
        partial(&plan);
        let files = ["core/local.cc", "core/math.c", "public/open.h"];
        assert_eq!(plan["baseline"]["readonlyFiles"], json!(files));
        p.run();
        let src = p.private().join("snapshots/s0/src/product");
        let have = revisions(&plan);
        for (file, rev) in files.into_iter().zip([4, 2, 3]) {
            assert_eq!(have[&format!("product/{file}")].1, rev);
            assert_eq!(read(src.join(file)), "// depot\n");
        }
        assert_eq!(server(), before);
    }
}

#[test]
fn r6_v053_partial_view_external_link_preserved() {
    let p = Project::new("plan");
    p.mapping(&["core/...", "public/..."]);
    let dir = p.root.join("product/public");
    if !link("../../../outside", dir.join("escape"), false) {
        return;
    }
    let empty = dir.join("empty.txt");
    fs::write(&empty, "").unwrap();
    let info = json!({"data":format!("{} - empty, assuming text.",empty.display()),"level":34});
    p.reply(
        "reconcile",
        &[info, json!({"action":"add","clientFile":empty})],
    );
    let d = p.mapped_error("external_link");
    assert_eq!(d["items"][0]["logicalPath"], "product/public/escape");
    assert!(read(p.dir.join("calls")).contains("reconcile "));
}

#[test]
fn r7_v053_redacted_diagnostics_and_filetype() {
    let mut p = Project::modules();
    let keep = "product/modA/src/gen/keep.h";
    let path = p.root.join(keep);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "// keep").unwrap();
    p.responses(vec![MOD_A, keep]);
    p.mapping(&["modA/...", "-modA/src/gen/...", "modA/src/gen/keep.h"]);
    p.mode = "corp".into();
    for op in ["client", "scope", "have", "where", "files", "fstat"] {
        let f = p.dir.join(op);
        let data = read(&f).replace("//demo/", "//corp_secret_client/");
        fs::write(f, data.replace("//depot/", "//corp_secret_depot/")).unwrap();
    }
    let info = json!({"clientName":"corp_secret_client", "userName":"corp_secret_user",
        "serverAddress":"corp_secret_server"});
    p.reply("info", &[info]);
    let redacted = |code, field: &str, status| {
        let v = p.plan(REDACT, false);
        check_error(&v, code, status);
        assert_eq!(v["diagnostics"][0]["field"], field);
        v
    };
    let original = p.rows("files");
    let mut rows = original.clone();
    for (ty, display) in [("binary+corp_secret", "type1"), ("text+k", "text+k")] {
        rows[0]["type"] = json!(ty);
        p.reply("files", &rows);
        let v = redacted("unsupported_p4_type", "vcs.view", "mapped");
        assert_eq!(v["diagnostics"][0]["details"]["fileType"], display);
    }
    p.reply("files", &original);
    let conflict = json!({
        "path":path, "clientFile":"//corp_secret_client/product/modA/corp_secret_path",
        "depotFile":format!("//corp_secret_depot/{keep}"), "action":"edit", "corp_secret_key":"corp_secret_value"
    });
    p.reply("reconcile", &[conflict]);
    let v = redacted(UNRESOLVED, "vcs.unopened_changes", "mapped");
    let d = &v["diagnostics"][0]["details"];
    assert_eq!(d["stage"], "collect_reconcile");
    assert_eq!(d["command"], "reconcile -n");
    assert_eq!(d["recordKind"], "file");
    assert_eq!(d["recordIndex"], 0);
    assert_eq!(d["mappingResolved"], true);
    assert_eq!(
        d["presentFields"],
        json!(["action", "clientFile", "field1", "depotFile", "path"])
    );
    assert_eq!(d["scopeCount"], 2);
    let depot = &v["mapping"]["rules"][2]["depot"];
    assert_eq!(d["depotFile"], *depot);
    let tail = depot.as_str().unwrap().splitn(4, '/').last().unwrap();
    assert_eq!(d["queryScope"], format!("<CLIENT_ROOT>/{tail}"));
    let log = read(p.dir.join("calls"));
    let expected = format!("reconcile {} {}", slash(&p.root.join(MOD_A)), slash(&path));
    assert!(log.lines().any(|l| l.trim_end() == expected), "{log}");
    let denied = json!({"generic":36,"data":"corp_secret_server"});
    let missing = json!({"userName":"corp_secret_user"});
    for (row, code) in [(denied, "p4_connection"), (missing, INDETERMINATE)] {
        p.reply("info", &[row]);
        let v = redacted(code, "vcs.p4", "indeterminate");
        let d = &v["diagnostics"][0]["details"];
        assert_eq!(d["stage"], "connect");
        assert_eq!(d["command"], "info");
        assert_eq!(d["mappingResolved"], false);
    }
}

const CHECK: &[&str] = &["--full", "--check-execution"];

#[test]
fn b01_readiness_after_failed_inspection_and_discovery() {
    let mut p = Project::new("links");
    let missing = p.dir.join("corp_secret_build");
    p.config = p.config.replace(
        &format!(
            "\"{}\",\"build\"",
            slash(&p.dir.join("bin").join(exe("fixture")))
        ),
        &format!("\"{}\",\"build\"", slash(&missing)),
    );
    if link("../../outside", p.root.join("product/escape"), false) {
        let v = p.plan(CHECK, false);
        assert_eq!(v["diagnostics"][0]["code"], "external_link");
        let r = &v["readiness"];
        assert_eq!(r.as_object().unwrap().len(), 9);
        assert_eq!(r["mapping"]["status"], "pass");
        assert_eq!(r["baseline"]["status"], "fail");
        assert_eq!(r["build"]["status"], "fail");
        assert_eq!(r["test"]["status"], "pass");
        assert_eq!(r["cdb"]["status"], "pass");
        assert_eq!(r["agent"]["status"], "not_checked");
        assert_eq!(r["snapshotCompatibility"]["status"], "not_checked");
        p.plan(&["--full", "--check-execution", "--redact"], false);
    }
    let p = Project::new("offline");
    let v = p.plan(CHECK, false);
    assert_eq!(v["readiness"]["mapping"]["status"], "fail");
    assert_eq!(v["readiness"]["cdb"]["status"], "not_checked");
    assert_eq!(v["readiness"]["build"]["status"], "pass");
}

#[test]
fn b01_cdb_priority_and_sandbox_preflight() {
    let mut p = Project::new("plan");
    let config = p.config.clone();
    let db = p.dir.join("compile_commands.json");
    let line = format!("compile_commands=\"{}\"", slash(&db));
    let tool = slash(&p.dir.join("bin").join(exe("fixture")));
    let mut entries = value(&db);
    entries[0]["arguments"]
        .as_array_mut()
        .unwrap()
        .push(json!(format!("-I{}/product/public", slash(&p.root))));
    fs::write(&db, entries.to_string()).unwrap();
    p.config = config
        .lines()
        .filter(|l| !l.starts_with("path_map="))
        .collect::<Vec<_>>()
        .join("\n");
    let leak = p.plan(&["--full", "--check-execution", "--redact"], false);
    assert_eq!(leak["readiness"]["cdb"]["code"], "cdb_remap_failed");
    p.config = config.clone();
    fs::write(&db, "bad database").unwrap();
    let v = p.plan(CHECK, false);
    assert_eq!(v["readiness"]["cdb"]["code"], "cdb_remap_failed");
    for (cmd, ok, status) in [
        (
            format!("[\"{tool}\",\"build\",\"{{cdb_out}}\"]"),
            true,
            "pass",
        ),
        (r#"["{workspace}/gen"]"#.into(), true, "not_checked"),
        (r#"["corp_secret_missing"]"#.into(), false, "fail"),
    ] {
        p.config = config.replace("[cpp]", &format!("[cpp]\ncdb_cmd={cmd}"));
        let v = p.plan(CHECK, ok);
        assert_eq!(v["readiness"]["cdb"]["status"], status);
    }
    for with_db in [false, true] {
        for empty in ["[]", r#"["  "]"#] {
            p.config = config.replace(
                &line,
                &format!("{}\ncdb_cmd={empty}", if with_db { &line } else { "" }),
            );
            let v = p.plan(CHECK, false);
            assert_eq!(v["readiness"]["cdb"]["code"], "cdb_cmd_empty");
            for k in ["build", "test", "sandbox", "workload"] {
                assert_eq!(v["readiness"][k]["status"], "pass");
            }
            assert!(!v["diagnostics"].as_array().unwrap().is_empty());
        }
    }
    p.config = config.replace(&line, "");
    assert_eq!(
        p.plan(CHECK, false)["readiness"]["cdb"]["code"],
        "cdb_missing"
    );
    p.config = config.replace(
        &format!("\"{tool}\",\"launch\""),
        "\"corp_secret_launcher\"",
    );
    let v = p.plan(&["--full", "--check-execution", "--redact"], false);
    let sb = &v["readiness"]["sandbox"];
    assert_eq!(sb["code"], "sandbox_preflight_failed");
    assert_eq!(sb["evidence"]["code"], sb["code"]);
    assert_eq!(sb["evidence"]["stage"], "preflight");
    assert!(!p.dir.join("built").exists());
}

#[test]
fn b01_readonly_redaction_and_workload_placeholders() {
    let mut p = Project::new("plan");
    p.prepared();
    p.config = p
        .config
        .replace("name=\"train\"", "name=\"corp_secret_wl\"")
        .replace(
            &format!(
                "\"{}\" oracle",
                slash(&p.dir.join("bin").join(exe("fixture")))
            ),
            "\"{bin}\" \"{corpus}/corp_secret\"",
        );
    let relative = exe("local-build");
    fs::copy(
        p.dir.join("bin").join(exe("fixture")),
        p.root.join("product/core").join(&relative),
    )
    .unwrap();
    p.config = p
        .config
        .lines()
        .map(|line| {
            if line.starts_with("build=") {
                format!(
                    r#"build={{argv=["./{relative}","build"],cwd="{{workspace}}/product/core"}}"#
                )
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    for ok in [true, false] {
        if !ok {
            p.config = p.config.replace("file-equal", "custom")
                + "\ncomparator=[\"corp_secret_compare\"]\ncomparator_version=\"1\"\n";
        }
        let cmd = p.cmd("plan", &["--check-execution", "--redact"]);
        let before = inventory(&p.dir);
        let v = Project::plan_json(p.execute(cmd), &["--redact"], ok, &[]);
        assert_eq!(inventory(&p.dir), before);
        assert_eq!(
            v["readiness"]["workload"]["status"],
            if ok { "pass" } else { "fail" }
        );
        assert_eq!(
            v["budgetScope"]["commandTimeoutAppliesTo"],
            json!([
                "preflight",
                "agent",
                "generate",
                "cdb",
                "build",
                "test",
                "measure",
                "profile",
                "compare"
            ])
        );
    }
}

#[test]
fn b03_all_links_and_redaction_share_aliases() {
    let p = Project::new("links");
    for i in 0..65 {
        if !link(
            "../../corp_secret/alias.h",
            p.root.join(format!("product/alias{i}.h")),
            false,
        ) {
            return;
        }
    }
    let plain = p.plan(FULL, false);
    assert!(plain.get("readiness").is_none() && plain.get("budgetScope").is_none());
    let details = &plain["diagnostics"][0]["details"];
    assert_eq!(details["totalFound"], 65);
    assert!(
        details.get("exportedCount").is_none() && details["items"][0].get("targetGroup").is_none()
    );
    let filename = "corp_secret.jsonl";
    for redact in [false, true] {
        let mut args = vec![
            "--full",
            "--external-links-out",
            filename,
            "--check-execution",
        ];
        if redact {
            args.push("--redact");
        }
        let v = p.plan(&args, false);
        let d = &v["diagnostics"][0]["details"];
        assert_eq!(d["shown"], 50);
        assert_eq!(d["omittedDetails"], 15);
        assert_eq!(d["exportedCount"], 65);
        assert_eq!(d["exportedPath"] != filename, redact);
        let raw = read(p.dir.join(filename));
        assert_eq!(raw.contains("corp_secret"), !redact);
        let all = json_lines(&raw);
        assert_eq!(all.len(), 65);
        assert_eq!(&all[..50], d["items"].as_array().unwrap());
        assert!(
            all.iter()
                .all(|i| i["targetGroup"].is_string() && i["reason"] == "escapes_workspace")
        );
    }
}

#[test]
fn b03_completed_scan_only_and_input_collisions() {
    let args = ["--full", "--external-links-out", "links.jsonl"];
    let p = Project::new("dirty");
    let out = p.execute(p.cmd("plan", &args[1..]));
    assert_eq!(out.status.code(), Some(2));
    let links = p.dir.join("links.jsonl");
    assert!(!links.exists());
    assert_eq!(
        p.plan(&args, false)["diagnostics"][0]["code"],
        "unopened_changes"
    );
    assert_eq!(fs::read(links).unwrap(), b"");
    let p = Project::new("unmapped");
    fs::write(
        p.dir.join("scope"),
        r#"{"severity":3,"data":"not in client view"}"#,
    )
    .unwrap();
    assert_eq!(
        p.plan(&args, false)["diagnostics"][0]["code"],
        "p4_unmapped"
    );
    assert!(!p.dir.join("links.jsonl").exists());
    let mut p = Project::new("plan");
    p.prepared();
    let v = p.plan(&[], true);
    let exported = p.plan(&args[1..], true);
    assert_eq!(
        v["baseline"]["snapshotId"],
        exported["baseline"]["snapshotId"]
    );
    assert_eq!(fs::read(p.dir.join("links.jsonl")).unwrap(), b"");
    let manifest = p.dir.join("prepared.json");
    fs::write(&manifest, "{}").unwrap();
    let digest = sha(manifest.clone());
    p.config = p
        .config
        .replace("[vcs]", "[vcs]\nprepared_manifest=\"prepared.json\"");
    fs::write(p.dir.join("links.jsonl"), "old").unwrap();
    assert_eq!(
        p.plan(&args, false)["diagnostics"][0]["code"],
        "baseline_inspection_failed"
    );
    assert_eq!(fs::read(p.dir.join("links.jsonl")).unwrap(), b"");
    let mut files = vec![
        "cfg.toml",
        "compile_commands.json",
        "prepared.json",
        "work/dev/product/link.json",
    ];
    if link("work/dev", p.dir.join("alias"), true) {
        files.push("alias/new.json");
    }
    if link("prepared.json", p.dir.join("indirect"), false) {
        files.push("indirect");
    }
    if link("../../../", p.root.join("product/outside"), true) {
        files.push("work/dev/product/outside/out.json");
    }
    for path in files {
        let before = inventory(&p.dir);
        let v = p.plan(&["--external-links-out", path], false);
        assert_eq!(
            v["diagnostics"].as_array().unwrap().last().unwrap()["field"],
            "--external-links-out"
        );
        assert_eq!(sha(manifest.clone()), digest);
        assert_eq!(inventory(&p.dir), before, "{path}");
    }
}

#[test]
fn e04_baseline_only_summary_and_resume() {
    let p = Project::new("plan");
    success(p.execute(p.cmd("run", &["--baseline-only"])));
    let private = p.private();
    p.chain(0);
    let report = p.report();
    assert_eq!(report["stopReason"], "baseline_only");
    assert!(report["finalVerify"].is_null());
    let summary = &report["baselineSummary"];
    assert_eq!(*summary, value(private.join("baseline-summary.json")));
    for phase in [
        "collect_s0",
        "generate_cdb",
        "index",
        "build",
        "tests",
        "measure_baseline",
    ] {
        assert!(summary["durationsMs"][phase].is_number(), "{summary}");
    }
    assert_eq!(
        summary["tests"],
        json!({"outcome":"completed","pass":1,"fail":0})
    );
    let w = &summary["workloads"][0];
    assert_eq!(w["initialTrial"]["timeWall"], 100.0);
    assert!(w["metric"].is_string());
    assert_eq!(w["oracleSha256"], sha(private.join("baseline/train.out")));
    assert!(!private.join("round-1.json").exists());
    let fp = private.join("run_fingerprint.json");
    let saved = value(&fp);
    assert!(saved["agentConfigSha256"].is_null());
    let budget = private.join("budget.json");
    let mut b = value(&budget);
    b["elapsedSeconds"] = json!(123);
    fs::write(&budget, b.to_string()).unwrap();
    failure(
        p.execute(p.cmd("run", &["--resume", "--exclude-prefix", "other"])),
        "fingerprint mismatch",
    );
    assert_eq!(saved, value(&fp));
    p.resume();
    p.chain(1);
    assert_ne!(p.report()["stopReason"], "baseline_only");
    assert_eq!(p.report()["baselineSummary"], *summary);
    assert!(value(&budget)["elapsedSeconds"].as_u64().unwrap() >= 123);
    let new = value(&fp);
    assert_eq!(new["s0ConfigSha256"], saved["s0ConfigSha256"]);
    assert!(new["agentConfigSha256"].is_string());
    failure(
        p.execute(p.cmd("run", &["--resume", "--agent-cmd", "other"])),
        "fingerprint mismatch",
    );
}

#[test]
fn e04_resume_interrupted_agent_transition() {
    let p = Project::new("plan");
    success(p.execute(p.cmd("run", &["--baseline-only"])));
    let fp = p.private().join("run_fingerprint.json");
    let mut saved = value(&fp);
    let args = json!([null, "fixture agent", null, null]);
    saved["agentConfigSha256"] = json!(
        Sha256::digest(args.to_string().as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    );
    fs::write(&fp, saved.to_string()).unwrap();
    failure(
        p.execute(p.cmd("run", &["--resume", "--agent-cmd", "other"])),
        "fingerprint mismatch",
    );
    assert_eq!(
        value(p.private().join("budget.json"))["stopReason"],
        "baseline_only"
    );
    assert_eq!(value(&fp), saved);
    p.resume();
    p.chain(1);
    assert_eq!(value(&fp), saved);
}

#[test]
fn e04_baseline_phase_errors_and_completed_failures() {
    for (mode, phase) in [
        ("build-error", "build"),
        ("runner-error", "tests"),
        ("measure-error", "measure_baseline"),
    ] {
        let p = Project::new(mode);
        let out = p.execute(p.cmd("run", &["--baseline-only"]));
        assert!(!out.status.success());
        let summary = value(p.private().join("baseline-summary.json"));
        assert_eq!(summary["failedPhase"], phase);
        let detail = summary["failedDetail"].as_str().unwrap();
        assert!(detail.contains("Some("), "{detail}");
        if phase == "tests" {
            assert_eq!(summary["tests"]["outcome"], "runnerError");
        }
        assert!(!p.dir.join("export/report.json").exists());
    }
    let mut p = Project::new("ctest-swap");
    p.config = p
        .config
        .replace("test_format=\"json\"", "test_format=\"ctest\"");
    success(p.execute(p.cmd("run", &["--baseline-only"])));
    assert_eq!(
        p.report()["baselineSummary"]["tests"],
        json!({"outcome":"completed","pass":1,"fail":1})
    );
}

#[test]
fn a04_v2_reports_new_units_and_rejects_their_later_omission() {
    let mut p = Project::new("units");
    let extra = "product/core/extra.cpp";
    fs::write(p.root.join(extra), "// extra translation unit\n").unwrap();
    p.responses(vec![SOURCE, extra]);
    let mut db = value(p.dir.join("compile_commands.json"));
    for flag in ["-DA", "-DB"] {
        db.as_array_mut().unwrap().push(json!({
            "directory":slash(&p.root),"file":slash(&p.root.join(extra)),
            "arguments":["clang++","-c",extra,flag]
        }));
    }
    fs::write(p.dir.join("expanded.json"), db.to_string()).unwrap();
    let tool = slash(&p.dir.join("bin").join(exe("fixture")));
    p.config = p
        .config
        .replace(
            "[cpp]",
            &format!("[cpp]\ncdb_cmd=[\"{tool}\",\"cdb\",\"{{cdb_out}}\"]"),
        )
        .replace("max_rounds=1", "max_rounds=2");
    p.run();
    let r = p.report();
    assert_eq!(r["chain"], json!(["s0", "s1"]), "{r}");
    let base = value(p.private().join("snapshots/s1/base.json"));
    assert_eq!(
        base["compileConfig"]["units"],
        json!(["core/extra.cpp", "core/extra.cpp", "core/hot path.cc"])
    );
    assert_eq!(r["rows"][2]["outcome"], "reject", "{r}");
    assert!(
        r["rows"][2]["reason"]
            .as_str()
            .unwrap()
            .contains("extra.cpp"),
        "{r}"
    );
}

#[test]
fn a04_v2_incompatible_import_never_published() {
    let p = Project::new("plan");
    let mut base: Value = serde_json::from_str(&super::workspace::atlas(0, true)).unwrap();
    base["repo"]["lang"] = json!("c");
    fs::write(p.dir.join("legacy.json"), base.to_string()).unwrap();
    failure(
        p.execute(p.cmd("run", &["--baseline-only", "--atlas", "legacy.json"])),
        "rebuild base atlas",
    );
    assert!(!p.private().join("snapshots/s0/base.json").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn a02_plan_and_run_report_the_same_unmaskable_link() {
    let mut p = Project::new("plan");
    p.prepared();
    let tools = p.dir.join("corp_secret");
    fs::create_dir(&tools).unwrap();
    std::os::unix::fs::symlink("p4", tools.join("p4")).unwrap();
    let dir = slash(&tools);
    p.config = p.config.replace(
        "sandbox=\"custom\"",
        &format!("sandbox=\"bwrap\"\nro_paths=[\"{dir}\"]\nenv={{PATH=\"{dir}:/usr/bin\"}}"),
    );
    let v = p.plan(CHECK, false);
    let item = &v["readiness"]["sandbox"];
    assert_eq!(item["code"], "p4_isolation_failed");
    assert_eq!(item["evidence"]["stage"], "preflight");
    assert_eq!(item["evidence"]["pathKind"], "symlink");
    assert_eq!(item["evidence"]["path"], format!("{dir}/p4"));
    failure(
        p.execute(p.cmd("run", &["--baseline-only"])),
        item["code"].as_str().unwrap(),
    );
    let redacted = p.plan(&["--check-execution", "--redact"], false);
    assert_eq!(redacted["readiness"]["sandbox"]["code"], item["code"]);
}

#[test]
fn a04_v2_rechecks_pinned_control_before_transition() {
    let p = Project::new("probe");
    let stub = p.dir.join("bin").join(exe("fixture"));
    fs::copy(&stub, p.dir.join("bin").join(exe("repo-atlas"))).unwrap();
    let run = |mode| {
        let mut c = p.cmd("run", &[mode, "--control-bin", stub.to_str().unwrap()]);
        c.env("REAL_CONTROL", control());
        p.execute(c)
    };
    success(run("--baseline-only"));
    let private = p.private();
    let saved = private.join("snapshots/s0/base.json");
    let before = sha(saved.clone());
    fs::write(p.dir.join("legacy"), "").unwrap();
    failure(run("--resume"), "upgrade --control-bin");
    assert_eq!(sha(saved), before);
    assert!(value(private.join("run_fingerprint.json"))["agentConfigSha256"].is_null());
    assert_eq!(
        value(private.join("budget.json"))["stopReason"],
        "baseline_only"
    );
}

#[test]
fn v061_prepared_config_works_from_another_folder() {
    let mut p = Project::new("plan");
    p.prepared();
    fs::remove_file(p.root.join(".p4config")).unwrap();
    let state = format!("state_root=\"{}/state\"", slash(&p.dir));
    p.config = p.config.replace(&state, "state_root=\"../state2\"");
    fs::create_dir(p.dir.join("proj2")).unwrap();
    let args = ["--out", "../copy/ws", "--config-out", "../prepared.toml"];
    // `cmd` names cfg.toml from the folder it runs in.
    let mut cmd = p.cmd("prepare", &args);
    fs::copy(p.dir.join("cfg.toml"), p.dir.join("proj2/cfg.toml")).unwrap();
    cmd.current_dir(p.dir.join("proj2"));
    success(p.execute(cmd));
    p.config = read(p.dir.join("prepared.toml"));
    let v = p.plan(CHECK, true);
    assert_eq!(v["readiness"]["cdb"]["status"], "pass", "{v}");
    let scope = v["writeScope"][0].as_str().unwrap().to_lowercase();
    let want = slash(&p.dir.join("state2")).to_lowercase();
    assert_eq!(scope, want);
    assert!(!p.dir.join("state2").exists());
}

#[test]
fn v061_corpus_stays_out_of_protected_folders() {
    let mut p = Project::new("plan");
    let corpus = p.root.join("tools/corpus");
    let tickets = p.dir.join("tickets");
    let plain = p.dir.join("corpus");
    for dir in [&corpus, &tickets.join("sub"), &plain] {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("data"), "1").unwrap();
    }
    fs::write(tickets.join("sub/.p4tickets"), "private").unwrap();
    let run = |p: &Project, corpus: &Path| {
        let corpus = corpus.to_str().unwrap();
        p.execute(p.cmd("run", &["--baseline-only", "--corpus", corpus]))
    };
    let why = "--corpus overlaps protected";
    let (root, home) = (p.root.clone(), p.dir.join("home"));
    for dir in [
        &root,
        &root.join("product"),
        &corpus,
        &tickets,
        &home,
        &p.dir,
    ] {
        failure(run(&p, dir), why);
    }
    success(run(&p, &plain));

    p.prepared();
    p.config = p.config.replace("/export\"", "/export2\"");
    for dir in [&root, &root.join("product"), &tickets, &p.dir] {
        failure(run(&p, dir), why);
    }
    success(run(&p, &corpus));
}

#[test]
fn v061_generated_database_reads_no_response_file_of_the_host() {
    let mut p = Project::new("plan");
    let tool = slash(&p.dir.join("bin").join(exe("fixture")));
    let cdb = format!("[cpp]\ncdb_cmd=[\"{tool}\",\"cdb\",\"{{cdb_out}}\"]");
    p.config = p.config.replace("[cpp]", &cdb);
    let db = p.dir.join("compile_commands.json");
    let mut entries = value(&db);
    for secret in [p.root.join("secret.rsp"), p.dir.join("secret.rsp")] {
        fs::write(&secret, "-DTOP_SECRET").unwrap();
        entries[0]["arguments"] = json!(["clang++", "-c", format!("@{}", slash(&secret)), SOURCE]);
        fs::write(&db, entries.to_string()).unwrap();
        let out = p.execute(p.cmd("run", &["--baseline-only"]));
        failure(out, "cdb_remap_failed (CDB entry 0: response file outside");
    }
    fn files(dir: &Path) -> Vec<PathBuf> {
        let items = fs::read_dir(dir).unwrap().map(|e| e.unwrap().path());
        let (dirs, mut found): (Vec<_>, Vec<_>) = items.partition(|p| p.is_dir());
        found.extend(dirs.iter().flat_map(|d| files(d)));
        found
    }
    for file in files(&p.dir.join("state")) {
        assert_ne!(file.extension().unwrap_or_default(), "rsp", "{file:?}");
    }
}

#[test]
fn v061_full_plan_checks_what_a_slot_of_the_client_gets() {
    let bwrap = cfg!(target_os = "linux")
        && Command::new("bwrap")
            .args(["--unshare-net", "--unshare-pid", "--ro-bind", "/", "/"])
            .arg("/bin/true")
            .output()
            .is_ok_and(|o| o.status.success());
    for sandbox in ["custom", "bwrap"] {
        if sandbox == "bwrap" && !bwrap {
            eprintln!("bwrap unavailable");
            continue;
        }
        let mut p = Project::new("plan");
        let name = exe("local-build");
        fs::create_dir(p.root.join("tools")).unwrap();
        fs::copy(
            p.dir.join("bin").join(exe("fixture")),
            p.root.join("tools").join(&name),
        )
        .unwrap();
        let config = p.config.replace(
            "sandbox=\"custom\"",
            &format!("sandbox=\"{sandbox}\"\nenv={{PATH=\"/usr/bin:/bin\"}}"),
        );
        let with = |argv: &str, cwd: &str| {
            let line = config.lines().find(|l| l.starts_with("build=")).unwrap();
            config.replace(
                line,
                &format!("build={{argv=[\"{argv}\",\"build\"],cwd=\"{cwd}\"}}"),
            )
        };
        let tool = slash(&p.dir.join("bin").join(exe("fixture")));
        let missing = if bwrap && sandbox == "bwrap" {
            "sandbox_executable_unreachable"
        } else {
            "executable_missing"
        };
        for (build, code) in [
            (with(&format!("./tools/{name}"), "{workspace}"), missing),
            (with(&tool, "{workspace}/tools"), "cwd_missing"),
            (with(&tool, "tools"), "cwd_missing"),
        ] {
            p.config = build;
            let v = p.plan(CHECK, false);
            assert_eq!(v["readiness"]["build"]["code"], code, "{sandbox}: {v}");
            assert_eq!(v["readiness"]["test"]["status"], "pass", "{sandbox}: {v}");
            p.plan(&["--full", "--check-execution", "--redact"], false);
            p.config = p
                .config
                .replace("[\"shared/support\"]", "[\"shared/support\",\"tools\"]");
            let v = p.plan(CHECK, true);
            assert_eq!(v["readiness"]["build"]["status"], "pass", "{sandbox}: {v}");
        }
        // A copied regular file is not a working folder in either sandbox mode.
        p.config = with(&tool, "shared/support/math.h");
        let v = p.plan(CHECK, false);
        assert_eq!(
            v["readiness"]["build"]["code"], "cwd_missing",
            "{sandbox}: {v}"
        );
        // What only a run makes stays unchecked.
        p.config = with(&tool, "{build_dir}/sub");
        let status = &p.plan(CHECK, true)["readiness"]["build"]["status"];
        if sandbox == "bwrap" {
            assert_eq!(status, "not_checked");
        }
    }
}
