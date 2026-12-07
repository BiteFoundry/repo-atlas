//! Runs the repo-atlas binary the way CI would.
use base64::Engine as _;
use pretty_assertions::assert_eq;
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

/// `build --data --statechart`: the chart put into data made before gives the fixture byte for
/// byte, and the report is the hand-written one.
#[test]
fn statechart_onto_data_gives_the_fixture() {
    let want = std::fs::read_to_string(fixture("statechart-strata/atlas-data.json")).unwrap();
    let mut bare: Value = serde_json::from_str(&want).unwrap();
    bare.as_object_mut().unwrap().remove("statechart");
    let data = tmp("sc-data.json");
    std::fs::write(&data, serde_json::to_string(&bare).unwrap()).unwrap();
    let report = tmp("sc-report.json");
    let out = run(&[
        OsString::from("build"),
        "--data".into(),
        data.clone().into(),
        "--statechart".into(),
        fixture("statechart-strata/statechart").into(),
        "--report".into(),
        report.clone().into(),
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(std::fs::read_to_string(&data).unwrap(), want);
    let r: Value = serde_json::from_str(&std::fs::read_to_string(&report).unwrap()).unwrap();
    let expected: Value = serde_json::from_str(
        &std::fs::read_to_string(fixture("statechart-strata/expected.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(r["statechart"], expected["report"]);
    let stdout = text(&out.stdout);
    for line in [
        "상태 차트 ObjectLifecycle: 상태 6, 전이 9, action 7, 규칙 2, 버그 경로 4단계\n",
        "구현 함수가 없는 action 1: Crash\n",
        "어느 커맨드에서도 닿지 않는 함수가 있는 action 1: Repair (repair_range)\n",
        "WARN  sc_action_unmapped",
        "PASS (경고 2)\n",
    ] {
        assert!(stdout.contains(line), "{line} 없음:\n{stdout}");
    }
    // a second run over the data with its chart gives the same bytes
    let again = run(&[
        OsString::from("build"),
        "--data".into(),
        data.clone().into(),
        "--statechart".into(),
        fixture("statechart-strata/statechart").into(),
    ]);
    assert_eq!(again.status.code(), Some(0), "{}", text(&again.stderr));
    assert_eq!(std::fs::read_to_string(&data).unwrap(), want);
}

/// A trace.json naming a function the data does not have stops the build: exit 2, nothing written.
#[test]
fn statechart_problems_stop_the_build() {
    let dir = tmp("sc-broken");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for f in ["SPEC.tla", "graph.dot", "report.md", "trace.json"] {
        std::fs::copy(
            fixture(&format!("statechart-strata/statechart/{f}")),
            dir.join(f),
        )
        .unwrap();
    }
    let trace = std::fs::read_to_string(dir.join("trace.json")).unwrap();
    std::fs::write(
        dir.join("trace.json"),
        trace.replace("\"engine_put\"", "\"engine_put_v2\""),
    )
    .unwrap();
    let data = tmp("sc-broken.json");
    let before = std::fs::read(fixture("strata/atlas-data.json")).unwrap();
    std::fs::write(&data, &before).unwrap();
    let out = run(&[
        OsString::from("build"),
        "--data".into(),
        data.clone().into(),
        "--statechart".into(),
        dir.clone().into(),
    ]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stdout));
    let err = text(&out.stderr);
    assert!(err.contains("ERROR trace_fn_unknown"), "{err}");
    assert!(std::fs::read(&data).unwrap() == before);
    // --data needs --statechart, and takes no workspace folder
    let o = run(&[
        OsString::from("build"),
        "--data".into(),
        data.clone().into(),
    ]);
    assert_eq!(o.status.code(), Some(2));
    let o = run(&[
        OsString::from("build"),
        "x".into(),
        "--data".into(),
        data.into(),
        "--statechart".into(),
        dir.into(),
    ]);
    assert_eq!(o.status.code(), Some(2));
}

#[test]
fn validate_example_passes() {
    let out = run(&[
        OsString::from("validate"),
        fixture("strata/atlas-data.json").into(),
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(
        text(&out.stdout),
        "functions 58, edges 71, commands 12, commits 5, tests 20, couplings 1\nPASS (경고 0)\n"
    );
}

#[test]
fn validate_broken_data_exits_1_with_codes() {
    let mut d = example();
    d["base"]["edges"][0]["kind"] = "jump".into();
    let p = tmp("broken.json");
    std::fs::write(&p, serde_json::to_string(&d).unwrap()).unwrap();
    let out = run(&[
        OsString::from("validate"),
        p.into(),
        "--format".into(),
        "json".into(),
    ]);
    assert_eq!(out.status.code(), Some(1));
    let r: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(r["errors"][0]["code"], "edge_kind_invalid");
    assert_eq!(r["errors"][0]["where"], "base");
}

#[test]
fn diff_json_is_the_golden_format_plus_nextest() {
    let golden: Value = serde_json::from_str(
        &std::fs::read_to_string(fixture("strata/golden/diffs.json")).unwrap(),
    )
    .unwrap();
    for want in golden.as_array().unwrap() {
        let (base, head) = (
            want["base"].as_str().unwrap(),
            want["head"].as_str().unwrap(),
        );
        let out = run(&[
            OsString::from("diff"),
            fixture("strata/atlas-data.json").into(),
            "--base".into(),
            base.into(),
            "--head".into(),
            head.into(),
            "--format".into(),
            "json".into(),
        ]);
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        let mut got: Value = serde_json::from_slice(&out.stdout).unwrap();
        let nextest = got.as_object_mut().unwrap().remove("nextest").unwrap();
        assert_eq!(&got, want, "{base}..{head}");
        assert!(
            nextest
                .as_str()
                .unwrap()
                .starts_with(if want["verdict"] == "full" {
                    "cargo nextest run --workspace"
                } else {
                    "cargo nextest run -E '"
                })
        );
    }
}

#[test]
fn diff_text_defaults_to_the_last_commit() {
    let out = run(&[
        OsString::from("diff"),
        fixture("strata/atlas-data.json").into(),
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let s = text(&out.stdout);
    assert!(
        s.starts_with("비교 9e4b7d2..f60d1e3 (커밋 1개)\n판정: 선택 실행."),
        "{s}"
    );
    assert!(s.contains("다시 돌릴 테스트 10 / 20"), "{s}");
    assert!(s.contains("cargo nextest run -E 'test(="), "{s}");
}

#[test]
fn diff_rejects_unknown_or_reversed_commits() {
    let data = fixture("strata/atlas-data.json");
    assert_eq!(
        run(&[
            OsString::from("diff"),
            data.clone().into(),
            "--head".into(),
            "zzzz".into()
        ])
        .status
        .code(),
        Some(2)
    );
    let out = run(&[
        OsString::from("diff"),
        data.into(),
        "--base".into(),
        "f60d1e3".into(),
        "--head".into(),
        "3b9a6f1".into(),
    ]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        text(&out.stderr).contains("--base"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn usage_and_io_problems_exit_2() {
    assert_eq!(run::<&str>(&[]).status.code(), Some(2));
    assert_eq!(run(&["validate"]).status.code(), Some(2));
    assert_eq!(
        run(&["validate", "x.json", "--format", "yaml"])
            .status
            .code(),
        Some(2)
    );
    assert_eq!(
        run(&[
            OsString::from("validate"),
            tmp("does-not-exist.json").into()
        ])
        .status
        .code(),
        Some(2)
    );
    let bad = tmp("not-json.json");
    std::fs::write(&bad, "{ nope").unwrap();
    let out = run(&[OsString::from("validate"), bad.into()]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        text(&out.stderr).contains("JSON 형식 오류"),
        "{}",
        text(&out.stderr)
    );
}

fn pack(out: &Path, extra: &[&str]) -> Output {
    let mut args: Vec<OsString> = vec![
        "pack".into(),
        fixture("strata/atlas-data.json").into(),
        "--out".into(),
        out.into(),
    ];
    args.extend(extra.iter().map(OsString::from));
    run(&args)
}

#[test]
fn pack_embeds_the_same_data_offline() {
    for (name, extra) in [
        ("packed.html", &[][..]),
        ("json.html", &["--encoding", "json"][..]),
    ] {
        let p = tmp(name);
        let out = pack(&p, extra);
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        let html = std::fs::read_to_string(&p).unwrap();
        assert_eq!(embedded_data(&html), example(), "{name}");
        assert_eq!(
            embedded_wasm(&html),
            std::fs::read(viewer_dist("atlas.wasm")).unwrap(),
            "{name}"
        );
        assert!(
            !html.contains("https://cdnjs") && !html.contains("fonts.googleapis"),
            "{name} still loads from the network"
        );
        assert!(
            !html.contains(">__ATLAS_DATA__</script>") && !html.contains(r#"<script src="#),
            "{name}"
        );
        assert!(html.starts_with("<!doctype html>\n") && html.ends_with("</html>\n"));
    }
}

#[test]
fn pack_is_deterministic() {
    let (a, b) = (tmp("det-a.html"), tmp("det-b.html"));
    assert!(pack(&a, &[]).status.success());
    assert!(pack(&b, &[]).status.success());
    assert!(
        std::fs::read(&a).unwrap() == std::fs::read(&b).unwrap(),
        "two packs of the same data differ"
    );
}

#[test]
fn pack_refuses_invalid_data() {
    let mut d = example();
    d["base"]["functions"][0]["hash"] = "0000000000000000".into();
    let p = tmp("bad-hash.json");
    std::fs::write(&p, serde_json::to_string(&d).unwrap()).unwrap();
    let out_html = tmp("never.html");
    let _ = std::fs::remove_file(&out_html);
    let out = run(&[
        OsString::from("pack"),
        p.into(),
        "--out".into(),
        out_html.clone().into(),
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).contains("fn_hash_mismatch"));
    assert!(!out_html.exists());
}

#[test]
fn built_in_viewer_matches_the_repo_copy() {
    let viewer = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../viewer/template.html");
    let p = tmp("template.html");
    let out = pack(&p, &["--template", viewer.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let embedded = tmp("embedded.html");
    assert!(pack(&embedded, &[]).status.success());
    assert!(
        std::fs::read(&p).unwrap() == std::fs::read(&embedded).unwrap(),
        "repo template and built-in copy differ"
    );
}

#[test]
fn build_writes_the_fixed_case() {
    let out = tmp("extract-mini.json");
    let dir = fixture("extract-mini");
    let args: Vec<OsString> = vec![
        "build".into(),
        dir.clone().into(),
        "--scip".into(),
        dir.join("index.scip").into(),
        "--out".into(),
        out.clone().into(),
    ];
    let o = run(&args);
    assert!(o.status.success(), "{}{}", text(&o.stdout), text(&o.stderr));
    assert!(
        text(&o.stdout).contains("함수 27, 엣지 spawn 1, call 21, dyn 6, mw 3, chan 1, net 3"),
        "{}",
        text(&o.stdout)
    );
    let mut got: Value = serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
    let want: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("atlas-data.json")).unwrap())
            .unwrap();
    // the repository name and the commit come from the folder and git, not from the index
    got["repo"] = want["repo"].clone();
    got["base"]["commit"] = want["base"]["commit"].clone();
    assert_eq!(got, want);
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

const CALC_A: &str = r#"//! Numbers.

/// Parses a number.
pub fn parse(s: &str) -> u64 {
    s.trim().parse().unwrap_or(0)
}

/// Adds parsed numbers.
pub fn total(items: &[&str]) -> u64 {
    items.iter().map(|s| parse(s)).sum()
}

/// One.
pub fn helper() -> u64 {
    1
}

/// Doubles.
pub fn double(n: u64) -> u64 {
    n * 2 + helper() - 1
}

#[cfg(test)]
mod tests {
    #[test]
    fn parses() {
        assert_eq!(super::parse(" 3"), 3);
    }
}
"#;

const CALC_B: &str = r#"//! Numbers.

/// Squares.
pub fn square(n: u64) -> u64 {
    n * n
}

/// Half of a parsed number.
pub fn discount(s: &str) -> u64 {
    parse(s) / 2
}

/// Parses a number.
pub fn parse(s: &str) -> u64 {
    s.trim().parse().unwrap_or(0)
}

/// Adds parsed numbers, half off.
pub fn total(items: &[&str]) -> u64 {
    items.iter().map(|s| parse(s) - discount(s)).sum()
}

/// Doubles.
pub fn double(n: u64) -> u64 {
    n * 2
}

#[cfg(test)]
mod tests {
    #[test]
    fn totals() {
        assert_eq!(super::total(&["2", "4"]), 3);
    }
}
"#;

const CALC_C: &str = r#"//! Numbers.
mod tax;
pub use tax::tax;

/// Half off.
pub fn discount(n: u64) -> u64 {
    n / 2
}

/// Parses a number.
pub fn parse(s: &str) -> u64 {
    s.trim().parse().unwrap_or(0)
}

/// Adds lengths, half off, with tax.
pub fn total(items: &[&str]) -> u64 {
    tax(discount(items.iter().map(|s| s.len() as u64).sum()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn totals() {
        assert_eq!(super::total(&["55", "55"]), 2);
    }

    #[test]
    fn parses() {
        assert_eq!(super::parse(" 3"), 3);
    }
}
"#;

const TAX_C: &str = "/// Adds a tenth.\npub fn tax(n: u64) -> u64 {\n    n + n / 10\n}\n";
const TAX_S: &str =
    "/// Adds a tenth, at least one.\npub fn tax(n: u64) -> u64 {\n    n + (n / 10).max(1)\n}\n";

const MAIN_A: &str = "fn main() {\n    let n = calc::total(&[\"1\", \"2\"]);\n    println!(\"{}\", calc::double(n));\n}\n";
const MAIN_C: &str =
    "fn main() {\n    println!(\"{}\", calc::total(&[\"1\", \"2\"]) + calc::parse(\"3\"));\n}\n";
const MAIN_D: &str = "fn main() {\n    println!(\"{} {}\", extra::hello(), calc::total(&[\"1\", \"2\"]) + calc::parse(\"3\"));\n}\n";
/// Commands rooted at functions that come and go; the first one's root is added in B.
const ATLAS_TOML: &str = r#"[[commands]]
id = "square"
group = "CLI"
verb = "CLI"
label = "calc square"
root = "calc::square"

[[commands]]
id = "double"
group = "CLI"
verb = "CLI"
label = "calc double"
root = "calc::double"

[[commands]]
id = "total"
group = "CLI"
verb = "CLI"
label = "calc total"
root = "calc::total"
"#;

const WS_A: &str = "[workspace]\nresolver = \"3\"\nmembers = [\"crates/calc\", \"crates/app\"]\n";
const WS_D: &str = "[workspace]\nresolver = \"3\"\nmembers = [\"crates/calc\", \"crates/app\", \"crates/extra\"]\n";
const CALC_TOML: &str = "[package]\nname = \"calc\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";
const APP_TOML_A: &str = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\ncalc = { path = \"../calc\" }\n";
const APP_TOML_D: &str = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\ncalc = { path = \"../calc\" }\nextra = { path = \"../extra\" }\n";
const EXTRA_TOML: &str = "[package]\nname = \"extra\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";
const EXTRA_LIB: &str = "/// Greets.\npub fn hello() -> &'static str {\n    \"hello\"\n}\n";

/// Commits for the append test, on main: A, B (functions, edges and a command added, functions
/// changed and removed, a test replaced), C (two functions, two edges and two commands removed, a
/// new file, the old test back), D (only line numbers move in calc, a new crate), E (merges a
/// branch S made from C). The removals in C list records added in B before older ones in the
/// extracted order, and after them in the order replayed from the data. Returns (dir, [A, B, C, D, S, E]).
fn history_repo() -> (PathBuf, Vec<String>) {
    let dir = tmp("append-repo");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    git_in(&dir, &["init", "--quiet"]);
    let a = commit_files(
        &dir,
        "A first",
        &[
            ("Cargo.toml", WS_A),
            (".gitignore", "/target\n"),
            ("atlas.toml", ATLAS_TOML),
            ("crates/calc/Cargo.toml", CALC_TOML),
            ("crates/calc/src/lib.rs", CALC_A),
            ("crates/app/Cargo.toml", APP_TOML_A),
            ("crates/app/src/main.rs", MAIN_A),
        ],
    );
    let b = commit_files(
        &dir,
        "B discount (#2)",
        &[("crates/calc/src/lib.rs", CALC_B)],
    );
    let c = commit_files(
        &dir,
        "C tax",
        &[
            ("crates/calc/src/lib.rs", CALC_C),
            ("crates/calc/src/tax.rs", TAX_C),
            ("crates/app/src/main.rs", MAIN_C),
        ],
    );
    let moved = format!("// moved\n// down\n// three lines\n{CALC_C}");
    let d = commit_files(
        &dir,
        "D extra crate",
        &[
            ("Cargo.toml", WS_D),
            ("crates/calc/src/lib.rs", &moved),
            ("crates/app/Cargo.toml", APP_TOML_D),
            ("crates/app/src/main.rs", MAIN_D),
            ("crates/extra/Cargo.toml", EXTRA_TOML),
            ("crates/extra/src/lib.rs", EXTRA_LIB),
        ],
    );
    git_in(&dir, &["checkout", "--quiet", "-b", "side", &c]);
    let s = commit_files(
        &dir,
        "S tax at least one",
        &[("crates/calc/src/tax.rs", TAX_S)],
    );
    git_in(&dir, &["checkout", "--quiet", "main"]);
    git_in(
        &dir,
        &[
            "merge",
            "--quiet",
            "--no-ff",
            "-m",
            "Merge pull request #5 from side",
            "side",
        ],
    );
    let e = git_in(&dir, &["rev-parse", "HEAD"]);
    (dir, vec![a, b, c, d, s, e])
}

fn build_in(dir: &Path, extra: &[&str]) -> Output {
    let mut args: Vec<OsString> = vec!["build".into(), dir.into()];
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

#[test]
fn parallel_edge_kinds_survive_full_and_appended_history() {
    if !Command::new("rust-analyzer")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        eprintln!("rust-analyzer unavailable");
        return;
    }
    let dir = own_tmp("edge-kinds").join("repo");
    std::fs::create_dir_all(&dir).unwrap();
    git_in(&dir, &["init", "--quiet"]);
    let source = |body: &str| {
        format!("fn target() {{}}\nfn run(flag: bool) {{ {body} }}\nfn main() {{ run(true); }}\n")
    };
    let call = "if flag { target() }";
    let spawn = "if !flag { std::thread::spawn(target).join().unwrap(); }";
    let part = dir.with_file_name("append.json");
    let full = dir.with_file_name("full.json");
    let first = commit_files(
        &dir,
        "call",
        &[
            (
                "Cargo.toml",
                "[package]\nname='multi'\nversion='0.1.0'\nedition='2021'\n[workspace]\n",
            ),
            (".gitignore", "/target\n/index.scip\n"),
            ("src/main.rs", &source(call)),
        ],
    );
    let second = commit_files(
        &dir,
        "both",
        &[("src/main.rs", &source(&format!("{call} {spawn}")))],
    );
    ok(&build_in(
        &dir,
        &[
            "--commits",
            &format!("{first}..{second}"),
            "--out",
            part.to_str().unwrap(),
        ],
    ));
    commit_files(&dir, "spawn", &[("src/main.rs", &source(spawn))]);
    ok(&build_in(&dir, &["--append", part.to_str().unwrap()]));
    ok(&build_in(
        &dir,
        &[
            "--commits",
            &format!("{first}..HEAD"),
            "--out",
            full.to_str().unwrap(),
        ],
    ));
    for path in [&part, &full] {
        let data: atlas_model::Atlas =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let history = atlas_model::History::new(&data);
        let call = ("call", Some("[flag]"));
        let spawn = ("spawn", Some("[!flag]"));
        let expected = [vec![call], vec![call, spawn], vec![spawn]];
        assert_eq!(history.len(), expected.len());
        for (index, want) in expected.iter().enumerate() {
            let snap = history.snapshot(index);
            let mut actual: Vec<_> = snap.edges["multi::run"]
                .iter()
                .filter(|e| e.to == "multi::target")
                .map(|e| (e.kind.as_str(), e.cond.as_deref()))
                .collect();
            actual.sort_unstable();
            assert_eq!(&actual, want);
        }
    }
}

#[test]
fn append_gives_the_same_bytes_as_one_full_build() {
    let ra = Command::new("rust-analyzer").arg("--version").output();
    if !ra.is_ok_and(|o| o.status.success()) {
        eprintln!("rust-analyzer가 없어 건너뜀");
        return;
    }
    let (dir, shas) = history_repo();
    let [a, b, c, _d, s, _e] = &shas[..] else {
        panic!()
    };
    // a failing hook in the repository (qdrant's build installs rusty-hook's) does not stop the
    // history worktrees: `git worktree add` runs post-checkout and gives its exit code
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let hook = dir.join(".git/hooks/post-checkout");
        std::fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = |n: &str| tmp(&format!("append-{n}.json"));
    let s_ = |p: &PathBuf| p.to_string_lossy().into_owned();
    let full = path("full");
    let parallel = path("parallel");
    let grown = path("grown");
    let charted = path("charted");
    let sc_dir = tmp("append-chart");
    // builds that do not read each other's data run side by side, each its own process with its
    // own temporary folder (own_tmp) for its worktrees: one after another they were 16
    // rust-analyzer runs, side by side the longest chain is the full build's 5
    let (part, grown_chart) = std::thread::scope(|scope| {
        let full_build = scope.spawn(|| {
            ok(&build_in_tmp(
                &dir,
                &["--commits", &format!("{a}..HEAD"), "--out", &s_(&full)],
                &own_tmp("append-full"),
            ))
        });
        // five snapshots in three jobs (2, 2, 1), each in its own worktree: the same bytes
        let parallel_build = scope.spawn(|| {
            ok(&build_in_tmp(
                &dir,
                &[
                    "--commits",
                    &format!("{a}..HEAD"),
                    "--jobs",
                    "3",
                    "--out",
                    &s_(&parallel),
                ],
                &own_tmp("append-parallel"),
            ))
        });
        ok(&build_in(
            &dir,
            &["--commits", &format!("{a}..{b}"), "--out", &s_(&grown)],
        ));
        let part = std::fs::read(&grown).unwrap();
        // a chart put in with --data stays through --append, its report shown again
        std::fs::write(&charted, &part).unwrap();
        let first_fn =
            serde_json::from_slice::<Value>(&part).unwrap()["base"]["functions"][0]["id"]
                .as_str()
                .unwrap()
                .to_string();
        write_tiny_chart(&sc_dir, &first_fn);
        let chart_append = scope.spawn(|| {
            ok(&run(&[
                OsString::from("build"),
                "--data".into(),
                charted.clone().into(),
                "--statechart".into(),
                sc_dir.clone().into(),
            ]));
            let chart = serde_json::from_slice::<Value>(&std::fs::read(&charted).unwrap()).unwrap()
                ["statechart"]
                .clone();
            let out = ok(&build_in_tmp(
                &dir,
                &["--append", &s_(&charted)],
                &own_tmp("append-chart"),
            ));
            (chart, out)
        });
        // to C, then in place up to HEAD
        let out = ok(&build_in(&dir, &["--append", &s_(&grown), "--to", c]));
        assert!(out.contains("이어 붙인 커밋 1 (데이터의 커밋 2)"), "{out}");
        let out = ok(&build_in(&dir, &["--append", &s_(&grown)]));
        assert!(out.contains("이어 붙인 커밋 2 (데이터의 커밋 4)"), "{out}");
        assert!(out.contains("PASS"), "{out}");
        joined(full_build);
        joined(parallel_build);
        assert!(
            std::fs::read(&parallel).unwrap() == std::fs::read(&full).unwrap(),
            "--jobs 3과 차례로 만든 데이터가 다름: {} {}",
            parallel.display(),
            full.display()
        );
        let (chart, out) = joined(chart_append);
        assert_eq!(chart["actions"][0]["functions"][0], first_fn.as_str());
        assert!(
            out.contains("상태 차트 Tiny: 상태 2, 전이 2, action 2, 규칙 0\n"),
            "{out}"
        );
        let grown_chart: Value = serde_json::from_slice(&std::fs::read(&charted).unwrap()).unwrap();
        assert_eq!(grown_chart["statechart"], chart);
        (part, grown_chart)
    });
    for role in ["append-full", "append-parallel", "append-chart"] {
        let _ = std::fs::remove_dir_all(own_tmp(role));
    }
    let want = std::fs::read(&full).unwrap();
    assert!(
        std::fs::read(&grown).unwrap() == want,
        "append와 한 번에 만든 데이터가 다름: {} {}",
        grown.display(),
        full.display()
    );
    let data: Value = serde_json::from_slice(&want).unwrap();
    assert_eq!(data["base"]["commit"]["sha"], a.as_str());
    assert_eq!(data["commits"][0]["sha"], b.as_str());
    let compare = |base: &str, head: &str| {
        let result = run(&[
            "diff",
            &s_(&full),
            "--base",
            base,
            "--head",
            head,
            "--format",
            "json",
        ]);
        ok(&result);
        result.stdout
    };
    assert_eq!(compare(a, b), compare(&a[..7], &b[..7]));
    // the merged branch's own commit is not a step of its own
    let titles: Vec<&str> = data["commits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["title"].as_str().unwrap())
        .collect();
    assert_eq!(
        titles,
        [
            "B discount (#2)",
            "C tax",
            "D extra crate",
            "Merge pull request #5 from side"
        ]
    );

    // nothing new: the data stays, and a different --out gets a copy
    let copy = path("copy");
    let _ = std::fs::remove_file(&copy);
    let out = ok(&build_in(
        &dir,
        &["--append", &s_(&grown), "--out", &s_(&copy)],
    ));
    assert!(out.contains("새 커밋 없음"), "{out}");
    assert!(std::fs::read(&copy).unwrap() == want);

    // the chart's data grown by --append is the full build's with the chart
    let mut without = grown_chart.clone();
    without.as_object_mut().unwrap().remove("statechart");
    assert!(
        serde_json::to_vec(&without).unwrap()
            == serde_json::to_vec(&serde_json::from_slice::<Value>(&want).unwrap()).unwrap()
    );
    // nothing new, but --statechart given: the chart is put in anyway
    let out = ok(&build_in(
        &dir,
        &["--append", &s_(&charted), "--statechart", &s_(&sc_dir)],
    ));
    assert!(out.contains("상태 차트 Tiny"), "{out}");

    // refusals, before any indexing
    let part_v: Value = serde_json::from_slice(&part).unwrap();
    let refuse = |data: &Value, extra: &[&str], want: &str| {
        let p = path("refused");
        std::fs::write(&p, serde_json::to_string(data).unwrap()).unwrap();
        let mut args = vec!["--append".to_string(), s_(&p)];
        args.extend(extra.iter().map(|s| s.to_string()));
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let o = build_in(&dir, &args);
        assert_eq!(o.status.code(), Some(2), "{}", text(&o.stdout));
        assert!(text(&o.stderr).contains(want), "{}", text(&o.stderr));
        assert!(std::fs::read(&p).unwrap() == serde_json::to_vec(data).unwrap());
    };
    refuse(&part_v, &["--to", a], "의 조상이 아님");
    let orphan = git_in(
        &dir,
        &["commit-tree", "-m", "orphan", &format!("{a}^{{tree}}")],
    );
    refuse(
        &with_last_commit(&part_v, &orphan[..7]),
        &[],
        "의 조상이 아님",
    );
    refuse(
        &with_last_commit(&part_v, &s[..7]),
        &[],
        "first-parent 줄기에 없음",
    );
    let mut flat = part_v.clone();
    flat.as_object_mut().unwrap().remove("commits");
    for t in flat["tests"].as_array_mut().unwrap() {
        t.as_object_mut().unwrap().remove("since");
    }
    refuse(&flat, &[], "커밋 히스토리가 없어");
    let o = build_in(
        &dir,
        &["--append", &s_(&grown), "--commits", "HEAD~1..HEAD"],
    );
    assert_eq!(o.status.code(), Some(2));
}

/// A workspace in a subfolder of its repository (a monorepo): the history worktrees index that
/// subfolder and the changed files are the workspace's only, by paths from its folder. The data is
/// the one the same commits give with the workspace at the repository's root, but for the shas.
#[test]
fn history_of_a_workspace_in_a_subfolder() {
    let ra = Command::new("rust-analyzer").arg("--version").output();
    if !ra.is_ok_and(|o| o.status.success()) {
        eprintln!("rust-analyzer가 없어 건너뜀");
        return;
    }
    let first = [
        ("Cargo.toml", WS_A),
        (".gitignore", "/target\n"),
        ("atlas.toml", ATLAS_TOML),
        ("crates/calc/Cargo.toml", CALC_TOML),
        ("crates/calc/src/lib.rs", CALC_A),
        ("crates/app/Cargo.toml", APP_TOML_A),
        ("crates/app/src/main.rs", MAIN_A),
    ];
    let second = [("crates/calc/src/lib.rs", CALC_B)];
    let fresh = |name: &str| {
        let dir = tmp(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        git_in(&dir, &["init", "--quiet"]);
        dir
    };
    let s_ = |p: &PathBuf| p.to_string_lossy().into_owned();
    let (want, got) = (tmp("sub-root.json"), tmp("sub-mono.json"));
    // the build at the repository's root and the one in the monorepo run side by side
    let (a, b, ma, mb) = std::thread::scope(|scope| {
        let root_build = scope.spawn(|| {
            let root = fresh("sub-root");
            let a = commit_files(&root, "A first", &first);
            let b = commit_files(&root, "B discount (#2)", &second);
            let range = format!("{a}..{b}");
            ok(&build_in(
                &root,
                &["--commits", &range, "--name", "ws", "--out", &s_(&want)],
            ));
            (a, b)
        });
        // the same commits under apps/ws, next to a file of the repository that changes too
        let mono = fresh("sub-mono");
        let ws = mono.join("apps/ws");
        let commit_mono = |title: &str, files: &[(&str, &str)], readme: &str| {
            std::fs::write(mono.join("README.md"), readme).unwrap();
            for (path, content) in files {
                let p = ws.join(path);
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(&p, content).unwrap();
            }
            let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
            let o = Command::new(cargo)
                .args(["generate-lockfile", "--offline", "--quiet"])
                .current_dir(&ws)
                .output()
                .unwrap();
            assert!(o.status.success(), "{}", text(&o.stderr));
            git_in(&mono, &["add", "-A"]);
            git_in(&mono, &["commit", "--quiet", "-m", title]);
            git_in(&mono, &["rev-parse", "HEAD"])
        };
        let ma = commit_mono("A first", &first, "monorepo\n");
        let mb = commit_mono("B discount (#2)", &second, "monorepo B\n");
        let range = format!("{ma}..{mb}");
        ok(&build_in(
            &ws,
            &["--commits", &range, "--name", "ws", "--out", &s_(&got)],
        ));
        let (a, b) = joined(root_build);
        (a, b, ma, mb)
    });
    let read = |p: &PathBuf| serde_json::from_slice::<Value>(&std::fs::read(p).unwrap()).unwrap();
    let (want, got) = (read(&want), read(&got));
    let files: Vec<&str> = got["commits"][0]["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert_eq!(files, ["crates/calc/src/lib.rs"]);
    // every sha the root data cites, as long as it is written there, becomes the monorepo's
    let mut want = serde_json::to_string(&want).unwrap();
    for (r, m) in [(&a, &ma), (&b, &mb)] {
        for n in (7..=r.len()).rev() {
            want = want.replace(&format!("\"{}\"", &r[..n]), &format!("\"{}\"", &m[..n]));
        }
    }
    assert_eq!(serde_json::to_string(&got).unwrap(), want);
}

/// A stand-in for rust-analyzer: writes the settings it was given (or "no config") to
/// ra-calls.txt in the folder it runs in and copies that folder's index.scip to --output. With
/// FAKE_RA_WARN set it also logs rust-analyzer's warning that cargo metadata failed.
#[cfg(not(windows))]
const FAKE_RA: &str = r#"#!/bin/sh
out=""
cfg=""
while [ $# -gt 0 ]; do
  case "$1" in
    --output) out="$2"; shift ;;
    --config-path) cfg="$2"; shift ;;
  esac
  shift
done
if [ -n "$cfg" ]; then cat "$cfg" >> ra-calls.txt; else printf 'no config' >> ra-calls.txt; fi
echo >> ra-calls.txt
if [ -n "$FAKE_RA_WARN" ]; then
  echo 'WARN `cargo metadata` failed and returning succeeded result with `--no-deps` error=none of the selected packages contains this feature' >&2
fi
cp index.scip "$out"
"#;

#[cfg(windows)]
const FAKE_RA: &str = r#"@echo off
setlocal
set "out="
set "cfg="
:loop
if "%~1"=="" goto done
if "%~1"=="--output" (set "out=%~2" & shift & shift & goto loop)
if "%~1"=="--config-path" (set "cfg=%~2" & shift & shift & goto loop)
shift
goto loop
:done
if defined cfg (type "%cfg%" >> ra-calls.txt) else (<nul set /p "=no config" >> ra-calls.txt)
echo.>> ra-calls.txt
if defined FAKE_RA_WARN (echo WARN `cargo metadata` failed and returning succeeded result with `--no-deps` error=none of the selected packages contains this feature >&2)
copy /y index.scip "%out%" >nul
"#;

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let p = e.path();
        if p.is_dir() {
            copy_dir(&p, &to.join(e.file_name()));
        } else {
            std::fs::copy(&p, to.join(e.file_name())).unwrap();
        }
    }
}

/// The feature options reach rust-analyzer as its settings (a stand-in records them), the data,
/// the report and the summary say which were used, atlas.toml's [index] counts unless the command
/// line gives one, and names cargo would refuse stop the build before indexing.
#[test]
fn feature_options_go_to_rust_analyzer_and_into_the_data() {
    let dir = tmp("features-mini");
    let _ = std::fs::remove_dir_all(&dir);
    copy_dir(&fixture("extract-mini"), &dir);
    let core = dir.join("crates/shop-core/Cargo.toml");
    let toml = std::fs::read_to_string(&core).unwrap() + "\n[features]\nfast = []\n";
    std::fs::write(&core, toml).unwrap();
    let fake = dir.join(if cfg!(windows) {
        "fake-ra.cmd"
    } else {
        "fake-ra.sh"
    });
    std::fs::write(&fake, FAKE_RA).unwrap();
    let calls = dir.join("ra-calls.txt");
    let ra = if cfg!(windows) {
        format!("cmd /C {}", fake.display())
    } else {
        format!("sh {}", fake.display())
    };
    let (out, report) = (tmp("features.json"), tmp("features-report.json"));
    let want: Value = serde_json::from_str(
        &std::fs::read_to_string(fixture("extract-mini/atlas-data.json")).unwrap(),
    )
    .unwrap();
    let build = |extra: &[&str], env: &[(&str, &str)]| {
        let _ = std::fs::remove_file(&calls);
        let _ = std::fs::remove_file(&out);
        let mut c = Command::new(env!("CARGO_BIN_EXE_repo-atlas"));
        c.arg("build").arg(&dir).args(["--rust-analyzer", &ra]);
        c.arg("--out")
            .arg(&out)
            .arg("--report")
            .arg(&report)
            .args(extra);
        for (k, v) in env {
            c.env(k, v);
        }
        let o = c.output().unwrap();
        let recorded = std::fs::read_to_string(&calls)
            .unwrap_or_default()
            .replace("\r\n", "\n");
        (o, recorded)
    };
    let read =
        |p: &Path| -> Value { serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap() };
    let data = || {
        let mut d = read(&out);
        d["repo"] = want["repo"].clone();
        d["base"]["commit"] = want["base"]["commit"].clone();
        d
    };
    let config = |c: &str| -> Value { serde_json::from_str(c.trim()).unwrap() };
    let with_index = |index: Value| {
        let mut w = want.clone();
        w["index"] = index;
        w
    };

    // no option: no settings for rust-analyzer, the data and report as before
    let (o, c) = build(&[], &[]);
    let stdout = ok(&o);
    assert_eq!(c, "no config\n");
    assert_eq!(data(), want);
    let rep = read(&report);
    assert!(rep.get("index").is_none());
    assert_eq!(rep["rustAnalyzer"], ra);
    assert!(rep["indexDocuments"].as_u64().unwrap_or(0) > 0);
    assert_eq!(rep["indexDocuments"], rep["matchedDocuments"]);
    assert!(stdout.contains("색인 문서 "), "{stdout}");
    assert!(
        stdout.contains(&format!("rust-analyzer: {ra}\n")),
        "{stdout}"
    );
    assert!(!stdout.contains("cargo feature"), "{stdout}");
    // rust-analyzer's no-deps warning is only looked at with feature options
    ok(&build(&[], &[("FAKE_RA_WARN", "1")]).0);

    let (o, c) = build(
        &["--features", "shop-core/fast,fast", "--features", "fast"],
        &[],
    );
    let stdout = ok(&o);
    assert!(
        stdout.contains("색인한 cargo feature: --features fast,shop-core/fast\n"),
        "{stdout}"
    );
    assert_eq!(
        config(&c),
        serde_json::json!({"cargo": {"features": ["fast", "shop-core/fast"], "noDefaultFeatures": false}})
    );
    let index = serde_json::json!({"features": ["fast", "shop-core/fast"]});
    assert_eq!(data(), with_index(index.clone()));
    assert_eq!(read(&report)["index"], index);
    // the field comes right after repo
    let raw = std::fs::read_to_string(&out).unwrap();
    assert!(raw.find("\"index\"").unwrap() < raw.find("\"crates\"").unwrap());

    let (o, c) = build(&["--all-features"], &[]);
    ok(&o);
    assert_eq!(config(&c)["cargo"]["features"], "all");
    assert_eq!(data(), with_index(serde_json::json!({"allFeatures": true})));

    // a SCIP made before: nothing indexed, the setting is written as given
    let scip = dir.join("index.scip").to_string_lossy().into_owned();
    let (o, c) = build(&["--scip", &scip, "--features", "fast"], &[]);
    ok(&o);
    assert_eq!(c, "");
    assert_eq!(
        data(),
        with_index(serde_json::json!({"features": ["fast"]}))
    );

    // refused before indexing
    for (extra, msg) in [
        (
            &["--features", "nope"][..],
            "nope: 이 feature가 있는 workspace 패키지가 없음",
        ),
        (
            &["--features", "shop-api/fast"],
            "패키지 shop-api에 feature fast가 없음",
        ),
        (
            &["--features", "rand/x"],
            "rand/x: rand는 workspace 패키지도 그 의존성도 아님",
        ),
        (
            &["--all-features", "--features", "fast"],
            "cannot be used with",
        ),
    ] {
        let (o, c) = build(extra, &[]);
        assert_eq!(o.status.code(), Some(2), "{extra:?}");
        assert!(
            text(&o.stderr).contains(msg),
            "{extra:?}: {}",
            text(&o.stderr)
        );
        assert_eq!(c, "", "{extra:?}");
        assert!(!out.exists());
    }
    // rust-analyzer went on without the dependencies
    let (o, c) = build(&["--features", "fast"], &[("FAKE_RA_WARN", "1")]);
    assert_eq!(o.status.code(), Some(2));
    assert!(
        text(&o.stderr).contains("의존성 없이 색인함"),
        "{}",
        text(&o.stderr)
    );
    assert!(!c.is_empty() && !out.exists());

    // atlas.toml's [index], unless the command line gives feature options
    let atlas_toml = dir.join("atlas.toml");
    let t = std::fs::read_to_string(&atlas_toml).unwrap() + "\n[index]\nfeatures = [\"fast\"]\n";
    std::fs::write(&atlas_toml, t).unwrap();
    let (o, c) = build(&[], &[]);
    ok(&o);
    assert_eq!(config(&c)["cargo"]["features"], serde_json::json!(["fast"]));
    assert_eq!(data()["index"], serde_json::json!({"features": ["fast"]}));
    let (o, c) = build(&["--no-default-features"], &[]);
    ok(&o);
    assert_eq!(
        config(&c),
        serde_json::json!({"cargo": {"features": [], "noDefaultFeatures": true}})
    );
    assert_eq!(
        data()["index"],
        serde_json::json!({"noDefaultFeatures": true})
    );
}

const FEAT_WS: &str = "[workspace]\nresolver = \"3\"\nmembers = [\"crates/calc\"]\n";
const FEAT_CALC_TOML: &str = "[package]\nname = \"calc\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[features]\nextra = []\n";
const FEAT_ATLAS_TOML: &str = "[[commands]]\nid = \"one\"\ngroup = \"CLI\"\nverb = \"CLI\"\nlabel = \"calc one\"\nroot = \"calc::one\"\n";
const FEAT_A: &str = "/// One.\npub fn one() -> u64 {\n    1\n}\n\n/// Two, with the feature.\n#[cfg(feature = \"extra\")]\npub fn two() -> u64 {\n    one() + 1\n}\n";
const FEAT_B: &str = "/// One.\npub fn one() -> u64 {\n    1\n}\n\n/// Two, with the feature.\n#[cfg(feature = \"extra\")]\npub fn two() -> u64 {\n    one() + 1\n}\n\n/// Three, with the feature.\n#[cfg(feature = \"extra\")]\npub fn three() -> u64 {\n    two() + 1\n}\n";
const FEAT_C: &str = "/// One.\npub fn one() -> u64 {\n    1\n}\n\n/// Three, with the feature.\n#[cfg(feature = \"extra\")]\npub fn three() -> u64 {\n    one() + 2\n}\n";

/// History and --append index every commit with the same feature options (the real
/// rust-analyzer): functions under a feature are in the data only with it, and --append refuses
/// data indexed another way.
#[test]
fn history_and_append_keep_the_feature_options() {
    let ra = Command::new("rust-analyzer").arg("--version").output();
    if !ra.is_ok_and(|o| o.status.success()) {
        eprintln!("rust-analyzer가 없어 건너뜀");
        return;
    }
    let dir = tmp("features-repo");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    git_in(&dir, &["init", "--quiet"]);
    let lib = "crates/calc/src/lib.rs";
    let a = commit_files(
        &dir,
        "A one, two",
        &[
            ("Cargo.toml", FEAT_WS),
            (".gitignore", "/target\n"),
            ("atlas.toml", FEAT_ATLAS_TOML),
            ("crates/calc/Cargo.toml", FEAT_CALC_TOML),
            (lib, FEAT_A),
        ],
    );
    let b = commit_files(&dir, "B three", &[(lib, FEAT_B)]);
    commit_files(&dir, "C no two", &[(lib, FEAT_C)]);
    let path = |n: &str| tmp(&format!("features-{n}.json"));
    let s_ = |p: &PathBuf| p.to_string_lossy().into_owned();
    let read = |p: &PathBuf| -> Value {
        serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
    };
    let ids = |d: &Value| -> Vec<String> {
        d["base"]["functions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["id"].as_str().unwrap().to_string())
            .collect()
    };
    let range = format!("{a}..HEAD");
    let (full, plain, part) = (path("full"), path("plain"), path("part"));
    // builds that do not read each other's data run side by side, each its own process with its
    // own temporary folder (own_tmp) for its worktrees: one after another they were 9
    // rust-analyzer runs, side by side the longest chain is 3
    let (full_out, out) = std::thread::scope(|scope| {
        let full_build = scope.spawn(|| {
            ok(&build_in_tmp(
                &dir,
                &[
                    "--commits",
                    &range,
                    "--features",
                    "extra",
                    "--out",
                    &s_(&full),
                ],
                &own_tmp("features-full"),
            ))
        });
        let plain_build = scope.spawn(|| {
            ok(&build_in_tmp(
                &dir,
                &["--commits", &range, "--out", &s_(&plain)],
                &own_tmp("features-plain"),
            ))
        });
        ok(&build_in(
            &dir,
            &[
                "--commits",
                &format!("{a}..{b}"),
                "--features",
                "extra",
                "--out",
                &s_(&part),
            ],
        ));
        let before = std::fs::read(&part).unwrap();
        for extra in [
            &[][..],
            &["--all-features"],
            &["--features", "extra", "--no-default-features"],
        ] {
            let mut args: Vec<String> = vec!["--append".into(), s_(&part)];
            args.extend(extra.iter().map(|s| s.to_string()));
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let o = build_in(&dir, &args);
            assert_eq!(o.status.code(), Some(2), "{extra:?}: {}", text(&o.stdout));
            assert!(
                text(&o.stderr).contains("기존 데이터는 --features extra로 색인했고 이번 설정은"),
                "{}",
                text(&o.stderr)
            );
            assert!(std::fs::read(&part).unwrap() == before);
        }
        let out = ok(&build_in(
            &dir,
            &["--append", &s_(&part), "--features", "extra"],
        ));
        joined(plain_build);
        (joined(full_build), out)
    });
    for role in ["features-full", "features-plain"] {
        let _ = std::fs::remove_dir_all(own_tmp(role));
    }
    assert!(
        full_out.contains("색인한 cargo feature: --features extra\n"),
        "{full_out}"
    );
    let d = read(&full);
    assert_eq!(ids(&d), ["calc::one", "calc::two"]);
    assert_eq!(d["index"], serde_json::json!({"features": ["extra"]}));
    let added = &d["commits"][0]["delta"]["functions"]["added"];
    assert_eq!(added[0]["id"], "calc::three");
    let p = read(&plain);
    assert_eq!(ids(&p), ["calc::one"]);
    assert!(p.get("index").is_none());
    assert!(
        p["commits"][0]["delta"].get("functions").is_none(),
        "{}",
        p["commits"][0]
    );

    assert!(out.contains("이어 붙인 커밋 1 (데이터의 커밋 2)"), "{out}");
    assert!(
        std::fs::read(&part).unwrap() == std::fs::read(&full).unwrap(),
        "append와 한 번에 만든 데이터가 다름: {} {}",
        part.display(),
        full.display()
    );
}

/// `build` of the C/C++ fixture through the binary: the language found from the folder, the same
/// data from one parsing process and from three, and the options a C/C++ build refuses.
#[test]
fn cpp_build_is_the_same_with_more_processes() {
    if let Err(e) = atlas_cpp::libclang_available() {
        eprintln!("SKIP: libclang이 없어 C/C++ build를 건너뜀: {e}");
        return;
    }
    let fx = std::fs::canonicalize(fixture("cpp-core")).unwrap();
    let include = format!("-I{}", fx.join("shapes").display());
    let dir = tmp("cpp");
    std::fs::create_dir_all(&dir).unwrap();
    let entry = |file: &str, compiler: &str| {
        let f = fx.join(file).display().to_string();
        serde_json::json!({"directory": dir.display().to_string(), "file": f,
            "command": format!("{compiler} -std=c++17 {include} -o x.o -c {f}")})
    };
    let cc = serde_json::json!([
        entry("app/main.cpp", "c++"),
        entry("shapes/shape.cpp", "c++"),
        entry("shapes/util.cpp", "c++"),
        serde_json::json!({"directory": dir.display().to_string(),
            "file": fx.join("tool/main.c").display().to_string(),
            "arguments": ["cc", "-c", fx.join("tool/main.c").display().to_string()]}),
    ]);
    let cc_path = dir.join("compile_commands.json");
    std::fs::write(&cc_path, cc.to_string()).unwrap();
    let mut outs = Vec::new();
    for jobs in ["1", "3"] {
        let out = dir.join(format!("data-{jobs}.json"));
        let o = run(&[
            OsStr::new("build"),
            fx.as_os_str(),
            OsStr::new("--compile-commands"),
            cc_path.as_os_str(),
            OsStr::new("--jobs"),
            OsStr::new(jobs),
            OsStr::new("--out"),
            out.as_os_str(),
        ]);
        assert!(o.status.success(), "{}{}", text(&o.stdout), text(&o.stderr));
        let s = text(&o.stdout);
        assert!(s.contains(&format!("프로세스 {jobs})")), "{s}");
        assert!(s.contains("함수 25 (템플릿 4)"), "{s}");
        outs.push(std::fs::read(&out).unwrap());
    }
    let v0: Value = serde_json::from_slice(&outs[0]).unwrap();
    let v1: Value = serde_json::from_slice(&outs[1]).unwrap();
    assert_eq!(v0, v1);
    assert!(outs[0] == outs[1], "jobs 1 and 3 differ");
    let o = run(&[
        OsStr::new("build"),
        fx.as_os_str(),
        OsStr::new("--lang"),
        OsStr::new("cpp"),
        OsStr::new("--scip"),
        OsStr::new("x.scip"),
    ]);
    assert_eq!(o.status.code(), Some(2));
    assert!(text(&o.stderr).contains("--scip"), "{}", text(&o.stderr));
    let o = run(&[
        OsStr::new("build"),
        fx.as_os_str(),
        OsStr::new("--lang"),
        OsStr::new("rust"),
        OsStr::new("--compile-commands"),
        cc_path.as_os_str(),
    ]);
    assert_eq!(o.status.code(), Some(2));
    assert!(
        text(&o.stderr).contains("--compile-commands"),
        "{}",
        text(&o.stderr)
    );
}

#[test]
fn build_fails_early_when_no_scip_document_matches_workspace() {
    let out = tmp("unmatched.json");
    let _ = std::fs::remove_file(&out);
    let o = run(&[
        OsString::from("build"),
        fixture("extract-mini").into(),
        "--scip".into(),
        fixture("extract-generic/index.scip").into(),
        "--out".into(),
        out.clone().into(),
    ]);
    assert_eq!(o.status.code(), Some(2), "{}", text(&o.stdout));
    let err = text(&o.stderr);
    assert!(
        err.contains("workspace 패키지 폴더에 드는 것이 0개임"),
        "{err}"
    );
    assert!(err.contains("crates/gen-demo/src/main.rs"), "{err}");
    assert!(!out.exists());
}

#[test]
fn build_report_includes_reachability_breakdown_and_crate_counts() {
    let out = tmp("extract-mini-reach.json");
    let report = tmp("extract-mini-reach-report.json");
    let dir = fixture("extract-mini");
    let o = run(&[
        OsString::from("build"),
        dir.clone().into(),
        "--scip".into(),
        dir.join("index.scip").into(),
        "--out".into(),
        out.into(),
        "--report".into(),
        report.clone().into(),
    ]);
    assert!(o.status.success(), "{}{}", text(&o.stdout), text(&o.stderr));
    let stdout = text(&o.stdout);
    assert!(stdout.contains("커맨드 도달 "), "{stdout}");
    let r: Value = serde_json::from_str(&std::fs::read_to_string(&report).unwrap()).unwrap();
    assert_eq!(r["workspaceCrates"], 3);
    assert_eq!(r["graphCrates"], 3);
    assert_eq!(r["excludedCrates"].as_array().unwrap().len(), 0);
    let nb = &r["unreached"]["nowhereBreakdown"];
    assert_eq!(nb["scope"], "complete");
    assert_eq!(nb["exampleTargets"], 1);
    let sum = nb["testOnly"].as_u64().unwrap()
        + nb["exampleOnly"].as_u64().unwrap()
        + nb["testAndExample"].as_u64().unwrap()
        + nb["unreached"].as_u64().unwrap();
    assert_eq!(sum, r["unreached"]["nowhere"].as_u64().unwrap());
    assert_eq!(
        nb["testOnlyFunctions"].as_array().unwrap().len() as u64,
        nb["testOnly"].as_u64().unwrap()
    );
    assert_eq!(
        nb["exampleOnlyFunctions"].as_array().unwrap().len() as u64,
        nb["exampleOnly"].as_u64().unwrap()
    );
    assert_eq!(
        nb["testAndExampleFunctions"].as_array().unwrap().len() as u64,
        nb["testAndExample"].as_u64().unwrap()
    );
    assert_eq!(
        nb["unreachedFunctions"].as_array().unwrap().len() as u64,
        nb["unreached"].as_u64().unwrap()
    );
}

#[test]
fn standalone_history_options_fail_before_writing_a_snapshot() {
    let dir = tmp(&format!("history-options-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for lang in ["ts", "py", "go", "tcl"] {
        for (flag, value) in [
            ("--last", "1"),
            ("--commits", "A..B"),
            ("--append", "old.json"),
        ] {
            let result = Command::new(env!("CARGO_BIN_EXE_repo-atlas"))
                .current_dir(&dir)
                .args(["build", ".", "--lang", lang, flag, value])
                .output()
                .unwrap();
            assert_eq!(result.status.code(), Some(2));
            assert!(
                text(&result.stderr).contains(flag),
                "{lang}: {}",
                text(&result.stderr)
            );
            assert!(!dir.join("atlas-data.json").exists());
            assert!(!dir.join("old.json").exists());
        }
    }
    std::fs::remove_dir(dir).unwrap();
}
