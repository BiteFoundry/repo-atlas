//! Shards of real units written, read back and merged (`SG01`), against one gather of them all.
use atlas_cpp::cache::Cache;
use atlas_cpp::cache::shard_probe::{Gathered, Project};
use atlas_cpp::parse::{Scope, Unit};
use std::fs;
use std::path::{Path, PathBuf};

/// Six units: the first two include `a.h`, the next two `b.h`, the last two both.
fn fixture(name: &str) -> (Scope, Vec<Unit>) {
    let dir = std::env::temp_dir().join(format!("atlas-shard-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let root = atlas_cpp::paths::canonical(&dir);
    fs::write(
        root.join("a.h"),
        "#pragma once\ninline int a() { return 1; }\n",
    )
    .unwrap();
    fs::write(
        root.join("b.h"),
        "#pragma once\ninline int b() { return 2; }\n",
    )
    .unwrap();
    let units = (0..6).map(|i| {
        let include = ["#include \"a.h\"\n", "#include \"b.h\"\n"];
        let (text, call) = match i / 2 {
            0 => (include[0].to_string(), "a()"),
            1 => (include[1].to_string(), "b()"),
            _ => (include.concat(), "a() + b()"),
        };
        let file = root.join(format!("u{i}.cc"));
        fs::write(&file, format!("{text}int u{i}() {{ return {call}; }}\n")).unwrap();
        Unit {
            file,
            dir: root.clone(),
            args: vec!["clang++".into()],
            outputs: Vec::new(),
        }
    });
    let units = units.collect();
    let scope = Scope {
        root,
        no_ir: true,
        ..Scope::default()
    };
    (scope, units)
}

fn project<'a>(cache: &'a Cache, scope: &'a Scope, units: &'a [Unit]) -> Project<'a> {
    Project {
        cache,
        scope,
        units,
        worker: None,
        jobs: 1,
        coverage: true,
        diagnostics: true,
    }
}

/// The shards `ranges` of `p` in `dir`.
fn write(p: &Project, dir: &Path, ranges: &[(usize, usize)]) -> Vec<PathBuf> {
    let path = |r: &(usize, usize)| dir.join(format!("{}-{}.sg01", r.0, r.1));
    for r in ranges {
        p.write(*r, &path(r)).unwrap();
    }
    ranges.iter().map(path).collect()
}

fn merge(p: &Project, shards: &[PathBuf]) -> anyhow::Result<Gathered> {
    p.merge(&shards.iter().map(PathBuf::as_path).collect::<Vec<_>>())
}

/// Asserts that merging `shards` gathers only the units `again` and gives what one gather gives.
#[track_caller]
fn same_as_one(p: &Project, shards: &[PathBuf], again: &[(usize, usize)]) {
    let got = merge(p, shards).unwrap();
    assert_eq!(got.regathered, again);
    let mut one = merge(p, &[]).unwrap();
    assert_eq!(one.regathered, [(0, p.units.len())]);
    one.regathered = got.regathered.clone();
    assert_eq!(got, one);
    assert_eq!(
        got.coverage.len(),
        if p.coverage { p.units.len() } else { 0 }
    );
}

#[test]
fn shards_merge_to_one_gather_and_a_stale_or_missing_one_is_gathered_again() {
    let (scope, units) = fixture("merge");
    let root = scope.root.clone();
    let cache = Cache::open(&root.join("cache")).unwrap();
    let p = project(&cache, &scope, &units);
    let shards = write(&p, &root, &[(0, 2), (2, 4), (4, 6), (6, 6)]);
    same_as_one(&p, &shards, &[]);
    // in any order, with one missing in the middle, and at both ends
    let [first, second, third, _] = [0, 1, 2, 3].map(|i| shards[i].clone());
    same_as_one(&p, &[third.clone(), first.clone()], &[(2, 4)]);
    same_as_one(&p, std::slice::from_ref(&second), &[(0, 2), (4, 6)]);
    // a header of the last two shards changes: they are gathered at once
    fs::write(
        root.join("b.h"),
        "#pragma once\ninline int b() { return 3; }\nint more();\n",
    )
    .unwrap();
    same_as_one(&p, &shards, &[(2, 6)]);
    let overlapping = write(&p, &root, &[(1, 3)]);
    let err = merge(&p, &[first, overlapping[0].clone()]).unwrap_err();
    assert!(format!("{err:#}").contains("겹침"), "{err:#}");
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_shard_without_what_the_merge_asks_for_is_gathered_again() {
    let (scope, mut units) = fixture("asks");
    let root = scope.root.clone();
    // an error diagnostic, whose unit the cache keeps, and a missing include, which it does not
    fs::write(&units[1].file, "int u1() { return nothing; }\n").unwrap();
    fs::write(
        &units[5].file,
        "#include \"none.h\"\nint u5() { return 0; }\n",
    )
    .unwrap();
    let cache = Cache::open(&root.join("cache")).unwrap();
    let bare = Project {
        coverage: false,
        diagnostics: false,
        ..project(&cache, &scope, &units)
    };
    let shards = write(&bare, &root, &[(0, 3), (3, 6)]);
    same_as_one(&bare, &shards, &[(3, 6)]);
    let p = project(&cache, &scope, &units);
    same_as_one(&p, &shards, &[(0, 6)]);
    // a shard with both serves a merge that asks for neither
    let shards = write(&p, &root, &[(0, 3), (3, 6)]);
    same_as_one(&p, &shards, &[(3, 6)]);
    let one = merge(&p, &shards).unwrap();
    assert!(one.diagnostics.contains("nothing") && one.diagnostics.contains("none.h"));
    same_as_one(&bare, &shards, &[(3, 6)]);
    // a shard of other units is another build's
    units.pop();
    let fewer = project(&cache, &scope, &units);
    assert!(merge(&fewer, &shards).is_err());
    fs::remove_dir_all(&root).unwrap();
}
