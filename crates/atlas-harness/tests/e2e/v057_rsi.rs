//! v0.5.7 options of a version 2 run, on a prepared copy of two C++ files. The real repo-atlas
//! indexes behind a proxy that logs its arguments. The site's tools are one small program.
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
};

const TOOL: &str = r###"
use std::{
    env, fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, exit},
};

fn read(p: impl AsRef<Path>) -> String {
    fs::read_to_string(p).unwrap()
}
fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env::var("FIXTURE").unwrap()).join(name)
}
fn log(name: &str, line: &str) {
    let mut f = fs::OpenOptions::new().create(true).append(true).open(fixture(name)).unwrap();
    writeln!(f, "{line}").unwrap();
}
fn real() -> Command {
    let mut c = Command::new(env::var_os("REAL_CONTROL").unwrap());
    if env::var("LIBCLANG_PATH").is_ok_and(|p| p.contains("bitefoundry")) {
        c.env_remove("LIBCLANG_PATH");
    }
    c
}
fn control(args: &[String]) {
    let mode = env::var("CONTROL").unwrap_or_default();
    log("control.log", &args.join(" "));
    log("libclang.log", &env::var("LIBCLANG_PATH").unwrap_or_default());
    if mode == "old" && args[0] == "cdb" {
        eprintln!("error: unrecognized subcommand 'units'");
        exit(2);
    }
    if mode == "one-root" && args[0] == "ingest-profile" && args[1] == "--help" {
        return;
    }
    let status = real().args(args).status().unwrap();
    if let Some(state) = mode.strip_prefix("update-") && args[0] == "update" && args[1] != "--help" {
        let at = args.iter().position(|a| a == "--report").unwrap();
        let report = read(&args[at + 1]).replace("\"ok\"", &format!("\"{state}\""));
        fs::write(&args[at + 1], report).unwrap();
    }
    exit(status.code().unwrap());
}
fn main() {
    let mut a: Vec<String> = env::args().collect();
    let stem = |p: &str| Path::new(p).file_stem().unwrap().to_str().unwrap().to_owned();
    if stem(&a[0]) == "repo-atlas" {
        return control(&a[1..]);
    }
    if a[1] == "launch" {
        log("stages.log", &format!("{} {}", a[2], env::var("ATLAS_SANDBOX_STAGE").unwrap()));
        if stem(&a[3]) != "fixture" {
            exit(Command::new(&a[3]).args(&a[4..]).status().unwrap().code().unwrap());
        }
        a.drain(1..4);
    }
    let sources = ["product/core/a.cc", "product/core/other.cc"];
    match a[1].as_str() {
        "agent" => {
            let mut prompt = String::new();
            std::io::stdin().read_to_string(&mut prompt).unwrap();
            log("prompts.log", &prompt);
            // each call's own file, also when arms run at once
            let mut n = 1;
            let mut file = loop {
                let path = fixture(&format!("prompt-{n}.txt"));
                match fs::OpenOptions::new().write(true).create_new(true).open(path) {
                    Ok(file) => break file,
                    Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists),
                }
                n += 1;
            };
            file.write_all(prompt.as_bytes()).unwrap();
            println!("agent says hello");
            eprintln!("agent warns");
            if env::var("AGENT").is_ok_and(|v| v == "fail") {
                exit(3);
            }
            let first = prompt.lines().next().unwrap();
            let file = sources[usize::from(first.contains("other.cc"))];
            let code = read(file) + " // gain";
            fs::write(file, code).unwrap();
            if let Ok(script) = env::var("AGENT_SH") {
                assert!(Command::new("sh").args(["-c", &script]).status().unwrap().success());
            }
        }
        "gen" => fs::write(&a[2], "// generated").unwrap(),
        "cdb" => drop(fs::copy(fixture("compile_commands.json"), &a[2]).unwrap()),
        "index" => {
            let [src, cdb, out, report, id, cache] = &a[2..] else { panic!("{a:?}") };
            let status = real()
                .args(["build", src, "--lang", "cpp", "--no-git", "--no-cmake", "--no-ir"])
                .args(["--compile-commands", cdb, "--out", out, "--report", report])
                .args(["--snapshot-id", id, "--cache-dir", cache])
                .status()
                .unwrap();
            exit(status.code().unwrap());
        }
        "build" => {
            if env::var("BUILD").is_ok_and(|v| v == "fail") {
                exit(4);
            }
            let gains: usize = sources.iter().map(|s| read(s).matches("// gain").count()).sum();
            fs::write(&a[2], (100 - 20 * gains).to_string()).unwrap();
        }
        "test" => {
            // as ctest does in its --test-dir
            if let Some(file) = a.get(3) {
                fs::write(file, format!("{:?}", std::time::SystemTime::now())).unwrap();
            }
            if env::var("TEST").is_ok_and(|v| v == "fail") {
                exit(6);
            }
            fs::write(&a[2], r#"{"tests":[{"name":"T","status":"pass"}]}"#).unwrap();
        }
        "exit" => exit(a[2].parse().unwrap()),
        "exit-test" => exit(if sources.iter().any(|s| read(s).contains("// gain")) { 7 } else { 0 }),
        "oracle" => fs::write(&a[2], "ok").unwrap(),
        "compare" => assert_eq!(read(&a[2]), read(&a[3])),
        "measure" => {
            let mut cost = read(&a[2]);
            if cost != "100" && a.get(5).is_some_and(|w| w == "secretcase") {
                match env::var("HOLDOUT").as_deref() {
                    Ok("slow") => cost = "987654".into(),
                    Ok("crash") => {
                        eprintln!("secretcase broke");
                        exit(5);
                    }
                    _ => (),
                }
            }
            fs::write(&a[3], "ok").unwrap();
            let metrics = format!(r#"{{"time_wall_clock":{cost},"instructions":{cost}}}"#);
            fs::write(&a[4], metrics).unwrap();
        }
        "profile" => drop(fs::copy(fixture(&a[2]), &a[3]).unwrap()),
        _ => panic!("{a:?}"),
    }
}
"###;

const CONFIG: &str = r#"
version = 2
[vcs]
baseline = "prepared"
prepared_dir = "@D/src"
[workspace]
state_root = "@D/state"
source_subdir = "product"
editable = ["core/"]
[cpp]
compile_commands = "@D/compile_commands.json"
path_map = ["@D/src={workspace}"]
no_ir = true
[execution]
sandbox = "custom"
sandbox_cmd = ["@T", "launch", "{stage}"]
build = ["@T", "build", "{build_dir}/app"]
release_bin = "{build_dir}/app"
test = ["@T", "test", "{test_report}"]
test_format = "json"
benchmark = ["@T", "measure", "{bin}", "{out}", "{measure_out}"]
command_timeout_seconds = 60
[rsi]
max_rounds = 1
candidates_per_round = 1
[gate]
ab_pairs = 6
[output]
directory = "@D/export"
[[workloads]]
name = "train"
cmd = '"@T" oracle "{out}"'
oracle = "file-equal"
"#;

pub(super) fn read(p: impl AsRef<Path>) -> String {
    fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.as_ref().display()))
}
pub(super) fn value(p: impl AsRef<Path>) -> Value {
    serde_json::from_str(&read(p)).unwrap()
}
fn slash(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}
pub(super) fn exe(name: &str) -> String {
    format!("{name}{}", env::consts::EXE_SUFFIX)
}
pub(super) fn text(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr)
}
pub(super) fn success(out: Output) {
    assert!(out.status.success(), "{}", text(&out));
}
#[track_caller]
pub(super) fn failure(out: Output, why: &str) {
    let text = text(&out);
    assert!(
        !out.status.success() && text.contains(why),
        "expected {why}: {text}"
    );
}

