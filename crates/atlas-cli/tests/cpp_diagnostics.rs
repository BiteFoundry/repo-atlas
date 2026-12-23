//! `--diagnostics-out`: every error of every unit, in the units' order, however the units were
//! parsed; and what the build report leaves out of `unitCoverage`.
#[path = "support/workspace.rs"]
mod workspace;
use serde_json::{Value, json};
use std::fs;
use workspace::Workspace;

/// From this many units on, a build with several jobs gathers them in runs beside each other.
const UNITS: usize = 34;

/// Units with 6 errors each, but for the last: its file is gone.
fn broken(name: &str) -> Workspace {
    let w = Workspace::new(name);
    let mut units = Vec::new();
    for i in 0..UNITS {
        let file = format!("u{i:02}.cpp");
        if i + 1 < UNITS {
            let errors: String = (0..6).map(|e| format!("int e{e} = gone{e};\n")).collect();
            let text = format!("#include <stddef.h>\n#include \"own.h\"\n{errors}");
            w.write(&format!("repo/{file}"), text);
        }
        let args = ["clang++", "-c", &file];
        units.push(json!({"directory": w.0.join("repo"), "file": file, "arguments": args}));
    }
    w.write("repo/own.h", "int own();\n");
    w.write("repo/main.cpp", "int main() { return 0; }\n");
    units.push(json!({"directory": w.0.join("repo"), "file": "main.cpp",
        "arguments": ["clang++", "-c", "main.cpp"]}));
    w.write("repo/compile_commands.json", json!(units).to_string());
    w
}

fn build(w: &Workspace, out: &str, extra: &[&str]) -> Vec<Value> {
    let args = [
        "build",
        "repo",
        "--no-git",
        "--no-cmake",
        "--no-ir",
        "--out",
        "atlas",
        "--report",
        "report",
        "--overwrite",
        "--diagnostics-out",
        out,
    ];
    w.cli(&[&args[..], extra].concat(), 0);
    let text = fs::read_to_string(w.0.join(out)).unwrap();
    text.lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn every_error_is_listed_in_unit_order_however_it_was_parsed() {
    let w = broken("diag-order");
    let serial = build(&w, "serial", &["--jobs", "1", "--no-cache"]);
    assert_eq!(serial.len(), (UNITS - 1) * 6 + 1);
    assert_eq!(
        serial[1],
        json!({"unit": "u00.cpp", "file": "u00.cpp", "line": 4, "column": 10, "severity": "error",
            "category": "undeclared", "message": "use of undeclared identifier 'gone1'"})
    );
    let last = serial.last().unwrap();
    let place = json!([last["unit"], last["file"], last["line"], last["column"]]);
    assert_eq!(place, json!(["u33.cpp", "u33.cpp", 0, 0]));
    assert_eq!(
        json!([last["severity"], last["category"]]),
        json!(["failed", "parse_failed"])
    );

    let report = w.json("report");
    let errors = report["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 20);
    assert_eq!(
        errors[0],
        "u00.cpp: u00.cpp:3: use of undeclared identifier 'gone0'"
    );
    // the first five of each unit, as before
    assert_eq!(
        errors[5],
        "u01.cpp: u01.cpp:3: use of undeclared identifier 'gone0'"
    );
    // compact, and without the compiler's headers
    assert_eq!(
        fs::read_to_string(w.0.join("report"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    let unit = |u: &&Value| u["unit"] == "u00.cpp";
    let units = report["unitCoverage"].as_array().unwrap();
    assert_eq!(
        units.iter().find(unit).unwrap()["includes"],
        json!(["own.h"])
    );

    let cached = ["--jobs", "4", "--cache-dir", "cache"];
    assert_eq!(build(&w, "cold", &cached), serial);
    assert_eq!(build(&w, "warm", &cached), serial);
    for (cache, k) in [
        ("cache", "0/2"),
        ("cache", "1/2"),
        ("new", "0/2"),
        ("new", "1/2"),
    ] {
        let shard = build(
            &w,
            "shard",
            &["--jobs", "4", "--cache-dir", cache, "--shard", k],
        );
        // `main.cpp` is unit 0
        let odd = |r: &&Value| r["unit"].as_str().unwrap()[1..3].parse::<usize>().unwrap() % 2 == 1;
        let want: Vec<Value> = (serial.iter())
            .filter(|r| odd(r) == (k == "0/2"))
            .cloned()
            .collect();
        assert_eq!(shard, want, "{cache} {k}");
    }
}

#[test]
fn diagnostics_are_refused_where_they_would_be_ignored_and_guarded_like_other_outputs() {
    let w = broken("diag-guard");
    w.write("old", "previous");
    let build = |extra: &[&str]| {
        let args = [
            "build",
            "repo",
            "--no-git",
            "--no-cmake",
            "--no-ir",
            "--no-cache",
        ];
        w.cli(&[&args[..], &["--diagnostics-out"], extra].concat(), 2)
    };
    for mode in [
        &["old", "--overwrite", "--pch-warm"][..],
        &["old", "--overwrite", "--last", "1"],
        &["old", "--overwrite", "--commits", "a..b"],
        &["old", "--overwrite", "--append", "atlas"],
        &["old", "--overwrite", "--lang", "rust"],
        &["old", "--overwrite", "--lang", "python"],
    ] {
        assert!(build(mode).contains("--diagnostics-out"), "{mode:?}");
    }
    let data = [
        "build",
        "--data",
        "a",
        "--statechart",
        "s",
        "--diagnostics-out",
        "old",
    ];
    assert!(w.cli(&data, 2).contains("--diagnostics-out"));

    assert!(build(&["old", "--out", "atlas"]).contains("--overwrite"));
    let same = build(&["old", "--out", "./old", "--overwrite"]);
    assert!(same.contains("--out") && same.contains("--diagnostics-out"));
    let same = build(&["old", "--out", "atlas", "--report", "./old", "--overwrite"]);
    assert!(same.contains("--report") && same.contains("--diagnostics-out"));
    let input = build(&[
        "repo/compile_commands.json",
        "--out",
        "atlas",
        "--overwrite",
    ]);
    assert!(input.contains("입력"), "{input}");

    // the build fails after the units were parsed: what was there stays
    w.write("repo/main.cpp", "int no_command() { return 0; }\n");
    let args = [
        "build",
        "repo",
        "--no-git",
        "--no-cmake",
        "--no-ir",
        "--no-cache",
        "--out",
        "atlas",
        "--overwrite",
        "--diagnostics-out",
        "old",
    ];
    w.cli(&args, 1);
    assert_eq!(fs::read(w.0.join("old")).unwrap(), b"previous");
    assert!(!w.0.join("atlas").exists());
}
