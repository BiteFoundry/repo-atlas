//! The parse cache's names, metadata and `prune_cache`: a build of another executable takes every
//! entry, opening writes nothing, and only a cache's own files are written over or removed.
use atlas_common::config::Config;
use atlas_cpp::cache_ops::{
    CacheInspectReport, CacheVerifyReport, cache_stats, inspect_cache, verify_cache,
};
use atlas_cpp::{Built, Extra, Options, PruneOptions, PruneReport, cache::Cache, prune_cache};
use atlas_model::schema::{BaseCommit, Repo};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::{env, fs};

const SCHEMA: &str = "repo-atlas-cpp-cache-meta/1";
const OBSOLETE: &str = "aaaaaaaaaaaaaaaa";
const OTHER: &str = "bbbbbbbbbbbbbbbb";

fn temp(tag: &str) -> PathBuf {
    let root = env::temp_dir().join(format!("atlas-prune-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    atlas_cpp::paths::simplify(fs::canonicalize(&root).unwrap())
}

/// A repository of two C files.
fn project(tag: &str) -> PathBuf {
    let root = temp(tag);
    let entries = ["a.c", "b.c"].map(|name| {
        let text = format!("int {}(void) {{ return 1; }}\n", &name[..1]);
        fs::write(root.join(name), text).unwrap();
        json!({"directory": root, "file": name, "arguments": ["clang", "-c", name]})
    });
    let db = json!(entries).to_string();
    fs::write(root.join("compile_commands.json"), db).unwrap();
    root
}

fn with_options<T>(root: &Path, f: impl FnOnce(&Options) -> T) -> T {
    f(&Options {
        dir: root.to_path_buf(),
        compile_commands: None,
        jobs: 1,
        worker: None,
        repo: Repo {
            name: "prune".into(),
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
    })
}

fn build(root: &Path) -> Built {
    build_keeping(root, false)
}

fn build_keeping(root: &Path, cache_errors: bool) -> Built {
    let cache = Cache::open(&root.join("cache")).unwrap();
    let extra = Extra {
        cache: Some(&cache),
        cache_errors,
        ..Extra::default()
    };
    with_options(root, |o| atlas_cpp::build_with(o, &extra)).unwrap()
}

/// (hits, parsed, stored) of a build.
fn counts(b: &Built) -> (usize, usize, usize) {
    let c = b.report.cache.as_ref().unwrap();
    (c.hits, c.parsed, c.stored)
}

/// Every file under `dir`, by its path there, with its content; folders end with `/`.
fn tree(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    fn add(dir: &Path, at: &str, out: &mut BTreeMap<String, Vec<u8>>) {
        for e in fs::read_dir(dir).unwrap() {
            let e = e.unwrap();
            let name = format!("{at}{}", e.file_name().to_str().unwrap());
            if e.file_type().unwrap().is_dir() {
                add(&e.path(), &format!("{name}/"), out);
                out.insert(format!("{name}/"), Vec::new());
            } else {
                out.insert(name, fs::read(e.path()).unwrap_or_default());
            }
        }
    }
    let mut out = BTreeMap::new();
    add(dir, "", &mut out);
    out
}

fn put(path: PathBuf) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, "x").unwrap();
}

fn meta(dir: &Path) -> Value {
    serde_json::from_slice(&fs::read(dir.join(".cache-meta.json")).unwrap()).unwrap()
}

fn prune(dir: &Path, dry_run: bool, all: bool) -> anyhow::Result<PruneReport> {
    prune_cache(&PruneOptions {
        cache_dir: Some(dir.to_path_buf()),
        dry_run,
        all,
    })
}

const CHILD: &str = "ATLAS_CPP_PRUNE_TEST";

#[test]
#[ignore = "a process of the tests below"]
fn child() {
    match env::var(CHILD).as_deref() {
        Ok("prune") => {
            let all = env::var_os("ATLAS_CPP_PRUNE_ALL").is_some();
            let report = match prune_cache(&PruneOptions {
                all,
                ..PruneOptions::default()
            }) {
                Ok(report) => json!(report),
                Err(e) => json!({"error": format!("{e:#}")}),
            };
            eprintln!("RESULT {report}");
        }
        Ok(root) => {
            let stats = build(Path::new(root)).report.cache;
            eprintln!("RESULT {}", serde_json::to_string(&stats).unwrap());
        }
        Err(_) => {}
    }
}

/// [`child`] run by `exe`: what it tells, and its stderr.
fn run_child(exe: &Path, arg: &str, vars: &[(&str, &Path)]) -> (Value, String) {
    let out = std::process::Command::new(exe)
        .args(["child", "--exact", "--ignored", "--nocapture"])
        .env(CHILD, arg)
        .envs(vars.iter().copied())
        .output()
        .unwrap();
    let text = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "{text}");
    let result = text.lines().find_map(|l| l.strip_prefix("RESULT "));
    (serde_json::from_str(result.expect(&text)).unwrap(), text)
}

