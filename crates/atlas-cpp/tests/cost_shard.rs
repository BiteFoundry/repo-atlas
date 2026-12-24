//! `--shard-by cost|block` with `--cost-profile`: shards cut by what the units cost, the same whatever
//! the sources hold by then, that fill the cache an unsharded build reads whole. Real libclang on
//! temporary sources.
use atlas_common::config::Config;
use atlas_cpp::{Built, Extra, Options, ShardBy, cache::Cache};
use atlas_model::schema::{BaseCommit, Repo};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::{env, fs};

const FILES: [&str; 6] = ["a.c", "b.c", "c.c", "d.c", "e.c", "f.c"];

/// A repository of six units, and what each is said to have cost: `a.c` as much as the others
/// together.
fn project(tag: &str) -> (PathBuf, PathBuf) {
    let root = env::temp_dir().join(format!("atlas-cost-shard-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let root = atlas_cpp::paths::simplify(fs::canonicalize(&root).unwrap());
    fs::write(root.join("api.h"), "int shared(int v);\n").unwrap();
    let mut entries = Vec::new();
    for name in FILES {
        let f = &name[..1];
        let source = format!("#include \"api.h\"\nint {f}(int v) {{ return shared(v); }}\n");
        fs::write(root.join(name), source).unwrap();
        let arguments = ["clang", "-std=c11", "-c", name];
        entries.push(json!({"directory": root, "file": name, "arguments": arguments}));
    }
    let db = json!(entries).to_string();
    fs::write(root.join("compile_commands.json"), db).unwrap();

    let costs = root.join("costs.json");
    let extra = Extra {
        cost_profile_out: Some(costs.clone()),
        ..Extra::default()
    };
    build(&root, &extra).unwrap();
    let mut profile = read(&costs);
    assert_eq!(profile["schema"], "repo-atlas-cost/1");
    let units = profile["units"].as_object_mut().unwrap();
    assert_eq!(units.len(), FILES.len());
    for cost in units.values_mut() {
        assert!(cost["heuristicCost"].as_u64().unwrap() > 20, "{cost}");
        cost["parseMs"] = if cost["rel"] == "a.c" { 500 } else { 100 }.into();
    }
    fs::write(&costs, profile.to_string()).unwrap();
    (root, costs)
}

fn read(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn build(root: &Path, extra: &Extra) -> anyhow::Result<Built> {
    atlas_cpp::build_with(
        &Options {
            dir: root.to_path_buf(),
            compile_commands: None,
            worker: None,
            jobs: 1,
            repo: Repo {
                name: "cost".into(),
                badge: None,
                example: None,
                version: None,
                lang: None,
                library: None,
            },
            commit: BaseCommit {
                sha: "WORKTREE".into(),
                title: None,
                pr: None,
                merged_at: None,
            },
            config: &Config::default(),
        },
        extra,
    )
}

/// The files each of `n` shards parses, every one with its own cost profile written.
fn shards(root: &Path, costs: Vec<PathBuf>, shard_by: ShardBy, n: usize) -> Vec<Vec<String>> {
    let cache = Cache::open(&root.join("cache")).unwrap();
    let out = root.join("shard-costs.json");
    (0..n)
        .map(|k| {
            let extra = Extra {
                cache: Some(&cache),
                shard: Some((k, n)),
                shard_by,
                cost_profiles: costs.clone(),
                cost_profile_out: Some(out.clone()),
                ..Extra::default()
            };
            let report = build(root, &extra).unwrap().report;
            assert_eq!(report.units_with_errors, 0, "{:?}", report.errors);
            let profile = read(&out);
            let units = profile["units"].as_object().unwrap();
            assert_eq!(units.len(), report.translation_units);
            (units.values())
                .map(|c| c["rel"].as_str().unwrap().to_owned())
                .collect()
        })
        .collect()
}

#[test]
fn shards_are_cut_by_cost_and_fill_the_cache_of_an_identical_build() {
    let (root, costs) = project("equal");
    let baseline = build(&root, &Extra::default()).unwrap().atlas;
    let baseline = serde_json::to_string(&baseline).unwrap();
    let whole: &[&str] = &["b.c", "c.c", "d.c", "e.c", "f.c"];
    for by in [ShardBy::Cost, ShardBy::Block] {
        assert_eq!(shards(&root, vec![costs.clone()], by, 2), [&["a.c"], whole]);
        let cache = Cache::open(&root.join("cache")).unwrap();
        let extra = Extra {
            cache: Some(&cache),
            ..Extra::default()
        };
        let warm = build(&root, &extra).unwrap();
        let stats = warm.report.cache.unwrap();
        assert_eq!((stats.hits, stats.parsed), (FILES.len(), 0));
        assert!(serde_json::to_string(&warm.atlas).unwrap() == baseline);
        fs::remove_dir_all(root.join("cache")).unwrap();
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn the_cut_is_the_same_after_the_sources_change() {
    let (root, costs) = project("still");
    for (by, profiles) in [
        (ShardBy::Cost, vec![costs.clone()]),
        (ShardBy::Block, vec![]),
    ] {
        let before = shards(&root, profiles.clone(), by, 3);
        // what the source weighs now is not what decides, nor what is in the cache
        let mut source = fs::read_to_string(root.join("f.c")).unwrap();
        source.push_str(&"/* padding */\n".repeat(5000));
        fs::write(root.join("f.c"), source).unwrap();
        assert_eq!(shards(&root, profiles, by, 3), before, "{by:?}");
        let mut all = before.concat();
        all.sort();
        assert_eq!(all, FILES);
    }
    // more shards than units
    let many = shards(&root, vec![costs], ShardBy::Block, 8);
    assert!(many[..6].iter().all(|s| s.len() == 1) && many[6..].iter().all(Vec::is_empty));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_file_that_is_no_cost_profile_is_refused() {
    let (root, costs) = project("schema");
    let mut profile = read(&costs);
    profile["schema"] = "repo-atlas-cost/2".into();
    fs::write(&costs, profile.to_string()).unwrap();
    let extra = Extra {
        cost_profiles: vec![costs],
        ..Extra::default()
    };
    let e = build(&root, &extra).err().expect("refused").to_string();
    assert!(e.contains("repo-atlas-cost/2"), "{e}");
    fs::remove_dir_all(root).unwrap();
}
