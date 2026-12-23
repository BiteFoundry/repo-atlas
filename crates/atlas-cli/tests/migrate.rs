//! `repo-atlas migrate` on data as 0.5.3 wrote it: no `compileConfig.units`.
#[path = "support/workspace.rs"]
mod workspace;
use serde_json::{Value, json};
use std::fs;
use workspace::Workspace;

/// A repository with a unit without functions, one of two configurations and one outside it; its
/// data as built (`new`) and without its units (`old`), and the build's report (`full`).
fn legacy(name: &str) -> (Workspace, String) {
    let w = Workspace::new(name);
    w.write(
        "repo/main.cpp",
        "#include \"util.h\"\nint main() { return util(); }\n",
    );
    w.write("repo/util.h", "inline int util() { return 0; }\n");
    w.write("repo/other.cpp", "int other() { return 1; }\n");
    w.write("repo/empty.cpp", "struct Item {};\n");
    w.write("lib/api.cpp", "int api() { return 1; }\n");
    let units: Vec<Value> = [
        &["main.cpp"][..],
        &["other.cpp", "-DA"],
        &["other.cpp", "-DB"],
        &["empty.cpp"],
        &["../lib/api.cpp"],
    ]
    .iter()
    .map(|args| {
        json!({"directory": w.0.join("repo"), "file": args[0],
            "arguments": ([&["clang++", "-c"][..], args].concat())})
    })
    .collect();
    w.write("repo/compile_commands.json", json!(units).to_string());
    let sdk = format!("sdk={}", w.0.join("lib").display());
    w.cli(
        &[
            "build",
            "repo",
            "--no-git",
            "--no-cmake",
            "--no-ir",
            "--no-cache",
            "--jobs",
            "1",
            "--include-root",
            &sdk,
            "--out",
            "new",
            "--report",
            "full",
        ],
        0,
    );
    let mut old = w.json("new");
    let config = old["compileConfig"].as_object_mut().unwrap();
    config.remove("units");
    w.write("old", old.to_string());
    (w, sdk)
}

fn migrate(w: &Workspace, extra: &[&str], code: i32) -> Value {
    let args = ["migrate", "--atlas", "old", "--format", "json"];
    let out = w.cli(&[&args[..], extra].concat(), code);
    // what goes to stderr comes after the report
    let report = serde_json::Deserializer::from_str(&out).into_iter().next();
    report.unwrap().unwrap()
}

#[test]
fn units_come_back_from_the_report_or_the_compile_commands() {
    let (w, sdk) = legacy("migrate-units");
    let units = &w.json("new")["compileConfig"]["units"];
    assert_eq!(
        *units,
        json!([
            "@sdk/api.cpp",
            "empty.cpp",
            "main.cpp",
            "other.cpp",
            "other.cpp"
        ])
    );
    let r = migrate(&w, &["--report", "full", "--out", "a"], 0);
    assert_eq!(r["compileConfigUnits"], "recovered_from_report");
    assert_eq!(
        json!([r["toolVersion"], r["toolVersionChanged"], r["freshness"]]),
        json!([null, true, null])
    );
    assert_eq!(w.json("a"), w.json("new"));

    let cdb = [
        "--repo",
        "repo",
        "--compile-commands",
        "repo/compile_commands.json",
    ];
    let given = [&cdb[..], &["--include-root", &sdk, "--out", "b"]].concat();
    let r = migrate(&w, &given, 0);
    assert_eq!(r["compileConfigUnits"], "recovered_from_cdb");
    assert_eq!(w.json("b"), w.json("new"));
    // without the root its unit would be missing
    let args = [&["migrate", "--atlas", "old", "--out", "c"][..], &cdb].concat();
    let err = w.cli(&args, 2);
    assert!(
        err.contains("@sdk/api.cpp") && !err.contains("empty.cpp"),
        "{err}"
    );

    let r = migrate(&w, &["--dry-run"], 0);
    assert_eq!(r["compileConfigUnits"], "unrecoverable");
    let r = migrate(&w, &["--out", "c"], 2);
    assert_eq!(r["out"], Value::Null);
    assert!(!w.0.join("c").exists());

    let taken = ["migrate", "--atlas", "a", "--out", "b"];
    assert!(w.cli(&taken, 2).contains("--overwrite"));
    let text = w.cli(&[&taken[..], &["--overwrite"]].concat(), 0);
    assert!(text.contains("already_present"), "{text}");
    let over = ["migrate", "--atlas", "a", "--out", "./a", "--overwrite"];
    assert!(w.cli(&over, 2).contains("입력"));
    assert!(w.cli(&["migrate", "--atlas", "a"], 2).contains("--out"));
}

#[test]
fn freshness_decides_whether_a_snapshot_id_is_taken() {
    let (w, _) = legacy("migrate-fresh");
    let id = [
        "--repo",
        "repo",
        "--report",
        "full",
        "--snapshot-id",
        "P4:1",
        "--out",
        "a",
    ];
    let r = migrate(&w, &id, 0);
    assert_eq!(r["snapshotId"], "P4:1");
    let hashes = w.json("old")["fileHashes"].as_object().unwrap().len();
    assert_eq!(r["freshness"]["totalFiles"], hashes);
    assert_eq!(r["freshness"]["reuseRatio"], 1.0);
    assert_eq!(r["freshness"]["reparseUnits"], json!([]));
    // no version is made up for the data
    assert_eq!(w.json("a")["snapshot"], json!({"id": "P4:1"}));

    fs::remove_file(w.0.join("a")).unwrap();
    w.write("repo/util.h", "inline int util() { return 7; }\n");
    fs::remove_file(w.0.join("repo/other.cpp")).unwrap();
    let r = migrate(&w, &id, 1);
    let f = &r["freshness"];
    assert_eq!(f["modifiedFiles"], json!(["util.h"]));
    assert_eq!(f["missingFiles"], json!(["other.cpp"]));
    assert_eq!(f["unchangedFiles"], hashes - 2);
    assert_eq!(
        json!([f["reparseUnits"], f["headerImpactKnown"]]),
        json!([["main.cpp", "other.cpp", "other.cpp"], true])
    );
    assert!(!w.0.join("a").exists());
    // the same without a report: the header's units are not known
    let mut old = w.json("new");
    w.write("old", old.to_string());
    let r = migrate(&w, &["--repo", "repo", "--dry-run"], 0);
    assert_eq!(r["compileConfigUnits"], "already_present");
    assert_eq!(
        json!([
            r["freshness"]["reparseUnits"],
            r["freshness"]["headerImpactKnown"]
        ]),
        json!([["other.cpp", "other.cpp"], false])
    );
    // nothing to compare with
    old.as_object_mut().unwrap().remove("fileHashes");
    w.write("old", old.to_string());
    let r = migrate(
        &w,
        &["--repo", "repo", "--snapshot-id", "P4:1", "--dry-run"],
        1,
    );
    assert_eq!(r["freshness"], Value::Null);
}
