//! C++ RSI with real CMake, CTest, worktrees and promotion.
use super::workspace::{Case, atlas, git};
use serde_json::{Value, json};
use std::env::{self, consts::EXE_SUFFIX};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const MOCK: &str = r##"
use std::{env, fs, io, io::Write, path::{Path, PathBuf}};
fn main() {
    let a: Vec<_> = env::args().collect();
    let side = PathBuf::from(env::var_os("FIXTURES").unwrap());
    let wt = env::current_dir().unwrap();
    let last = a.last().unwrap();
    let target = || PathBuf::from(env::var_os("CARGO_TARGET_DIR").unwrap());
    match a[1].as_str() {
        "agent" => {
            let task = io::read_to_string(io::stdin()).unwrap();
            assert!(task.contains("Avoid C/C++ undefined behavior") && task.contains("header/ABI"));
            let file = if task.contains("Optimize `macro:type:c:@S@Left`") {"left.cpp"} else {"right.cpp"};
            fs::write(file, fs::read_to_string(file).unwrap().replace(" + 0", "")).unwrap();
        }
        "oracle" => {
            assert!(fs::read_to_string(last).unwrap().contains("return"));
            println!("same");
        }
        "--runs" => {
            let time = if let Some(bin) = last.strip_prefix("fixture oracle ") {
                let text = fs::read_to_string(bin.trim_matches(&['"', '\''][..])).unwrap();
                20 + 20 * text.matches(" + 0").count()
            } else if last.contains("before-bin") {100} else {50};
            let data = r#"{"results":[{"measurements":[{"time_wall_clock":{"value":TIME}}]}]}"#;
            fs::write(&a[7], data.replace("TIME",&time.to_string())).unwrap();
            let mut trace = fs::OpenOptions::new().create(true).append(true)
                .open(Path::new(&a[7]).with_extension("trace")).unwrap();
            writeln!(trace,"{time}").unwrap();
        }
        "extra" => {
            assert_eq!(Path::new(&a[2]), target());
            assert_eq!(Path::new(&a[3]), target().join("rel/app"));
            assert_eq!(Path::new(&a[4]), wt.parent().unwrap().join("corpus"));
            let state = Path::new(last);
            assert_eq!(fs::read_to_string(state.join("scratch/hf.trace")).unwrap().lines().count(), 14);
            fs::write(state.join("checked"),"ok").unwrap();
            if state.join("beam/batch.json").exists() {
                fs::copy(state.join("beam/batch.json"), side.join("passed.json")).unwrap();
            }
        }
        "build" | "update" => {
            if last == "--help" {
                if side.join("probe-fail").exists() {
                    eprintln!("probe failed");
                    std::process::exit(9);
                }
                if side.join("modern").exists() { println!("--base-report --diagnostics-out"); }
                return;
            }
            let update = a[1] == "update";
            let db = if wt.join("CMakeLists.txt").exists() {
                target().join("rel/compile_commands.json")
            } else {
                wt.join("build/compile_commands.json")
            };
            assert!(db.is_file(), "{db:?}");
            let report = a.iter().position(|x|x=="--report").unwrap();
            fs::copy(side.join(if update {"update-report.json"} else {"build-report.json"}), &a[report+1]).unwrap();
            if update {
                let base_report = a.iter().position(|x|x=="--base-report");
                assert_eq!(base_report.is_some(), side.join("modern").exists());
                assert!(base_report.is_none_or(|i| a[i+1].ends_with("parent-report.json") && Path::new(&a[i+1]).is_file()));
                assert_eq!(a[3..5], [".","--compile-commands"]);
                assert_eq!(Path::new(&a[5]), db);
                assert_eq!(a[6]=="--no-ir",side.join("no-ir").exists());
                assert_eq!(Path::new(&a[2]), Path::new(last).parent().unwrap().join("base.json"));
            } else {
                assert_eq!(a[2..6], [".","--lang","cpp","--compile-commands"]);
                assert_eq!(Path::new(&a[6]), db);
                if last.contains("head.json.pending.") {
                    // The fallback build must already reflect the fast-forwarded sources.
                    let app = fs::read_to_string(target().join("rel/app")).unwrap().replace("\r\n", "\n");
                    for file in ["left.cpp", "right.cpp"] {
                        assert!(app.contains(&fs::read_to_string(file).unwrap()));
                    }
                }
            }
            fs::copy(side.join(if update {"delta.json"} else {"atlas.json"}),last).unwrap();
        }
        "ingest-profile" => {
            let paths: Vec<_> = a.windows(2).filter(|w| w[0]=="--strip-prefix").map(|w| Path::new(&w[1])).collect();
            assert_eq!(paths[0], wt.join("src root"));
            assert_eq!(paths[1], wt);
            if paths.len() == 3 {
                assert!(!paths[2].exists());
                fs::write(side.join("winner"), paths[2].to_str().unwrap()).unwrap();
            }
            fs::copy(side.join("metrics.json"),last).unwrap();
        }
        _ => panic!("{a:?}"),
    }
}
"##;

