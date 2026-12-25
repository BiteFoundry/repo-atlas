//! Minimal `atlas-harness init`: a starter version 2 configuration and tool scripts for a
//! repository that is only read.

use crate::{beam::lex_norm, config::ConfigV2};
use anyhow::{Context, Result, bail, ensure};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(clap::Args)]
pub struct InitArgs {
    /// Repository root to inspect (read-only)
    pub repo: PathBuf,
    /// Output folder for atlas-rsi.toml and starter tools/ (default: <repo>-rsi next to repo)
    #[arg(long, value_name = "DIR")]
    pub out: Option<PathBuf>,
}

/// The host tools that the generated files use.
#[derive(Clone, Copy)]
struct Tools {
    bwrap: bool,
    ninja: bool,
    ccache: bool,
}

const SKIPPED: [&str; 7] = [
    ".git",
    "build",
    "out",
    "third_party",
    "vendor",
    "test",
    "tests",
];
const PREFERRED: [&str; 4] = ["src", "lib", "core", "include"];

const CMAKE_CDB: &str = r#"# CMake writes the compilation database for every run.
cdb_cmd = ["/bin/sh", "-c", 'cmake -S "$1" -B "$2/cdb" -DCMAKE_EXPORT_COMPILE_COMMANDS=ON && cp "$2/cdb/compile_commands.json" "$3"', "_", "{workspace}", "{tmp}", "{cdb_out}"]
path_map = ["{tmp}/cdb={build_dir}"]"#;

const GENERIC_BUILD: &str = r#"#!/bin/sh
set -eu
# $1 = source workspace (read-only), $2 = build folder.
# TODO: build the project into "$2", including the file that execution.release_bin names.
echo "TODO: edit tools/build.sh" >&2
exit 1
"#;

const JUNIT_TEST: &str = r#"#!/bin/sh
set -eu
# $1 = build folder (read-only), $2 = JUnit XML report to write.
# TODO: name the GoogleTest binary. ctest does not work here: it writes into the build folder.
exec "$1/TODO" --gtest_output="xml:$2"
"#;

const EXIT_CODE_TEST: &str = r#"#!/bin/sh
set -eu
# $1 = build folder (read-only). Exit 0 only when every test passes.
# TODO: run the tests of the project.
echo "TODO: edit tools/test.sh" >&2
exit 1
"#;

// As examples/p4-cpp-rsi/tools/measure.sh.
const MEASURE: &str = r#"#!/bin/sh
set -eu
exec python3 - "$1" "$2" <<'PY'
import json
import subprocess
import sys
import time

with open(sys.argv[1], encoding="utf-8") as src:
    argv = json.load(src)
start = time.perf_counter()
subprocess.run(argv, check=True, stdout=subprocess.DEVNULL)
elapsed = time.perf_counter() - start
with open(sys.argv[2], "x", encoding="utf-8") as dst:
    json.dump({"time_wall_clock": elapsed}, dst)
PY
"#;

const SANDBOX: &str = r#"#!/bin/sh
# TODO: isolate the command. This starter runs it as it is, which protects nothing.
# The stage (agent, build, test, ...) is in $ATLAS_SANDBOX_STAGE.
exec "$@"
"#;

fn on_path(name: &str) -> bool {
    let file = format!("{name}{}", env::consts::EXE_SUFFIX);
    env::split_paths(&env::var_os("PATH").unwrap_or_default()).any(|dir| dir.join(&file).is_file())
}

/// A path as the generated files name it. Windows reads forward slashes too, and a compilation
/// database from CMake has them.
fn show(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) {
        text.replace('\\', "/")
    } else {
        text.into_owned()
    }
}

fn quote(text: &str) -> String {
    toml::Value::from(text).to_string()
}

/// Whether the folder has a C or C++ file at any depth. Links are not followed.
fn has_c_file(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|entries| {
        entries.flatten().any(|e| match e.file_type() {
            Ok(t) if t.is_dir() => has_c_file(&e.path()),
            Ok(t) => t.is_file() && crate::cpp::is_c_file(&e.file_name().to_string_lossy()),
            Err(_) => false,
        })
    })
}

