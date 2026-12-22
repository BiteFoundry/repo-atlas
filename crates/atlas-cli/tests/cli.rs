//! Runs the repo-atlas binary the way CI would.
use base64::Engine as _;

use serde_json::Value;
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn fixture(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(rel)
}

fn tmp(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("cli");
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

fn run<S: AsRef<OsStr>>(args: &[S]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
        .args(args)
        .output()
        .unwrap()
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn example() -> Value {
    serde_json::from_str(&std::fs::read_to_string(fixture("strata/atlas-data.json")).unwrap())
        .unwrap()
}

/// The bytes inside a gzip + base64 tag of the page.
fn gunzip_tag(html: &str, open: &str) -> Option<Vec<u8>> {
    let rest = &html[html.find(open)? + open.len()..];
    let gz = base64::engine::general_purpose::STANDARD
        .decode(&rest[..rest.find("</script>").unwrap()])
        .unwrap();
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(&gz[..])
        .read_to_end(&mut out)
        .unwrap();
    Some(out)
}

/// The data inside the packed page: the packed atlas-data and atlas-code tags, or the JSON tag.
fn embedded_data(html: &str) -> Value {
    let packed = r#"<script id="atlas-data" type="application/octet-stream" data-encoding="packed+gzip+base64">"#;
    if let Some(structure) = gunzip_tag(html, packed) {
        let open = r#"<script id="atlas-code" type="application/octet-stream" data-encoding="chunks+gzip+base64">"#;
        let rest = &html[html.find(open).expect("atlas-code tag") + open.len()..];
        let code: Vec<u8> = rest[..rest.find("</script>").unwrap()]
            .split('.')
            .flat_map(|b64| {
                let gz = base64::engine::general_purpose::STANDARD
                    .decode(b64)
                    .unwrap();
                let mut out = Vec::new();
                flate2::read::GzDecoder::new(&gz[..])
                    .read_to_end(&mut out)
                    .unwrap();
                out
            })
            .collect();
        let atlas = atlas_model::packed::decode_with_code(&structure, &code).unwrap();
        return serde_json::to_value(atlas).unwrap();
    }
    let open = r#"<script id="atlas-data" type="application/json">"#;
    let rest = &html[html.find(open).unwrap() + open.len()..];
    serde_json::from_str(&rest[..rest.find("</script>").unwrap()]).unwrap()
}

fn viewer_dist(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../viewer/dist")
        .join(name)
}

/// The WebAssembly engine inside the packed page's atlas-wasm tag.
fn embedded_wasm(html: &str) -> Vec<u8> {
    let open =
        r#"<script id="atlas-wasm" type="application/octet-stream" data-encoding="gzip+base64">"#;
    let rest = &html[html.find(open).expect("atlas-wasm tag") + open.len()..];
    let gz = base64::engine::general_purpose::STANDARD
        .decode(&rest[..rest.find("</script>").unwrap()])
        .unwrap();
    let mut wasm = Vec::new();
    flate2::read::GzDecoder::new(&gz[..])
        .read_to_end(&mut wasm)
        .unwrap();
    wasm
}

fn pack(out: &Path, extra: &[&str]) -> Output {
    let mut args: Vec<OsString> = vec![
        "pack".into(),
        fixture("strata/atlas-data.json").into(),
        "--overwrite".into(),
        "--out".into(),
        out.into(),
    ];
    args.extend(extra.iter().map(OsString::from));
    run(&args)
}

/// git with a fixed author and date and no user configuration.
fn git_in(dir: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .args([
            "-c",
            "init.defaultBranch=main",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "atlas test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "atlas test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .env("GIT_AUTHOR_DATE", "2026-01-02T03:04:05Z")
        .env("GIT_COMMITTER_DATE", "2026-01-02T03:04:05Z")
        .output()
        .unwrap();
    assert!(o.status.success(), "git {args:?}: {}", text(&o.stderr));
    text(&o.stdout).trim().to_string()
}

/// Writes `files` (path, content; empty content removes the file), refreshes Cargo.lock and
/// commits. Returns the full sha.
fn commit_files(dir: &Path, title: &str, files: &[(&str, &str)]) -> String {
    for (path, content) in files {
        let p = dir.join(path);
        if content.is_empty() {
            std::fs::remove_file(&p).unwrap();
        } else {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, content).unwrap();
        }
    }
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let o = Command::new(cargo)
        .args(["generate-lockfile", "--offline", "--quiet"])
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", text(&o.stderr));
    git_in(dir, &["add", "-A"]);
    git_in(dir, &["commit", "--quiet", "-m", title]);
    git_in(dir, &["rev-parse", "HEAD"])
}

fn build_in(dir: &Path, extra: &[&str]) -> Output {
    let mut args: Vec<OsString> = vec!["build".into(), dir.into()];
    if extra.contains(&"--out") {
        args.push("--overwrite".into());
    }
    args.extend(extra.iter().map(OsString::from));
    run(&args)
}

fn ok(o: &Output) -> String {
    assert!(o.status.success(), "{}{}", text(&o.stdout), text(&o.stderr));
    text(&o.stdout)
}

/// A temporary folder of its own for one of the builds that run side by side on one repository.
/// `repo-atlas build` puts its history worktrees at a path made from the temporary folder, the
/// repository and the job, so two builds of one repository at once must not share that folder.
fn own_tmp(role: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("atlas-cli-test-{}-{role}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// `build_in` with `tmp` as the temporary folder.
fn build_in_tmp(dir: &Path, extra: &[&str], tmp: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
        .arg("build")
        .arg(dir)
        .arg("--overwrite")
        .args(extra)
        .env("TMPDIR", tmp)
        .env("TMP", tmp)
        .env("TEMP", tmp)
        .output()
        .unwrap()
}

/// What a thread of `std::thread::scope` gave; its panic goes on as it was, message and all.
fn joined<T>(h: std::thread::ScopedJoinHandle<'_, T>) -> T {
    h.join().unwrap_or_else(|e| std::panic::resume_unwind(e))
}

/// `data` with its last commit renamed to `sha` (short), tests that cite it too.
fn with_last_commit(data: &Value, sha: &str) -> Value {
    let mut d = data.clone();
    let commits = d["commits"].as_array_mut().unwrap();
    let old = commits.last().unwrap()["sha"].clone();
    commits.last_mut().unwrap()["sha"] = Value::from(sha);
    for t in d["tests"].as_array_mut().unwrap() {
        if t["since"] == old {
            t["since"] = Value::from(sha);
        }
    }
    d
}

/// A two-state chart whose action Go is implemented by `function` and whose Stop has no function.
fn write_tiny_chart(dir: &Path, function: &str) {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).unwrap();
    let files = [
        (
            "SPEC.tla",
            "---- MODULE Tiny ----\nVARIABLE on\nInit == on = FALSE\nGo == on' = TRUE\nStop == on' = FALSE\nNext == Go \\/ Stop\n====\n".to_string(),
        ),
        (
            "graph.dot",
            "digraph { 1 [label=\"on = FALSE\", style=filled]; 2 [label=\"on = TRUE\"]; 1 -> 2 [label=Go]; 2 -> 1 [label=Stop] }\n".to_string(),
        ),
        ("trace.json", format!("{{\"actions\": {{\"Go\": [\"{function}\"]}}}}\n")),
    ];
    for (name, text) in files {
        std::fs::write(dir.join(name), text).unwrap();
    }
}

#[path = "cli/build.rs"]
mod build;
#[path = "cli/errors.rs"]
mod errors;
#[path = "cli/history.rs"]
mod history;
