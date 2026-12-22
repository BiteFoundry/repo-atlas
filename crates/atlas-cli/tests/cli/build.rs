use super::*;
use pretty_assertions::assert_eq;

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
        "--overwrite".into(),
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
        "--overwrite".into(),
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
            .arg("--overwrite")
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
            OsStr::new("--overwrite"),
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
        "--overwrite".into(),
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
