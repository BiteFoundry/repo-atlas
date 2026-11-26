//! The engine reproduces fixtures/strata/golden byte for byte.
use atlas_engine::{Engine, golden};
use atlas_model::Atlas;
use std::path::PathBuf;

fn fixture(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(rel)
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(fixture(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

/// Shows the first differing line instead of two 100 KB strings.
fn same_text(name: &str, got: &str, want: &str) {
    if got == want {
        return;
    }
    let line = got
        .lines()
        .zip(want.lines())
        .position(|(a, b)| a != b)
        .unwrap_or(got.lines().count().min(want.lines().count()));
    panic!(
        "{name} differs at line {}:\n  engine: {:?}\n  golden: {:?}",
        line + 1,
        got.lines().nth(line).unwrap_or("<end>"),
        want.lines().nth(line).unwrap_or("<end>")
    );
}

fn engine_for(atlas: &Atlas) -> Engine<'_> {
    Engine::new(atlas).expect("policy regexes compile")
}

/// Fixture directories that have golden files.
fn fixtures() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(fixture(""))
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.path().join("golden").is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert!(names.contains(&"strata".to_string()), "{names:?}");
    names
}

fn check(file: &str, make: impl Fn(&Engine<'_>, &str) -> serde_json::Value) {
    for name in fixtures() {
        let atlas = Atlas::from_json(&read(&format!("{name}/atlas-data.json"))).unwrap();
        let got = golden::to_text(&make(&engine_for(&atlas), &name));
        same_text(
            &format!("{name}/golden/{file}"),
            &got,
            &read(&format!("{name}/golden/{file}")),
        );
    }
}

#[test]
fn snapshots() {
    check("snapshots.json", |e, _| golden::snapshots(e));
}

#[test]
fn diffs() {
    check("diffs.json", |e, _| golden::diffs(e));
}

#[test]
fn search() {
    check("search.json", |e, name| {
        let p = fixture(&format!("{name}/queries.json"));
        let extra: Vec<String> = if p.exists() {
            let q: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap();
            q["queries"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect()
        } else {
            Vec::new()
        };
        golden::search(e, &extra)
    });
}

/// `Engine::verdicts` gives each commit the verdict of comparing it with the commit before it.
#[test]
fn verdicts_match_diffs() {
    for name in fixtures() {
        let atlas = Atlas::from_json(&read(&format!("{name}/atlas-data.json"))).expect("atlas");
        let e = engine_for(&atlas);
        let v = e.verdicts();
        assert_eq!(v.len(), e.history().len());
        assert_eq!(v[0], None);
        for (k, got) in v.iter().enumerate().skip(1) {
            assert_eq!(*got, Some(e.diff(k - 1, k).verdict), "{name}: commit {k}");
        }
    }
}

/// An index built a few functions at a time (as the viewer does while idle) answers like one
/// built at once.
#[test]
fn search_index_built_in_steps_answers_the_same() {
    for name in fixtures() {
        let atlas = Atlas::from_json(&read(&format!("{name}/atlas-data.json"))).expect("atlas");
        let e = engine_for(&atlas);
        let h = e.history();
        let (whole, steps) = (
            atlas_engine::View::new(h.snapshot(h.len() - 1)),
            atlas_engine::View::new(h.snapshot(h.len() - 1)),
        );
        let mut calls = 1;
        while !steps.prepare_search(5) {
            calls += 1;
        }
        assert!(calls > 2, "{name}: {calls}");
        let samples = atlas
            .ui
            .as_ref()
            .and_then(|u| u.samples.clone())
            .unwrap_or_default();
        for q in samples
            .iter()
            .map(String::as_str)
            .chain(["wal append", "Put 경로", "put"])
        {
            let ids = |v: &atlas_engine::View<'_>| {
                v.search(q)
                    .iter()
                    .map(|h| (h.function.id.clone(), h.score))
                    .collect::<Vec<_>>()
            };
            assert_eq!(ids(&steps), ids(&whole), "{name}: {q}");
        }
    }
}
