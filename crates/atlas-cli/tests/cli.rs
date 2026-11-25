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