const CONFIG: &str = r#"
version = 1
[target]
objective = "runtime"
scope = "macro"
max_rounds = 1
beam_width = 2
candidates_per_round = 2
max_attempts = 1
[build]
release_bin = "{target_dir}/rel/app"
build_cmd = 'cmake -S "{worktree}" -B "{target_dir}/rel" && cmake --build "{target_dir}/rel"'
extra_check = 'fixture extra "{target_dir}" "{bin}" "{corpus}" "{state}"'
[gate]
ab_pairs = 6
time_metric = "wall"
[profile]
cpu_cmd = 'echo profile > "{out}"'
strip_prefix = ["{worktree}/src root"]
[[workloads]]
name = "demo"
cmd = 'fixture oracle "{bin}"'
oracle = "stdout-equal"
"#;

const PROJECT: &str = r#"cmake_minimum_required(VERSION 3.20)
project(demo NONE)
file(READ left.cpp left)
file(READ right.cpp right)
file(APPEND "${CMAKE_BINARY_DIR}/calls" "configure\n")
file(WRITE "${CMAKE_BINARY_DIR}/app" "${left}${right}")
file(WRITE "${CMAKE_BINARY_DIR}/compile_commands.json" "[]")
enable_testing()
add_test(NAME demo COMMAND "${CMAKE_COMMAND}" -E echo tested)
"#;

