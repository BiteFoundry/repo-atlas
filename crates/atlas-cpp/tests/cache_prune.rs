//! The parse cache's names, metadata and `prune_cache`: a build of another executable takes every
//! entry, opening writes nothing, and only a cache's own files are written over or removed.
use atlas_common::config::Config;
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
    let cache = Cache::open(&root.join("cache")).unwrap();
    let extra = Extra {
        cache: Some(&cache),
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