pub(super) struct Project {
    pub dir: PathBuf,
    pub config: String,
    pub env: Vec<(&'static str, String)>,
}

impl Project {
    pub fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        static TOOL_BIN: OnceLock<Vec<u8>> = OnceLock::new();
        let raw = env::temp_dir().join(format!(
            "v057-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        for sub in ["bin", "home", "src/product/core"] {
            fs::create_dir_all(raw.join(sub)).unwrap();
        }
        let dir = PathBuf::from(
            raw.canonicalize()
                .unwrap()
                .to_str()
                .unwrap()
                .trim_start_matches(r"\\?\"),
        );
        let tool = TOOL_BIN.get_or_init(|| {
            let (src, bin) = (dir.join("tool.rs"), dir.join(exe("tool")));
            fs::write(&src, TOOL).unwrap();
            let mut c = Command::new("rustc");
            success(
                c.arg("--edition=2024")
                    .arg(src)
                    .arg("-o")
                    .arg(&bin)
                    .output()
                    .unwrap(),
            );
            fs::read(bin).unwrap()
        });
        for name in ["fixture", "repo-atlas"] {
            let path = dir.join("bin").join(exe(name));
            fs::write(&path, tool).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        let mut entries = vec![];
        for (i, name) in ["a.cc", "other.cc"].iter().enumerate() {
            let main = if i == 0 {
                "\nint main() { return hot0(3); }"
            } else {
                ""
            };
            let code = format!(
                "int sum{i}(int n) {{\n  int s=0;\n  for(int j=0;j<n;j++) s+=j;\n  return s;\n}}\nint hot{i}(int n) {{\n  int v=0;\n  for(int i=0;i<n;i++) v+=sum{i}(i);\n  return v;\n}}{main}"
            );
            let file = dir.join("src/product/core").join(name);
            fs::write(&file, code).unwrap();
            entries.push(
                json!({"directory": slash(&dir.join("src")), "file": slash(&file),
                "arguments": ["clang++", "-c", slash(&file)]}),
            );
        }
        fs::write(
            dir.join("compile_commands.json"),
            json!(entries).to_string(),
        )
        .unwrap();
        let config = CONFIG
            .replace("@T", &slash(&dir.join("bin").join(exe("fixture"))))
            .replace("@D", &slash(&dir));
        Self {
            dir,
            config,
            env: vec![],
        }
    }
    /// Add a line at the start of a configuration table.
    pub fn set(&mut self, table: &str, line: &str) {
        let head = format!("[{table}]\n");
        if !self.config.contains(&head) {
            self.config.push_str(&head);
        }
        self.config = self.config.replace(&head, &format!("{head}{line}\n"));
    }
    pub fn tool(&self, args: &str) -> String {
        let bin = slash(&self.dir.join("bin").join(exe("fixture")));
        let args = args.split(' ').map(|a| format!(", \"{a}\""));
        format!("[\"{bin}\"{}]", args.collect::<String>())
    }
    pub fn cmd(&self, action: &str, args: &[&str]) -> Output {
        // The verbatim paths of a Windows run take no forward slash.
        let sep = if cfg!(windows) { r"}\\" } else { "}/" };
        fs::write(self.dir.join("cfg.toml"), self.config.replace("}/", sep)).unwrap();
        let mut c = Command::new(env!("CARGO_BIN_EXE_atlas-harness"));
        c.current_dir(&self.dir).arg(action).arg("src");
        c.args(["--config", "cfg.toml"]).args(args);
        if action == "run" {
            if !args.contains(&"--baseline-only") {
                c.args(["--agent-cmd", "fixture agent"]);
            }
            if !args.contains(&"--control-bin") {
                c.arg("--control-bin")
                    .arg(self.dir.join("bin").join(exe("repo-atlas")));
            }
        }
        let path = env::split_paths(&env::var_os("PATH").unwrap()).collect::<Vec<_>>();
        let path = [vec![self.dir.join("bin")], path].concat();
        c.env("PATH", env::join_paths(path).unwrap())
            .env("HOME", self.dir.join("home"))
            .env_remove("P4TICKETS")
            .env("FIXTURE", &self.dir)
            .env("REAL_CONTROL", super::p4_rsi::control())
            .envs(self.env.iter().map(|(k, v)| (k, v)));
        c.output().unwrap()
    }
    pub fn plan(&self, args: &[&str]) -> Value {
        let out = self.cmd("plan", &[&["--format", "json"], args].concat());
        serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{}", text(&out)))
    }
    fn run_dir(&self) -> PathBuf {
        let runs = fs::read_dir(self.dir.join("state/runs")).unwrap();
        runs.map(|e| e.unwrap().path()).max().unwrap()
    }
    pub fn private(&self) -> PathBuf {
        self.run_dir().join("private")
    }
    pub fn log(&self) -> Vec<Value> {
        let log = read(self.private().join("log.jsonl"));
        log.lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
    /// The logged command lines of the control binary, without --help probes.
    pub fn control(&self, command: &str) -> Vec<String> {
        let log = fs::read_to_string(self.dir.join("control.log")).unwrap_or_default();
        log.lines()
            .filter(|l| l.starts_with(command) && !l.contains("--help"))
            .map(str::to_owned)
            .collect()
    }
    /// Index S0 once, keep its atlas and report as atlas.json and report.json, and start over.
    pub fn indexed() -> Self {
        let p = Self::new();
        success(p.cmd("run", &["--baseline-only"]));
        let private = p.private();
        assert_eq!(
            value(private.join("baseline-summary.json"))["indexSource"],
            "builtin"
        );
        fs::copy(
            private.join("snapshots/s0/base.json"),
            p.dir.join("atlas.json"),
        )
        .unwrap();
        fs::copy(
            private.join("work-host/s0/build-report.json"),
            p.dir.join("report.json"),
        )
        .unwrap();
        p.reset();
        p
    }
    pub fn reset(&self) {
        for name in ["state", "export"] {
            unseal(&self.dir.join(name));
            fs::remove_dir_all(self.dir.join(name)).unwrap();
        }
        fs::remove_file(self.dir.join("control.log")).unwrap();
    }
}

// Successful runs leave their snapshots sealed.
fn unseal(dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    }
    for e in fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.symlink_metadata().unwrap().is_dir() {
            unseal(&p);
        }
    }
}
impl Drop for Project {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            unseal(&self.dir);
            fs::remove_dir_all(&self.dir).unwrap();
        }
    }
}

