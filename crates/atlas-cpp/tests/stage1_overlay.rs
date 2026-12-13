//! Stage 1, track S2, through `atlas_cpp::build_with`: `--symlinks=keep`, `--overlay` (Clang's
//! `-ivfsoverlay`), `--include-root` and `--path-map`. Each test has its own folder and cache.
use atlas_common::config::Config;
use atlas_cpp::{Built, Extra, Options, cache::Cache};
use atlas_model::schema::{BaseCommit, Repo};
use serde_json::json;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

const ADAPTER: &str = "template<int (*F)(int)> int adapter(int n) { return F(n); }\n";

/// A new folder with `files` (path, text) in it.
fn project(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("atlas-s2-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    for (path, text) in files {
        fs::create_dir_all(dir.join(path).parent().unwrap()).unwrap();
        fs::write(dir.join(path), text).unwrap();
    }
    dir
}

/// Compile commands in `root` for `files`, each `clang++ -std=c++17 <more> -c file`, written
/// as if the repository were at `spelled`.
fn write_db(root: &Path, spelled: &str, files: &[&str], more: &[String]) -> PathBuf {
    let commands: Vec<_> = files
        .iter()
        .map(|file| {
            let mut args = vec!["clang++".to_string(), "-std=c++17".into()];
            args.extend_from_slice(more);
            args.extend(["-c".into(), format!("{spelled}/{file}")]);
            json!({"directory": spelled, "file": format!("{spelled}/{file}"), "arguments": args})
        })
        .collect();
    let db = root.join("compile_commands.json");
    fs::write(&db, json!(commands).to_string()).unwrap();
    db
}