#[test]
fn opening_a_cache_and_an_estimate_make_no_folder() {
    let root = project("open");
    let before = tree(&root);
    let cache = Cache::open(&root.join("cache")).unwrap();
    let extra = Extra {
        cache: Some(&cache),
        ..Extra::default()
    };
    with_options(&root, |o| atlas_cpp::estimate_cpp(o, &extra)).unwrap();
    assert!(tree(&root) == before);
    // a file is no cache folder
    assert!(Cache::open(&root.join("a.c")).is_err());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn an_entry_and_the_metadata_name_the_salt() {
    let root = project("layout");
    assert_eq!(counts(&build(&root)), (0, 2, 2));
    let dir = root.join("cache");
    let meta = meta(&dir);
    assert_eq!(meta["schema"], SCHEMA);
    assert_eq!(meta["extractVersion"], atlas_cpp::EXTRACT_VERSION);
    assert_eq!(meta["format"], "repo-atlas-cpp-cache/28");
    assert_eq!(meta["obsoleteSalts"], json!([]));
    let salt = meta["salt16"].as_str().unwrap();
    assert_eq!(salt.len(), 16);
    let files = tree(&dir);
    let entries: Vec<&String> = files.keys().filter(|n| n.ends_with(".r28")).collect();
    assert_eq!(entries.len(), 2);
    for name in entries {
        let (bucket, name) = name.split_once('/').unwrap();
        let key = name.strip_prefix(&format!("{salt}-")).expect(name);
        assert!(key.starts_with(bucket) && key.len() == 64 + 4, "{name}");
    }
    // a build that stores nothing writes nothing
    assert_eq!(counts(&build(&root)), (2, 0, 0));
    assert!(tree(&dir) == files);
    fs::remove_dir_all(root).unwrap();
}

/// Another release is another executable: here this one with a byte more.
#[cfg(target_os = "linux")]
#[test]
fn another_executable_takes_every_entry_and_tells_of_obsolete_ones_when_it_parses() {
    use std::io::Write;
    let root = project("exe");
    assert_eq!(counts(&build(&root)), (0, 2, 2));
    let exe = root.join("other-release");
    fs::copy(env::current_exe().unwrap(), &exe).unwrap();
    let mut file = fs::File::options().append(true).open(&exe).unwrap();
    file.write_all(b"\n").unwrap();
    drop(file);

    let dir = root.join("cache");
    let key = "ab".repeat(32);
    put(dir.join(format!("ab/{key}.r27")));
    put(dir.join(format!("ab/{key}.r28")));
    put(dir.join(format!("ab/{OBSOLETE}-{key}.r28")));
    put(dir.join(format!("ab/{OTHER}-{key}.r28")));
    put(dir.join(format!("ab/{key}.r29")));
    let mut known = meta(&dir);
    known["obsoleteSalts"] = json!([OBSOLETE]);
    fs::write(dir.join(".cache-meta.json"), known.to_string()).unwrap();

    let at = root.to_str().unwrap();
    let (stats, text) = run_child(&exe, at, &[]);
    assert_eq!(
        stats,
        json!({"hits": 2, "parsed": 0, "stored": 0, "notStored": 0})
    );
    assert!(!text.contains("구 캐시"), "{text}");

    fs::write(root.join("a.c"), "int changed(void) { return 2; }\n").unwrap();
    let (stats, text) = run_child(&exe, at, &[]);
    assert_eq!(
        stats,
        json!({"hits": 1, "parsed": 1, "stored": 1, "notStored": 0, "obsoleteEntries": 3})
    );
    let line = format!(
        "[cpp] 구 캐시 3개 발견 (구 포맷 1개, 구 캐시 키 2개) — repo-atlas cache prune --cache-dir {}로 정리 가능",
        dir.display()
    );
    assert_eq!(text.matches(&line).count(), 1, "{text}");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn metadata_that_is_not_ours_is_never_written_over() {
    let root = project("foreign");
    let dir = root.join("cache");
    let path = dir.join(".cache-meta.json");
    fs::create_dir(&dir).unwrap();
    let store = |stored: usize| {
        let _ = fs::remove_dir_all(root.join("cache-pch"));
        for e in fs::read_dir(&dir).unwrap() {
            let e = e.unwrap();
            if e.file_type().unwrap().is_dir() {
                fs::remove_dir_all(e.path()).unwrap();
            }
        }
        assert_eq!(counts(&build(&root)).2, stored);
    };
    for text in ["mine", r#"{"schema":"repo-atlas-cpp-cache-meta/2"}"#] {
        fs::write(&path, text).unwrap();
        store(2);
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        // nor is it taken for the cache's
        assert!(prune(&dir, false, true).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
    }
    #[cfg(unix)]
    {
        let target = root.join("target.json");
        let text = json!({"schema": SCHEMA}).to_string();
        fs::write(&target, &text).unwrap();
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        store(2);
        assert!(fs::symlink_metadata(&path).unwrap().is_symlink());
        assert_eq!(fs::read_to_string(&target).unwrap(), text);
    }
    fs::remove_dir_all(root).unwrap();
}

/// A cache of every kind of file: those a default prune removes, and those it keeps.
fn mixed(dir: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let pch = dir.with_file_name("cache-pch");
    let key = "ab".repeat(32);
    let pair = format!("{}-{}", "1".repeat(32), "2".repeat(32));
    let bucket = |name: String| dir.join("ab").join(name);
    let gone = vec![
        bucket(format!("{key}.r1")),
        bucket(format!("{key}.r27")),
        bucket(format!("{key}.r28")),
        bucket(format!("{OBSOLETE}-{key}.r28")),
        pch.join(format!("{pair}.json")),
        pch.join(format!("{pair}.h")),
        pch.join(format!("{pair}.hpp")),
        pch.join(format!("{OBSOLETE}-{pair}.json")),
        pch.join(format!("{OBSOLETE}-{pair}.hpp")),
    ];
    let kept = vec![
        bucket(format!("{OTHER}-{key}.r28")),
        bucket(format!("{key}.tmp.12.0")),
        bucket(format!("{OBSOLETE}-{key}.tmp.12.0")),
        pch.join(format!("{OTHER}-{pair}.json")),
        pch.join(format!("{OTHER}-{pair}.h")),
        pch.join(format!("{key}.pch")),
        pch.join(format!("{key}.tmp.12.0")),
        pch.join(format!("{pair}.tmp.12.1")),
    ];
    gone.iter().chain(&kept).cloned().for_each(put);
    let meta = json!({"schema": SCHEMA, "extractVersion": 1, "salt16": OTHER, "obsoleteSalts": [OBSOLETE]});
    fs::write(dir.join(".cache-meta.json"), meta.to_string()).unwrap();
    (gone, kept)
}

#[test]
fn a_default_prune_removes_only_what_no_program_reads() {
    let root = temp("default");
    let dir = root.join("cache");
    let (gone, mut kept) = mixed(&dir);
    // a later program's, and the user's
    for name in ["ab/notes.txt", "notes.txt", "xy/ab.r27"] {
        kept.push(dir.join(name));
    }
    kept.push(dir.join(format!("ab/{}.r29", "ab".repeat(32))));
    kept.push(dir.join(format!("ab/{OBSOLETE}-{}.r29", "ab".repeat(32))));
    kept.push(root.join("cache-pch/notes.json"));
    kept[8..].iter().cloned().for_each(put);

    let before = tree(&root);
    let dry = prune(&dir, true, false).unwrap();
    assert!(tree(&root) == before, "a dry run changed something");
    let expected = PruneReport {
        cache_dir: dir.clone(),
        dry_run: true,
        removed_files: 9,
        removed_bytes: 9,
        legacy_format: 2,
        legacy_key: 1,
        obsolete_salt: 1,
        pch_files: 5,
        ..PruneReport::default()
    };
    assert_eq!(dry, expected);

    // a trailing slash names the same two folders
    let done = prune(&dir.join(""), false, false).unwrap();
    let expected = PruneReport {
        dry_run: false,
        ..expected
    };
    assert_eq!(done, expected);
    assert!(gone.iter().all(|p| !p.exists()));
    for p in &kept {
        assert!(p.exists(), "{}", p.display());
    }
    assert!(dir.join(".cache-meta.json").exists());
    assert_eq!(prune(&dir, false, false).unwrap().removed_files, 0);
    fs::remove_dir_all(root).unwrap();
}

/// Without metadata of ours, no salt is known to be obsolete.
#[test]
fn a_prune_takes_no_salts_from_foreign_metadata() {
    let root = temp("salts");
    let dir = root.join("cache");
    mixed(&dir);
    let meta = json!({"schema": "other/1", "obsoleteSalts": [OBSOLETE, OTHER]});
    fs::write(dir.join(".cache-meta.json"), meta.to_string()).unwrap();
    let report = prune(&dir, false, false).unwrap();
    assert_eq!((report.obsolete_salt, report.pch_files), (0, 3));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_whole_prune_removes_all_or_nothing() {
    let root = temp("all");
    let dir = root.join("cache");
    let (gone, kept) = mixed(&dir);
    let unknown = [
        "cache/notes.txt",
        "cache/ab/notes.txt",
        "cache/ab/sub/x",
        "cache/.cache-meta.tmp.backup",
        &format!("cache/ab/{}.tmp.notes", "ab".repeat(32)),
        &format!("cache-pch/{}.tmp.notes", "ab".repeat(32)),
        "cache/xy/x",
        "cache-pch/notes.txt",
    ];
    for name in unknown {
        put(root.join(name));
        let before = tree(&root);
        for dry_run in [true, false] {
            assert!(prune(&dir, dry_run, true).is_err(), "{name}");
        }
        assert!(tree(&root) == before, "{name}");
        fs::remove_file(root.join(name)).unwrap();
        // of the folders made for it only these are not the cache's
        for made in ["cache/ab/sub", "cache/xy"] {
            let _ = fs::remove_dir(root.join(made));
        }
    }
    let before = tree(&root);
    let all = gone.len() + kept.len() + 1;
    assert_eq!(prune(&dir, true, true).unwrap().removed_files, all);
    assert!(tree(&root) == before);
    assert_eq!(prune(&dir, false, true).unwrap().removed_files, all);
    assert!(tree(&root).is_empty(), "{:?}", tree(&root).keys());
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn a_prune_follows_no_symlink() {
    use std::os::unix::fs::symlink;
    let root = temp("links");
    let real = root.join("real/cache");
    mixed(&real);
    let before = tree(&root.join("real"));
    let untouched = || assert!(tree(&root.join("real")) == before);

    // the cache folder, with and without a slash, and the PCH folder beside it
    let dir = root.join("cache");
    symlink(&real, &dir).unwrap();
    for all in [false, true] {
        assert!(prune(&dir, false, all).is_err());
        assert!(prune(&dir.join(""), false, all).is_err());
    }
    fs::remove_file(&dir).unwrap();
    symlink(root.join("real/cache-pch"), root.join("cache-pch")).unwrap();
    let old = dir.join(format!("cd/{}.r27", "cd".repeat(32)));
    put(old.clone());
    for all in [false, true] {
        assert!(prune(&dir, false, all).is_err());
    }
    assert!(old.exists());
    fs::remove_file(root.join("cache-pch")).unwrap();

    // a bucket, and an entry
    symlink(real.join("ab"), dir.join("ab")).unwrap();
    let entry = dir.join(format!("cd/{}.r26", "cd".repeat(32)));
    symlink(real.join(".cache-meta.json"), &entry).unwrap();
    assert!(prune(&dir, false, true).is_err());
    assert!(old.exists());
    assert_eq!(prune(&dir, false, false).unwrap().removed_files, 1);
    assert!(!old.exists() && fs::symlink_metadata(&entry).is_ok());
    untouched();
    fs::remove_dir_all(root).unwrap();
}

/// The default folder is only pruned in a parent a build would use: no symlink, and closed to
/// other users.
#[cfg(unix)]
#[test]
fn a_default_prune_needs_a_private_parent() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let root = temp("parent");
    let real = root.join("real");
    let (gone, _) = mixed(&real.join("cpp-cache"));
    fs::rename(root.join("real/cache-pch"), root.join("real/cpp-cache-pch")).unwrap();
    let mode = |m| fs::set_permissions(&real, fs::Permissions::from_mode(m)).unwrap();
    let home = root.join("home");
    fs::create_dir(&home).unwrap();
    let parent = home.join("repo-atlas");
    let exe = env::current_exe().unwrap();
    let run = |all: bool| {
        let mut vars = vec![("XDG_CACHE_HOME", home.as_path())];
        vars.extend(all.then_some(("ATLAS_CPP_PRUNE_ALL", Path::new("1"))));
        run_child(&exe, "prune", &vars).0
    };

    mode(0o700);
    symlink(&real, &parent).unwrap();
    let before = tree(&real);
    for all in [false, true] {
        let error = run(all)["error"].to_string();
        assert!(error.contains("심볼릭 링크"), "{error}");
    }
    fs::remove_file(&parent).unwrap();

    fs::rename(&real, &parent).unwrap();
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o755)).unwrap();
    for all in [false, true] {
        let error = run(all)["error"].to_string();
        assert!(error.contains("0700"), "{error}");
    }
    assert!(tree(&parent) == before);
    // nor is the mode changed
    let now = fs::metadata(&parent).unwrap().permissions().mode();
    assert_eq!(now & 0o777, 0o755);
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o500)).unwrap();
    let error = run(false)["error"].to_string();
    assert!(error.contains("0700"), "{error}");

    // a parent with no cache in it is no more to be trusted
    let empty = root.join("empty");
    fs::create_dir_all(empty.join("repo-atlas")).unwrap();
    for (mode, private) in [(0o755, false), (0o500, false), (0o700, true)] {
        let of = empty.join("repo-atlas");
        fs::set_permissions(&of, fs::Permissions::from_mode(mode)).unwrap();
        let vars = [("XDG_CACHE_HOME", empty.as_path())];
        let (report, _) = run_child(&exe, "prune", &vars);
        assert_eq!(report["error"].is_null(), private, "{mode:o} {report}");
    }

    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(run(false)["removedFiles"], gone.len());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_prune_of_no_cache_makes_none() {
    let root = temp("none");
    for (dry_run, all) in [(false, false), (true, false), (false, true), (true, true)] {
        let report = prune(&root.join("cache"), dry_run, all).unwrap();
        assert_eq!(report.removed_files, 0);
    }
    // the default folder, by the environment
    let home = root.join("home");
    let vars = [("XDG_CACHE_HOME", home.as_path())];
    let (report, _) = run_child(&env::current_exe().unwrap(), "prune", &vars);
    assert_eq!(report["removedFiles"], 0);
    let default = home.join("repo-atlas").join("cpp-cache");
    assert_eq!(report["cacheDir"], default.to_str().unwrap());
    assert!(tree(&root).is_empty());
    fs::remove_dir_all(root).unwrap();
}

fn inspect(root: &Path, cache_errors: bool) -> anyhow::Result<CacheInspectReport> {
    let extra = Extra {
        cache_errors,
        ..Extra::default()
    };
    let db = root.join("compile_commands.json");
    let cache = root.join("cache");
    inspect_cache(root, &db, Some(&cache), &Config::default(), &extra, "prune")
}

fn verify(root: &Path) -> anyhow::Result<CacheVerifyReport> {
    verify_cache(Some(&root.join("cache")), true)
}

/// Why each damaged file is, by its name.
fn damage(report: &CacheVerifyReport) -> Vec<(String, String)> {
    let name = |p: &Path| p.file_name().unwrap().to_str().unwrap().to_owned();
    (report.corrupt_entries.iter())
        .map(|c| (name(&c.path), c.reason.clone()))
        .collect()
}

/// `a.c`, which finds `h.h` in the second of its two folders.
fn header_project(tag: &str) -> PathBuf {
    let root = temp(tag);
    for dir in ["first", "second"] {
        fs::create_dir(root.join(dir)).unwrap();
    }
    fs::write(root.join("a.c"), "#include <h.h>\nint a = H;\n").unwrap();
    fs::write(root.join("second/h.h"), "#define H 1\n").unwrap();
    let args = ["clang", "-Ifirst", "-Isecond", "-c", "a.c"];
    let db = json!([{"directory": root, "file": "a.c", "arguments": args}]);
    fs::write(root.join("compile_commands.json"), db.to_string()).unwrap();
    root
}

fn only_entry(root: &Path) -> PathBuf {
    let files = tree(&root.join("cache"));
    let entries: Vec<_> = files.keys().filter(|n| n.ends_with(".r28")).collect();
    assert_eq!(entries.len(), 1);
    root.join("cache").join(entries[0])
}

#[test]
fn the_reports_tell_what_a_build_left_and_change_nothing() {
    let root = project("ops");
    build(&root);
    let before = tree(&root);
    let dir = root.join("cache");
    let salt = meta(&dir)["salt16"].as_str().unwrap().to_owned();
    let stats = json!(cache_stats(Some(&dir)).unwrap());
    assert_eq!(stats["exists"], true);
    assert_eq!(stats["meta"]["valid"], true);
    assert_eq!(stats["meta"]["salt16"], salt);
    let entries = &stats["entries"];
    assert_eq!(entries["totalFiles"], 2);
    assert_eq!(entries["byKind"]["live"]["files"], 2);
    let of_salt = &entries["bySalt"][&salt];
    assert_eq!(
        (&of_salt["files"], &of_salt["variants"]),
        (&json!(2), &json!(2))
    );
    assert_eq!(of_salt["errorVariants"], 0);
    let bytes = |key: &str| of_salt[key].as_u64().unwrap();
    assert!(bytes("rawPayloadBytes") > 0 && bytes("compressedPayloadBytes") < bytes("bytes"));

    for deep in [false, true] {
        let found = verify_cache(Some(&dir), deep).unwrap();
        assert_eq!((found.entries, found.variants), (2, 2));
        assert_eq!(damage(&found), []);
    }
    let found = inspect(&root, false).unwrap();
    assert_eq!((found.total_units, found.hits, found.misses), (2, 2, 0));
    assert_eq!(found.hit_rate_pct, 100.0);
    assert_eq!(found.cached_payload_bytes, bytes("compressedPayloadBytes"));
    assert_eq!(found.cache_overview.active_salt16, salt);
    assert_eq!(found.cache_overview.other_salt_files, 0);
    assert!(tree(&root) == before);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn the_reports_of_no_cache_make_none() {
    let root = project("ops-none");
    let before = tree(&root);
    let dir = root.join("cache");
    assert!(!cache_stats(Some(&dir)).unwrap().exists);
    let found = verify(&root).unwrap();
    assert!(!found.exists && found.corrupt_entries.is_empty());
    let found = inspect(&root, false).unwrap();
    assert_eq!((found.exists, found.hits), (false, 0));
    assert_eq!(json!(found.miss_reasons), json!({"noEntry": 2}));
    assert_eq!(found.cache_overview.active_salt16.len(), 16);
    assert!(tree(&root) == before);
    fs::remove_dir_all(root).unwrap();
}

/// Every result is read where it is in the entry, not where the one before it ended.
#[test]
fn a_damaged_result_is_told_by_its_place() {
    let root = header_project("ops-damage");
    build(&root);
    fs::write(root.join("second/h.h"), "#define H 2\n").unwrap();
    build(&root);
    let entry = only_entry(&root);
    let whole = fs::read(&entry).unwrap();
    let found = verify(&root).unwrap();
    assert_eq!((found.entries, found.variants), (1, 2));
    assert_eq!(damage(&found), []);

    let len = |at: usize| u32::from_le_bytes(whole[at..at + 4].try_into().unwrap()) as usize;
    let first = 12 + len(8);
    let second = first + 8 + len(first + 4);
    assert_eq!(second + 8 + len(second + 4), whole.len());
    let changed = |at: usize| {
        let mut bytes = whole.clone();
        bytes[at] ^= 1;
        bytes
    };
    let with_list = |list: &[u8], frames: &[u8]| {
        let packed = lz4_flex::block::compress(list);
        let lens = [list.len(), packed.len()].map(|n| (n as u32).to_le_bytes());
        [&whole[..4], &lens.concat(), &packed, frames].concat()
    };
    let list = lz4_flex::block::decompress(&whole[12..first], len(4)).unwrap();
    assert_eq!(list[0], 2);
    let many = [&[18], &*list[1..].repeat(9)].concat();
    for (bytes, reason, listed) in [
        (changed(first), "variant 0: badPayload", true),
        (changed(second), "variant 1: badPayload", true),
        (whole[..whole.len() - 1].to_vec(), "truncated", false),
        ([&whole[..], b"x"].concat(), "trailingBytes", false),
        (changed(0), "badList", false),
        (whole[..5].to_vec(), "badList", false),
        // no result, and more than a build keeps
        (with_list(&[0], &[]), "badList", false),
        (
            with_list(&many, &whole[first..].repeat(9)),
            "badList",
            false,
        ),
    ] {
        fs::write(&entry, bytes).unwrap();
        let name = entry.file_name().unwrap().to_str().unwrap().to_owned();
        assert_eq!(damage(&verify(&root).unwrap()), [(name, reason.into())]);
        // the counts need the list and the file's length alone
        let stats = cache_stats(Some(&root.join("cache"))).unwrap();
        assert_eq!(
            stats.entries.corrupt_files,
            usize::from(!listed),
            "{reason}"
        );
        let found = inspect(&root, false).unwrap();
        assert_eq!(found.hits, usize::from(listed), "{reason}");
        let reasons = json!(found.miss_reasons);
        assert!(listed || reasons == json!({"corruptEntry": 1}), "{reason}");
    }
    let found = inspect(&root, false).unwrap();
    assert_eq!(json!(found.miss_reasons), json!({"corruptEntry": 1}));
    fs::write(root.join("cache/.cache-meta.json"), "{").unwrap();
    assert!(!cache_stats(Some(&root.join("cache"))).unwrap().meta.valid);
    let found = verify(&root).unwrap();
    assert_eq!(
        damage(&found)[0],
        (".cache-meta.json".into(), "badMeta".into())
    );
    fs::remove_dir_all(root).unwrap();
}

/// IR that cannot be read is told, not a panic, and only when it is asked for.
#[test]
fn a_deep_check_reads_the_ir_of_a_result() {
    use atlas_cpp::parse::{Scope, StoredIr, Tu, Unit};
    let root = temp("ops-ir");
    let file = root.join("a.c");
    fs::write(&file, "int a;\n").unwrap();
    let scope = Scope {
        root: root.clone(),
        ..Scope::default()
    };
    let unit = Unit {
        file,
        dir: root.clone(),
        args: ["clang", "-c", "a.c"].map(String::from).to_vec(),
        outputs: Vec::new(),
    };
    let good = StoredIr::compress(&Default::default()).unwrap();
    let bad = |bytes: &[u8]| StoredIr::Compressed {
        bytes: bytes.to_vec(),
        has_body_debug: false,
    };
    for (ir, whole) in [
        (good, true),
        (bad(b""), false),
        (bad(&[1, 0, 0, 0, 0xf0]), false),
    ] {
        let _ = fs::remove_dir_all(root.join("cache"));
        let cache = Cache::open(&root.join("cache")).unwrap();
        let mut session = cache.session(&scope, None);
        let key = session.key(&unit).unwrap();
        let mut tu = Tu {
            ir: Some(ir),
            ..Tu::default()
        };
        session.put(&key, &unit, &mut tu);
        assert_eq!(session.stats.stored, 1);
        let shallow = verify_cache(Some(&root.join("cache")), false).unwrap();
        assert_eq!((shallow.variants, damage(&shallow)), (1, vec![]));
        let deep = damage(&verify(&root).unwrap());
        assert_eq!(deep.is_empty(), whole, "{deep:?}");
        assert!(
            deep.iter()
                .all(|(_, why)| why.starts_with("variant 0: badIr")),
            "{deep:?}"
        );
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_miss_is_told_with_its_reason() {
    let root = header_project("ops-miss");
    build(&root);
    let header = root.join("second").join("h.h");
    let missed = |reason: &str, detail: Option<&Path>| {
        let found = inspect(&root, false).unwrap();
        assert_eq!((found.hits, found.misses), (0, 1), "{reason}");
        let sample = json!(found.miss_samples[0]);
        assert_eq!(
            (&sample["unit"], &sample["reason"]),
            (&json!("a.c"), &json!(reason))
        );
        assert_eq!(sample.get("detail"), detail.map(|p| json!(p)).as_ref());
    };
    let shadow = root.join("first").join("h.h");
    fs::write(&shadow, "").unwrap();
    missed("shadowed", Some(&shadow));
    fs::remove_file(&shadow).unwrap();
    assert_eq!(inspect(&root, false).unwrap().hits, 1);
    fs::write(&header, "#define H 3\n").unwrap();
    missed("depModified", Some(&header));
    fs::remove_file(&header).unwrap();
    missed("depMissing", Some(&header));

    // the missing header is an error now: its result is read only by a build that keeps such ones
    fs::remove_dir_all(root.join("cache")).unwrap();
    build_keeping(&root, true);
    missed("errorCachedExcluded", None);
    assert_eq!(inspect(&root, true).unwrap().hits, 1);

    fs::write(root.join("a.c"), "int other;\n").unwrap();
    missed("noEntry", None);
    fs::remove_file(root.join("a.c")).unwrap();
    missed("sourceUnreadable", None);
    fs::remove_dir_all(root).unwrap();
}

/// Only what a program may read is checked: not the older entries, nor a temporary file or header.
#[test]
fn the_reports_take_each_file_by_its_name() {
    let root = temp("ops-kinds");
    let dir = root.join("cache");
    mixed(&dir);
    let key = "ab".repeat(32);
    let pair = format!("{}-{}", "1".repeat(32), "2".repeat(32));
    let found = verify(&root).unwrap();
    assert_eq!((found.entries, found.manifests), (1, 1));
    assert_eq!(
        damage(&found),
        [
            (format!("{OTHER}-{key}.r28"), "badList".to_owned()),
            (format!("{OTHER}-{pair}.json"), "badManifest".to_owned()),
        ]
    );
    let stats = cache_stats(Some(&dir)).unwrap();
    let kinds: Vec<_> = (stats.entries.by_kind.iter())
        .map(|(kind, n)| (*kind, n.files))
        .collect();
    assert_eq!(
        kinds,
        [
            ("legacyFormat", 2),
            ("legacyKey", 1),
            ("live", 1),
            ("obsoleteSalt", 1),
            ("temporary", 2)
        ]
    );
    assert_eq!(
        json!(stats.pch.manifests),
        json!({"live": 0, "obsolete": 2, "corrupt": 1})
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_manifest_keeps_its_pch_and_the_one_it_builds_on() {
    let root = temp("ops-pch");
    let pch = root.join("cache-pch");
    let generation = |n: u8| format!("{n:x}").repeat(64);
    let manifest = |n: u8, parent: Option<String>, generation: String| {
        let name = format!(
            "{OTHER}-{}-{}.json",
            format!("{n:x}").repeat(32),
            "0".repeat(32)
        );
        let text = json!({"kind": "p", "text": "", "parent": parent, "generation": generation,
            "resource": null, "deps": [], "shadow_paths": []});
        fs::write(pch.join(&name), text.to_string()).unwrap();
        name
    };
    for n in 1..=3 {
        put(pch.join(format!("{}.pch", generation(n))));
    }
    manifest(1, Some(generation(2)), generation(1));
    let stats = cache_stats(Some(&root.join("cache"))).unwrap().pch;
    assert_eq!(
        (
            stats.pch_files,
            stats.orphan_pch_files,
            stats.orphan_pch_bytes
        ),
        (3, 1, 1)
    );
    let found = verify(&root).unwrap();
    assert_eq!((found.manifests, found.pch_files), (1, 2));
    assert_eq!(damage(&found), []);

    let no_parent = manifest(2, Some(generation(9)), generation(1));
    let no_generation = manifest(3, None, "x".into());
    assert_eq!(
        damage(&verify(&root).unwrap()),
        [
            (no_parent, format!("missingPch: {}.pch", generation(9))),
            (no_generation, "badGeneration".into()),
        ]
    );
    fs::remove_dir_all(root).unwrap();
}

/// Metadata whose salts no build writes hides no entry: those of the salt in use are checked.
#[test]
fn metadata_with_bad_salts_is_not_believed() {
    let root = project("ops-salts");
    build(&root);
    let dir = root.join("cache");
    let whole = meta(&dir);
    let entry = tree(&dir).into_keys().find(|n| n.ends_with(".r28"));
    let entry = dir.join(entry.unwrap());
    fs::write(&entry, "x").unwrap();
    let ours = whole["salt16"].as_str().unwrap();
    for (salt, obsolete, valid) in [
        (ours, OBSOLETE, true),
        (ours, ours, false),
        (ours, "old", false),
        (ours, "AAAAAAAAAAAAAAAA", false),
        ("", ours, false),
    ] {
        let mut changed = whole.clone();
        (changed["salt16"], changed["obsoleteSalts"]) = (json!(salt), json!([obsolete]));
        fs::write(dir.join(".cache-meta.json"), changed.to_string()).unwrap();
        assert_eq!(cache_stats(Some(&dir)).unwrap().meta.valid, valid);
        let found = verify(&root).unwrap();
        assert_eq!(found.entries, 2, "{salt} {obsolete}");
        let mut reasons: Vec<_> = damage(&found).into_iter().map(|(_, r)| r).collect();
        assert_eq!(reasons.pop().unwrap(), "badList");
        assert_eq!(reasons, if valid { vec![] } else { vec!["badMeta"] });
        assert_eq!(prune(&dir, true, false).unwrap().removed_files, 0);
    }
    fs::remove_dir_all(root).unwrap();
}

/// Reading a FIFO would wait for a writer that never comes.
#[cfg(unix)]
#[test]
fn the_reports_read_regular_files_alone() {
    let root = header_project("ops-fifo");
    build(&root);
    let dir = root.join("cache");
    let pch = root.join("cache-pch");
    fs::create_dir_all(&pch).unwrap();
    let pair = format!("{OTHER}-{}-{}", "1".repeat(32), "2".repeat(32));
    for path in [
        only_entry(&root),
        dir.join(".cache-meta.json"),
        pch.join(format!("{pair}.json")),
        pch.join(format!("{}.pch", "1".repeat(64))),
    ] {
        let was = fs::read(&path).ok();
        let _ = fs::remove_file(&path);
        for fifo in [true, false] {
            if fifo {
                let made = std::process::Command::new("mkfifo").arg(&path).status();
                assert!(made.unwrap().success());
            } else {
                fs::create_dir(&path).unwrap();
            }
            let errors = [
                cache_stats(Some(&dir)).map(drop),
                verify(&root).map(drop),
                inspect(&root, false).map(drop),
            ];
            for e in errors {
                let e = format!("{:#}", e.unwrap_err());
                assert!(e.contains("일반 파일이 아님"), "{}: {e}", path.display());
            }
            if fifo {
                fs::remove_file(&path).unwrap();
            } else {
                fs::remove_dir(&path).unwrap();
            }
        }
        if let Some(was) = was {
            fs::write(&path, was).unwrap();
        }
    }
    assert_eq!(inspect(&root, false).unwrap().hits, 1);
    fs::remove_dir_all(root).unwrap();
}

/// A file an older result lists is told from a missing one too, not only the newest result's.
#[cfg(unix)]
#[test]
fn a_closed_header_of_an_older_result_is_an_error() {
    use std::os::unix::fs::PermissionsExt;
    let root = header_project("ops-older");
    build(&root);
    fs::write(root.join("first/h.h"), "#define H 2\n").unwrap();
    build(&root);
    fs::write(root.join("first/h.h"), "#define H 3\n").unwrap();
    let found = inspect(&root, false).unwrap();
    assert_eq!(json!(found.miss_reasons), json!({"depModified": 1}));
    let older = root.join("second/h.h");
    fs::set_permissions(&older, fs::Permissions::from_mode(0o000)).unwrap();
    // root reads it all the same
    if fs::read(&older).is_err() {
        assert!(inspect(&root, false).is_err());
    }
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn the_reports_follow_no_symlink_and_tell_of_what_they_cannot_read() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let root = header_project("ops-links");
    build(&root);
    let dir = root.join("cache");
    let pch = root.join("cache-pch");
    let pair = format!("{OTHER}-{}-{}", "1".repeat(32), "2".repeat(32));
    fs::create_dir_all(&pch).unwrap();
    let entry = only_entry(&root);
    let bucket = entry.parent().unwrap().to_path_buf();
    let away = root.join("away");
    let refused = |what: &Path, inspected: bool| {
        assert!(cache_stats(Some(&dir)).is_err(), "{}", what.display());
        assert!(verify(&root).is_err(), "{}", what.display());
        assert_eq!(
            inspect(&root, false).is_err(),
            inspected,
            "{}",
            what.display()
        );
    };
    // what is there is moved away and linked back
    let meta = dir.join(".cache-meta.json");
    for (path, inspected) in [
        (&dir, true),
        (&pch, true),
        (&bucket, true),
        (&entry, true),
        (&meta, true),
    ] {
        fs::rename(path, &away).unwrap();
        symlink(&away, path).unwrap();
        refused(path, inspected);
        fs::remove_file(path).unwrap();
        fs::rename(&away, path).unwrap();
    }
    fs::write(&away, "x").unwrap();
    for name in [format!("{pair}.json"), format!("{}.pch", "1".repeat(64))] {
        symlink(&away, pch.join(&name)).unwrap();
        refused(&pch.join(&name), true);
        fs::remove_file(pch.join(&name)).unwrap();
    }
    assert_eq!(damage(&verify(&root).unwrap()), []);

    let mode = |p: &Path, m| fs::set_permissions(p, fs::Permissions::from_mode(m)).unwrap();
    mode(&entry, 0o000);
    // root reads it all the same
    if fs::read(&entry).is_err() {
        refused(&entry, true);
        mode(&entry, 0o600);
        // a header that is there and closed is no missing one
        let header = root.join("second/h.h");
        mode(&header, 0o000);
        assert!(inspect(&root, false).is_err());
        mode(&header, 0o600);
    }
    fs::remove_dir_all(root).unwrap();
}