#[test]
fn t1a_supplied_atlas_skips_the_s0_index() {
    let p = Project::indexed();
    let supplied = ["--atlas", "atlas.json", "--atlas-report", "report.json"];
    for args in [&supplied[..2], &supplied[..]] {
        success(p.cmd("run", &[args, &["--baseline-only"]].concat()));
        let private = p.private();
        assert!(!private.join("work-host/s0/build-report.json").exists());
        assert!(!private.join("work-host/s0/atlas-cache").exists());
        assert!(p.control("build").is_empty());
        let summary = value(private.join("baseline-summary.json"));
        assert_eq!(summary["durationsMs"]["index"], 0);
        assert_eq!(summary["indexSkipped"], true);
        assert_eq!(summary["indexSource"], "supplied");
        let cov = value(private.join("snapshots/s0/coverage.json"));
        let units: Vec<_> = (cov["unitCoverage"].as_array().unwrap().iter())
            .map(|u| u["unit"].as_str().unwrap())
            .collect();
        assert_eq!(units, ["core/a.cc", "core/other.cc"]);
        let digests = &value(private.join("run_fingerprint.json"))["validatorDigests"];
        assert!(digests["atlas"].is_string());
        assert_eq!(digests["atlas_report"].is_string(), args.len() == 4);
        assert!(digests["index_cmd"].is_null());

        success(p.cmd("run", &[args, &["--resume"]].concat()));
        assert_eq!(
            value(p.dir.join("export/report.json"))["chain"],
            json!(["s0", "s1"])
        );
        assert!(p.control("build").is_empty());
        p.reset();
    }
}

#[test]
fn t1b_supplied_atlas_must_describe_s0() {
    let mut p = Project::indexed();
    let base = value(p.dir.join("atlas.json"));
    let report = value(p.dir.join("report.json"));
    let hash = base["fileHashes"]["core/a.cc"].as_str().unwrap().to_owned();
    assert_eq!(hash.len(), 32);
    let changed = |edit: &dyn Fn(&mut Value, &mut Value)| {
        let (mut base, mut report) = (base.clone(), report.clone());
        edit(&mut base, &mut report);
        fs::write(p.dir.join("bad.json"), base.to_string()).unwrap();
        fs::write(p.dir.join("bad-report.json"), report.to_string()).unwrap();
        let args = ["--atlas", "bad.json", "--atlas-report", "bad-report.json"];
        p.cmd("run", &[&args[..], &["--baseline-only"]].concat())
    };
    type Edit<'a> = &'a dyn Fn(&mut Value, &mut Value);
    let cases: [(&str, Edit); 7] = [
        ("S0 snapshot.id mismatch", &|b, _| {
            b["snapshot"]["id"] = json!("other")
        }),
        (
            "S0 compileConfig.units mismatch: missing [\"core/other.cc\"], extra [\"core/a.cc\"]",
            &|b, _| b["compileConfig"]["units"] = json!(["core/a.cc", "core/a.cc"]),
        ),
        ("S0 atlas file hash mismatch: core/a.cc", &|b, _| {
            b["fileHashes"]["core/a.cc"] = json!("0".repeat(32))
        }),
        ("S0 atlas file hash mismatch: core/a.cc", &|b, _| {
            b["fileHashes"]["core/a.cc"] = json!(&hash[..16])
        }),
        ("not the report of a complete", &|_, r| {
            *r = json!({
                "lang": "cpp", "targetsFrom": "", "translationUnits": 0
            })
        }),
        ("not the report of a complete", &|_, r| {
            r["unitCoverage"].as_array_mut().unwrap().pop();
        }),
        ("unitCoverage differs", &|_, r| {
            r["unitCoverage"][1]["unit"] = json!("core/a.cc")
        }),
    ];
    for (why, edit) in cases {
        failure(changed(edit), why);
        assert_eq!(
            value(p.private().join("baseline-summary.json"))["failedPhase"],
            "index"
        );
    }
    assert!(p.control("build").is_empty());
    p.env.push(("CONTROL", "old".into()));
    failure(
        p.cmd("run", &["--baseline-only", "--atlas", "atlas.json"]),
        "upgrade --control-bin to 0.5.7+ to verify supplied/index_cmd compile units",
    );
}

