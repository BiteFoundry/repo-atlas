#[path = "support/workspace.rs"]
mod workspace;
use serde_json::{Value, json};
use std::fs;
use workspace::Workspace;

const COMMON: &[&str] = &[
    "--no-git",
    "--no-cmake",
    "--no-ir",
    "--jobs",
    "1",
    "--cache-dir",
    "cache",
];

impl Workspace {
    fn cpp(name: &str) -> Self {
        let w = Self::new(name);
        w.write("repo/main.cpp", "int main() { return 0; }\n");
        w.write("repo/other.cpp", "int other() { return 1; }\n");
        w.cdb(&["main.cpp", "other.cpp"]);
        w
    }

    fn cdb(&self, entries: &[&str]) {
        let root = self.0.join("repo");
        let units: Vec<_> = entries
            .iter()
            .map(|entry| {
                let mut parts = entry.split_whitespace();
                let file = parts.next().unwrap();
                let mut args = vec!["clang++", "-c", file];
                args.extend(parts);
                json!({"directory":root, "file":file, "arguments":args})
            })
            .collect();
        self.write("repo/compile_commands.json", json!(units).to_string());
    }

    fn build(&self, extra: &[&str]) -> Value {
        let args = [
            &["build", "repo", "--out", "base", "--report", "full"][..],
            COMMON,
            extra,
        ]
        .concat();
        self.cli(&args, 0);
        self.json("base")
    }

    fn update(&self, extra: &[&str], code: i32) -> String {
        let args = [
            &[
                "update",
                "base",
                "repo",
                "--out",
                "delta",
                "--report-out",
                "report",
                "--overwrite",
            ][..],
            COMMON,
            extra,
        ]
        .concat();
        self.cli(&args, code)
    }

    fn reject(&self, extra: &[&str], reason: &str) {
        self.write("delta", "previous");
        self.write("report", "baseline");
        let err = self.update(extra, 2);
        assert!(err.contains(reason), "{err}");
        assert_eq!(fs::read(self.0.join("delta")).unwrap(), b"previous");
        assert_eq!(fs::read(self.0.join("report")).unwrap(), b"baseline");
    }
}

#[test] // T-A04-1, T-A04-2
fn unchanged_then_one_file_edit_without_flags() {
    let w = Workspace::cpp("units-edit");
    let base = w.build(&[]);
    assert_eq!(
        base["compileConfig"],
        json!({"units":["main.cpp","other.cpp"]})
    );
    w.update(&[], 0);
    let delta = w.json("delta");
    assert!(delta.get("functions").is_none() && delta.get("removed").is_none());
    w.write("repo/other.cpp", "int other() { return 42; }\n");
    w.update(&[], 0);
    let delta = w.json("delta");
    assert_eq!(delta["functions"].as_array().unwrap().len(), 1);
    assert_eq!(delta["functions"][0]["file"], "other.cpp");
    assert_eq!(w.json("report")["translationUnits"], 2);
    // A changed-files failure after indexing must discard the report, too.
    w.write("list", "not JSON");
    w.reject(&["--changed-files-json", "list"], "list");
}

