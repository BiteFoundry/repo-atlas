//! The impact pane against the golden comparisons (fixtures/<name>/golden/diffs.json, which
//! `repo-atlas diff --format json` prints plus the nextest line): for every compared pair, the
//! verdict, the affected commands in order, the selected tests with their reasons, the counts.

use atlas_model::Atlas;
use atlas_tui::{App, Focus, Middle, screen};
use serde_json::Value;
use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The inner lines of the one pane a narrow screen shows, gutter and borders cut.
fn pane_text(s: &str) -> Vec<String> {
    s.lines()
        .filter_map(|l| l.strip_prefix('│'))
        .map(|l| {
            let l = l.strip_suffix('│').unwrap_or(l).trim_end();
            l.chars().skip(1).collect()
        })
        .collect()
}

fn kind_label(k: &str) -> &'static str {
    match k {
        "dir" => "직접",
        "ind" => "간접",
        "data" => "데이터 결합",
        _ => "새 커맨드",
    }
}

fn check(fixture: &str) -> usize {
    let dir = root().join("fixtures").join(fixture);
    let text = std::fs::read_to_string(dir.join("atlas-data.json")).expect("data");
    let atlas = Atlas::from_json(&text).expect("atlas");
    let golden: Vec<Value> = serde_json::from_str(
        &std::fs::read_to_string(dir.join("golden/diffs.json")).expect("golden"),
    )
    .expect("json");
    let mut app = App::new(&atlas).expect("app");
    for g in &golden {
        let (b, h) = (g["base"].as_str().unwrap(), g["head"].as_str().unwrap());
        let (bi, hi) = (
            app.engine.index_of(b).unwrap(),
            app.engine.index_of(h).unwrap(),
        );
        app.set_range(true, bi, hi);
        app.middle = Middle::Impact;
        app.focus = Focus::Tree;
        let lines = pane_text(&screen(&mut app, 109, 3000));
        let flat = lines.iter().map(|l| l.trim()).collect::<Vec<_>>().join(" ");
        let at = |want: &str, from: usize| -> usize {
            lines[from..]
                .iter()
                .position(|l| l.starts_with(want))
                .map(|p| p + from)
                .unwrap_or_else(|| {
                    panic!(
                        "{fixture} {b}..{h}: no line {want:?} after {from}\n{}",
                        lines.join("\n")
                    )
                })
        };
        let verdict = match g["verdict"].as_str().unwrap() {
            "select" => "선택 실행",
            "widen" => "선택 범위 넓힘",
            _ => "전체 실행 필요",
        };
        let v = at("PR 단계 테스트 판정", 0);
        assert_eq!(lines[v + 1], verdict, "{fixture} {b}..{h}");
        let n = |k: &str| g["functions"][k].as_array().unwrap().len();
        let counts = format!(
            "바뀐 함수 {}개 (추가 {}, 수정 {}, 삭제 {})",
            n("added") + n("modified") + n("removed"),
            n("added"),
            n("modified"),
            n("removed")
        );
        assert!(flat.contains(&counts), "{fixture} {b}..{h}: {counts}");
        let impact = g["impact"].as_array().unwrap();
        let mut pos = at(&format!("영향받는 외부 커맨드 {}", impact.len()), 0);
        let snap = &app.view().snapshot;
        for x in impact {
            let c = snap
                .commands
                .iter()
                .find(|c| c.id == x["command"].as_str().unwrap())
                .unwrap();
            let row = format!(
                "{:>2}촌 {} {} [{}]",
                x["d"].as_u64().unwrap(),
                c.verb,
                c.label,
                kind_label(x["kind"].as_str().unwrap())
            );
            pos = at(&row, pos + 1);
        }
        let tests = g["tests"].as_array().unwrap();
        for t in tests {
            let r = &t["reason"];
            let fname = |k: &str| app.function(r[k].as_str().unwrap()).unwrap().name.clone();
            let reason = match r["kind"].as_str().unwrap() {
                "new" => "이 비교에서 추가된 테스트".to_string(),
                "call" => {
                    let d = r["d"].as_u64().unwrap();
                    let how = if d == 1 {
                        " (직접 호출)".to_string()
                    } else {
                        format!(" ({d}단계)")
                    };
                    format!("→ {}{how}", fname("fn"))
                }
                _ => {
                    let gid = r["group"].as_str().unwrap();
                    let label = &atlas
                        .couplings
                        .as_ref()
                        .unwrap()
                        .iter()
                        .find(|x| x.id == gid)
                        .unwrap()
                        .label;
                    format!("데이터 결합: {label} ({})", fname("fn"))
                }
            };
            pos = at(&format!("  {}  ", t["name"].as_str().unwrap()), pos + 1);
            assert!(
                lines[pos].ends_with(&reason),
                "{fixture} {b}..{h}: {:?} should end with {reason:?}",
                lines[pos]
            );
        }
        let skipped = g["skipped"].as_array().unwrap().len();
        if verdict != "전체 실행 필요" && skipped > 0 {
            assert!(
                flat.contains(&format!("이번에 건너뛰는 테스트 {skipped}개")),
                "{fixture} {b}..{h}"
            );
        }
    }
    golden.len()
}

#[test]
fn every_golden_comparison_reads_the_same() {
    assert_eq!(check("strata"), 15);
    assert_eq!(check("synth-small"), 36);
}