#[test]
fn t1c_cpp_options_reach_the_indexer() {
    let mut p = Project::new();
    p.set(
        "cpp",
        "jobs = 2\ncache_dir = \"./x/../cache\"\nfast_pch = true\npch_warm = true\ncache_errors = true\nmax_rss = \"64G\"",
    );
    success(p.cmd("run", &[]));
    assert!(p.dir.join("cache").is_dir());
    assert!(!p.private().join("work-host/s0/atlas-cache").exists());
    let builds = p.control("build");
    let [warm, build] = &builds[..] else {
        panic!("{builds:?}")
    };
    assert!(warm.contains("--pch-warm") && !build.contains("--pch-warm"));
    assert!(!warm.contains("--report") && !warm.contains("--out"));
    let updates = p.control("update");
    assert_eq!(updates.len(), 1);
    let cache = p.dir.join("cache");
    for line in [warm, build, &updates[0]] {
        let common = [
            "--jobs 2",
            "--fast-pch",
            "--max-rss 64G",
            &format!("--cache-dir {} ", cache.display()),
        ];
        for flag in common {
            assert!(line.contains(flag), "{flag}: {line}");
        }
        assert_eq!(line.contains("--cache-errors"), line.starts_with("build"));
    }
}

#[test]
fn t1c_candidates_share_the_s0_cache_by_default() {
    let p = Project::new();
    success(p.cmd("run", &[]));
    let cache = Path::new("work-host").join("s0").join("atlas-cache");
    for line in [p.control("build"), p.control("update")].concat() {
        assert!(line.contains(cache.to_str().unwrap()), "{line}");
        assert!(
            !line.contains("--jobs") && !line.contains("--max-rss"),
            "{line}"
        );
    }
}

#[test]
fn t1c_cache_dir_and_its_pch_store_stay_out_of_the_source() {
    let mut p = Project::new();
    let config = p.config.clone();
    for (dir, rule) in [("src/cache", "original"), ("state/runs/cache", "runs")] {
        p.config = config.clone();
        p.set("cpp", &format!("cache_dir = \"{dir}\""));
        let v = p.plan(&["--check-execution"]);
        let sandbox = &v["readiness"]["sandbox"];
        assert_eq!(sandbox["status"], "fail", "{v}");
        assert!(
            ["original", "prepared", "runs"]
                .contains(&sandbox["evidence"]["protectedRule"].as_str().unwrap())
        );
        assert!(
            sandbox["reason"]
                .as_str()
                .unwrap()
                .contains("cpp.cache_dir")
        );
        let out = p.cmd("run", &["--baseline-only"]);
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(!out.status.success());
        let end = err.find("\n}").unwrap() + 2;
        let d: Value = serde_json::from_str(&err[err.find('{').unwrap()..end]).unwrap();
        for key in ["code", "stage", "path", "protectedRule", "reason", "fix"] {
            assert!(d[key].is_string(), "{key}: {err}");
        }
        assert!(rule == "runs" || d["protectedRule"] != "runs", "{d}");
        assert!(!p.dir.join("state").exists());
    }
    // the folder itself is fine, the store beside it is a link into the source
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(p.dir.join("src"), p.dir.join("cache-pch")).unwrap();
        p.config = config;
        p.set("cpp", "cache_dir = \"cache\"");
        failure(p.cmd("run", &["--baseline-only"]), "cache-pch");
    }
}

#[test]
fn t1c_index_cmd_replaces_the_s0_index() {
    let mut p = Project::new();
    let args = "index {source_root} {cdb_file} {atlas_out} {report_out} {snapshot_id} {cache_dir}";
    // a bare name is looked up on PATH, never in the working folder
    let bin = slash(&p.dir.join("bin").join(exe("fixture")));
    let cmd = p.tool(args).replace(&bin, &exe("fixture"));
    p.set("cpp", &format!("index_cmd = {cmd}"));
    fs::write(p.dir.join("src").join(exe("fixture")), "not a program").unwrap();
    let v = p.plan(&["--check-execution"]);
    assert_eq!(v["readiness"]["index"]["status"], "pass", "{v}");
    let stages = v["budgetScope"]["commandTimeoutAppliesTo"]
        .as_array()
        .unwrap();
    assert!(stages.contains(&json!("index")));

    success(p.cmd("run", &[]));
    let private = p.private();
    assert!(p.control("build").is_empty());
    assert_eq!(p.control("cdb units").len(), 1);
    let summary = value(private.join("baseline-summary.json"));
    assert_eq!(summary["indexSource"], "index_cmd");
    assert!(summary["indexSkipped"].is_null());
    let digests = &value(private.join("run_fingerprint.json"))["validatorDigests"];
    assert_eq!(digests["index_cmd"], digests["test"]);
    success(p.cmd("run", &["--resume"]));
    p.reset();

    let config = p.config.clone();
    p.config = config.replace(&cmd, &p.tool("compare cfg.toml cfg.toml"));
    p.config = p
        .config
        .replace("cfg.toml", &slash(&p.dir.join("cfg.toml")));
    failure(
        p.cmd("run", &["--baseline-only"]),
        "cpp.index_cmd did not write",
    );
    p.config = config.replace(&cmd, "[\"no-such-indexer\"]");
    let v = p.plan(&["--check-execution"]);
    assert_eq!(v["readiness"]["index"]["code"], "executable_missing");
}