/// The source folders directly under the repository, as workspace.editable prefixes.
fn editable(repo: &Path) -> Result<Vec<String>> {
    let mut dirs = Vec::new();
    for entry in fs::read_dir(repo)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type()?.is_dir()
            && !SKIPPED.contains(&name.as_str())
            && has_c_file(&entry.path())
        {
            dirs.push(name);
        }
    }
    dirs.sort();
    if dirs.iter().any(|d| PREFERRED.contains(&d.as_str())) {
        dirs.retain(|d| PREFERRED.contains(&d.as_str()));
    } else if dirs.is_empty() {
        dirs.push("src".into());
    }
    Ok(dirs.into_iter().map(|d| format!("{d}/")).collect())
}

fn build_script(cmake: bool, tools: Tools) -> String {
    if !cmake {
        return GENERIC_BUILD.into();
    }
    let mut flags = String::new();
    if tools.ninja {
        flags += " -G Ninja";
    }
    if tools.ccache {
        flags += " -DCMAKE_C_COMPILER_LAUNCHER=ccache -DCMAKE_CXX_COMPILER_LAUNCHER=ccache";
    }
    format!(
        r#"#!/bin/sh
set -eu
# $1 = source workspace (read-only), $2 = build folder.
# TODO: add the options that build the file execution.release_bin names, and the tests.
cmake -S "$1" -B "$2" -DCMAKE_BUILD_TYPE=Release{flags}
cmake --build "$2" --parallel
"#
    )
}

