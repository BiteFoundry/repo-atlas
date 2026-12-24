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
    let dirs = search_dirs(&args, &root, false).all;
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
            prepared.pchs[&i]
                .deps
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
        "-include-pcha",
    ] {
        assert!(normalize_pch_args(args(bad)).is_none(), "{bad}");
    }
    // forced includes go into the PCH
    let forced = args("-includea -include b -imacros c");
    assert_eq!(normalize_pch_args(forced.clone()), Some(forced));
    for flag in SEARCH.into_iter().chain([
        "-F",
        "-isysroot",
        "--sysroot",
        "-ivfsoverlay",
        "-B",
        "-resource-dir",
        "-include",
        "-imacros",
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
        prefix::select_leading_prefix(&units, &[0, 1], std::slice::from_ref(&inc), &[], &scope)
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
    let found =
        prefix::select_leading_prefix(&units, &idx, std::slice::from_ref(&inc), &[], &scope)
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
    let plans = cluster::select_clusters(
        &units,
        &idx,
        &search_dirs(&args, &scope.root, false),
        &args,
        &scope,
        &BTreeSet::new(),
    );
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
    let dirs = search_dirs(&units[0].args, &scope.root, false);
    let plans = cluster::select_clusters(
        &units,
        &[0, 1, 2],
        &dirs,
        &units[0].args,
        &scope,
        &BTreeSet::new(),
    );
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
    let dirs = search_dirs(&units[0].args, &scope.root, false);
    let idx: Vec<usize> = (0..units.len()).collect();
    let plans = cluster::select_clusters(
        &units,
        &idx,
        &dirs,
        &units[0].args,
        &scope,
        &BTreeSet::new(),
    );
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
    let dirs = search_dirs(&units[0].args, &scope.root, false);
    let plans = cluster::select_clusters(
        &units,
        &[0, 1, 2],
        &dirs,
        &units[0].args,
        &scope,
        &BTreeSet::new(),
    );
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
        let built = build_with(
            &units,
            &scope,
            &BuildOpts {
                permits: &Permits::new(jobs),
                store: None,
                worker: None,
                active: None,
                warm_only: false,
                progress: None,
            },
            &|lot, pch| {
                lots.lock().unwrap().push((lot.to_vec(), pch.is_some()));
            },
        );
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

/// Builds `units` against `store`: the PCHs published, by the units they serve.
fn stored_build(units: &[Unit], scope: &Scope, store: &Store) -> Vec<(Vec<usize>, Arc<Pch>)> {
    let got = Mutex::new(Vec::new());
    let opts = BuildOpts {
        permits: &Permits::new(2),
        store: Some(store),
        worker: None,
        active: None,
        warm_only: false,
        progress: None,
    };
    let built = build_with(units, scope, &opts, &|lot, pch| {
        let lot = lot.to_vec();
        got.lock().unwrap().extend(pch.map(|p| (lot, p)));
    });
    drop(built);
    let mut got = got.into_inner().unwrap();
    got.sort_by_key(|(lot, _)| lot.clone());
    got
}

#[test]
fn stored_pchs_serve_later_builds_until_an_input_changes() {
    let files = file_set(&[
        (
            "inc/common.h",
            "#pragma once\nint common() { return 0; }\n".into(),
        ),
        (
            "a.cc",
            "#include \"common.h\"\nint a() { return 1; }\n".into(),
        ),
        (
            "b.cc",
            "#include \"common.h\"\nint b() { return 2; }\n".into(),
        ),
    ]);
    let tus = ["a.cc", "b.cc"].map(String::from);
    let (scope, units) = fixture("store", &files, &tus, &["clang++", "-I", "inc"]);
    let store = Store::new(&scope.root.join("cache"), "test");
    let first = stored_build(&units, &scope, &store);
    assert_eq!(first.len(), 1, "one prefix PCH");
    let generation = first[0].1.generation_id.expect("stored");
    let stored = store.pch_path(&generation);
    assert!(
        stored.is_file() && first[0].1.path != stored,
        "built apart, then kept"
    );
    let hit = stored_build(&units, &scope, &store);
    assert_eq!(
        (hit[0].1.generation_id, &hit[0].1.path),
        (Some(generation), &stored)
    );
    // a unit alone builds none: it takes the stored PCH, and retries without it on an error
    let alone = stored_build(&units[..1], &scope, &store);
    assert_eq!(alone[0].1.generation_id, Some(generation));
    assert!(alone[0].1.retry_on_error);
    let mut pch_unit = units[0].clone();
    use_pch(&mut pch_unit.args, &alone[0].1);
    let _guard = crate::lock();
    let parser = crate::parse::Parser::new().unwrap();
    let tu = parser.parse_with_opts(&pch_unit, &scope, parse_opts(Some(&alone[0].1), false));
    assert_eq!((tu.failed, tu.error_count), (None, 0), "{:?}", tu.errors);
    fs::write(
        scope.root.join("inc/common.h"),
        "#pragma once\nint changed;\n",
    )
    .unwrap();
    let rebuilt = stored_build(&units, &scope, &store);
    assert_ne!(rebuilt[0].1.generation_id, Some(generation));
    assert!(stored.is_file(), "a generation is never written again");
    fs::remove_dir_all(&scope.root).unwrap();
}

#[test]
fn clusters_chain_on_the_prefix_and_follow_its_generation() {
    let mut files = vec![("inc/pre.h", "#pragma once\nint pre;\n".to_owned())];
    let mut tus = Vec::new();
    for (k, big) in ["big1", "big2"].iter().enumerate() {
        let header = format!("#pragma once\nint {big}();\n{}", pad(70));
        files.push((["inc/", big, ".hpp"].concat().leak(), header));
        for j in 0..3 {
            tus.push(format!("u{k}{j}.cc"));
            let text = format!("#include \"pre.h\"\nint u{k}{j}();\n#include \"{big}.hpp\"\n");
            files.push((tus.last().unwrap().clone().leak(), text));
        }
    }
    let files = file_set(
        &files
            .iter()
            .map(|(p, t)| (*p, t.clone()))
            .collect::<Vec<_>>(),
    );
    let (scope, units) = fixture("chain", &files, &tus, &["clang++", "-I", "inc"]);
    let store = Store::new(&scope.root.join("cache"), "test");
    let chained = |got: &[(Vec<usize>, Arc<Pch>)]| {
        let children: Vec<_> = got
            .iter()
            .filter(|(_, p)| p.parent_generation_id.is_some())
            .collect();
        assert_eq!(children.len(), 2, "a cluster on the prefix per header");
        children
            .iter()
            .map(|(_, p)| p.parent_generation_id)
            .collect::<Vec<_>>()
    };
    let parents = chained(&stored_build(&units, &scope, &store));
    fs::write(scope.root.join("inc/pre.h"), "#pragma once\nint pre2;\n").unwrap();
    let again = chained(&stored_build(&units, &scope, &store));
    assert_ne!(again, parents, "a new base, new children");
    let hit = stored_build(&units, &scope, &store);
    assert_eq!(chained(&hit), again);
    let (lot, pch) = hit
        .iter()
        .find(|(_, p)| p.parent_generation_id.is_some())
        .unwrap();
    let mut unit = units[lot[0]].clone();
    use_pch(&mut unit.args, pch);
    let _guard = crate::lock();
    let parser = crate::parse::Parser::new().unwrap();
    let tu = parser.parse_with_opts(&unit, &scope, parse_opts(Some(pch), false));
    assert_eq!((tu.failed, tu.error_count), (None, 0), "{:?}", tu.errors);
    fs::remove_dir_all(&scope.root).unwrap();
}

/// A group of twelve units: six whose leading `pre.h` is a prefix, with a cluster chained on it
/// for each of `big1.hpp` and `big2.hpp`; then six with system headers, in two passes.
fn composite(name: &str) -> (Scope, Vec<Unit>) {
    let mut files = vec![(
        "inc/pre.h".to_owned(),
        "#pragma once\nint pre;\n".to_owned(),
    )];
    let mut tus = Vec::new();
    for (k, big) in ["big1", "big2"].iter().enumerate() {
        let header = format!("#pragma once\nint {big}();\n{}", pad(70));
        files.push((format!("inc/{big}.hpp"), header));
        for j in 0..3 {
            tus.push(format!("u{k}{j}.cc"));
            let text = format!("#include \"pre.h\"\nint u{k}{j}();\n#include \"{big}.hpp\"\n");
            files.push((tus.last().unwrap().clone(), text));
        }
    }
    for s in 0..6 {
        tus.push(format!("s{s}.cc"));
        let other = if s < 4 { "stdint.h" } else { "limits.h" };
        let text = format!("#include <stddef.h>\n#include <{other}>\nint s{s};\n");
        files.push((tus.last().unwrap().clone(), text));
    }
    fixture(name, &files, &tus, &["clang++", "-I", "inc"])
}

/// Builds the `active` units of `units` against `store`, each handed on once: the PCH it takes.
fn active_build(
    units: &[Unit],
    scope: &Scope,
    store: &Store,
    active: Option<&[bool]>,
) -> BTreeMap<usize, Option<Arc<Pch>>> {
    let got = Mutex::new(BTreeMap::new());
    let opts = BuildOpts {
        permits: &Permits::new(2),
        store: Some(store),
        worker: None,
        active,
        warm_only: false,
        progress: None,
    };
    let built = build_with(units, scope, &opts, &|lot, pch| {
        let mut got = got.lock().unwrap();
        for &i in lot {
            assert!(got.insert(i, pch.clone()).is_none(), "unit {i} twice");
        }
    });
    drop(built);
    let got = got.into_inner().unwrap();
    let want = (0..units.len()).filter(|&i| is_active(active, i));
    assert!(got.keys().copied().eq(want), "{:?}", got.keys());
    got
}

fn generations(got: &BTreeMap<usize, Option<Arc<Pch>>>) -> BTreeMap<usize, Option<[u8; 32]>> {
    let generation = |p: &Option<Arc<Pch>>| p.as_ref().and_then(|p| p.generation_id);
    got.iter().map(|(&i, p)| (i, generation(p))).collect()
}

/// The files of the store beside `cache`, with their times.
fn store_files(cache: &Path) -> Vec<(PathBuf, std::time::SystemTime)> {
    let mut dir = cache.as_os_str().to_owned();
    dir.push("-pch");
    let entries = fs::read_dir(PathBuf::from(dir))
        .into_iter()
        .flatten()
        .flatten();
    let mut files: Vec<_> = entries
        .map(|e| (e.path(), e.metadata().unwrap().modified().unwrap()))
        .collect();
    files.sort();
    files
}

#[test]
fn a_build_of_some_units_takes_the_pchs_a_build_of_all_made() {
    let (scope, units) = composite("partial");
    let cache = scope.root.join("cache");
    let store = Store::new(&cache, "test");
    let all = active_build(&units, &scope, &store, None);
    let warmed = generations(&all);
    // a cluster on the prefix for each big header, and two system passes
    assert!(warmed.values().all(Option::is_some), "{warmed:?}");
    let distinct: BTreeSet<_> = warmed.values().collect();
    assert_eq!(distinct.len(), 4, "{warmed:?}");
    assert!(all[&0].as_ref().unwrap().parent_generation_id.is_some());
    let files = store_files(&cache);
    let n = units.len();
    let mut masks: Vec<Vec<bool>> = Vec::new();
    for k in 0..4 {
        // the shards of `--shard-by mod`, and runs of three as `--shard-by group` cuts them
        masks.push((0..n).map(|i| i % 4 == k).collect());
        masks.push((0..n).map(|i| i / 3 == k).collect());
    }
    // incremental builds: one unit changed, two
    masks.push((0..n).map(|i| i == 4).collect());
    masks.push((0..n).map(|i| i == 0 || i == 11).collect());
    for active in &masks {
        let got = generations(&active_build(&units, &scope, &store, Some(active)));
        let want: BTreeMap<_, _> = (warmed.iter())
            .filter(|&(&i, _)| active[i])
            .map(|(&i, &g)| (i, g))
            .collect();
        assert_eq!(got, want, "{active:?}");
        assert_eq!(store_files(&cache), files, "a PCH built for {active:?}");
    }
    fs::remove_dir_all(&scope.root).unwrap();
}

#[test]
fn a_build_of_some_units_compiles_no_pch_for_one_of_them_or_none() {
    let (scope, units) = composite("partial-cold");
    let cache = scope.root.join("cache");
    let store = Store::new(&cache, "test");
    let one: Vec<bool> = (0..units.len()).map(|i| i == 0).collect();
    let got = active_build(&units, &scope, &store, Some(&one));
    assert!(got[&0].is_none());
    assert!(store_files(&cache).is_empty());
    // none of the prefix's units: no prefix is compiled, and the system units share one PCH
    let system: Vec<bool> = (0..units.len()).map(|i| (6..10).contains(&i)).collect();
    let got = generations(&active_build(&units, &scope, &store, Some(&system)));
    let shared: BTreeSet<_> = got.values().collect();
    assert!(shared.len() == 1 && got[&6].is_some(), "{got:?}");
    let pchs = (store_files(&cache).iter())
        .filter(|(p, _)| p.extension().is_some_and(|e| e == "pch"))
        .count();
    assert_eq!(pchs, 1);
    fs::remove_dir_all(&scope.root).unwrap();
}

#[test]
fn forced_includes_fold_into_the_pch_and_stay_roots() {
    // twice.h has no guard: forced twice, it reads both halves
    let twice = "#ifdef SEEN\nint second() { return 2; }\n#else\n#define SEEN\nint first() { return 1; }\n#endif\n";
    let files = file_set(&[
        (
            "inc/common.h",
            "#pragma once\nint common() { return 0; }\n".into(),
        ),
        ("inc/a.h", "int fa() { return 3; }\n".into()),
        ("inc/twice.h", twice.into()),
        (
            "u0.cc",
            "#include \"common.h\"\nint u0() { return first(); }\n".into(),
        ),
        (
            "u1.cc",
            "#include \"common.h\"\nint u1() { return second(); }\n".into(),
        ),
    ]);
    let tus = ["u0.cc", "u1.cc"].map(String::from);
    let args = [
        "clang++",
        "-I",
        "inc",
        "-include",
        "inc/a.h",
        "-includeinc/twice.h",
    ];
    let args = [&args[..], &["-include", "inc/twice.h"]].concat();
    let (scope, units) = fixture("fold", &files, &tus, &args);
    let prepared = prepare(&units, &scope);
    let _guard = crate::lock();
    let parser = crate::parse::Parser::new().unwrap();
    for (i, unit) in units.iter().enumerate() {
        assert!(
            prepared.pch(i).is_some(),
            "the forced includes are in the PCH"
        );
        let opts = parse_opts(prepared.pch(i), false);
        let mut on = parser.parse_with_opts(&prepared.units[i], &scope, opts);
        let mut off = parser.parse_with_opts(unit, &scope, ParseOpts::default());
        prepared.includes(i, &mut on.includes);
        prepared.includes(i, &mut off.includes);
        assert_eq!(off, on);
        let names: Vec<&str> = on.defs.iter().map(|d| d.name.as_str()).collect();
        for name in ["fa", "first", "second", "common"] {
            assert!(names.contains(&name), "{name}: {names:?}");
        }
    }
    let off = parser.parse_with_opts(&units[0], &scope, ParseOpts::default());
    for root in ["a.h", "twice.h"] {
        assert!(
            off.includes.iter().any(|p| p.ends_with(root)),
            "{root}: {:?}",
            off.includes
        );
    }
    drop(prepared);
    fs::remove_dir_all(&scope.root).unwrap();
}

#[test]
fn a_pch_with_an_excluded_input_makes_the_unit_want_ir_unless_its_ir_is_skipped() {
    let files = file_set(&[("a.cc", "int a() { return 1; }\n".into())]);
    let tus = ["a.cc".to_owned()];
    let (mut scope, units) = fixture("excluded-ir", &files, &tus, &["clang++"]);
    scope.no_ir = false;
    let _guard = crate::lock();
    let parser = crate::parse::Parser::new().unwrap();
    let parse = |pch_has_excluded, skip_ir| {
        let opts = ParseOpts {
            pch_has_excluded,
            skip_ir,
            ..ParseOpts::default()
        };
        let tu = parser.parse_with_opts(&units[0], &scope, opts);
        (tu.ir.is_some() || tu.ir_error.is_some(), tu.ir_skipped)
    };
    assert_eq!(parse(false, false), (false, false));
    assert_eq!(parse(true, false), (true, false));
    // a unit only tests compile: no IR, and none missed
    assert_eq!(parse(true, true), (false, false));
    fs::remove_dir_all(&scope.root).unwrap();
}

#[test]
fn the_search_environment_follows_the_platform() {
    let env = |n: &str| (n != "C_INCLUDE_PATH").then(|| format!("{n}=x"));
    let args = |s: &str| {
        s.split_ascii_whitespace()
            .map(String::from)
            .collect::<Vec<_>>()
    };
    let names = |a: &str, windows, macos| {
        let set = search_env_with(&args(a), windows, macos, env);
        set.into_iter().map(|(n, _)| n).collect::<Vec<_>>()
    };
    let common = [
        "CPATH",
        "CPLUS_INCLUDE_PATH",
        "OBJC_INCLUDE_PATH",
        "OBJCPLUS_INCLUDE_PATH",
    ];
    assert_eq!(names("-Ia", false, false), common);
    let msvc = names("/external:env:VCPKG", true, false);
    assert_eq!(msvc[4..], ["INCLUDE", "EXTERNAL_INCLUDE", "VCPKG"]);
    assert_eq!(names("-Ia", false, true).last().unwrap(), "SDKROOT");
    assert_eq!(names("-isysroot /sdk", false, true), common);
}

#[test]
fn a_macro_defined_only_after_the_header_that_tests_it_leaves_the_header_in_the_cluster() {
    let api = format!(
        "#pragma once\n{}#ifdef API_V2\nint api();\n#endif\n",
        pad(70)
    );
    let files = file_set(&[
        ("inc/api.hpp", api),
        ("inc/cfg.hpp", "#pragma once\n#define API_V2 1\n".into()),
        (
            "a.cc",
            "#include \"api.hpp\"\n#include \"cfg.hpp\"\nint fa();\n".into(),
        ),
        ("b.cc", "#include \"api.hpp\"\nint fb();\n".into()),
        ("c.cc", "#include \"api.hpp\"\nint fc();\n".into()),
    ]);
    let tus = ["a.cc", "b.cc", "c.cc"].map(String::from);
    let (scope, units) = fixture("late-define", &files, &tus, &["clang++", "-I", "inc"]);
    let inc = search_dirs(&units[0].args, &scope.root, false);
    let none = BTreeSet::new();
    let plans = cluster::select_clusters(&units, &[0, 1, 2], &inc, &units[0].args, &scope, &none);
    assert_eq!(plans.len(), 1);
    assert_eq!(plans[0].matches, [0, 1, 2]);
    assert_eq!(plans[0].text, "#include \"api.hpp\"\n");
    fs::remove_dir_all(&scope.root).unwrap();
}

#[test]
fn search_folders_come_in_the_order_clang_reads_them() {
    let root = std::env::temp_dir().join(format!("atlas-search-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let args = [
        "-idirafter",
        "after",
        "-isystem-after",
        "sysafter",
        "-isystem-afterjoined",
        "-isystem",
        "sys",
        "-Iinc",
        "-iquote",
        "q",
    ]
    .map(String::from);
    let env = |c_mode| {
        search_dirs_with(&args, &root, c_mode, |name| match name {
            "CPATH" => Some("cpath".into()),
            "C_INCLUDE_PATH" => Some("c".into()),
            "CPLUS_INCLUDE_PATH" => Some("cxx".into()),
            _ => None,
        })
    };
    for (c_mode, lang) in [(false, "cxx"), (true, "c")] {
        // A39: `-isystem-after` is ignored by Clang in C/C++ driver mode, so it is excluded from
        // active search directories while still consuming its separate operand cleanly.
        let order = ["q", "inc", "cpath", "sys", lang, "after"];
        assert_eq!(env(c_mode).all, order.map(|d| root.join(d)));
        assert_eq!(env(c_mode).of("<x.h>")[0], root.join("inc"));
    }
    assert_eq!(
        search_dirs_with(&args[..2], &root, false, |_| Some(String::new()))
            .all
            .len(),
        1
    );
    // one name in several folders: an explicit -isystem wins over the language's variable
    for dir in ["after", "cxx", "sys", "cpath"] {
        fs::create_dir_all(root.join(dir)).unwrap();
        fs::write(root.join(dir).join("which.h"), "").unwrap();
        let dirs = env(false);
        let found = dirs.places(None, "<which.h>").find(|p| p.is_file());
        assert_eq!(found, Some(root.join(dir).join("which.h")));
    }
    // Relative CPATH resolves against the process working directory, not the unit's CDB directory.
    let proc_cwd = root.join("proc_cwd");
    let split = search_dirs_in(&["-Iinc".into()], &root, &proc_cwd, false, |name| {
        (name == "CPATH").then(|| "envinc".into())
    });
    assert_eq!(split.all, [root.join("inc"), proc_cwd.join("envinc")]);
    // Nested system header under Windows SDK (`.../Include/10.0.22621.0/ucrt/sys/stat.h`)
    // is watched in both the computed-includer dir and explicit search dirs.
    let sdk_hdr = root.join("sdk/Include/10.0.22621.0/ucrt/sys/stat.h");
    let early = root.join("early");
    let inc = root.join("inc");
    let computed = BTreeSet::from([inc.as_path()]);
    let search = search_dirs_in(
        &["-Iearly".into(), "-Iinc".into()],
        &root,
        &root,
        false,
        |_| None,
    );
    let watched = search.shadows_for_computed([sdk_hdr.as_path()], &computed, &Scope::default());
    assert!(watched.contains(&inc.join("sys/stat.h")), "{watched:?}");
    assert!(watched.contains(&early.join("sys/stat.h")), "{watched:?}");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_header_after_an_include_not_found_leaves_the_cluster_when_it_tests_an_open_macro() {
    let api = |test: &str| format!("#pragma once\n{test}{}", pad(70));
    let plans = |name: &str, first: &str, test: &str, last: &str, flags: &[&str]| {
        let mut files = file_set(&[
            ("inc/api.hpp", api(test)),
            ("inc/set.hpp", "#pragma once\n#define __SET 1\n".into()),
        ]);
        let tus: Vec<String> = (0..4).map(|i| format!("u{i}.cc")).collect();
        let tu = format!("{first}#include \"api.hpp\"\n{last}");
        files.extend(tus.iter().map(|t| (t.clone(), tu.clone())));
        let args = [&["clang++", "-I", "inc"], flags].concat();
        let (scope, units) = fixture(name, &files, &tus, &args);
        let dirs = search_dirs(&units[0].args, &scope.root, false);
        let none = BTreeSet::new();
        let args = &units[0].args;
        let plans = cluster::select_clusters(&units, &[0, 1, 2, 3], &dirs, args, &scope, &none);
        fs::remove_dir_all(&scope.root).unwrap();
        plans.into_iter().map(|p| p.text).collect::<Vec<_>>()
    };
    let (away, flag) = (
        "#include <not/found.h>\n",
        "#ifdef __PROJECT_FLAG\n#endif\n",
    );
    let kept = ["#include \"api.hpp\"\n"];
    assert!(plans("open", away, flag, "", &[]).is_empty());
    assert_eq!(plans("open-after", "", flag, away, &[]), kept);
    assert_eq!(plans("open-untested", away, "", "", &[]), kept);
    assert_eq!(
        plans("open-given", away, flag, "", &["-D__PROJECT_FLAG"]),
        kept
    );
    assert!(plans("open-undef", away, flag, "", &["-U__PROJECT_FLAG"]).is_empty());
    let cxx = "#ifdef __cplusplus\n#endif\n";
    assert_eq!(plans("open-cxx", away, cxx, "", &[]), kept);
    // set by a header of the PCH before it
    let set = format!("{away}#include \"set.hpp\"\n");
    let both = ["#include \"set.hpp\"\n#include \"api.hpp\"\n"];
    assert_eq!(
        plans("open-set", &set, "#ifdef __SET\n#endif\n", "", &[]),
        both
    );
}

/// What a build of `units` that parses none did ([`build_with_stats`]), and the units given a PCH.
fn warm_stats(units: &[Unit], scope: &Scope, store: &Store) -> (PchStats, usize) {
    let opts = BuildOpts {
        permits: &Permits::new(2),
        store: Some(store),
        worker: None,
        active: None,
        warm_only: true,
        progress: None,
    };
    let served = AtomicUsize::new(0);
    let stats = build_with_stats(units, scope, &opts, &|lot, pch| {
        served.fetch_add(pch.map_or(0, |_| lot.len()), Ordering::Relaxed);
    });
    (stats, served.into_inner())
}

#[test]
fn a_warming_build_tells_its_pchs_by_kind_and_calls_none_inefficient() {
    let (scope, units) = composite("stats-warm");
    let store = Store::new(&scope.root.join("cache"), "test");
    let kinds = |s: &PchStats, of: fn(&crate::PchKindStats) -> usize| {
        [&s.prefix, &s.cluster, &s.chained_cluster, &s.system].map(of)
    };
    let (cold, served) = warm_stats(&units, &scope, &store);
    assert_eq!(kinds(&cold, |k| k.compiled), [1, 0, 2, 2], "{cold:?}");
    assert_eq!((cold.groups_total, cold.groups_active), (1, 1));
    assert_eq!((cold.groups_succeeded, cold.groups_failed), (5, 0));
    assert_eq!((cold.units_with_pch, cold.units_without_pch), (served, 0));
    assert_eq!(served, units.len());
    assert_eq!(cold.groups_unused, 0);
    assert!(
        cold.groups
            .iter()
            .all(|g| !g.inefficient && g.pch_bytes > 0)
    );
    assert!(cold.fallback_reasons.is_empty(), "{cold:?}");
    let (warm, _) = warm_stats(&units, &scope, &store);
    assert_eq!(kinds(&warm, |k| k.store_hits), [1, 0, 2, 2], "{warm:?}");
    assert_eq!(kinds(&warm, |k| k.compiled), [0; 4]);
    // the prefix's input changes, and the clusters on it are looked for on another
    fs::write(scope.root.join("inc/pre.h"), "#pragma once\nint pre2;\n").unwrap();
    let (changed, _) = warm_stats(&units, &scope, &store);
    assert_eq!(changed.manifests_invalidated, 1, "{changed:?}");
    assert_eq!(changed.fallback_reasons["manifest_stale_dep"], 1);
    // a unit alone takes a stored PCH where it is parsed, and is not looked up to warm the store
    let alone = stored_build(&units[6..7], &scope, &store);
    assert_eq!(alone.len(), 1);
    let (one, served) = warm_stats(&units[6..7], &scope, &store);
    assert_eq!((one.groups_singleton, served, one.groups.len()), (1, 0, 0));
    fs::remove_dir_all(&scope.root).unwrap();
}

#[test]
fn progress_tells_of_each_pass() {
    let dir = std::env::temp_dir().join(format!("atlas-pass-progress-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("p.jsonl");
    let sink = crate::progress::ProgressSink::open(&path, false, "cpp").unwrap();
    let (scope, permits, log) = (Scope::default(), Permits::new(1), Mutex::default());
    let built = || Pch {
        resource: None,
        path: dir.join("x.pch"),
        dir: dir.clone(),
        deps: Vec::new().into(),
        external_only: false,
        loaded_pp_mode: Default::default(),
        retry_on_error: false,
        has_excluded: false,
        generation_id: None,
        parent_generation_id: None,
        manifest: None,
        uses: Default::default(),
    };
    let failed = Outcome::Failed("compile_failed", "x.h:1: what the compiler said".into());
    for (first, name, got) in [
        (0, "p", Ok((built(), Outcome::Compiled))),
        (0, "c0", Err(Outcome::LowActive)),
        (4, "p", Ok((built(), Outcome::Hit))),
        (4, "0", Err(failed)),
    ] {
        let group = Group {
            dir: &dir,
            cwd: &dir,
            args: &[],
            compiler: None,
            atlas_ext: None,
            worker: None,
            c_mode: false,
            scope: &scope,
            permits: &permits,
            store: None,
            active: None,
            warm_only: true,
            progress: Some(&sink),
            first,
            total: 3,
            log: &log,
        };
        let pass = Pass::new(format!("group_{first}_{name}"), PREFIX, (2, 2));
        group.logged(pass, PREFIX, got);
    }
    let text = fs::read_to_string(&path).unwrap();
    let got: Vec<_> = (text.lines().skip(1))
        .map(|l| {
            let e: serde_json::Value = serde_json::from_str(l).unwrap();
            assert_eq!(
                (&e["event"], &e["total"]),
                (&"pch_progress".into(), &3.into())
            );
            let text = |key: &str| e[key].as_str().unwrap().to_owned();
            (text("group"), text("outcome"), e["done"].as_u64().unwrap())
        })
        .collect();
    let want = [
        ("group_0_p", "compiled", 1),
        ("group_0_c0", "low_active", 1),
        ("group_4_p", "hit", 2),
        ("group_4_0", "compile_failed", 2),
    ];
    assert_eq!(got, want.map(|(g, o, n)| (g.to_owned(), o.to_owned(), n)));
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_parsing_build_tells_which_pchs_paid_off() {
    let (scope, units) = composite("stats-use");
    let store = Store::new(&scope.root.join("cache"), "test");
    let got = Mutex::new(Vec::new());
    let permits = Permits::new(2);
    let opts = |active| BuildOpts {
        permits: &permits,
        store: Some(&store),
        worker: None,
        active,
        warm_only: false,
        progress: None,
    };
    let built = build_with(&units, &scope, &opts(None), &|lot, pch| {
        got.lock().unwrap().push((lot.to_vec(), pch));
    });
    // the units of the first cluster parse with their PCH; one of the second does, and two are
    // parsed again without it; no other parse ends
    for (lot, pch) in got.into_inner().unwrap() {
        let pch = pch.as_deref();
        for i in lot {
            match i {
                0..=3 => consumed(pch),
                4 => retried(pch, true, true),
                5 => retried(pch, false, false),
                _ => {}
            }
        }
    }
    let s = built.stats(Some(6));
    assert_eq!((s.units_with_pch, s.units_without_pch), (4, 2), "{s:?}");
    assert_eq!((s.retries_failed, s.retries_speculative), (1, 1));
    assert_eq!(s.fallback_reasons["consumer_failed"], 1);
    assert_eq!(s.fallback_reasons["consumer_errors"], 1);
    let used = |kind: &str| -> Vec<(usize, bool)> {
        let of_kind = s.groups.iter().filter(|g| g.kind == kind);
        let mut all: Vec<_> = of_kind.map(|g| (g.consumed_tus, g.inefficient)).collect();
        all.sort_unstable();
        all
    };
    // the prefix is read under both
    assert_eq!(used("prefix"), [(4, false)]);
    assert_eq!(used("chained_cluster"), [(1, true), (3, false)]);
    assert_eq!(used("system"), [(0, true); 2]);
    assert_eq!(s.groups_unused, 2);
    drop(built);
    // one unit to parse: what the store has is taken, the rest not compiled
    fs::remove_dir_all(scope.root.join("cache-pch")).unwrap();
    let one: Vec<bool> = (0..units.len()).map(|i| i == 0).collect();
    let s = build_with(&units, &scope, &opts(Some(&one)), &|_, _| {}).stats(Some(1));
    assert!(
        s.prefix.skipped_low_active == 1 && s.groups.is_empty(),
        "{s:?}"
    );
    assert!(s.fallback_reasons["low_active"] > 0);
    fs::remove_dir_all(&scope.root).unwrap();
}

#[test]
fn a_pch_that_does_not_compile_tells_what_the_compiler_said() {
    let text = |i: usize| format!("#include \"bad.h\"\nint u{i};\n");
    let files = file_set(&[
        ("inc/bad.h", "#pragma once\n#error no such luck\n".into()),
        ("a.cc", text(0)),
        ("b.cc", text(1)),
    ]);
    let tus = ["a.cc", "b.cc"].map(String::from);
    let (scope, units) = fixture("stats-failed", &files, &tus, &["clang++", "-I", "inc"]);
    let store = Store::new(&scope.root.join("cache"), "test");
    let (s, served) = warm_stats(&units, &scope, &store);
    assert_eq!((served, s.groups_succeeded), (0, 0), "{s:?}");
    assert_eq!(s.prefix.compile_failed, 1);
    assert_eq!(s.fallback_reasons["compile_failed"], s.groups_failed);
    let why = s.groups[0].fallback_reason.as_deref().unwrap();
    assert!(!why.is_empty(), "{s:?}");
    fs::remove_dir_all(&scope.root).unwrap();
}

#[test]
fn a_manifest_that_gives_no_pch_says_why() {
    let (scope, units) = composite("outcomes");
    let store = Store::new(&scope.root.join("cache"), "test");
    let built = stored_build(&units, &scope, &store);
    let manifest = built[0].1.manifest.clone().unwrap();
    let whole = fs::read_to_string(&manifest).unwrap();
    let reasons = || warm_stats(&units, &scope, &store).0.fallback_reasons;
    assert!(reasons().is_empty());
    fs::write(&manifest, &whole[..whole.len() / 2]).unwrap();
    assert_eq!(reasons(), BTreeMap::from([("manifest_corrupt".into(), 1)]));
    let mut shadowed: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&manifest).unwrap()).unwrap();
    shadowed["shadow_paths"] = serde_json::json!([units[0].file]);
    fs::write(&manifest, shadowed.to_string()).unwrap();
    assert_eq!(reasons(), BTreeMap::from([("manifest_shadowed".into(), 1)]));
    fs::remove_dir_all(&scope.root).unwrap();
}

#[test]
fn search_dirs_and_forced_shadows_include_resource_sysroot_and_internal_isystem() {
    let root = std::env::temp_dir().join(format!("atlas-pch-a29-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    for d in ["sdk/include", "internal", "sr/usr/include", "fallback"] {
        fs::create_dir_all(root.join(d)).unwrap();
    }
    fs::write(root.join("fallback/choice.h"), "#define CHOICE 1\n").unwrap();
    let args = [
        "--target=x86_64-linux-gnu",
        "-resource-dir",
        "sdk",
        "-Xclang",
        "-internal-isystem",
        "-Xclang",
        "internal",
        "--sysroot=sr",
        "-idirafter",
        "fallback",
        "-Wp,-include,choice.h",
    ]
    .map(String::from);
    let dirs = search_dirs(&args, &root, true);
    let scope = Scope {
        root: root.clone(),
        ..Scope::default()
    };
    let fallback_choice = root.join("fallback").join("choice.h");
    let shadows = dirs.shadows_for_forced(&args, std::slice::from_ref(&fallback_choice), &scope);
    assert!(
        shadows.contains(&root.join("sdk").join("include").join("choice.h")),
        "{shadows:?}"
    );
    assert!(
        shadows.contains(&root.join("internal").join("choice.h")),
        "{shadows:?}"
    );
    assert!(
        shadows.contains(&root.join("sr").join("usr").join("include").join("choice.h")),
        "{shadows:?}"
    );
    // `fallback/choice.h` already exists, so it is not listed as a missing shadow candidate.
    assert!(!shadows.contains(&fallback_choice));
    // Also verify `shadows_for_files` sees `sdk/include` ahead of `fallback` for `#include` files.
    let file_shadows = dirs.shadows_for_files([fallback_choice.as_path()], &scope);
    assert!(
        file_shadows.contains(&root.join("sdk").join("include").join("choice.h")),
        "{file_shadows:?}"
    );
    // A29: forwarded `-Xclang -nobuiltininc` / `-nostdsysteminc` must NOT hide driver `-resource-dir` / `--sysroot`.
    let xclang_excl = [
        "--target=x86_64-linux-gnu",
        "-resource-dir",
        "sdk",
        "--sysroot=sr",
        "-Xclang",
        "-nobuiltininc",
        "-Xclang",
        "-nostdsysteminc",
        "-idirafter",
        "fallback",
        "-Wp,-include,choice.h",
    ]
    .map(String::from);
    let excl_dirs = search_dirs(&xclang_excl, &root, true);
    let excl_shadows =
        excl_dirs.shadows_for_forced(&xclang_excl, std::slice::from_ref(&fallback_choice), &scope);
    assert!(
        excl_shadows.contains(&root.join("sdk").join("include").join("choice.h")),
        "{excl_shadows:?}"
    );
    assert!(
        excl_shadows.contains(&root.join("sr").join("usr").join("include").join("choice.h")),
        "{excl_shadows:?}"
    );
    // A34: Linux `--sysroot` wins over `-isysroot` and tracks nonexistent target multiarch dir.
    let ma_args = [
        "--target=aarch64-unknown-linux-gnu",
        "--sysroot=sr",
        "-isysroot",
        "other_sr",
        "-idirafter",
        "fallback",
        "-Wp,-include,choice.h",
    ]
    .map(String::from);
    let ma_dirs = search_dirs(&ma_args, &root, true);
    let ma_shadows =
        ma_dirs.shadows_for_forced(&ma_args, std::slice::from_ref(&fallback_choice), &scope);
    assert!(
        ma_shadows.contains(
            &root
                .join("sr")
                .join("usr")
                .join("include")
                .join("aarch64-linux-gnu")
                .join("choice.h")
        ),
        "{ma_shadows:?}"
    );
    // A35: `-Wp,` preprocessor dirs precede `-Xclang` frontend dirs for `-isystem`, `-iquote`, `-idirafter`.
    let order_args = [
        "-Xclang",
        "-iquote",
        "-Xclang",
        "q_fe",
        "-Wp,-iquote,q_pp",
        "-Xclang",
        "-isystem",
        "-Xclang",
        "s_fe",
        "-Wp,-isystem,s_pp",
        "-Xclang",
        "-idirafter",
        "-Xclang",
        "a_fe",
        "-Wp,-idirafter,a_pp",
    ]
    .map(String::from);
    let od = search_dirs(&order_args, &root, true);
    let pos = |name: &str| od.all.iter().position(|p| p == &root.join(name)).unwrap();
    assert!(pos("q_pp") < pos("q_fe"), "{:?}", od.all);
    assert!(pos("s_pp") < pos("s_fe"), "{:?}", od.all);
    assert!(pos("a_pp") < pos("a_fe"), "{:?}", od.all);
    // A36: lower-priority `-resource-dir` is NOT watched when `-Ireal` selected `choice.h` without `#include_next`,
    // and repeated `-Ireal -Isecond -Ireal` does NOT watch `second/choice.h`.
    fs::create_dir_all(root.join("real")).unwrap();
    let real_choice = root.join("real").join("choice.h");
    fs::write(&real_choice, "#define CHOICE 9\n").unwrap();
    let a36_args = ["-Ireal", "-resource-dir", "sdk", "-Wp,-include,choice.h"].map(String::from);
    let a36_dirs = search_dirs(&a36_args, &root, true);
    let a36_shadows =
        a36_dirs.shadows_for_forced(&a36_args, std::slice::from_ref(&real_choice), &scope);
    assert!(
        !a36_shadows.contains(&root.join("sdk").join("include").join("choice.h")),
        "{a36_shadows:?}"
    );
    let rep_args = ["-Ireal", "-Isecond", "-Ireal", "-Wp,-include,choice.h"].map(String::from);
    let rep_dirs = search_dirs(&rep_args, &root, true);
    assert_eq!(rep_dirs.all, [root.join("real"), root.join("second")]);
    assert!(
        !rep_dirs
            .shadows_for_forced(&rep_args, std::slice::from_ref(&real_choice), &scope)
            .contains(&root.join("second").join("choice.h"))
    );
    assert!(
        !rep_dirs
            .shadows_scan(&real_choice, &scope)
            .paths
            .contains(&root.join("second").join("choice.h"))
    );
    // A34 + A44: target-specific sysroot, multiarch (`arm-linux-gnueabi`, `-m32`), `sr/include`,
    // Linux `-isysroot` ignored, Darwin `macosx14.0` + `usr/local/include` before `sdk/include`,
    // and `aarch64-linux-musl` `usr/include` before `sdk/include`.
    let linux_sr_args = [
        "--target=aarch64-linux-gnu",
        "--sysroot=sr",
        "-resource-dir",
        "sdk",
    ]
    .map(String::from);
    let linux_sr = search_dirs(&linux_sr_args, &root, true);
    assert_eq!(
        linux_sr.all,
        [
            root.join("sdk/include"),
            root.join("sr/usr/local/include"),
            root.join("sr/usr/include/aarch64-linux-gnu"),
            root.join("sr/include"),
            root.join("sr/usr/include"),
        ]
    );
    let linux_isys_only = ["--target=aarch64-linux-gnu", "-isysroot", "other_sr"].map(String::from);
    assert!(search_dirs(&linux_isys_only, &root, true).all.is_empty());
    let darwin_args = [
        "--target=x86_64-apple-macosx14.0",
        "--sysroot=sr",
        "-isysroot",
        "other_sr",
        "-resource-dir",
        "sdk",
    ]
    .map(String::from);
    assert_eq!(
        search_dirs(&darwin_args, &root, true).all,
        [
            root.join("other_sr/usr/local/include"),
            root.join("sdk/include"),
            root.join("other_sr/usr/include"),
        ]
    );
    let musl_args = [
        "--target=aarch64-linux-musl",
        "--sysroot=sr",
        "-resource-dir",
        "sdk",
    ]
    .map(String::from);
    assert_eq!(
        search_dirs(&musl_args, &root, true).all,
        [
            root.join("sr/usr/local/include"),
            root.join("sr/usr/include/aarch64-linux-gnu"),
            root.join("sr/include"),
            root.join("sr/usr/include"),
            root.join("sdk/include"),
        ]
    );
    let m32_args = ["--target=x86_64-linux-gnu", "-m32", "--sysroot=sr"].map(String::from);
    assert!(
        search_dirs(&m32_args, &root, true)
            .all
            .contains(&root.join("sr/usr/include/i386-linux-gnu"))
    );
    let eabi_args = ["--target=arm-linux-gnueabi", "--sysroot=sr"].map(String::from);
    let eabi_dirs = search_dirs(&eabi_args, &root, true);
    assert!(
        eabi_dirs
            .all
            .contains(&root.join("sr/usr/include/arm-linux-gnueabi"))
    );
    assert!(
        !eabi_dirs
            .all
            .contains(&root.join("sr/usr/include/arm-linux-gnueabihf"))
    );
    // A35: `-Wp,-c-isystem` before `-Xclang -c-isystem`, and `-Wp,-internal-isystem` before
    // `-resource-dir` before `-Xclang -internal-isystem`.
    let ch_args = [
        "-resource-dir",
        "sdk",
        "-Xclang",
        "-c-isystem",
        "-Xclang",
        "fe_c",
        "-Wp,-c-isystem,pp_c",
        "-Xclang",
        "-internal-isystem",
        "-Xclang",
        "fe_int",
        "-Wp,-internal-isystem,pp_int",
    ]
    .map(String::from);
    assert_eq!(
        search_dirs(&ch_args, &root, true).all,
        [
            root.join("pp_c"),
            root.join("fe_c"),
            root.join("pp_int"),
            root.join("sdk/include"),
            root.join("fe_int"),
        ]
    );
    // A39: inactive `-isystem-after` does NOT drop `-Iearly`, while implicit Linux `/usr/include`
    // DOES drop `-I/usr/include` ahead of `-Isecond`.
    let sa_args = ["-Iearly", "-Ireal", "-isystem-after", "early"].map(String::from);
    assert_eq!(
        search_dirs(&sa_args, &root, true).all,
        [root.join("early"), root.join("real")]
    );
    let usr_args = [
        "--target=aarch64-linux-gnu",
        "-I/usr/include",
        "-Isecond",
        "-Wp,-include,stdc-predef.h",
    ]
    .map(String::from);
    let usr_dirs = search_dirs(&usr_args, &root, true);
    assert_eq!(usr_dirs.all, [root.join("second")]);
    assert!(
        usr_dirs
            .shadows_for_forced(
                &usr_args,
                &[PathBuf::from("/usr/include/stdc-predef.h")],
                &scope
            )
            .contains(&root.join("second").join("stdc-predef.h"))
    );
    // A40: `#include_next` watches its actual operand (NOT the forced header's name), and
    // conditional `__has_include_next` watches `-idirafter` candidates.
    fs::write(
        root.join("real/next_wrap.h"),
        "#include_next <other_target.h>\n#if __has_include_next(<cond_next.h>)\n#include_next <cond_next.h>\n#endif\n",
    )
    .unwrap();
    let a40_args = [
        "-Ireal",
        "-Isecond",
        "-idirafter",
        "fallback",
        "-Wp,-include,next_wrap.h",
    ]
    .map(String::from);
    let a40_dirs = search_dirs(&a40_args, &root, true);
    let next_wrap = root.join("real/next_wrap.h");
    let forced_sh =
        a40_dirs.shadows_for_forced(&a40_args, std::slice::from_ref(&next_wrap), &scope);
    assert!(
        !forced_sh.contains(&root.join("second/next_wrap.h")),
        "A40: must not falsely watch second/next_wrap.h: {forced_sh:?}"
    );
    let scan_sh = a40_dirs.shadows_scan(&next_wrap, &scope).paths;
    assert!(
        scan_sh.contains(&root.join("second/other_target.h")),
        "{scan_sh:?}"
    );
    assert!(
        scan_sh.contains(&root.join("fallback/cond_next.h")),
        "{scan_sh:?}"
    );
    // A41: sysroot-relative `-I=/custom`, `-Wp,-I,=/custom`, forwarded `-Xclang -isysroot`, and
    // rootless literal `-I=/custom`.
    let eq_args = [
        "--sysroot=sr",
        "-I=/custom1",
        "-Wp,-I,=/custom2",
        "-idirafter",
        "fallback",
    ]
    .map(String::from);
    let eq_dirs = search_dirs(&eq_args, &root, true);
    assert_eq!(
        eq_dirs.all[..2],
        [root.join("sr/custom1"), root.join("sr/custom2")]
    );
    let fwd_isys_eq = [
        "-nostdinc",
        "-Xclang",
        "-isysroot",
        "-Xclang",
        "sr",
        "-I=/custom1",
    ]
    .map(String::from);
    assert_eq!(
        search_dirs(&fwd_isys_eq, &root, true).all,
        [root.join("sr/custom1")]
    );
    let rootless_eq = ["-nostdinc", "-I=/custom1"].map(String::from);
    assert_eq!(
        search_dirs(&rootless_eq, &root, true).all,
        [root.join("=/custom1")]
    );
    // A34 additional targets: wasm32-wasi, android24, aarch64 -m32, x86_64-gnux32 -m64, arm-none-eabi.
    let wasi_dirs = search_dirs(
        &["--target=wasm32-wasi", "--sysroot=sr"].map(String::from),
        &root,
        true,
    );
    assert!(
        wasi_dirs
            .all
            .contains(&root.join("sr/local/include/wasm32-wasi"))
    );
    assert!(wasi_dirs.all.contains(&root.join("sr/local/include")));
    let android_dirs = search_dirs(
        &["--target=aarch64-linux-android24", "--sysroot=sr"].map(String::from),
        &root,
        true,
    );
    assert!(
        android_dirs
            .all
            .contains(&root.join("sr/usr/include/aarch64-linux-android"))
    );
    let a64_m32 = search_dirs(
        &["--target=aarch64-linux-gnu", "-m32", "--sysroot=sr"].map(String::from),
        &root,
        true,
    );
    assert!(
        a64_m32
            .all
            .contains(&root.join("sr/usr/include/arm-linux-gnueabi"))
    );
    let x32_m64 = search_dirs(
        &["--target=x86_64-linux-gnux32", "-m64", "--sysroot=sr"].map(String::from),
        &root,
        true,
    );
    assert!(
        x32_m64
            .all
            .contains(&root.join("sr/usr/include/x86_64-linux-gnu"))
    );
    let bare_dirs = search_dirs(
        &["--target=arm-none-eabi", "--sysroot=sr"].map(String::from),
        &root,
        true,
    );
    assert!(bare_dirs.all.contains(&root.join("sr/include")));
    // A36: literal `<leaf.h>` with `-iquote early -Ireal` does NOT watch `early/leaf.h`, while
    // computed `#include F` with `-iquote real -Iearly -Ireal` DOES watch `early/leaf.h`.
    fs::create_dir_all(root.join("early")).unwrap();
    fs::write(root.join("real/leaf.h"), "#define LEAF 1\n").unwrap();
    fs::write(root.join("real/lit_angle.h"), "#include <leaf.h>\n").unwrap();
    let lit_dirs = search_dirs(
        &["-nostdinc", "-iquote", "early", "-Ireal"].map(String::from),
        &root,
        true,
    );
    assert!(
        !lit_dirs
            .shadows_scan(&root.join("real/lit_angle.h"), &scope)
            .paths
            .contains(&root.join("early/leaf.h"))
    );
    let comp_dirs = search_dirs(
        &["-nostdinc", "-iquote", "real", "-Iearly", "-Ireal"].map(String::from),
        &root,
        true,
    );
    let comp_sh = comp_dirs.shadows_for_computed(
        [root.join("real/leaf.h").as_path()],
        &BTreeSet::new(),
        &scope,
    );
    assert!(comp_sh.contains(&root.join("early/leaf.h")), "{comp_sh:?}");
    // A39: `-I/usr/local/include -idirafter fallback` watches `/usr/local/include/choice.h`, and
    // `-idirafter second -idirafter /usr/include` does NOT watch `second/stdc-predef.h`.
    let loc_args = [
        "--target=aarch64-linux-gnu",
        "-I/usr/local/include",
        "-idirafter",
        "fallback",
        "-Wp,-include,choice.h",
    ]
    .map(String::from);
    let loc_dirs = search_dirs(&loc_args, &root, true);
    assert!(
        loc_dirs
            .shadows_for_forced(&loc_args, std::slice::from_ref(&fallback_choice), &scope)
            .contains(&PathBuf::from("/usr/local/include/choice.h"))
    );
    let dup_after_args = [
        "--target=aarch64-linux-gnu",
        "-idirafter",
        "second",
        "-idirafter",
        "/usr/include",
        "-Wp,-include,stdc-predef.h",
    ]
    .map(String::from);
    let dup_after_dirs = search_dirs(&dup_after_args, &root, true);
    assert_eq!(dup_after_dirs.all, [root.join("second")]);
    assert!(
        !dup_after_dirs
            .shadows_for_forced(
                &dup_after_args,
                &[PathBuf::from("/usr/include/stdc-predef.h")],
                &scope
            )
            .contains(&root.join("second/stdc-predef.h"))
    );
    // A40: nested `-Ibase -Ibase/sub -Iother` uses longest matching dir (`base/sub`) for `#include_next`.
    fs::create_dir_all(root.join("base/sub")).unwrap();
    fs::create_dir_all(root.join("other")).unwrap();
    let nested_hdr = root.join("base/sub/nested_next.h");
    fs::write(
        &nested_hdr,
        "#if __has_include_next(<nested_next.h>)\n#include_next <nested_next.h>\n#endif\n",
    )
    .unwrap();
    let nested_dirs = search_dirs(
        &["-nostdinc", "-Ibase", "-Ibase/sub", "-Iother"].map(String::from),
        &root,
        true,
    );
    assert!(
        nested_dirs
            .shadows_scan(&nested_hdr, &scope)
            .paths
            .contains(&root.join("other/nested_next.h"))
    );
    // A47: `#define TEXT "__has_include(<ghost.h>)"` must NOT generate a false shadow.
    let str_hdr = root.join("real/str_macro.h");
    fs::write(&str_hdr, "#define TEXT \"__has_include(<ghost.h>)\"\n").unwrap();
    assert!(
        a40_dirs
            .shadows_scan(&str_hdr, &scope)
            .paths
            .iter()
            .all(|p| p.file_name() != Some(std::ffi::OsStr::new("ghost.h")))
    );
    // A43 (Advisory): verify identical `-resource-dir` args produce a distinct PCH group digest vs
    // the legacy v0.8.0 digest formula (without `search_shadow_v2`).
    let store = store::Store::new(&root.join("cache"), "salt");
    let res_args: Vec<String> = ["-Ireal", "-resource-dir", "sdk"].map(String::from).into();
    let legacy_group_digest = {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        let mut put = |s: &str| {
            h.update(s.as_bytes());
            h.update([0u8]);
        };
        put("pch-cache/1\nsalt");
        put("c");
        put(&root.to_string_lossy());
        for a in &res_args {
            put(a);
        }
        for (name, value) in search_env(&res_args) {
            put(&name);
            put(&value);
        }
        let d = h.finalize();
        d[..16]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    };
    assert!(search_dirs(&res_args, &root, true).uses_v2_search());
    assert_ne!(store.group(true, &root, &res_args), legacy_group_digest);
    fs::remove_dir_all(&root).unwrap();
}

/// Differential checks against live `libclang` verifying target-specific system ordering,
/// duplicate removal, sysroot-relative `-I=`, and conditional `#include_next` match `SearchDirs`.
#[test]
fn search_dirs_match_libclang_differentially() {
    let root = crate::paths::canonical(&std::env::temp_dir())
        .join(format!("atlas-pch-diff-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    for d in [
        "sr/usr/local/include",
        "sr/include",
        "sr/usr/include/aarch64-linux-gnu",
        "sr/usr/include",
        "sr/custom",
        "sdk/include",
        "real",
        "second",
        "fallback",
    ] {
        fs::create_dir_all(root.join(d)).unwrap();
    }
    let src = root.join("probe.c");
    fs::write(&src, "int ok(void) { return 0; }\n").unwrap();
    let _lock = crate::lock();
    let clang = clang::Clang::new().expect("libclang");
    let index = clang::Index::new(&clang, false, false);
    let parse_includes = |args: &[String]| -> Vec<PathBuf> {
        let tu = index
            .parser(&src)
            .arguments(args)
            .detailed_preprocessing_record(true)
            .parse()
            .expect("parse");
        let mut found = Vec::new();
        for c in tu.get_entity().get_children() {
            if c.get_kind() == clang::EntityKind::InclusionDirective
                && let Some(f) = c.get_file()
            {
                found.push(crate::paths::normalize_path(&f.get_path(), false));
            }
        }
        found
    };
    let s = |rel: &str| root.join(rel).to_string_lossy().into_owned();
    let norm = |rel: &str| crate::paths::normalize_path(&root.join(rel), false);
    let scope = Scope {
        root: root.clone(),
        ..Scope::default()
    };

    // 1. A44: Darwin `sr/usr/local/include` precedes `sdk/include`.
    fs::write(root.join("sdk/include/d44.h"), "#define D44 1\n").unwrap();
    let darwin_args = vec![
        "--target=arm64-apple-darwin".into(),
        "-isysroot".into(),
        s("sr"),
        "-resource-dir".into(),
        s("sdk"),
        "-Wp,-include,d44.h".into(),
    ];
    let incs_before = parse_includes(&darwin_args);
    assert!(incs_before.contains(&norm("sdk/include/d44.h")));
    let darwin_dirs = search_dirs(&darwin_args, &root, true);
    let darwin_sh = darwin_dirs.shadows_for_forced(&darwin_args, &incs_before, &scope);
    assert!(darwin_sh.contains(&root.join("sr/usr/local/include/d44.h")));
    fs::write(root.join("sr/usr/local/include/d44.h"), "#define D44 2\n").unwrap();
    assert!(parse_includes(&darwin_args).contains(&norm("sr/usr/local/include/d44.h")));

    // 2. A44 + A34: `aarch64-linux-musl` searches `sr/include` before `sdk/include`.
    fs::write(root.join("sdk/include/m44.h"), "#define M44 1\n").unwrap();
    let musl_args = vec![
        "--target=aarch64-linux-musl".into(),
        format!("--sysroot={}", s("sr")),
        "-resource-dir".into(),
        s("sdk"),
        "-Wp,-include,m44.h".into(),
    ];
    let musl_before = parse_includes(&musl_args);
    assert!(musl_before.contains(&norm("sdk/include/m44.h")));
    let musl_dirs = search_dirs(&musl_args, &root, true);
    assert!(
        musl_dirs
            .shadows_for_forced(&musl_args, &musl_before, &scope)
            .contains(&root.join("sr/include/m44.h"))
    );
    fs::write(root.join("sr/include/m44.h"), "#define M44 2\n").unwrap();
    assert!(parse_includes(&musl_args).contains(&norm("sr/include/m44.h")));

    // 3. A41: `--sysroot=sr -Wp,-I,=/custom -idirafter fallback` switches when `sr/custom/e41.h` appears.
    fs::write(root.join("fallback/e41.h"), "#define E41 1\n").unwrap();
    let eq_args = vec![
        "-nostdinc".into(),
        format!("--sysroot={}", s("sr")),
        "-Wp,-I,=/custom".into(),
        "-idirafter".into(),
        s("fallback"),
        "-Wp,-include,e41.h".into(),
    ];
    let eq_before = parse_includes(&eq_args);
    assert!(eq_before.contains(&norm("fallback/e41.h")));
    let eq_dirs = search_dirs(&eq_args, &root, true);
    assert!(
        eq_dirs
            .shadows_for_forced(&eq_args, &eq_before, &scope)
            .contains(&root.join("sr/custom/e41.h"))
    );
    fs::write(root.join("sr/custom/e41.h"), "#define E41 2\n").unwrap();
    assert!(parse_includes(&eq_args).contains(&norm("sr/custom/e41.h")));

    // 4. A40: conditional `#if __has_include_next(<c40.h>)` with `-Ireal -idirafter fallback`.
    fs::write(
        root.join("real/c40.h"),
        "#define C40 1\n#if __has_include_next(<c40.h>)\n#include_next <c40.h>\n#endif\n",
    )
    .unwrap();
    let c40_args = vec![
        "-nostdinc".into(),
        "-I".into(),
        s("real"),
        "-idirafter".into(),
        s("fallback"),
        "-Wp,-include,c40.h".into(),
    ];
    let c40_before = parse_includes(&c40_args);
    assert_eq!(c40_before, vec![norm("real/c40.h")]);
    let c40_dirs = search_dirs(&c40_args, &root, true);
    assert!(
        c40_dirs
            .shadows_scan(&root.join("real/c40.h"), &scope)
            .paths
            .contains(&root.join("fallback/c40.h"))
    );
    fs::write(root.join("fallback/c40.h"), "#define C40_NEXT 2\n").unwrap();
    let c40_after = parse_includes(&c40_args);
    assert!(c40_after.contains(&norm("fallback/c40.h")), "{c40_after:?}");

    fs::remove_dir_all(&root).unwrap();
}