#[cfg(target_os = "linux")]
#[test]
fn t1c_index_cmd_writes_the_shared_cache_under_bwrap() {
    let mut p = Project::indexed();
    fs::create_dir(p.dir.join("made")).unwrap();
    fs::rename(p.dir.join("atlas.json"), p.dir.join("made/atlas.json")).unwrap();
    let made = slash(&p.dir.join("made"));
    p.config = p
        .config
        .replace("sandbox = \"custom\"", "sandbox = \"bwrap\"");
    p.set("execution.stage.index", &format!("ro_paths = [\"{made}\"]"));
    p.set("cpp", "cache_dir = \"cache\"");
    let script = format!(
        "test ! -w {{source_root}} && touch {{cache_dir}}/a {{cache_dir}}-pch/b && cp {made}/atlas.json {{atlas_out}}"
    );
    p.set(
        "cpp",
        &format!("index_cmd = [\"/bin/sh\", \"-c\", \"{script}\"]"),
    );
    success(p.cmd("run", &["--baseline-only"]));
    assert!(p.dir.join("cache/a").is_file() && p.dir.join("cache-pch/b").is_file());
}

#[test]
fn t1c_full_reindex_can_be_turned_off() {
    let mut p = Project::new();
    p.env.push(("CONTROL", "update-skipped".into()));
    success(p.cmd("run", &[]));
    assert_eq!(p.log()[1]["outcome"], "commit");
    assert_eq!(p.control("build").len(), 2);
    p.reset();
    p.set("cpp", "allow_full_reindex = false");
    success(p.cmd("run", &[]));
    let row = &p.log()[1];
    assert_eq!(row["outcome"], "reject");
    let reason = row["reason"].as_str().unwrap();
    assert!(
        reason.contains("incomplete update coverage (cpp.allow_full_reindex = false)"),
        "{reason}"
    );
    assert_eq!(p.control("build").len(), 1);
}

#[test]
fn v060_a_coverage_regression_is_rejected_without_a_full_index() {
    let mut p = Project::new();
    for state in ["failed", "error"] {
        p.env = vec![("CONTROL", format!("update-{state}"))];
        success(p.cmd("run", &[]));
        let row = &p.log()[1];
        assert_eq!(row["outcome"], "reject");
        let reason = row["reason"].as_str().unwrap();
        assert!(reason.contains("coverage regression"), "{reason}");
        assert_eq!(p.control("build").len(), 1);
        p.reset();
    }
    // an error that S0 has too does not count against a candidate elsewhere
    p.env.clear();
    let other = p.dir.join("src/product/core/other.cc");
    fs::write(&other, format!("#include \"no_such.h\"\n{}", read(&other))).unwrap();
    success(p.cmd("run", &["--include-prefix", "core/a.cc"]));
    let coverage = value(p.private().join("snapshots/s0/coverage.json"));
    assert_eq!(coverage["unitCoverage"][1]["status"], "error", "{coverage}");
    assert_eq!(p.log()[1]["outcome"], "commit", "{:?}", p.log());
    let update = p.control("update");
    let report = Path::new("s0").join("coverage.json");
    assert!(
        update[0].contains("--base-report") && update[0].contains(report.to_str().unwrap()),
        "{update:?}"
    );
}

#[test]
fn v060_a_0_5_3_atlas_takes_its_units_from_the_report() {
    let p = Project::indexed();
    let path = p.dir.join("atlas.json");
    let mut base = value(&path);
    let units = base["compileConfig"]["units"].take();
    base["compileConfig"]
        .as_object_mut()
        .unwrap()
        .remove("units");
    fs::write(&path, base.to_string()).unwrap();
    let supplied = ["--baseline-only", "--atlas", "atlas.json", "--atlas-report"];
    failure(p.cmd("run", &supplied[..3]), "repo-atlas migrate");
    success(p.cmd("run", &[&supplied[..], &["report.json"]].concat()));
    let s0 = p.private().join("snapshots/s0");
    assert_eq!(value(s0.join("base.json"))["compileConfig"]["units"], units);
    assert!(p.control("build").is_empty());

    p.reset();
    let mut report = value(p.dir.join("report.json"));
    report["unitCoverage"][1]["unit"] = json!("core/a.cc");
    fs::write(p.dir.join("other.json"), report.to_string()).unwrap();
    failure(
        p.cmd("run", &[&supplied[..], &["other.json"]].concat()),
        "S0 compileConfig.units mismatch: missing [\"core/other.cc\"]",
    );
    base.as_object_mut().unwrap().remove("snapshot");
    fs::write(&path, base.to_string()).unwrap();
    failure(
        p.cmd("run", &[&supplied[..], &["report.json"]].concat()),
        "repo-atlas migrate --snapshot-id",
    );
}