fn available(tool: &str) -> bool {
    Command::new(tool)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn read(path: impl AsRef<Path>) -> String {
    String::from_utf8_lossy(&fs::read(path).unwrap()).into_owned()
}

fn success(out: Output) {
    assert!(out.status.success(), "{out:?}");
}

/// What the mock reports for the two TUs when it builds or updates.
fn reports(c: &Case, kind: &str, left: &str, right: &str) {
    let unit = |unit: &str, status: &str| json!({"unit":unit,"status":status,"includes":[]});
    let report = json!({"unitCoverage":[unit("left.cpp", left), unit("right.cpp", right)]});
    fs::write(
        c.side.join(format!("{kind}-report.json")),
        report.to_string(),
    )
    .unwrap();
}

fn setup(name: &str, project: &str, config: &str) -> Option<Case> {
    if !available("cmake") || cfg!(windows) && !available("ninja") {
        eprintln!("SKIP {name}: missing CMake or Ninja");
        return None;
    }
    let mut c = Case::new(name, &[]);
    git(&c.repo, &["rm", "-q", "Cargo.toml", "src/lib.rs"]);
    fs::write(c.repo.join("CMakeLists.txt"), project).unwrap();
    let mut base: Value = serde_json::from_str(&atlas(0, false)).unwrap();
    base["repo"]["lang"] = json!("cpp");
    base["base"]["commands"] = json!([]);
    base["tests"] = json!([]);
    let mut funcs = vec![];
    let mut refs = json!({"symbols":[], "byFn":{}});
    let mut metrics = json!({"schema":"repo-atlas-metrics/1","profile":{}});
    for (i, ty) in ["Left", "Right"].iter().enumerate() {
        let stem = ty.to_lowercase();
        let header = format!("{stem}.h");
        let file = format!("{stem}.cpp");
        let mut src = format!("#include \"{header}\"\n");
        fs::write(
            c.repo.join(&header),
            format!("struct {ty} {{ int x; }};\nint {stem}1({ty});\n"),
        )
        .unwrap();
        refs["symbols"].as_array_mut().unwrap().push(
            json!({"symbol":format!("c:@S@{ty}"),"name":ty,"kind":"type","file":header,"line":1}),
        );
        for n in [1, 2] {
            let id = format!("{stem}{n}");
            let code = format!("int {id}({ty} v) {{ return v.x + 0; }}");
            src.push_str(&format!("{code}\n"));
            funcs.push(json!({"id":id,"name":id,"crate":"demo","file":file,"line":n+1,"endLine":n+1,"code":code,"hash":id}));
            refs["byFn"][&id] = json!([{"sym":i}]);
            metrics["profile"][&id] = json!({"selfPct": if i == 0 {30} else {20}});
        }
        fs::write(c.repo.join(file), src).unwrap();
    }
    base["base"]["functions"] = json!(funcs);
    base["refs"] = refs;
    let delta = json!({"schema":"repo-atlas-delta/1","base":{"functions":4,"edges":0},"fileHashes":{"left.cpp":"updated"}});
    for (file, data) in [("atlas", base), ("metrics", metrics), ("delta", delta)] {
        fs::write(c.side.join(format!("{file}.json")), data.to_string()).unwrap();
    }
    for kind in ["build", "update"] {
        reports(&c, kind, "ok", "ok");
    }
    git(&c.repo, &["add", "-A"]);
    git(&c.repo, &["commit", "-qm", "cpp"]);
    fs::create_dir_all(c.state("corpus")).unwrap();
    fs::write(c.side.join("rsi.toml"), config).unwrap();
    fs::write(c.side.join("fixture.rs"), MOCK).unwrap();
    let tool = c.side.join(format!("fixture{EXE_SUFFIX}"));
    success(
        Command::new("rustc")
            .current_dir(&c.side)
            .args(["--edition=2024", "fixture.rs", "-o"])
            .arg(&tool)
            .output()
            .unwrap(),
    );
    for name in ["repo-atlas", "hyperfine"] {
        fs::copy(&tool, c.side.join(format!("{name}{EXE_SUFFIX}"))).unwrap();
    }
    let path = env::var_os("PATH").unwrap();
    c.env.push((
        "PATH",
        env::join_paths(std::iter::once(c.side.clone()).chain(env::split_paths(&path))).unwrap(),
    ));
    c.env.push(("FIXTURES", c.side.clone().into()));
    if cfg!(windows) && project == PROJECT {
        c.env.push(("CMAKE_GENERATOR", "Ninja".into()));
    }
    Some(c)
}

fn run(c: &Case, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_atlas-harness"))
        .arg("run")
        .arg(&c.repo)
        .arg("--config")
        .arg(c.side.join("rsi.toml"))
        .args(["--agent-cmd", "fixture agent"])
        .args(args)
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CMAKE_GENERATOR")
        .envs(c.env.iter().cloned())
        .output()
        .unwrap()
}

fn state(c: &Case) -> PathBuf {
    c.state("runs")
        .join(read(c.state("runs/latest-rsi")).rsplit('/').next().unwrap())
}

#[test]
fn disjoint_cpp_clusters_stack_and_resume() {
    let Some(c) = setup("cpp-beam", PROJECT, CONFIG) else {
        return;
    };
    success(run(&c, &[]));
    let rows = c.log();
    assert_eq!(rows.len(), 2, "{rows:#?}");
    let state = state(&c);
    let wt = c.worktree();
    for (i, ty) in ["Left", "Right"].iter().enumerate() {
        assert_eq!(rows[i]["outcome"], "commit", "{rows:#?}");
        assert_eq!(rows[i]["candidate"], format!("macro:type:c:@S@{ty}"));
        assert_eq!(rows[i]["members"].as_array().unwrap().len(), 2);
        let rel = state.join(format!("target-beam-{i}/rel"));
        assert_eq!(read(rel.join("calls")).trim(), "configure");
        assert!(read(rel.join("Testing/Temporary/LastTest.log")).contains("tested"));
        assert!(state.join(format!("beam/b{i}/checked")).exists());
    }
    assert_eq!(rows[1]["workloads"][0]["beforeTime"], 60.0);
    assert_eq!(rows[1]["workloads"][0]["afterTime"], 20.0);
    assert_eq!(read(state.join("target/rel/calls")).lines().count(), 2);
    assert!(state.join("checked").exists());
    assert!(read(state.join("base.json")).contains("updated"));
    assert_eq!(Path::new(read(state.join("before.wt")).trim()), wt);
    assert_eq!(git(&wt, &["status", "--porcelain"]), "");
    assert_eq!(git(&wt, &["rev-list", "--count", "main..HEAD"]), "2");

    // Replay the saved passes with only the winner retained, after detached worktree cleanup.
    let mut batch: Value = serde_json::from_str(&read(c.side.join("passed.json"))).unwrap();
    batch["finalized"] = json!([]);
    batch["tournament"] = json!(true);
    git(&wt, &["reset", "--hard", "main"]);
    fs::write(c.state("log.jsonl"), "").unwrap();
    fs::write(state.join("base.json"), "{").unwrap();
    fs::write(state.join("base.head"), "interrupted").unwrap();
    fs::write(wt.join(".gitmodules"), "not a git config").unwrap();
    let file = state.join("beam/batch.json");
    let mut partial = batch.clone();
    let other = partial["passed"].as_array_mut().unwrap().pop().unwrap();
    partial["passed"][0]["after_bin"] = other["after_bin"].clone();
    fs::write(&file, partial.to_string()).unwrap();
    collision(&c, &["--resume"]);
    fs::write(&file, batch.to_string()).unwrap();
    collision(&c, &["--resume", "--build-dir", "../build"]);
    collision(
        &c,
        &[
            "--resume",
            "--compile-commands",
            state.join("shared.json").to_str().unwrap(),
        ],
    );
    fs::write(&file, batch.to_string()).unwrap();
    fs::write(
        c.side.join("rsi.toml"),
        CONFIG.replace("max_rounds = 1", "max_rounds = 2"),
    )
    .unwrap();
    fs::write(
        c.side.join("metrics.json"),
        r#"{"schema":"repo-atlas-metrics/1","profile":{"left1":{"selfPct":0.0}}}"#,
    )
    .unwrap();
    success(run(&c, &["--resume"]));
    let winner = format!("{}-b0", wt.display());
    assert_eq!(read(c.side.join("winner")), winner);
    assert_eq!(read(state.join("before.wt")).trim(), winner);
    assert_eq!(
        read(state.join("base.head")),
        git(&wt, &["rev-parse", "HEAD"])
    );

    // Replay the same promotion with no saved executable, forcing a fresh main build. A state file
    // of an older version names no changed files.
    fs::remove_file(batch["passed"][0]["after_bin"].as_str().unwrap()).unwrap();
    assert_eq!(batch["passed"][0]["changed_files"], json!(["left.cpp"]));
    batch["passed"][0]
        .as_object_mut()
        .unwrap()
        .remove("changed_files");
    let first = read(state.join("s0-report.json"));
    for status in ["failed", "ok"] {
        git(&wt, &["reset", "--hard", "main"]);
        fs::write(c.state("log.jsonl"), "").unwrap();
        fs::write(&file, batch.to_string()).unwrap();
        reports(&c, "build", status, "ok");
        success(run(&c, &["--resume"]));
        let rows = c.log();
        let row = rows.iter().find(|r| r["beam"] == 0).unwrap();
        if status == "ok" {
            assert_eq!(row["outcome"], "commit", "{rows:#?}");
        } else {
            assert_eq!(row["outcome"], "pruned", "{rows:#?}");
            assert!(row["reason"].as_str().unwrap().contains("left.cpp"));
            assert_eq!(git(&wt, &["rev-list", "--count", "main..HEAD"]), "0");
        }
        assert_eq!(read(state.join("s0-report.json")), first);
    }
    assert_eq!(Path::new(read(state.join("before.wt")).trim()), wt);
    assert_eq!(git(&wt, &["rev-parse", "HEAD"]), batch["passed"][0]["sha"]);
    fs::remove_dir_all(c.repo.parent().unwrap()).unwrap();
}

#[test]
fn a_tu_that_failed_before_blocks_only_the_candidate_that_changes_it() {
    for width in ["1", "2"] {
        // The mock's extra check expects one candidate in a state folder.
        let extra = CONFIG.lines().find(|l| l.starts_with("extra_check"));
        let config = CONFIG
            .replace(extra.unwrap(), "")
            .replace("beam_width = 2", &format!("beam_width = {width}"));
        let Some(c) = setup(&format!("cpp-failed-{width}"), PROJECT, &config) else {
            return;
        };
        for kind in ["build", "update"] {
            reports(&c, kind, "ok", "failed");
        }
        success(run(&c, &[]));
        let rows = c.log();
        assert_eq!(rows.len(), 2, "{rows:#?}");
        let of = |ty: &str| {
            let id = format!("macro:type:c:@S@{ty}");
            rows.iter().find(|r| r["candidate"] == id).unwrap()
        };
        assert_eq!(of("Left")["outcome"], "commit", "{rows:#?}");
        let right = of("Right");
        assert_eq!(
            (&right["outcome"], &right["stage"]),
            (&json!("fail"), &json!(3))
        );
        assert_eq!(
            right["reason"],
            "coverage regression: changed TU right.cpp failed"
        );
        let state = state(&c);
        for name in ["s0-report.json", "parent-report.json"] {
            assert!(read(state.join(name)).contains("failed"), "{name}");
        }
        fs::remove_dir_all(c.repo.parent().unwrap()).unwrap();
    }
}

fn collision(c: &Case, args: &[&str]) {
    let result = run(c, args);
    assert!(
        !result.status.success()
            && String::from_utf8_lossy(&result.stderr).contains("beam_width = 1"),
        "{result:?}"
    );
}

#[test]
fn shared_paths_fail_before_creating_arms() {
    for (name, dir) in [("absolute", ""), ("relative", "../build")] {
        let Some(c) = setup(name, PROJECT, CONFIG) else {
            return;
        };
        let shared = c.side.join("shared");
        let path = if dir.is_empty() {
            shared.to_str().unwrap()
        } else {
            dir
        };
        collision(
            &c,
            &[
                "--build-dir",
                path,
                "--atlas",
                c.side.join("atlas.json").to_str().unwrap(),
            ],
        );
        assert!(!state(&c).join("beam").exists());
        fs::remove_dir_all(c.repo.parent().unwrap()).unwrap();
    }
}

#[test]
fn compiled_static_cpp_release_ctest_and_no_ir() {
    let Some(compiler) = ["c++", "g++", "clang++"].into_iter().find(|c| available(c)) else {
        eprintln!("SKIP: no C++ compiler");
        return;
    };
    let project = r##"cmake_minimum_required(VERSION 3.20)
project(smoke CXX)
add_library(core STATIC left.cpp right.cpp)
file(WRITE "${CMAKE_BINARY_DIR}/main.cpp" "#include \"left.h\"\nint main(){return left1({1})-1;}\n")
add_executable(app "${CMAKE_BINARY_DIR}/main.cpp")
target_include_directories(app PRIVATE .)
target_link_libraries(app PRIVATE core)
enable_testing()
add_test(NAME smoke COMMAND app)
"##;
    let config = CONFIG
        .replace("beam_width = 2", "beam_width = 1")
        .replace("candidates_per_round = 2", "candidates_per_round = 1")
        .replace("fixture oracle ", "");
    let commands = &config[config.find("release_bin").unwrap()..config.find("[gate]").unwrap()];
    let config = config.replace(commands,r#"release_bin = "app"
atlas_cmd = 'repo-atlas build . --lang cpp --compile-commands "{target_dir}/rel/compile_commands.json" --no-ir'
"#);
    let Some(mut c) = setup("cpp-compiled", project, &config) else {
        return;
    };
    fs::write(c.side.join("no-ir"), "").unwrap();
    c.env.push(("CXX", compiler.into()));
    success(run(&c, &[]));
    assert_eq!(c.log()[0]["outcome"], "commit", "{:?}", c.log());
    let rel = state(&c).join("target/rel");
    let cache = read(rel.join("CMakeCache.txt"));
    assert!(cache.contains("CMAKE_BUILD_TYPE:STRING=Release"));
    if cfg!(windows) {
        assert!(cache.contains("CMAKE_GENERATOR:INTERNAL=Ninja"));
    }
    assert!(read(rel.join("compile_commands.json")).contains("left.cpp"));
    assert!(read(rel.join("Testing/Temporary/LastTest.log")).contains("Test Passed"));
    assert!(rel.join(format!("app{EXE_SUFFIX}")).is_file());
    assert_eq!(git(&c.worktree(), &["status", "--porcelain"]), "");
    #[cfg(target_os = "linux")]
    {
        let wt = c.worktree();
        fs::write(
            wt.join("CMakeLists.txt"),
            project.replace("STATIC", "SHARED"),
        )
        .unwrap();
        git(&wt, &["commit", "-qam", "switch to local shared library"]);
        let out = run(&c, &["--resume"]);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success()
                && err.contains("libcore.so")
                && err.contains("-DBUILD_SHARED_LIBS=OFF"),
            "{out:?}"
        );
    }
    fs::remove_dir_all(c.repo.parent().unwrap()).unwrap();
}

#[test]
fn cdb_only_snapshot_and_delta_share_the_checked_in_database() {
    let config = CONFIG
        .replace("beam_width = 2", "beam_width = 1")
        .replace("candidates_per_round = 2", "candidates_per_round = 1")
        .replace(
            "cmake -S \"{worktree}\" -B \"{target_dir}/rel\" && cmake --build \"{target_dir}/rel\"",
            "cmake -P build.cmake",
        )
        .replace("[build]", "[build]\ntest_cmd = 'fixture oracle \"{bin}\"'");
    let Some(c) = setup("cpp-cdb", PROJECT, &config) else {
        return;
    };
    git(&c.repo, &["rm", "CMakeLists.txt"]);
    fs::create_dir(c.repo.join("build")).unwrap();
    fs::write(c.repo.join("build/compile_commands.json"), "[]").unwrap();
    fs::write(
        c.repo.join("build.cmake"),
        r#"file(READ left.cpp left)
file(READ right.cpp right)
file(WRITE "$ENV{CARGO_TARGET_DIR}/rel/app" "${left}${right}")
"#,
    )
    .unwrap();
    git(&c.repo, &["add", "-A"]);
    git(&c.repo, &["commit", "-qm", "cdb only"]);
    let shared = c.side.join("targets");
    success(run(&c, &["--target-dir", shared.to_str().unwrap()]));
    assert_eq!(c.log()[0]["outcome"], "commit", "{:?}", c.log());
    let stamp = state(&c)
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert!(shared.join(format!("run-{stamp}/rel/app")).is_file());
    fs::remove_dir_all(c.repo.parent().unwrap()).unwrap();
}

#[test]
fn a04_rsi_control_matrix_and_resume_use_the_frozen_binary() {
    let modern = super::p4_rsi::control();
    for (name, modern_control, units) in [
        ("old-old", false, false),
        ("old-new", false, true),
        ("new-old", true, false),
        ("new-new", true, true),
    ] {
        let Some(mut c) = setup(name, PROJECT, CONFIG) else {
            return;
        };
        let stub = c.side.join(format!("repo-atlas{EXE_SUFFIX}"));
        let atlas = c.side.join("atlas.json");
        let mut base: Value = serde_json::from_str(&read(&atlas)).unwrap();
        if units {
            base["compileConfig"] = json!({"units":["left.cpp","right.cpp"]});
            fs::write(&atlas, base.to_string()).unwrap();
        }
        let matching = modern_control == units;
        if !modern_control {
            let path = &mut c.env.iter_mut().find(|(k, _)| *k == "PATH").unwrap().1;
            *path = env::join_paths(
                std::iter::once(modern.parent().unwrap().to_owned()).chain(env::split_paths(path)),
            )
            .unwrap();
        }
        let pin = if modern_control && !units {
            modern
        } else {
            &stub
        };
        if modern_control && units {
            fs::write(c.side.join("modern"), "").unwrap();
        }
        let out = run(
            &c,
            &[
                "--control-bin",
                pin.to_str().unwrap(),
                "--atlas",
                atlas.to_str().unwrap(),
            ],
        );
        let reject = |out: Output, why: &str| {
            assert!(
                !out.status.success() && String::from_utf8_lossy(&out.stderr).contains(why),
                "{out:?}"
            );
        };
        if !matching {
            reject(
                out,
                if units {
                    "upgrade --control-bin"
                } else {
                    "rebuild base atlas"
                },
            );
            for d in fs::read_dir(c.state("runs")).unwrap() {
                assert!(!d.unwrap().path().join("base.json").exists());
            }
            continue;
        }
        success(out);
        assert_eq!(
            c.log().iter().filter(|r| r["outcome"] == "commit").count(),
            2
        );
        let saved = state(&c).join("base.json");
        let mut data: Value = serde_json::from_str(&read(&saved)).unwrap();
        assert_eq!(data["compileConfig"]["units"].is_array(), units);
        success(run(&c, &["--resume"]));
        fs::write(c.side.join("probe-fail"), "").unwrap();
        let before = read(&saved);
        reject(run(&c, &["--resume"]), "probe failed");
        assert_eq!(read(&saved), before);
        fs::remove_file(c.side.join("probe-fail")).unwrap();
        if units {
            data.as_object_mut().unwrap().remove("compileConfig");
        } else {
            data["compileConfig"] = json!({"units":["left.cpp"]});
        }
        fs::write(&saved, data.to_string()).unwrap();
        reject(
            run(&c, &["--resume"]),
            if units {
                "rebuild base atlas"
            } else {
                "upgrade --control-bin"
            },
        );
        assert_eq!(read(saved), data.to_string());
    }
}

#[test]
fn a04_rsi_unlaunchable_control_is_an_error() {
    let Some(c) = setup("cannot-probe", PROJECT, CONFIG) else {
        return;
    };
    let path = c.side.join("invalid");
    fs::write(&path, "not an executable").unwrap();
    let out = run(
        &c,
        &[
            "--control-bin",
            path.to_str().unwrap(),
            "--atlas",
            c.side.join("atlas.json").to_str().unwrap(),
        ],
    );
    let msg = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success() && msg.contains("--help") && msg.contains("update"),
        "{out:?}"
    );
    for d in fs::read_dir(c.state("runs")).unwrap() {
        assert!(!d.unwrap().path().join("base.json").exists());
    }
}