/// What the scaffold holds: the files by their path under the output folder, the configuration
/// first, and one line for the summary.
fn render(repo: &Path, out: &Path, tools: Tools) -> Result<(Vec<(&'static str, String)>, String)> {
    let cmake_file = repo.join("CMakeLists.txt");
    let cmake = cmake_file.is_file();
    let junit = cmake && {
        let text = fs::read(&cmake_file)?;
        let text = String::from_utf8_lossy(&text);
        ["enable_testing", "gtest", "GTest"]
            .iter()
            .any(|k| text.contains(k))
    };
    let cdb = ["compile_commands.json", "build/compile_commands.json"]
        .map(|p| repo.join(p))
        .into_iter()
        .find(|p| p.is_file());
    let path = |p: &Path| quote(&show(p));
    let repo_map = quote(&format!("{}={{workspace}}", show(repo)));
    let (cpp, cdb_note) = if let Some(cdb) = &cdb {
        (
            format!("compile_commands = {}\npath_map = [{repo_map}]", path(cdb)),
            show(cdb),
        )
    } else if cmake {
        (CMAKE_CDB.to_owned(), "cdb_cmd (CMake)".to_owned())
    } else {
        (
            format!(
                "# TODO: write a compilation database (CMake, Bear, ...) and name it here.\ncompile_commands = {}\npath_map = [{repo_map}]",
                path(&repo.join("compile_commands.json"))
            ),
            "TODO".to_owned(),
        )
    };
    let tools_dir = out.join("tools");
    let tool = |name: &str| path(&tools_dir.join(name));
    let sandbox = if tools.bwrap {
        format!("sandbox = \"bwrap\"\nro_paths = [{}]", path(&tools_dir))
    } else {
        format!(
            "sandbox = \"custom\"\n# TODO: tools/sandbox.sh isolates nothing yet. Use a wrapper that does.\nsandbox_cmd = [\"/bin/sh\", {}]",
            tool("sandbox.sh")
        )
    };
    let cache = if tools.ccache {
        format!("compiler_cache_dir = {}\n", path(&out.join("ccache")))
    } else {
        String::new()
    };
    let editable = editable(repo)?;
    let test_format = if junit { "junit" } else { "exit-code" };
    let config = format!(
        r#"# Starter configuration from atlas-harness init. Resolve every TODO here and in tools/, then run:
#   atlas-harness plan {repo_shown} --config {out_shown}/atlas-rsi.toml --check-execution
version = 2

[vcs]
kind = "p4"
baseline = "prepared" # The folder is read as it is. No Perforce client is needed.
prepared_dir = {repo}

[workspace]
state_root = {state}
editable = {editable} # The only prefixes a candidate may change.

[cpp]
{cpp}

[execution]
{sandbox}
build = ["/bin/sh", {build}, "{{workspace}}", "{{build_dir}}"]
# TODO: the executable that tools/build.sh leaves under the build folder.
release_bin = "{{build_dir}}/TODO"
test = ["/bin/sh", {test}, "{{build_dir}}", "{{test_report}}"]
test_format = "{test_format}"
benchmark = ["/bin/sh", {measure}, "{{workload_argv_json}}", "{{measure_out}}"]
{cache}command_timeout_seconds = 600
agent_timeout_seconds = 300

[[workloads]]
name = "train"
# TODO: a command that runs the hot path for a few seconds. Add a second one with holdout = true.
cmd = '"{{bin}}"'
oracle = "stdout-equal"

[output]
directory = "{{state}}/export"
"#,
        repo_shown = show(repo),
        out_shown = show(out),
        repo = path(repo),
        state = path(&out.join("state")),
        editable = toml::Value::from(editable.clone()),
        build = tool("build.sh"),
        test = tool("test.sh"),
        measure = tool("measure.sh"),
    );
    let mut files = vec![
        ("atlas-rsi.toml", config),
        ("tools/build.sh", build_script(cmake, tools)),
        (
            "tools/test.sh",
            if junit { JUNIT_TEST } else { EXIT_CODE_TEST }.to_owned(),
        ),
        ("tools/measure.sh", MEASURE.to_owned()),
    ];
    if !tools.bwrap {
        files.push(("tools/sandbox.sh", SANDBOX.to_owned()));
    }
    let detected = format!(
        "build: {}, compilation database: {cdb_note}, tests: {test_format}, sandbox: {}, editable: {}",
        if cmake { "CMake" } else { "TODO" },
        if tools.bwrap { "bwrap" } else { "custom" },
        editable.join(" ")
    );
    Ok((files, detected))
}

fn bwrap_usable() -> bool {
    cfg!(target_os = "linux")
        && on_path("bwrap")
        && std::process::Command::new("bwrap")
            .args([
                "--ro-bind",
                "/",
                "/",
                "--unshare-user",
                "--unshare-pid",
                "true",
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
}

/// Writes the scaffold and returns what to tell the user, the next command included.
pub fn run(args: &InitArgs) -> Result<String> {
    let tools = Tools {
        bwrap: bwrap_usable(),
        ninja: on_path("ninja"),
        ccache: on_path("ccache"),
    };
    scaffold(args, tools)
}

fn scaffold(args: &InitArgs, tools: Tools) -> Result<String> {
    // Not canonicalize: its \\?\ form on Windows matches no path of a compilation database.
    let full = |p: &Path| -> Result<PathBuf> { Ok(lex_norm(&std::path::absolute(p)?)) };
    let repo = full(&args.repo)?;
    ensure!(repo.is_dir(), "{} is not a directory", repo.display());
    let out = match &args.out {
        Some(out) => full(out)?,
        None => {
            let mut name = repo.file_name().context("pass --out")?.to_owned();
            name.push("-rsi");
            repo.with_file_name(name)
        }
    };
    let (files, detected) = render(&repo, &out, tools)?;
    // Before the first write, so an output folder inside the repository leaves nothing behind.
    let config: ConfigV2 = toml::from_str(&files[0].1)?;
    let errors = config.diagnostics(&repo)?;
    if !errors.is_empty() {
        let lines: Vec<_> = errors.iter().map(ToString::to_string).collect();
        bail!(
            "cannot use {} as the output folder:\n{}",
            out.display(),
            lines.join("\n")
        );
    }
    for (name, _) in &files {
        let path = out.join(name);
        ensure!(
            path.symlink_metadata().is_err(),
            "{} already exists: remove it or choose another --out",
            path.display()
        );
    }
    fs::create_dir_all(out.join("tools"))?;
    for (name, text) in &files {
        let path = out.join(name);
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .with_context(|| format!("cannot create {}", path.display()))?;
        file.write_all(text.as_bytes())?;
        #[cfg(unix)]
        if name.ends_with(".sh") {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o755))?;
        }
    }
    let names: Vec<_> = files.iter().map(|(name, _)| *name).collect();
    Ok(format!(
        "Wrote {} in {out}\n{detected}\nResolve every TODO in those files, then run:\n  atlas-harness plan {repo} --config {out}/atlas-rsi.toml --check-execution",
        names.join(", "),
        out = show(&out),
        repo = show(&repo),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{CmdSpec, Sandbox, TestFormat};

    const NONE: Tools = Tools {
        bwrap: false,
        ninja: false,
        ccache: false,
    };

    /// A repository with the files, and the output folder next to it that nothing has made yet.
    fn repo(name: &str, files: &[(&str, &str)]) -> InitArgs {
        let dir = crate::fixture::temp(name);
        for (file, text) in files {
            let path = dir.join("repo").join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        fs::create_dir_all(dir.join("repo")).unwrap();
        InitArgs {
            repo: dir.join("repo"),
            out: Some(dir.join("out")),
        }
    }

    /// The written configuration, which must be one that a run accepts.
    fn written(args: &InitArgs) -> (ConfigV2, String) {
        let text = fs::read_to_string(args.out.as_ref().unwrap().join("atlas-rsi.toml")).unwrap();
        let config: ConfigV2 = toml::from_str(&text).unwrap();
        let errors = config.diagnostics(&args.repo).unwrap();
        assert!(errors.is_empty(), "{errors:?}");
        (config, text)
    }

    fn repo_map(args: &InitArgs) -> Vec<String> {
        vec![format!("{}={{workspace}}", show(&args.repo))]
    }

    #[test]
    fn init_cmake_googletest_without_cdb_generates_one() {
        let args = repo(
            "init-cmake",
            &[
                ("CMakeLists.txt", "find_package(GTest REQUIRED)\n"),
                ("src/a.cc", ""),
                ("include/lib/a.h", ""),
                ("docs/readme.md", ""),
                ("test/a_test.cc", ""),
            ],
        );
        let summary = scaffold(&args, NONE).unwrap();
        let (config, _) = written(&args);
        let script = "cmake -S \"$1\" -B \"$2/cdb\" -DCMAKE_EXPORT_COMPILE_COMMANDS=ON && cp \"$2/cdb/compile_commands.json\" \"$3\"";
        assert_eq!(
            config.cpp.cdb_cmd.as_ref().map(CmdSpec::argv).unwrap(),
            [
                "/bin/sh",
                "-c",
                script,
                "_",
                "{workspace}",
                "{tmp}",
                "{cdb_out}"
            ]
        );
        assert_eq!(config.cpp.path_map, ["{tmp}/cdb={build_dir}"]);
        assert!(config.cpp.compile_commands.is_none());
        assert_eq!(config.execution.test_format, Some(TestFormat::Junit));
        assert_eq!(config.workspace.editable, ["include/", "src/"]);
        assert_eq!(config.execution.sandbox, Sandbox::Custom);
        assert_eq!(config.execution.command_timeout_seconds, 600);
        assert_eq!(config.execution.agent_timeout_seconds, Some(300));
        let out = args.out.as_ref().unwrap();
        let next = format!(
            "atlas-harness plan {} --config {}/atlas-rsi.toml --check-execution",
            show(&args.repo),
            show(out)
        );
        assert!(summary.contains(&next), "{summary}");
        let build = fs::read_to_string(out.join("tools/build.sh")).unwrap();
        assert!(build.contains("cmake --build"), "{build}");
        assert!(out.join("tools/sandbox.sh").is_file());
        let example = include_str!("../../../examples/p4-cpp-rsi/tools/measure.sh");
        assert_eq!(
            fs::read_to_string(out.join("tools/measure.sh")).unwrap(),
            example.replace('\r', "")
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = out.join("tools/test.sh").metadata().unwrap().permissions();
            assert_eq!(mode.mode() & 0o777, 0o755);
        }
    }

    #[test]
    fn init_existing_cdb_is_named_and_mapped_to_the_workspace() {
        let args = repo(
            "init-cdb",
            &[
                ("CMakeLists.txt", "project(x)\n"),
                ("build/compile_commands.json", "[]"),
                ("lib/a.cpp", ""),
            ],
        );
        scaffold(
            &args,
            Tools {
                ninja: true,
                ccache: true,
                ..NONE
            },
        )
        .unwrap();
        let (config, _) = written(&args);
        let cdb = config.cpp.compile_commands.clone().unwrap();
        assert!(cdb.is_absolute(), "{}", cdb.display());
        assert_eq!(cdb, args.repo.join("build/compile_commands.json"));
        assert_eq!(config.cpp.path_map, repo_map(&args));
        assert!(config.cpp.cdb_cmd.is_none());
        assert_eq!(config.execution.test_format, Some(TestFormat::ExitCode));
        let out = args.out.as_ref().unwrap();
        assert_eq!(
            config.execution.compiler_cache_dir,
            Some(PathBuf::from(show(&out.join("ccache"))))
        );
        let build = fs::read_to_string(out.join("tools/build.sh")).unwrap();
        assert!(
            build.contains("-G Ninja -DCMAKE_C_COMPILER_LAUNCHER=ccache"),
            "{build}"
        );
    }

    #[test]
    fn init_generic_repo_gets_a_todo_cdb_and_the_fallback_prefix() {
        let args = repo("init-generic", &[("Makefile", "all:\n")]);
        scaffold(&args, NONE).unwrap();
        let (config, text) = written(&args);
        assert!(
            text.contains("# TODO: write a compilation database"),
            "{text}"
        );
        assert_eq!(
            config.cpp.compile_commands,
            Some(PathBuf::from(show(
                &args.repo.join("compile_commands.json")
            )))
        );
        assert_eq!(config.cpp.path_map, repo_map(&args));
        assert_eq!(config.execution.test_format, Some(TestFormat::ExitCode));
        assert_eq!(config.workspace.editable, ["src/"]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn init_bwrap_exposes_the_tools_and_needs_no_wrapper() {
        let args = repo("init-bwrap", &[("src/a.c", "")]);
        scaffold(
            &args,
            Tools {
                bwrap: true,
                ..NONE
            },
        )
        .unwrap();
        let (config, _) = written(&args);
        let out = args.out.as_ref().unwrap();
        assert_eq!(config.execution.sandbox, Sandbox::Bwrap);
        assert_eq!(config.execution.ro_paths, [out.join("tools")]);
        assert!(!out.join("tools/sandbox.sh").exists());
    }

    #[test]
    fn init_refuses_an_output_folder_inside_the_repository() {
        let mut args = repo("init-inside", &[("src/a.c", "")]);
        args.out = Some(args.repo.join("rsi"));
        let err = scaffold(&args, NONE).unwrap_err().to_string();
        assert!(err.contains("workspace.state_root"), "{err}");
        assert!(!args.repo.join("rsi").exists());
    }

    #[test]
    fn init_refuses_any_existing_target_before_writing() {
        for (existing, absent) in [
            ("atlas-rsi.toml", "tools"),
            ("tools/build.sh", "atlas-rsi.toml"),
        ] {
            let args = repo("init-existing", &[("src/a.c", "")]);
            let out = args.out.as_ref().unwrap();
            fs::create_dir_all(out.join(existing).parent().unwrap()).unwrap();
            fs::write(out.join(existing), "mine").unwrap();
            let err = scaffold(&args, NONE).unwrap_err().to_string();
            let path = out.join(existing);
            assert_eq!(
                err,
                format!(
                    "{} already exists: remove it or choose another --out",
                    path.display()
                )
            );
            assert_eq!(fs::read_to_string(path).unwrap(), "mine");
            assert!(!out.join(absent).exists(), "{absent}");
            assert!(!out.join("tools/measure.sh").exists());
        }
    }

    #[test]
    fn init_defaults_the_output_folder_next_to_the_repository() {
        let mut args = repo("init-default-out", &[("src/a.c", "")]);
        args.out = None;
        run(&args).unwrap();
        let out = args.repo.with_file_name("repo-rsi");
        args.out = Some(out.clone());
        let (config, _) = written(&args);
        assert_eq!(
            config.workspace.state_root,
            PathBuf::from(show(&lex_norm(&out.join("state"))))
        );
    }
}