#[test]
fn v060_the_agent_sees_the_profile_of_the_round() {
    let mut p = Project::new();
    p.env.push(("AGENT", "fail".into()));
    fs::write(p.dir.join("cpu"), "main;hot0 90\nmain;hot0;sum0 10\n").unwrap();
    p.set(
        "profile",
        &format!("cpu_cmd = [{}]", p.tool("profile cpu {profile_out}")),
    );
    success(p.cmd("run", &[]));
    let slot = p.log()[1]["slot"].as_str().unwrap().to_owned();
    let host = p.private().join("work-host").join(slot);
    let prompt = read(host.join("attempt-1/prompt.md"));
    assert!(prompt.contains("- profile: self 90%"), "{prompt}");
}

#[test]
fn v060_prepare_makes_a_copy_that_plan_and_run_accept() {
    let mut p = Project::new();
    let sdk = p.dir.join("sdk.h");
    fs::write(&sdk, "// sdk").unwrap();
    let linked = super::p4_rsi::link("../../sdk.h", p.dir.join("src/product/sdk.h"), false);
    let args = ["--out", "copy/ws", "--config-out", "prepared.toml"];
    let dry = p.cmd(
        "prepare",
        &[&args[..], &["--dry-run", "--format", "json"]].concat(),
    );
    let plan: Value = serde_json::from_slice(&dry.stdout).unwrap();
    success(dry);
    assert_eq!(plan["dryRun"], true);
    assert_eq!(plan["links"].as_array().unwrap().len(), usize::from(linked));
    assert!(!p.dir.join("copy").exists() && !p.dir.join("prepared.toml").exists());

    let done = p.cmd("prepare", &args);
    assert!(text(&done).starts_with("prepared "), "{}", text(&done));
    success(done);
    failure(p.cmd("prepare", &args), "already exists");
    let config = std::mem::replace(&mut p.config, read(p.dir.join("prepared.toml")));
    let v = p.plan(&["--full", "--check-execution"]);
    assert_eq!(v["diagnostics"], json!([]), "{v}");
    success(p.cmd("run", &["--baseline-only"]));

    // a dry run reports what blocks the copy and exits with an error
    p.config = config;
    let editable = p.dir.join("src/product/core/linked.h");
    if super::p4_rsi::link("../../../sdk.h", editable, false) {
        let out = p.cmd("prepare", &["--out", "other/ws", "--dry-run"]);
        assert!(String::from_utf8_lossy(&out.stdout).contains("error editable_symlink"));
        failure(out, "1 errors block the preparation");
    }
}