/// Builds with the template adapter's header (`adapter`, a path in the repository) left out, so
/// the call through its template argument is an edge only Clang's IR gives (`via: "mono"`).
fn build(root: &Path, db: &Path, adapter: &str, extra: &Extra) -> Built {
    let config = Config::from_toml(&format!("[cpp]\nexclude = ['{adapter}']\n")).unwrap();
    let options = Options {
        dir: root.into(),
        compile_commands: Some(db.into()),
        jobs: 1,
        worker: None,
        repo: Repo {
            name: "s2".into(),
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
        config: &config,
    };
    let built = atlas_cpp::build_with(&options, extra).unwrap();
    let report = &built.report;
    assert!(report.failed_units.is_empty(), "{:?}", report.failed_units);
    assert_eq!(report.units_with_errors, 0, "{:?}", report.errors);
    built
}

fn files(built: &Built) -> BTreeSet<&str> {
    let functions = built.atlas.base.functions.iter();
    functions.map(|f| f.file.as_str()).collect()
}

/// The edges as (caller, callee, via), by function name.
fn calls(built: &Built) -> BTreeSet<(&str, &str, Option<&str>)> {
    let name = |id: &str| {
        let f = built.atlas.base.functions.iter().find(|f| f.id == id);
        f.map_or("?", |f| f.name.as_str())
    };
    let edges = built.atlas.base.edges.iter();
    edges
        .map(|e| (name(&e.from), name(&e.to), e.via.as_deref()))
        .collect()
}

fn fwd(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// `link` shows `target`: file symlinks in a real folder on Unix, a folder junction (which needs
/// no privilege) on Windows.
fn link_tree(target: &Path, link: &Path) {
    #[cfg(unix)]
    {
        fs::create_dir(link).unwrap();
        for entry in fs::read_dir(target).unwrap() {
            let entry = entry.unwrap();
            std::os::unix::fs::symlink(entry.path(), link.join(entry.file_name())).unwrap();
        }
    }
    #[cfg(windows)]
    {
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .args([link, target])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }
}

/// A part of the repository is a link to a folder outside it. Kept, its unit and header are
/// indexed under the link's path and Clang's IR (whose debug paths go through the link too)
/// still gives the call through the template argument; resolved, they are outside the repository.
#[test]
fn kept_symlinks_index_the_linked_tree_with_ir_edges() {
    let dir = project(
        "links",
        &[
            (
                "repo/main.cpp",
                "int local(int n) { return n; }\nint main() { return local(1); }\n",
            ),
            ("shared/adapter.hpp", ADAPTER),
            (
                "shared/util.hpp",
                "inline int helper(int n) { return n; }\n",
            ),
            (
                "shared/util.cpp",
                "#include \"adapter.hpp\"\n#include \"util.hpp\"\nint leaf(int n) { return helper(n); }\nint run() { return adapter<leaf>(1); }\n",
            ),
        ],
    );
    let root = dir.join("repo");
    link_tree(&dir.join("shared"), &root.join("ext"));
    let db = write_db(&root, &fwd(&root), &["main.cpp", "ext/util.cpp"], &[]);
    let cache = Cache::open(&dir.join("cache")).unwrap();
    let with = |keep: bool| {
        let extra = Extra {
            cache: Some(&cache),
            symlinks_keep: Some(keep),
            ..Extra::default()
        };
        build(&root, &db, "ext/adapter.hpp", &extra)
    };

    let kept = with(true);
    let expected = ["ext/util.cpp", "ext/util.hpp", "main.cpp"];
    assert_eq!(files(&kept), BTreeSet::from(expected));
    assert_eq!(kept.report.skipped_units, 0);
    assert!(
        kept.report.ir_errors.is_empty(),
        "{:?}",
        kept.report.ir_errors
    );
    let edges = calls(&kept);
    assert!(edges.contains(&("leaf", "helper", None)), "{edges:?}");
    assert!(edges.contains(&("run", "leaf", Some("mono"))), "{edges:?}");
    assert_eq!(with(true).report.cache.unwrap().hits, 2);

    let resolved = with(false);
    assert_eq!(files(&resolved), BTreeSet::from(["main.cpp"]));
    assert_eq!(resolved.report.skipped_units, 1);
    fs::remove_dir_all(&dir).unwrap();
}

/// The overlay changes a source file and a header (the macro that names the callee), and adds a
/// header in a folder the repository does not have. The repository's files stay as they are.
#[test]
fn an_overlay_shadows_sources_and_headers_for_ast_ir_and_cache() {
    let target = |callee: &str| {
        format!("#define CALL_TARGET {callee}\nint old_fn(int);\nint new_fn(int);\n")
    };
    let base_files = [
        ("base/inc/target.h", target("old_fn")),
        ("base/inc/adapter.h", ADAPTER.to_string()),
        (
            "base/a.cc",
            "#include <cstddef>\n#include \"target.h\"\n#include \"adapter.h\"\nint old_fn(int n) { return n; }\nint new_fn(int n) { return n + 1; }\nint call_a(int n) { return CALL_TARGET(n); }\nint via_ir() { return adapter<CALL_TARGET>(1); }\n".to_string(),
        ),
        (
            "base/b.cc",
            "#include <cstddef>\nint b_leaf(int n) { return n; }\nint call_b(int n) { return b_leaf(n); }\n".to_string(),
        ),
        (
            "base/c.cc",
            "#include <cstddef>\n#include \"target.h\"\nint call_c(int n) { return old_fn(n); }\n".to_string(),
        ),
    ];
    let overlay_files = [
        ("overlay/inc/target.h", target("new_fn")),
        (
            "overlay/c.cc",
            "#include <cstddef>\n#include \"target.h\"\n#include \"extra/fresh.h\"\nint call_c(int n) { return fresh(n); }\n".to_string(),
        ),
        (
            "overlay/inc/extra/fresh.h",
            "inline int fresh(int n) { return CALL_TARGET(n); }\n".to_string(),
        ),
    ];
    let all: Vec<_> = base_files.iter().chain(&overlay_files).collect();
    let all: Vec<_> = all.iter().map(|(p, t)| (*p, t.as_str())).collect();
    let dir = project("overlay", &all);
    let (root, overlay, log) = (dir.join("base"), dir.join("overlay"), dir.join("log"));
    // the driver records its compiles (the PCHs it generates among them) in `log`
    let more = [
        "-Iinc".to_string(),
        "-gen-cdb-fragment-path".into(),
        fwd(&log),
    ];
    let db = write_db(&root, &fwd(&root), &["a.cc", "b.cc", "c.cc"], &more);
    let cache = Cache::open(&dir.join("cache")).unwrap();
    // a build, and the PCHs generated for it
    let with = |overlay: Option<&Path>| {
        let _ = fs::remove_dir_all(&log);
        let extra = Extra {
            cache: Some(&cache),
            overlay: overlay.map(Path::to_path_buf),
            ..Extra::default()
        };
        let built = build(&root, &db, "inc/adapter.h", &extra);
        let records = fs::read_dir(&log).into_iter().flatten();
        let pchs = records
            .filter(|r| {
                let text = fs::read_to_string(r.as_ref().unwrap().path()).unwrap();
                text.contains("-xc++-header")
            })
            .count();
        (built, pchs)
    };
    let stats = |built: &Built| {
        let s = built.report.cache.as_ref().unwrap();
        (s.hits, s.parsed, s.stored)
    };

    let (before, pchs) = with(None);
    assert_eq!(stats(&before), (0, 3, 3));
    assert!(pchs > 0, "the units share a PCH without an overlay");
    let edges = calls(&before);
    assert!(
        edges.contains(&("call_a", "old_fn", Some("macro:CALL_TARGET"))),
        "{edges:?}"
    );
    assert!(edges.contains(&("call_c", "old_fn", None)), "{edges:?}");
    assert!(
        edges.contains(&("via_ir", "old_fn", Some("mono"))),
        "{edges:?}"
    );
    assert!(edges.iter().all(|e| e.1 != "new_fn"), "{edges:?}");

    // b.cc reads nothing the overlay has: it is not parsed again. The others are, sharing a PCH.
    let (after, pchs) = with(Some(&overlay));
    assert_eq!(stats(&after), (1, 2, 2));
    assert!(pchs > 0, "overlaid units still share a PCH");
    assert!(
        after.report.ir_errors.is_empty(),
        "{:?}",
        after.report.ir_errors
    );
    let edges = calls(&after);
    assert!(
        edges.contains(&("call_a", "new_fn", Some("macro:CALL_TARGET"))),
        "{edges:?}"
    );
    assert!(edges.contains(&("call_c", "fresh", None)), "{edges:?}");
    assert!(
        edges.contains(&("fresh", "new_fn", Some("macro:CALL_TARGET"))),
        "{edges:?}"
    );
    assert!(
        edges.contains(&("via_ir", "new_fn", Some("mono"))),
        "{edges:?}"
    );
    assert!(edges.contains(&("call_b", "b_leaf", None)), "{edges:?}");
    assert!(edges.iter().all(|e| e.1 != "old_fn"), "{edges:?}");
    assert!(files(&after).contains("inc/extra/fresh.h"));
    let fresh = after
        .atlas
        .base
        .functions
        .iter()
        .find(|f| f.name == "fresh");
    assert!(fresh.unwrap().code.contains("CALL_TARGET"));

    // the same overlay behind another temporary VFS file, then no overlay again: all cached
    let (again, _) = with(Some(&overlay));
    assert_eq!(stats(&again), (3, 0, 0));
    assert_eq!(again.atlas.base.edges, after.atlas.base.edges);
    let (back, _) = with(None);
    assert_eq!(stats(&back), (3, 0, 0));
    assert_eq!(back.atlas.base.edges, before.atlas.base.edges);

    for (path, text) in &base_files {
        assert_eq!(&fs::read_to_string(dir.join(path)).unwrap(), text, "{path}");
    }
    assert!(!root.join("inc/extra").exists());
    fs::remove_dir_all(&dir).unwrap();
}

/// Compile commands made on another machine (`--path-map` for their folder, file and include
/// paths), with headers outside the repository shown as `@label/...` (`--include-root`).
#[test]
fn include_roots_and_path_map_place_outside_files_without_absolute_paths() {
    let dir = project(
        "roots",
        &[
            (
                "repo/main.cpp",
                "#include \"lib.h\"\n#include <more.h>\nint main() { return ext_fn(1) + more_fn(2); }\n",
            ),
            ("ext/lib.h", "inline int ext_fn(int n) { return n + 1; }\n"),
            (
                "sdk/more.h",
                "inline int more_fn(int n) { return n + 2; }\n",
            ),
        ],
    );
    let root = dir.join("repo");
    let old = if cfg!(windows) {
        "X:/atlas-old"
    } else {
        "/atlas-old"
    };
    let more = [
        format!("-I{old}/ext"),
        "-isystem".into(),
        format!("{old}/sdk"),
    ];
    let db = write_db(&root, &format!("{old}/repo"), &["main.cpp"], &more);
    let cache = Cache::open(&dir.join("cache")).unwrap();
    let extra = Extra {
        cache: Some(&cache),
        include_roots: vec![
            format!("ext={}", dir.join("ext").display()),
            fwd(&dir.join("sdk")),
        ],
        path_map: vec![format!("{old}={}", dir.display())],
        ..Extra::default()
    };
    let built = build(&root, &db, "none/", &extra);
    assert_eq!(built.report.skipped_units, 0);
    let expected = ["@ext/lib.h", "@sdk/more.h", "main.cpp"];
    assert_eq!(files(&built), BTreeSet::from(expected));
    let edges = calls(&built);
    assert!(edges.contains(&("main", "ext_fn", None)), "{edges:?}");
    assert!(edges.contains(&("main", "more_fn", None)), "{edges:?}");
    let data = serde_json::to_string(&built.atlas).unwrap();
    assert!(!data.contains("atlas-s2-roots") && !data.contains("atlas-old"));
    let ext_fn = built
        .atlas
        .base
        .functions
        .iter()
        .find(|f| f.name == "ext_fn");
    assert!(ext_fn.unwrap().code.contains("n + 1"));
    let again = build(&root, &db, "none/", &extra);
    assert_eq!(again.report.cache.unwrap().hits, 1);
    fs::remove_dir_all(&dir).unwrap();
}
