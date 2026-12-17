use super::system::directives;
use super::*;

/// The walk before the group cache (8dae45c): each unit follows its own `"local"` includes.
fn walk(
    file: &Path,
    dirs: &[PathBuf],
    cache: &mut BTreeMap<PathBuf, Vec<String>>,
) -> Option<BTreeSet<String>> {
    let scope = Scope::default();
    let mut queue = vec![(file.to_owned(), directives(file, true, &scope)?)];
    let mut visited = BTreeSet::from([file.to_owned()]);
    let mut headers = BTreeSet::new();
    while let Some((path, includes)) = queue.pop() {
        for inc in includes {
            let name = &inc[1..];
            if inc.starts_with('<') {
                if !matches!(name, "cassert" | "assert.h") {
                    headers.insert(name.to_owned());
                }
            } else if let Some(header) = std::iter::once(path.parent()?)
                .chain(dirs.iter().map(PathBuf::as_path))
                .map(|d| d.join(name))
                .find(|p| p.is_file())
            {
                let header = crate::paths::canonical(&header);
                if visited.insert(header.clone()) {
                    let includes = cache
                        .entry(header.clone())
                        .or_insert_with(|| directives(&header, false, &scope).unwrap_or_default());
                    queue.push((header, includes.clone()));
                }
            }
        }
    }
    Some(headers)
}

