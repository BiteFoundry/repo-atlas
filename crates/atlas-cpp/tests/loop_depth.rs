//! Step 3A: the loops around a C++ call reach `CallSite.loop_depth`, the parse cache keeps them,
//! and `nested_loop` finds the call. Real libclang on a temporary source file.
use atlas_common::config::Config;
use atlas_cpp::{Built, Extra, Options, build_with, cache::Cache};
use atlas_engine::{Engine, SmellKind, SmellOptions, compute_static_metrics, smells};
use atlas_model::schema::{BaseCommit, Repo};
use pretty_assertions::assert_eq;
use serde_json::json;
use std::path::Path;

const LOOPS_CPP: &str = r#"int scan(int n) {
    int s = 0;
    for (int i = 0; i < n; ++i) s += i;
    return s;
}
void once() {}
void driver(int n) {
    scan(n);
    for (int i = 0; i < n; ++i) {
        once();
        while (n > i) {
            scan(i);
            do { scan(n); } while (false);
        }
    }
    int xs[3] = {1, 2, 3};
    for (int x : xs) scan(x);
}
"#;

fn build(dir: &Path, cache: &Cache) -> Built {
    let built = build_with(
        &Options {
            dir: dir.into(),
            compile_commands: Some(dir.join("compile_commands.json")),
            jobs: 1,
            worker: None,
            repo: Repo {
                name: "loops".into(),
                badge: None,
                example: None,
                version: None,
                lang: None,
                library: None,
            },
            commit: BaseCommit {
                sha: "0000000".into(),
                title: None,
                pr: None,
                merged_at: None,
            },
            config: &Config::default(),
        },
        &Extra {
            cache: Some(cache),
            ..Extra::default()
        },
    )
    .unwrap();
    assert_eq!(
        built.report.units_with_errors, 0,
        "{:?}",
        built.report.errors
    );
    built
}

/// `(line, loop depth)` of each site of the edge `from` -> `to`.
fn sites(built: &Built, from: &str, to: &str) -> Vec<(u32, Option<u32>)> {
    let edge = (built.atlas.base.edges.iter())
        .find(|e| e.from.ends_with(from) && e.to.ends_with(to))
        .unwrap_or_else(|| panic!("no edge {from} -> {to}"));
    (edge.sites.iter().flatten())
        .map(|s| (s.line, s.loop_depth))
        .collect()
}

#[test]
fn calls_carry_their_loop_depth_through_the_cache_to_nested_loop() {
    atlas_cpp::libclang_available().expect("libclang");
    let dir = std::env::temp_dir().join(format!("atlas-loop-depth-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("loops.cpp");
    std::fs::write(&file, LOOPS_CPP).unwrap();
    let entries = json!([{"directory": dir, "file": file,
        "arguments": ["clang++", "-std=c++17", "-c", file]}]);
    std::fs::write(dir.join("compile_commands.json"), entries.to_string()).unwrap();

    let cache = Cache::open(&dir.join("cache")).unwrap();
    let cold = build(&dir, &cache);
    let warm = build(&dir, &cache);
    let (c, w) = (
        cold.report.cache.as_ref().unwrap(),
        warm.report.cache.as_ref().unwrap(),
    );
    assert_eq!((c.hits, c.parsed), (0, 1));
    assert_eq!((w.hits, w.parsed), (1, 0));
    for built in [&cold, &warm] {
        assert_eq!(
            sites(built, "driver", "scan"),
            [(8, None), (12, Some(2)), (13, Some(3)), (17, Some(1))]
        );
        assert_eq!(sites(built, "driver", "once"), [(10, Some(1))]);

        let engine = Engine::new(&built.atlas).expect("engine");
        let view = engine.view(0);
        let opts = SmellOptions {
            kind: Some(SmellKind::NestedLoop),
            ..SmellOptions::default()
        };
        let metrics = compute_static_metrics(&built.atlas, &view);
        let items = smells(&built.atlas, &view, &metrics, None, &opts).items;
        assert_eq!(items.len(), 1, "{items:?}");
        assert!(items[0].target.ends_with("driver"), "{:?}", items[0]);
        let m = &items[0].metrics;
        assert!(m["callee"].as_str().unwrap().ends_with("scan"), "{m}");
        assert_eq!(
            (&m["callerLoopDepth"], &m["calleeLoopDepth"], &m["callLine"]),
            (&json!(3), &json!(1), &json!(13))
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