/// Needs bwrap.
#[test]
fn v060_plan_checks_commands_inside_the_sandbox_and_redacts_their_paths() {
    if !cfg!(target_os = "linux") {
        return;
    }
    let mut p = Project::new();
    let tool = |name: &str, script: &str| {
        let path = p.dir.join("src").join(name);
        fs::write(&path, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    };
    tool("good.sh", "#!/bin/sh\n");
    tool("bad.sh", "#!/opt/corp_secret/py\n");
    let original = slash(&tool("original.sh", "#!/bin/sh\n"));
    let test = p.tool("test {test_report}");
    let config = p
        .config
        .replace("sandbox = \"custom\"", "sandbox = \"bwrap\"");
    for (program, code) in [
        ("{workspace}/good.sh", None),
        ("/bin/sh", None),
        (
            "{workspace}/bad.sh",
            Some("sandbox_interpreter_unreachable"),
        ),
        (
            "{workspace}/none.sh",
            Some("sandbox_executable_unreachable"),
        ),
        ("corp_secret_tool", Some("sandbox_executable_not_found")),
        (&original, Some("sandbox_ro_path_protected")),
    ] {
        p.config = config.replace(&test, &format!("[\"{program}\"]"));
        let v = p.plan(&["--check-execution"]);
        let item = &v["readiness"]["test"];
        let Some(code) = code else {
            assert_eq!(item["status"], "pass", "{v}");
            continue;
        };
        assert_eq!(item["code"], code, "{v}");
        assert!(item["evidence"]["path"].is_string(), "{v}");
        let diagnostic = &v["diagnostics"][0];
        assert_eq!(diagnostic["field"], "test", "{v}");
        assert_eq!(diagnostic["details"]["path"], item["evidence"]["path"]);
        for format in ["json", "text"] {
            let args = ["--check-execution", "--redact", "--format", format];
            let out = text(&p.cmd("plan", &args));
            assert!(out.contains(code), "{out}");
            for secret in ["corp_secret", "/opt", &slash(&p.dir)] {
                assert!(!out.contains(secret), "{secret}: {out}");
            }
        }
    }
    // the optional commands and the workloads are checked in their own stages
    p.config = config.clone();
    p.set("cpp", "gen_cmd = [\"{gen_dir}/made\"]");
    p.set("execution", "extra_check = [\"{workspace}/good.sh\"]");
    p.set("profile", "cpu_cmd = [[\"{workspace}/bad.sh\"]]");
    let v = p.plan(&["--check-execution"]);
    assert_eq!(v["readiness"]["generate"]["status"], "not_checked", "{v}");
    assert_eq!(v["readiness"]["extraCheck"]["status"], "pass", "{v}");
    assert_eq!(v["readiness"]["profile"]["code"], "profile_failed", "{v}");
    assert_eq!(v["diagnostics"][0]["details"]["stage"], "profile", "{v}");
}

#[test]
fn t2a_the_launcher_gets_every_stage() {
    let mut p = Project::new();
    p.set("cpp", &format!("gen_cmd = {}", p.tool("gen {gen_dir}/g.h")));
    p.set("cpp", &format!("cdb_cmd = {}", p.tool("cdb {cdb_out}")));
    let args = "index {source_root} {cdb_file} {atlas_out} {report_out} {snapshot_id} {cache_dir}";
    p.set("cpp", &format!("index_cmd = {}", p.tool(args)));
    p.set(
        "profile",
        &format!("cpu_cmd = [{}]", p.tool("profile cpu {profile_out}")),
    );
    fs::write(p.dir.join("cpu"), "main;hot0 90\nmain;hot0;sum0 10\n").unwrap();
    let compare = p.tool("compare {expected} {actual}");
    p.config = p.config.replace(
        "oracle = \"file-equal\"",
        &format!("oracle = \"custom\"\ncomparator = {compare}\ncomparator_version = \"1\""),
    );
    success(p.cmd("run", &[]));
    let seen: BTreeSet<_> = read(p.dir.join("stages.log"))
        .lines()
        .map(str::to_owned)
        .collect();
    let expected = [
        "agent", "build", "cdb", "compare", "generate", "index", "measure", "profile", "test",
    ];
    assert!(
        seen.iter().map(String::as_str).eq(expected
            .map(|s| format!("{s} {s}"))
            .iter()
            .map(String::as_str)),
        "{seen:?}"
    );
}

#[test]
fn t3b_an_unmapped_profile_channel_stops_the_run() {
    let mut p = Project::new();
    fs::write(p.dir.join("unknown"), "x;y 90\n").unwrap();
    fs::write(p.dir.join("known"), "main;hot0 90\n").unwrap();
    // the heap profile maps: merged first it would hide the empty CPU channel
    let heap = json!({"dhatFileVersion": 2, "mode": "rust-heap", "verb": "Allocated",
        "pps": [{"tb": 64, "tbk": 1, "gb": 64, "gbk": 1, "fs": [1]}],
        "ftbl": ["[root]", "0x1: hot0 (a.cc:6)"]});
    fs::write(p.dir.join("heap"), heap.to_string()).unwrap();
    let config = p.config.clone();
    for (cpu, mem, root, why) in [
        (
            "unknown",
            "heap",
            None,
            Some("cpu profile maps to no atlas function"),
        ),
        (
            "known",
            "unknown",
            None,
            Some("mem profile maps to no atlas function"),
        ),
        ("known", "heap", Some("nothing"), Some("nothing")),
        ("known", "heap", Some("main"), None),
    ] {
        p.config = config.clone();
        let line = |name| format!("[{}]", p.tool(&format!("profile {name} {{profile_out}}")));
        let (cpu, mem) = (line(cpu), line(mem));
        let mem = if why.is_none() { "[]".into() } else { mem };
        p.set("profile", &format!("cpu_cmd = {cpu}\nmem_cmd = {mem}"));
        if let Some(root) = root {
            p.set("profile", &format!("root = \"{root}\""));
        }
        let out = p.cmd("run", &[]);
        match why {
            Some(why) => failure(out, why),
            None => success(out),
        }
        if root.is_some() {
            assert!(
                p.control("ingest-profile")
                    .iter()
                    .all(|l| l.contains("--root "))
            );
        }
        fs::remove_file(p.dir.join("control.log")).unwrap();
    }
}

#[test]
fn t4b_seed_limits_candidates_and_is_redacted() {
    let mut p = Project::new();
    p.config = p
        .config
        .replace("candidates_per_round = 1", "candidates_per_round = 9");
    p.env.push(("AGENT", "fail".into()));
    let files = |p: &Project| -> BTreeSet<String> {
        let round = value(p.private().join("round-1.json"));
        (round.as_array().unwrap().iter())
            .map(|c| c["file"].as_str().unwrap().to_owned())
            .collect()
    };
    success(p.cmd("run", &[]));
    assert_eq!(files(&p).len(), 2);
    p.reset();
    // the scope belongs to the agent settings: a measured baseline accepts one, then keeps it
    success(p.cmd("run", &["--baseline-only"]));
    success(p.cmd("run", &["--resume", "--seed", "main"]));
    assert_eq!(files(&p), BTreeSet::from(["core/a.cc".into()]));
    failure(
        p.cmd("run", &["--resume", "--seed", "hot1"]),
        "fingerprint mismatch",
    );

    p.set(
        "rsi",
        "scope = \"hybrid\"\nseed = [\"main\"]\ninclude_prefix = [\"core\"]",
    );
    p.reset();
    success(p.cmd("run", &["--seed", "hot1"]));
    assert_eq!(files(&p), BTreeSet::from(["core/other.cc".into()]));

    let v = p.plan(&["--redact"]);
    assert_eq!(v["rsi"]["scope"], "hybrid");
    assert_eq!(v["rsi"]["seed"], json!(["seed1"]));
    let prefix = v["rsi"]["include_prefix"][0].as_str().unwrap();
    assert!(prefix.starts_with("seg"), "{prefix}");
    let scope = v["unopenedChanges"]["scope"].as_str().unwrap();
    assert!(scope.starts_with("seg"), "{scope}");
    assert_eq!(p.plan(&[])["rsi"]["seed"], json!(["main"]));
}

#[test]
fn t7_agent_logs_survive_every_outcome() {
    let mut p = Project::new();
    p.env.push(("AGENT", "fail".into()));
    success(p.cmd("run", &[]));
    let check = |p: &Project, row: &Value| {
        let rel = row["agentLog"].as_str().unwrap();
        assert!(rel.starts_with("reports/slot-") && rel.ends_with("/attempt-1/agent.log"));
        let log = read(p.run_dir().join(rel));
        assert!(
            log.contains("agent says hello") && log.contains("agent warns"),
            "{log}"
        );
        rel.to_owned()
    };
    let rows = p.log();
    assert_eq!(rows[1]["outcome"], "reject");
    let rel = check(&p, &rows[1]);
    let slot = rows[1]["slot"].as_str().unwrap();
    assert!(rel.contains(slot));
    let prompt = p
        .private()
        .join("work-host")
        .join(slot)
        .join("attempt-1/prompt.md");
    assert!(read(prompt).starts_with("Optimize"));

    p.reset();
    // two winners: the second is put on top of the first without another agent call
    p.env.clear();
    p.config = p.config.replace(
        "candidates_per_round = 1",
        "candidates_per_round = 2\nbeam_width = 2",
    );
    success(p.cmd("run", &[]));
    let rows = p.log();
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert!(rows[1..].iter().all(|r| r["outcome"] == "commit"));
    assert_ne!(check(&p, &rows[1]), check(&p, &rows[2]));
    assert_eq!(rows[2]["stack"], true);
    assert!(
        !rows[2]["agentLog"]
            .as_str()
            .unwrap()
            .contains(rows[2]["slot"].as_str().unwrap())
    );
    success(p.cmd("run", &["--resume"]));
}

#[cfg(target_os = "linux")]
#[test]
fn t8_ro_paths_name_the_protected_rule() {
    let mut p = Project::new();
    let config = p
        .config
        .replace("sandbox = \"custom\"", "sandbox = \"bwrap\"");
    fs::write(p.dir.join("home/.p4config"), "secret").unwrap();
    fs::create_dir_all(p.dir.join("state/runs")).unwrap();
    for (path, rule) in [
        ("src/product", None),
        ("home", Some("HOME")),
        ("home/.p4config", Some("p4_credential")),
        ("state/runs", Some("runs")),
    ] {
        p.config = config.clone();
        let path = slash(&p.dir.join(path));
        p.set("execution.stage.agent", &format!("ro_paths = [\"{path}\"]"));
        let item = p.plan(&["--check-execution"])["readiness"]["sandbox"].clone();
        assert_eq!(item["code"], "sandbox_ro_path_protected", "{item}");
        assert_eq!(item["evidence"]["path"], path);
        if let Some(rule) = rule {
            assert_eq!(item["evidence"]["protectedRule"], rule);
        }
        let redacted = p.plan(&["--check-execution", "--redact"])["readiness"]["sandbox"].clone();
        assert_eq!(
            redacted["evidence"]["protectedRule"],
            item["evidence"]["protectedRule"]
        );
        assert_ne!(redacted["evidence"]["path"], path);
        let err = text(&p.cmd("run", &["--baseline-only"]));
        assert!(
            err.contains("\"protectedRule\"") && err.contains(&path),
            "{err}"
        );
    }
}

#[test]
fn t9_npm_wrapper_and_failed_initialize() {
    let mut p = Project::new();
    let os = match env::consts::OS {
        "windows" => "win32",
        "macos" => "darwin",
        os => os,
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    };
    let modules = p.dir.join("npm").join("node_modules");
    let scope = modules.join("@bitefoundry");
    let main = scope.join("repo-atlas/bin");
    fs::create_dir_all(&main).unwrap();
    fs::write(
        main.join("repo-atlas.js"),
        "#!/usr/bin/env node\nrequire('./run')\n",
    )
    .unwrap();
    let js = main.join("repo-atlas.js");
    let shim = p.dir.join("npm/repo-atlas.cmd");
    fs::write(
        &shim,
        r#""%dp0%\node_modules\@bitefoundry\repo-atlas\bin\repo-atlas.js" %*"#,
    )
    .unwrap();
    for wrapper in [&js, &shim] {
        let out = p.cmd(
            "run",
            &[
                "--baseline-only",
                "--control-bin",
                wrapper.to_str().unwrap(),
            ],
        );
        failure(out, "missing platform package");
        assert!(!p.dir.join("state").exists());
    }
    let native = scope.join(format!("repo-atlas-{os}-{arch}/bin"));
    fs::create_dir_all(&native).unwrap();
    fs::copy(
        p.dir.join("bin").join(exe("repo-atlas")),
        native.join(exe("repo-atlas")),
    )
    .unwrap();
    let (sub, lib) = match os {
        "win32" => ("bin", "libclang.dll"),
        "darwin" => ("lib", "libclang.dylib"),
        _ => ("lib", "libclang.so"),
    };
    let clang = scope
        .join(format!("repo-atlas-clang-{os}-{arch}"))
        .join(sub);
    fs::create_dir_all(&clang).unwrap();
    fs::write(clang.join(lib), "").unwrap();
    p.env.push(("LIBCLANG_PATH", String::new()));
    let used = |p: &Project| {
        let log = read(p.dir.join("libclang.log"));
        fs::remove_file(p.dir.join("libclang.log")).unwrap();
        log.contains(&*clang.join(lib).to_string_lossy())
    };
    for wrapper in [&js, &shim] {
        let bin = ["--control-bin", wrapper.to_str().unwrap()];
        success(p.cmd("run", &[&bin[..], &["--baseline-only"]].concat()));
        assert_eq!(
            read(p.private().join("control-bin/libclang.path")),
            clang.join(lib).to_string_lossy()
        );
        assert!(used(&p));
        success(p.cmd("run", &[&bin[..], &["--resume"]].concat()));
        assert!(used(&p));
        p.reset();
    }

    // S0 is already sealed when the index fails
    p.set("cpp", &format!("index_cmd = {}", p.tool("gen {tmp}/x")));
    failure(p.cmd("run", &["--baseline-only"]), "did not write");
    let mut dirs = vec![p.dir.join("state")];
    let mut files = 0;
    while let Some(dir) = dirs.pop() {
        for e in fs::read_dir(dir).unwrap() {
            let path = e.unwrap().path();
            let meta = path.symlink_metadata().unwrap();
            if meta.is_dir() {
                dirs.push(path);
            } else {
                files += 1;
            }
            if meta.is_dir() || cfg!(windows) {
                assert!(!meta.permissions().readonly());
            }
        }
    }
    assert!(files > 2);
    fs::remove_dir_all(p.dir.join("state")).unwrap();
}
