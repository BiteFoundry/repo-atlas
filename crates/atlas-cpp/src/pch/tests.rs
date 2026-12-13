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
            .map(|(text, _)| text)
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
