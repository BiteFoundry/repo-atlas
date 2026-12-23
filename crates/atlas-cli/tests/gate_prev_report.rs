//! `gate --prev-report`: only the units that got worse count.
#[path = "support/workspace.rs"]
mod workspace;
use serde_json::{Value, json};
use workspace::Workspace;

const DATA: &str = include_str!("../../../fixtures/strata/atlas-data.json");

fn report(units: &[(String, &str)]) -> String {
    let coverage: Vec<Value> = (units.iter())
        .map(|(unit, status)| json!({"unit": unit, "includes": [], "status": status}))
        .collect();
    let failed: Vec<String> = (units.iter())
        .filter(|(_, status)| *status == "failed")
        .map(|(unit, _)| format!("{unit}: no such file: x"))
        .collect();
    json!({"translationUnits": units.len(), "unitCoverage": coverage, "failedUnits": failed})
        .to_string()
}

fn gate(w: &Workspace, extra: &[&str], code: i32) -> String {
    let args = ["gate", "atlas", "--report", "cur", "--prev-report", "prev"];
    w.cli(&[&args[..], extra].concat(), code)
}

const NONE_NEW: [&str; 4] = ["--max-new-unit-errors", "0", "--max-new-failed-units", "0"];

#[test]
fn new_units_fail_and_all_are_named() {
    let w = Workspace::new("gate-new");
    w.write("atlas", DATA);
    let units = |status: &dyn Fn(usize) -> &'static str| -> Vec<_> {
        (0..200)
            .map(|i| (format!("u{i:03}.cc"), status(i)))
            .collect()
    };
    let old = units(&|i| if i < 147 { "error" } else { "ok" });
    w.write("prev", report(&old));
    w.write("cur", report(&old));
    gate(&w, &NONE_NEW, 0);
    // 10 units fixed, 12 new ones
    let new = units(&|i| {
        if (10..159).contains(&i) {
            "error"
        } else {
            "ok"
        }
    });
    w.write("cur", report(&new));
    let out = gate(&w, &NONE_NEW, 1);
    assert!(out.contains("147 -> 149"), "{out}");
    for i in 147..159 {
        assert!(out.contains(&format!("u{i:03}.cc")), "u{i:03}.cc: {out}");
    }
    assert!(!out.contains("u146.cc"), "{out}");
    gate(&w, &["--max-new-unit-errors", "12"], 0);
    gate(&w, &["--max-new-unit-errors", "11"], 1);
    w.write(
        "cur",
        report(&units(&|i| if i == 3 { "failed" } else { "ok" })),
    );
    gate(&w, &["--max-new-unit-errors", "0"], 0);
    let json = gate(&w, &["--max-new-failed-units", "0", "--format", "json"], 1);
    let json: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(json["checks"][0]["name"], "max-new-failed-units");
    assert_eq!(json["checks"][0]["detail"], "0 -> 1, 신규: u003.cc");
    let functions = w.json("atlas")["base"]["functions"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(json["summary"]["functions"], functions);
}

#[test]
fn reports_without_coverage_are_incomplete_input() {
    let w = Workspace::new("gate-incomplete");
    w.write("atlas", DATA);
    let full = report(&[("a.cc".into(), "ok")]);
    let bare = json!({"translationUnits": 1, "failedUnits": ["a.cc: x"]}).to_string();
    let empty = json!({"translationUnits": 0, "failedUnits": []}).to_string();
    for (prev, cur, code) in [
        (&bare, &full, 2),
        (&full, &bare, 2),
        (&empty, &full, 0),
        (&empty, &empty, 0),
    ] {
        w.write("prev", prev);
        w.write("cur", cur);
        let out = gate(&w, &["--max-new-unit-errors", "0"], code);
        assert_eq!(out.contains("unitCoverage"), code == 2, "{out}");
    }
    // failures are in `failedUnits` too
    w.write("prev", &full);
    w.write("cur", &bare);
    gate(&w, &["--max-new-failed-units", "0"], 1);
    let alone = [
        "gate",
        "atlas",
        "--report",
        "cur",
        "--max-new-failed-units",
        "0",
    ];
    assert!(w.cli(&alone, 2).contains("--prev-report"));
}