#[test]
fn group_cache_finds_what_each_walk_found() {
    let root = std::env::temp_dir().join(format!("atlas-cpp-pch-edges-{}", std::process::id()));
    let files = [
        // a cycle, entered from either end
        (
            "a.h",
            "#include \"b.h\"\n#include <vector>\n#include <cassert>\n",
        ),
        ("b.h", "#include \"a.h\"\n#include <map>\n"),
        ("cycle_a.cc", "#include \"a.h\"\n"),
        ("cycle_b.cc", "#include \"b.h\"\n"),
        // one name in two folders: each is found from the folder of the file that includes it
        ("x/util.h", "#include <set>\n"),
        ("x/one.h", "#include \"util.h\"\n"),
        ("y/util.h", "#include <list>\n"),
        ("y/two.h", "#include \"util.h\"\n"),
        ("one.cc", "#include \"x/one.h\"\n"),
        ("two.cc", "#include \"y/two.h\"\n"),
        // -I is searched before -isystem, whatever their order in the command
        ("inc/cfg.h", "#include <deque>\n"),
        ("sys/cfg.h", "#include <queue>\n"),
        ("sys/other.h", "#include \"cfg.h\"\n"),
        ("other.cc", "#include \"other.h\"\n"),
        ("cfg.cc", "#include \"cfg.h\"\n"),
    ];
    for (path, text) in files {
        fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
        fs::write(root.join(path), text).unwrap();
    }
    let args = ["-isystem", "sys", "-Iinc"].map(String::from);
    let dirs = search_dirs(&args, &root);
    let expected: [(&str, &[&str]); 6] = [
        ("cycle_a.cc", &["map", "vector"]),
        ("cycle_b.cc", &["map", "vector"]),
        ("one.cc", &["set"]),
        ("two.cc", &["list"]),
        ("other.cc", &["queue"]),
        ("cfg.cc", &["deque"]),
    ];
    // one group: its units share the cache, in this order
    let (mut seen, mut cache) = (HashMap::new(), BTreeMap::new());
    let scope = Scope::default();
    for (unit, headers) in expected {
        let file = root.join(unit);
        let found = candidates(&file, &dirs, &mut seen, &scope);
        assert_eq!(found, walk(&file, &dirs, &mut cache), "{unit}");
        assert_eq!(found, Some(headers.iter().map(|h| h.to_string()).collect()));
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn repo_isystem_header_not_marked_external_only() {
    let dir = std::env::temp_dir().join(format!("atlas-isystem-{}", std::process::id()));
    fs::create_dir_all(dir.join("inc")).unwrap();
    let header = dir.join("inc/real.hpp");
    fs::write(&header, "#pragma once\ninline int real() { return 1; }\n").unwrap();
    let units = ["a.cc", "b.cc"].map(|name| {
        let file = dir.join(name);
        fs::write(&file, "#include <real.hpp>\n").unwrap();
        Unit {
            file,
            dir: dir.clone(),
            args: ["clang++", "-isystem", "inc"].map(String::from).into(),
            outputs: vec![],
        }
    });
    let scope = Scope {
        root: crate::paths::canonical(&dir),
        ..Scope::default()
    };
    assert!(is_in_scope(&header, &scope));
    let prepared = prepare(&units, &scope);
    for i in 0..2 {
        assert!(
            prepared.deps[&i]
                .iter()
                .any(|p| scope.normalize(p) == scope.normalize(&header))
        );
        assert!(!prepared.is_external_only(i));
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn language_normalization_preserves_other_options() {
    let args = |s: &str| {
        s.split_ascii_whitespace()
            .map(String::from)
            .collect::<Vec<_>>()
    };
    let input = args("-xc -std=c++17 -Iinc -x c++");
    assert!(!is_c(Path::new("a.c"), &input));
    assert_eq!(normalize_pch_args(input), Some(args("-std=c++17 -Iinc")));
    for bad in [
        "-x",
        "-xc-header -xc",
        "-x c++-cpp-output",
        "-x objective-c",
        "-include-pch a",
        "-includea",
        "-imacros a",
    ] {
        assert!(normalize_pch_args(args(bad)).is_none(), "{bad}");
    }
    for flag in SEARCH.into_iter().chain([
        "-F",
        "-isysroot",
        "--sysroot",
        "-ivfsoverlay",
        "-B",
        "-resource-dir",
    ]) {
        assert!(has_relative_path_arg(&args(&format!("{flag} inc"))));
        assert!(!has_relative_path_arg(&[
            flag.into(),
            std::env::temp_dir().display().to_string()
        ]));
    }
    for arg in ["@rsp", "--sysroot=inc", "-Finc", "-resource-dir=inc"] {
        assert!(has_relative_path_arg(&args(arg)));
    }
}

#[test]
fn prefix_stops_at_context_changes_and_shortens_on_unsafe_headers() {
    let dir = std::env::temp_dir().join(format!("atlas-prefix-{}", std::process::id()));
    let inc = dir.join("inc");
    fs::create_dir_all(&inc).unwrap();
    let units = ["a", "b"].map(|name| {
        let parent = dir.join(name);
        fs::create_dir_all(&parent).unwrap();
        Unit {
            file: parent.join("unit.c"),
            dir: parent,
            args: vec![],
            outputs: vec![],
        }
    });
    let scope = Scope::default();
    let select = || {
        prefix::select_leading_prefix(&units, &[0, 1], std::slice::from_ref(&inc), &scope)
            .map(|m| m.text)
    };
    let write = |src: &str| {
        for unit in &units {
            fs::write(&unit.file, src).unwrap();
        }
    };
    fs::write(inc.join("z.h"), "/* license */ #pragma once").unwrap();
    let guard = "#ifndef A\n#define A\n#if 1\nint a;\n#endif\n#endif";
    fs::write(inc.join("a.h"), guard).unwrap();
    let first = "#include \"z.h\"\n#include <stddef.h>\n";
    let full = format!("{first}#include \"a.h\"\n");
    write(&format!("// license\n/* banner */ {full}"));
    assert_eq!(select().as_deref(), Some(full.as_str()));
    fs::write(units[0].dir.join("a.h"), "#pragma once").unwrap();
    assert_eq!(select().as_deref(), Some(first));
    fs::remove_file(units[0].dir.join("a.h")).unwrap();
    for bad in [
        format!("{guard}\nint outside;"),
        "#ifndef A\n#define A\n#else\nint x;\n#endif".into(),
        "#if 0\n#pragma once\n#endif".into(),
        "/* #pragma once */\nint a;".into(),
        "#pragma once\nint n = __COUNTER__;".into(),
        "#pragma once\nint n = __INCLUDE_LEVEL__;".into(),
        "#pragma once\nconst char *file = __BASE_FILE__;".into(),
    ] {
        fs::write(inc.join("a.h"), bad).unwrap();
        assert_eq!(select().as_deref(), Some(first));
    }
    for stop in [
        "#define A 1",
        "#undef A",
        "#if 1",
        "#pragma once",
        "#include HEADER",
        "namespace N {",
        "// comment \\",
        "int n;",
    ] {
        write(&format!("{stop}\n{first}"));
        assert_eq!(select(), None, "{stop}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn msvc_intrin_tax_guard_skips_only_libc_only_windows_c_system_pchs() {
    let scope_none = Scope::default();
    let scope_res = Scope {
        clang_resource_dir: Some(PathBuf::from("/clang/res")),
        ..Scope::default()
    };
    let no_args: [String; 0] = [];
    let with_res_arg = ["-resource-dir=/clang/res".to_owned()];
    let libc_only = [PathBuf::from("stdio.h"), PathBuf::from("stdlib.h")];
    let with_windows = [PathBuf::from("windows.h"), PathBuf::from("stdio.h")];
    let with_intrin = [PathBuf::from("intrin.h")];
    assert_eq!(
        c_system_pch_triggers_msvc_intrin_tax(
            true,
            false,
            &no_args,
            &scope_none,
            Some("/res"),
            &libc_only
        ),
        cfg!(windows)
    );
    assert!(!c_system_pch_triggers_msvc_intrin_tax(
        true,
        false,
        &with_res_arg,
        &scope_none,
        Some("/res"),
        &libc_only
    ));
    assert!(!c_system_pch_triggers_msvc_intrin_tax(
        true,
        false,
        &no_args,
        &scope_none,
        Some("/res"),
        &with_windows
    ));
    assert!(!c_system_pch_triggers_msvc_intrin_tax(
        true,
        false,
        &no_args,
        &scope_none,
        Some("/res"),
        &with_intrin
    ));
    assert!(!c_system_pch_triggers_msvc_intrin_tax(
        true,
        true,
        &no_args,
        &scope_none,
        Some("/res"),
        &libc_only
    ));
    assert!(!c_system_pch_triggers_msvc_intrin_tax(
        false,
        false,
        &no_args,
        &scope_none,
        Some("/res"),
        &libc_only
    ));
    assert!(!c_system_pch_triggers_msvc_intrin_tax(
        true,
        false,
        &no_args,
        &scope_res,
        Some("/res"),
        &libc_only
    ));
}

#[test]
fn recursive_prefix_matches_wrappers_and_filters_cycles_and_guard_leaks() {
    let dir = std::env::temp_dir().join(format!("atlas-rec-prefix-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let inc = dir.join("inc");
    fs::create_dir_all(&inc).unwrap();
    let files = [
        (
            "inc/common.h",
            "#pragma once\n#ifdef LEAK_GUARD\n#define BAD 1\n#endif\ninline int common_fn() { return 1; }\n",
        ),
        (
            "inc/a.h",
            "#ifndef A_H\n#define A_H\n#include \"common.h\"\nint a_decl();\n#endif\n",
        ),
        (
            "inc/b.h",
            "#pragma once\n#include \"common.h\"\nint b_decl();\n",
        ),
        (
            "inc/dirty.h",
            "#pragma once\nint early_decl;\n#include \"common.h\"\n",
        ),
        (
            "inc/macro.h",
            "#pragma once\n#define X 1\n#include \"common.h\"\n",
        ),
        (
            "inc/leak.h",
            "#ifndef LEAK_GUARD\n#define LEAK_GUARD\n#include \"common.h\"\n#endif\n",
        ),
        ("a.c", "#include \"a.h\"\nint a() { return common_fn(); }\n"),
        ("b.c", "#include \"b.h\"\nint b() { return common_fn(); }\n"),
        (
            "c.c",
            "#include \"common.h\"\nint c() { return common_fn(); }\n",
        ),
        (
            "dirty.c",
            "#include \"dirty.h\"\nint d() { return common_fn(); }\n",
        ),
        (
            "macro.c",
            "#include \"macro.h\"\nint m() { return common_fn(); }\n",
        ),
        (
            "leak.c",
            "#include \"leak.h\"\nint l() { return common_fn(); }\n",
        ),
    ];
    for (rel, text) in files {
        fs::write(dir.join(rel), text).unwrap();
    }
    let scope = Scope {
        root: crate::paths::canonical(&dir),
        ..Scope::default()
    };
    let units: Vec<Unit> = ["a.c", "b.c", "c.c", "dirty.c", "macro.c", "leak.c"]
        .into_iter()
        .map(|f| Unit {
            file: scope.root.join(f),
            dir: scope.root.clone(),
            args: vec!["clang".into(), "-I".into(), inc.display().to_string()],
            outputs: vec![],
        })
        .collect();
    let idx: Vec<usize> = (0..units.len()).collect();
    let found = prefix::select_leading_prefix(&units, &idx, std::slice::from_ref(&inc), &scope)
        .expect("recursive prefix matches");
    assert_eq!(found.text, "#include \"common.h\"\n");
    // dirty.c (3) and macro.c (4) stop before common.h; a.c (0), b.c (1), c.c (2), leak.c (5) match
    assert_eq!(found.matches, vec![0, 1, 2, 5]);
    // Post-PCH wrapper filter drops leak.c (5) because common.h mentions LEAK_GUARD,
    // and drops a.c (0) if inc/a.h were in PCH deps (cycle back to wrapper).
    let deps = vec![scope.normalize(&inc.join("common.h"))];
    let safe = prefix::filter_safe_wrappers(&found.matches, &found.wrappers, &deps, &scope);
    assert_eq!(safe, vec![0, 1, 2]);
    let deps_cycle = vec![
        scope.normalize(&inc.join("common.h")),
        scope.normalize(&inc.join("a.h")),
    ];
    let safe_cycle =
        prefix::filter_safe_wrappers(&found.matches, &found.wrappers, &deps_cycle, &scope);
    assert_eq!(safe_cycle, vec![1, 2]);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cluster_pch_selects_isolated_headers_and_rejects_macro_leaks_and_undefs() {
    let dir = std::env::temp_dir().join(format!("atlas-cluster-unit-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let inc = dir.join("inc");
    fs::create_dir_all(&inc).unwrap();
    let pad = "// ".to_owned() + &"x".repeat(70 * 1024) + "\n";
    let files = [
        (
            "inc/core.hpp",
            format!("#pragma once\n#include \"priv_helper.inc\"\n{pad}inline int core() {{ return 1; }}\n"),
        ),
        ("inc/priv_helper.inc", "inline int helper_priv() { return 2; }\n".into()),
        (
            "inc/cfg.hpp",
            "#pragma once\n#define API_V2 1\n".into(),
        ),
        (
            "inc/api.hpp",
            format!("#pragma once\n{pad}#ifdef API_V2\ninline int api() {{ return 2; }}\n#else\ninline int api() {{ return 1; }}\n#endif\n"),
        ),
        ("inc/a.hpp", "#pragma once\ninline int a_only() { return 1; }\n".into()),
        ("inc/b.hpp", "#pragma once\ninline int b_only() { return 2; }\n".into()),
        ("inc/c.hpp", "#pragma once\ninline int c_only() { return 3; }\n".into()),
        ("a.cc", "#include \"a.hpp\"\n#include \"cfg.hpp\"\n#include \"api.hpp\"\n#include \"core.hpp\"\nint fa() { return core() + api(); }\n".into()),
        ("b.cc", "#include \"b.hpp\"\n#include \"api.hpp\"\n#include \"core.hpp\"\nint fb() { return core() + api(); }\n".into()),
        ("c.cc", "#include \"c.hpp\"\n#include \"api.hpp\"\n#include \"core.hpp\"\nint fc() { return core() + api(); }\n".into()),
        ("undef.cc", "#include \"core.hpp\"\n#undef NDEBUG\nint fu() { return core(); }\n".into()),
        ("middef.cc", "#include \"a.hpp\"\n#define X 1\n#include \"core.hpp\"\nint fm() { return core(); }\n".into()),
    ];
    for (rel, text) in files {
        fs::write(dir.join(rel), text).unwrap();
    }
    let scope = Scope {
        root: crate::paths::canonical(&dir),
        fast_pch: true,
        ..Scope::default()
    };
    let args = vec![
        "-std=c++17".into(),
        "-DNDEBUG".into(),
        "-I".into(),
        inc.display().to_string(),
    ];
    let units: Vec<Unit> = ["a.cc", "b.cc", "c.cc", "undef.cc", "middef.cc"]
        .into_iter()
        .map(|f| Unit {
            file: scope.root.join(f),
            dir: scope.root.clone(),
            args: args.clone(),
            outputs: vec![],
        })
        .collect();
    let idx: Vec<usize> = (0..units.len()).collect();
    let plans = cluster::select_clusters(&units, &idx, std::slice::from_ref(&inc), &args, &scope);
    assert_eq!(plans.len(), 1);
    // undef.cc (3) and middef.cc (4) are disqualified; a.cc, b.cc, c.cc cluster on core.hpp only.
    // api.hpp is rejected because cfg.hpp defines API_V2 tested by api.hpp!
    assert_eq!(plans[0].matches, vec![0, 1, 2]);
    assert_eq!(plans[0].text, "#include \"core.hpp\"\n");
    fs::remove_dir_all(dir).unwrap();
}

/// `files` written under a fresh temporary folder (the scope's root, `--fast-pch` on), and a unit
/// for each of `tus` run there with `args`.
fn fixture(
    name: &str,
    files: &[(String, String)],
    tus: &[String],
    args: &[&str],
) -> (Scope, Vec<Unit>) {
    let dir = std::env::temp_dir().join(format!("atlas-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    for (rel, text) in files {
        fs::create_dir_all(dir.join(rel).parent().unwrap()).unwrap();
        fs::write(dir.join(rel), text).unwrap();
    }
    let scope = Scope {
        root: crate::paths::canonical(&dir),
        fast_pch: true,
        no_ir: true,
        ..Scope::default()
    };
    let units = tus
        .iter()
        .map(|f| Unit {
            file: scope.root.join(f),
            dir: scope.root.clone(),
            args: args.iter().map(|a| a.to_string()).collect(),
            outputs: vec![],
        })
        .collect();
    (scope, units)
}

fn pad(kib: usize) -> String {
    format!("// {}\n", "x".repeat(kib * 1024))
}

fn file_set(pairs: &[(&str, String)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(p, t)| (p.to_string(), t.clone()))
        .collect()
}

#[test]
fn linker_modes_are_not_relative_paths() {
    let args = |s: &str| {
        s.split_ascii_whitespace()
            .map(String::from)
            .collect::<Vec<_>>()
    };
    assert!(!has_relative_path_arg(&args(
        "-Bstatic -Bdynamic -Bsymbolic -Bsymbolic-functions"
    )));
    assert!(has_relative_path_arg(&args("-Bstatic -Btools")));
}

#[test]
fn intersect_weighted_sum_matches_the_built_intersection() {
    let weights: Vec<usize> = (1..=130).collect();
    let (mut a, mut b) = (cluster::BitSet::new(130), cluster::BitSet::new(130));
    for i in [0, 3, 64, 65, 127, 129] {
        a.set(i);
    }
    for i in [3, 5, 65, 100, 129] {
        b.set(i);
    }
    assert_eq!(a.intersect_weighted_sum(&b, &weights), 4 + 66 + 130);
    assert_eq!(
        a.intersect_weighted_sum(&b, &weights),
        a.intersect(&b).weighted_sum(&weights)
    );
}

#[test]
fn macro_isolation_repeats_until_nothing_more_leaves() {
    // a.hpp tests N, which the units define; dropping it drops d.hpp (unguarded, so never hoisted
    // itself) from the PCH, and with it the M that b.hpp tests: b.hpp has to go too.
    let files = file_set(&[
        (
            "inc/a.hpp",
            format!(
                "#pragma once\n#include \"d.hpp\"\n#ifdef N\n#endif\n{}",
                pad(70)
            ),
        ),
        ("inc/d.hpp", "#define M 1\n".into()),
        (
            "inc/b.hpp",
            format!("#pragma once\n#ifdef M\n#endif\n{}", pad(70)),
        ),
        ("inc/c.hpp", format!("#pragma once\n{}", pad(70))),
    ]);
    let tus: Vec<String> = (0..3).map(|i| format!("u{i}.cc")).collect();
    let tu = "#include \"a.hpp\"\n#include \"b.hpp\"\n#include \"c.hpp\"\n#define N 1\n";
    let files = [
        files,
        tus.iter().map(|t| (t.clone(), tu.to_owned())).collect(),
    ]
    .concat();
    let (scope, units) = fixture("fixed-point", &files, &tus, &["clang++", "-I", "inc"]);
    let dirs = [scope.root.join("inc")];
    let plans = cluster::select_clusters(&units, &[0, 1, 2], &dirs, &units[0].args, &scope);
    assert_eq!(plans.len(), 1);
    assert_eq!(plans[0].text, "#include \"c.hpp\"\n");
    fs::remove_dir_all(&scope.root).unwrap();
}

#[test]
fn clusters_are_filtered_before_the_cluster_limit() {
    // nine clusters; the largest one's header tests a macro its units define, so it is dropped and
    // the eight others all get a PCH
    let mut files = Vec::new();
    let mut tus = Vec::new();
    for k in 0..9 {
        let test = if k == 8 { "#ifdef BAD\n#endif\n" } else { "" };
        let header = format!("#pragma once\n{test}{}", pad(70 + k));
        files.push((format!("inc/h{k}.hpp"), header));
        for j in 0..3 {
            let define = if k == 8 { "#define BAD 1\n" } else { "" };
            tus.push(format!("u{k}_{j}.cc"));
            files.push((
                tus.last().unwrap().clone(),
                format!("#include \"h{k}.hpp\"\n{define}"),
            ));
        }
    }
    let (scope, units) = fixture("truncate", &files, &tus, &["clang++", "-I", "inc"]);
    let dirs = [scope.root.join("inc")];
    let idx: Vec<usize> = (0..units.len()).collect();
    let plans = cluster::select_clusters(&units, &idx, &dirs, &units[0].args, &scope);
    assert_eq!(plans.len(), 8);
    assert!(plans.iter().all(|p| p.matches.iter().all(|&i| i < 24)));
    fs::remove_dir_all(&scope.root).unwrap();
}

#[test]
fn cluster_pch_follows_angled_includes_in_include_order() {
    // <a.hpp> skips the -iquote folder's decoy; a.hpp (through d.hpp) defines the M b.hpp tests,
    // so the PCH includes it first, as the units do
    let files = file_set(&[
        ("q/a.hpp", "int decoy;\n".into()),
        ("inc/a.hpp", "#pragma once\n#include \"d.hpp\"\n".into()),
        ("inc/d.hpp", "#pragma once\n#define M 1\n".into()),
        (
            "inc/b.hpp",
            format!("#pragma once\n#ifdef M\n#endif\n{}", pad(70)),
        ),
    ]);
    let tus: Vec<String> = (0..3).map(|i| format!("u{i}.cc")).collect();
    let tu = "#include <a.hpp>\n#include \"b.hpp\"\n";
    let files = [
        files,
        tus.iter().map(|t| (t.clone(), tu.to_owned())).collect(),
    ]
    .concat();
    let args = ["clang++", "-iquote", "q", "-I", "inc"];
    let (scope, units) = fixture("angled", &files, &tus, &args);
    let dirs = [scope.root.join("q"), scope.root.join("inc")];
    let plans = cluster::select_clusters(&units, &[0, 1, 2], &dirs, &units[0].args, &scope);
    assert_eq!(plans.len(), 1);
    assert_eq!(plans[0].text, "#include <a.hpp>\n#include \"b.hpp\"\n");
    fs::remove_dir_all(&scope.root).unwrap();
}

#[test]
fn every_unit_is_published_once_whatever_the_jobs() {
    let files = file_set(&[
        (
            "inc/a.hpp",
            "#pragma once\ninline int a() { return 1; }\n".into(),
        ),
        ("inc/b0.hpp", "#pragma once\n".into()),
        ("inc/b1.hpp", "#pragma once\n".into()),
        ("inc/b2.hpp", "#pragma once\n".into()),
        (
            "inc/big.hpp",
            format!(
                "#pragma once\n{}inline int big() {{ return 2; }}\n",
                pad(70)
            ),
        ),
        (
            "p0.cc",
            "#include \"a.hpp\"\nint p0() { return a(); }\n".into(),
        ),
        (
            "p1.cc",
            "#include \"a.hpp\"\nint p1() { return a(); }\n".into(),
        ),
        (
            "c0.cc",
            "#include \"b0.hpp\"\n#include \"big.hpp\"\n".into(),
        ),
        (
            "c1.cc",
            "#include \"b1.hpp\"\n#include \"big.hpp\"\n".into(),
        ),
        (
            "c2.cc",
            "#include \"b2.hpp\"\n#include \"big.hpp\"\n".into(),
        ),
        ("s0.cc", "#include <stddef.h>\nint s0;\n".into()),
        ("s1.cc", "#include <stddef.h>\nint s1;\n".into()),
        ("lone.cc", "int lone;\n".into()),
    ]);
    let tus: Vec<String> = ["p0", "p1", "c0", "c1", "c2", "s0", "s1", "lone"]
        .map(|t| format!("{t}.cc"))
        .into();
    let (scope, mut units) = fixture("publish", &files, &tus, &["clang++", "-I", "inc"]);
    units[7].args.push("-DALONE".into());
    for jobs in [1, 2] {
        let lots = Mutex::new(Vec::new());
        let built = build_with(&units, &scope, &BuildOpts { jobs }, &|lot, pch| {
            lots.lock().unwrap().push((lot.to_vec(), pch.is_some()));
        });
        drop(built);
        let lots = lots.into_inner().unwrap();
        let mut seen: Vec<usize> = lots.iter().flat_map(|(lot, _)| lot.clone()).collect();
        seen.sort_unstable();
        assert_eq!(
            seen,
            (0..units.len()).collect::<Vec<_>>(),
            "jobs {jobs}: {lots:?}"
        );
        assert!(
            lots.iter().any(|(lot, pch)| *pch && !lot.is_empty()),
            "{lots:?}"
        );
    }
    fs::remove_dir_all(&scope.root).unwrap();
}

#[test]
fn permits_bound_concurrent_pch_builds() {
    for jobs in [1, 2] {
        let permits = Permits::new(jobs);
        let (active, peak) = (AtomicUsize::new(0), AtomicUsize::new(0));
        std::thread::scope(|s| {
            for _ in 0..6 {
                s.spawn(|| {
                    let _permit = permits.acquire();
                    let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(now, Ordering::SeqCst);
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    active.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        assert_eq!(peak.into_inner(), jobs);
    }
}