#[test] // T-A04-3
fn omitted_unit_must_actually_be_deleted() {
    let w = Workspace::cpp("units-deleted");
    let base = w.build(&[]);
    let other = base["base"]["functions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["file"] == "other.cpp")
        .unwrap();
    w.cdb(&["main.cpp"]);
    w.reject(&[], "other.cpp");
    fs::remove_file(w.0.join("repo/other.cpp")).unwrap();
    w.write("overlay/other.cpp", "int other() { return 2; }\n");
    w.reject(&["--overlay", "overlay"], "other.cpp");
    w.update(&[], 0);
    assert_eq!(w.json("delta")["removed"], json!([other["id"]]));
}

#[test] // T-A04-4
fn header_edit_then_remove_include_without_deleting_header() {
    let w = Workspace::cpp("units-header");
    w.write("repo/util.h", "inline int answer() { return 1; }\n");
    w.write(
        "repo/main.cpp",
        "#include \"util.h\"\nint main() { return answer(); }\n",
    );
    let base = w.build(&[]);
    assert_eq!(
        base["compileConfig"]["units"],
        json!(["main.cpp", "other.cpp"])
    );
    w.write("repo/util.h", "inline int answer() { return 42; }\n");
    w.update(&[], 0);
    assert_eq!(w.json("delta")["functions"][0]["file"], "util.h");
    w.write("repo/main.cpp", "int main() { return 0; }\n");
    w.update(&[], 0);
    assert_eq!(w.json("delta")["removed"].as_array().unwrap().len(), 1);
    assert!(w.0.join("repo/util.h").is_file());
}

#[test] // T-A04-5
fn zero_function_and_multiple_configuration_units_count() {
    let w = Workspace::cpp("units-multi");
    w.write("repo/empty.cpp", "struct Item {};\n");
    w.cdb(&["other.cpp -DB", "empty.cpp", "main.cpp", "other.cpp -DA"]);
    let base = w.build(&[]);
    assert_eq!(
        base["compileConfig"]["units"],
        json!(["empty.cpp", "main.cpp", "other.cpp", "other.cpp"])
    );
    w.cdb(&["main.cpp", "other.cpp -DA", "other.cpp -DB"]);
    w.reject(&[], "empty.cpp");
    w.cdb(&["empty.cpp", "main.cpp", "other.cpp -DA"]);
    w.reject(&[], "2 -> 1");
    w.cdb(&["empty.cpp", "main.cpp", "other.cpp -DA", "other.cpp -DC"]);
    w.update(&[], 0);
}

#[test] // T-A04-5
fn external_units_use_cli_and_config_labels() {
    let w = Workspace::cpp("units-external");
    w.write("lib/api.cpp", "int api() { return 1; }\n");
    w.cdb(&["main.cpp", "../lib/api.cpp"]);
    let root = format!("sdk={}", w.0.join("lib").display());
    let base = w.build(&["--include-root", &root]);
    assert_eq!(
        base["compileConfig"]["units"],
        json!(["@sdk/api.cpp", "main.cpp"])
    );
    w.reject(&[], "@sdk");
    w.update(&["--include-root", &root], 0);
    w.write(
        "repo/atlas.toml",
        format!("[cpp]\ninclude_roots = ['{root}']\nsymlinks = 'keep'\n"),
    );
    w.cdb(&["main.cpp"]);
    w.reject(&[], "api.cpp");
    fs::remove_file(w.0.join("lib/api.cpp")).unwrap();
    w.write("overlay/@sdk/api.cpp", "int api() { return 2; }\n");
    w.reject(&["--overlay", "overlay"], "api.cpp");
    w.update(&[], 0);
}

#[test] // T-A04-5
fn legacy_requires_full_report_and_rejects_real_shard() {
    let w = Workspace::cpp("units-legacy");
    let mut base = w.build(&[]);
    base.as_object_mut().unwrap().remove("compileConfig");
    w.write("base", base.to_string());
    w.reject(&[], "--base-report");
    w.update(&["--base-report", "full"], 0);
    w.cli(
        &[
            &[
                "build", "repo", "--shard", "0/2", "--report", "shard", "--out", "base",
            ][..],
            COMMON,
        ]
        .concat(),
        0,
    );
    assert_eq!(w.json("shard")["unitCoverage"].as_array().unwrap().len(), 1);
    w.reject(&["--base-report", "shard"], "--base-report");
    w.cli(
        &[
            &[
                "build",
                "repo",
                "--pch-warm",
                "--report",
                "warm",
                "--out",
                "base",
            ][..],
            COMMON,
        ]
        .concat(),
        0,
    );
    w.reject(&["--base-report", "warm"], "--base-report");
    for (key, value) in [
        ("lang", json!("rust")),
        ("targetsFrom", json!("")),
        ("translationUnits", json!(1)),
        ("unitCoverage", json!([{"unit":"main.cpp"},{"unit":""}])),
        ("functions", json!(0)),
    ] {
        let mut bad = w.json("full");
        bad[key] = value;
        w.write("bad", bad.to_string());
        w.reject(&["--base-report", "bad"], "--base-report");
    }
    w.cdb(&["main.cpp"]);
    w.reject(&["--base-report", "full"], "other.cpp");
}

#[test] // T-A04-6
fn failed_unit_is_distinct_from_a_diagnostic() {
    let w = Workspace::cpp("units-failed");
    w.build(&[]);
    w.write(
        "repo/other.cpp",
        "#error deliberate\nint other() { return 1; }\n",
    );
    w.update(&[], 0);
    assert!(
        w.json("report")["unitCoverage"]
            .as_array()
            .unwrap()
            .iter()
            .any(|u| u["status"] == "error")
    );
    fs::remove_file(w.0.join("repo/other.cpp")).unwrap();
    w.reject(&[], "failed");
    let err = w.cli(
        &[
            "update",
            "base",
            "repo",
            "--no-ir",
            "--no-git",
            "--no-cmake",
            "--out",
            "no-report",
            "--cache-dir",
            "cache",
        ],
        2,
    );
    assert!(err.contains("failed"), "{err}");
    assert!(!w.0.join("no-report").exists());
}

#[test]
fn a_base_report_allows_the_units_that_failed_before() {
    let w = Workspace::cpp("units-known-failures");
    w.write("repo/more.cpp", "int more() { return 2; }\n");
    w.cdb(&["main.cpp", "other.cpp", "more.cpp"]);
    fs::remove_file(w.0.join("repo/other.cpp")).unwrap();
    w.build(&[]);
    w.reject(&[], "other.cpp");
    w.write("repo/main.cpp", "int main() { return 3; }\n");
    w.update(&["--base-report", "full"], 0);
    assert_eq!(w.json("delta")["functions"][0]["file"], "main.cpp");
    // the coverage alone, without a report written
    let full = w.json("full");
    let light = json!({"unitCoverage": full["unitCoverage"], "failedUnits": full["failedUnits"]});
    w.write("light", light.to_string());
    let args = [
        &[
            "update",
            "base",
            "repo",
            "--out",
            "alone",
            "--base-report",
            "light",
        ][..],
        COMMON,
    ]
    .concat();
    w.cli(&args, 0);
    // a new failure, and a unit the compile commands lost, still stop it
    fs::rename(w.0.join("repo/more.cpp"), w.0.join("more.cpp")).unwrap();
    w.reject(&["--base-report", "light"], "more.cpp 파싱 실패");
    fs::rename(w.0.join("more.cpp"), w.0.join("repo/more.cpp")).unwrap();
    w.cdb(&["main.cpp", "other.cpp"]);
    w.reject(&["--base-report", "light"], "more.cpp");
}

#[test]
fn update_lists_diagnostics() {
    let w = Workspace::cpp("units-diagnostics");
    w.build(&[]);
    w.write("repo/other.cpp", "int other() { return gone; }\n");
    w.update(&["--diagnostics-out", "diag"], 0);
    let d = w.json("diag");
    assert_eq!(
        json!([d["unit"], d["file"], d["line"], d["category"]]),
        json!(["other.cpp", "other.cpp", 1, "undeclared"])
    );
    w.write("diag", "previous");
    fs::remove_file(w.0.join("repo/other.cpp")).unwrap();
    w.reject(&["--diagnostics-out", "diag"], "other.cpp");
    assert_eq!(fs::read(w.0.join("diag")).unwrap(), b"previous");
}
