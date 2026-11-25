//! Writes (or checks) fixtures/<name>/golden/*.json from this engine, the reference implementation.
//! usage: cargo run -p atlas-engine --example golden            write
//!        cargo run -p atlas-engine --example golden -- --check compare only (cargo test does this too)
//! Run it only after changing engine behavior on purpose, and review the golden diff before
//! committing. scripts/golden.mjs then checks the viewer's engine against the new files.
use atlas_engine::{Engine, golden};
use atlas_model::{Atlas, validate};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn queries(dir: &Path) -> Vec<String> {
    let p = dir.join("queries.json");
    let Ok(text) = std::fs::read_to_string(p) else {
        return Vec::new();
    };
    let v: serde_json::Value = serde_json::from_str(&text).expect("queries.json");
    v["queries"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|q| q.as_str().map(str::to_string))
        .collect()
}

fn main() -> ExitCode {
    let check = std::env::args().any(|a| a == "--check");
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(&root)
        .expect("fixtures/")
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.join("atlas-data.json").is_file())
        .collect();
    dirs.sort();
    let mut problems = 0;
    for dir in dirs {
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        let text = std::fs::read_to_string(dir.join("atlas-data.json")).expect("atlas-data.json");
        let value: serde_json::Value = serde_json::from_str(&text).expect("JSON");
        let report = validate(&value);
        if !report.ok() {
            eprintln!(
                "{name}: 데이터 오류 {}건 (repo-atlas validate로 확인)",
                report.errors.len()
            );
            problems += 1;
            continue;
        }
        let atlas = Atlas::from_value(value).expect("validated data reads");
        let engine = Engine::new(&atlas).expect("validated regexes compile");
        let files = [
            ("snapshots.json", golden::snapshots(&engine)),
            ("diffs.json", golden::diffs(&engine)),
            ("search.json", golden::search(&engine, &queries(&dir))),
        ];
        for (file, v) in files {
            let path = dir.join("golden").join(file);
            let text = golden::to_text(&v);
            if check {
                if std::fs::read_to_string(&path).ok().as_deref() != Some(text.as_str()) {
                    eprintln!("다름: {name}/golden/{file}");
                    problems += 1;
                }
            } else {
                std::fs::create_dir_all(path.parent().unwrap()).expect("golden/");
                std::fs::write(&path, text).expect("write golden");
            }
        }
        println!(
            "{name}: 스냅샷 {}, 비교 {}",
            engine.history().len(),
            engine.history().len() * (engine.history().len() - 1) / 2
        );
    }
    if problems > 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
