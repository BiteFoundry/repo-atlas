use atlas_common::mono_ir::{
    DebugIndex, Lang, Scan, UnitIr, contract_units, parse_unit_ir, scan_ir_files,
};
use std::{collections::HashSet, env, fs, path::Path};

fn scan(test: &str, parts: &[&str]) -> Scan {
    let index = atlas_extract::rust_debug_index([
        ("src/lib.rs", 10, "test::caller", ""),
        (
            "src/lib.rs",
            20,
            "test::Walk::next",
            "#[inline(always)]\nfn next(&mut self) {}",
        ),
        ("src/lib.rs", 30, "test::add_parents", ""),
        ("src/lib.rs", 40, "test::other", ""),
        ("src/lib.rs", 50, "test::drop_glue", ""),
        ("src/lib.rs", 60, "test::Left::collision", ""),
        ("src/lib.rs", 60, "test::Right::collision", ""),
    ]);
    scan_with_index(test, parts, &index)
}

fn scan_with_index(test: &str, parts: &[&str], index: &DebugIndex) -> Scan {
    let dir = env::temp_dir().join(format!("atlas-mono-ir-{}-{test}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let files: Vec<_> = parts
        .iter()
        .enumerate()
        .map(|(i, part)| {
            let file = dir.join(format!("{i}.ll"));
            let root = dir.to_string_lossy().replace('\\', "/");
            fs::write(&file, part.replace("$ROOT", &root)).unwrap();
            file
        })
        .collect();
    let result = scan_ir_files(&dir, &files, index).unwrap();
    fs::remove_dir_all(dir).unwrap();
    result
}

#[test]
fn cpp_vtables_cover_both_abis_and_ignore_non_methods() {
    let index = DebugIndex::new_cpp([
        ("src/test.cc", 1, "msvc", "A::method(int)", ""),
        ("src/test.cc", 2, "itanium", "A::~A()", ""),
        ("src/test.cc", 3, "stub", "stub", ""),
        ("src/test.cc", 4, "alias", "A::other", ""),
        ("src/test.cc", 5, "macro", "prefix_func", "void func() {}"),
    ]);
    let result = scan_with_index(
        "cpp-vtables",
        &[r#"
@"??_7A@@6B@" = constant [2 x ptr] [ptr @"?method@A@@", ptr @_purecall]
@??_7A2 = constant [1 x ptr] [ptr @func]
@_ZTV1A = constant [4 x ptr] [ptr @_ZTI1A, ptr @_ZTS1A, ptr @_ZN1AD2Ev, ptr @__cxa_pure_virtual]
@anon.foo.0 = private constant [3 x ptr] [ptr @"??_R4A@@", ptr @"?other@A@@", ptr @alloc_x]
@"??_7Alias@@6B@" = alias ptr, getelementptr inbounds ([3 x ptr], ptr @anon.foo.0, i32 0, i32 1)
define void @"?method@A@@"() !dbg !1 {
  ret void
}
define void @_ZN1AD2Ev() !dbg !2 {
  ret void
}
define void @_purecall() !dbg !3 {
  ret void
}
define void @"?other@A@@"() !dbg !4 {
  ret void
}
define void @func() !dbg !5 {
  ret void
}
!1 = distinct !DISubprogram(name: "method", file: !10, line: 1)
!2 = distinct !DISubprogram(name: "~A", file: !10, line: 2)
!3 = distinct !DISubprogram(name: "stub", file: !10, line: 3)
!4 = distinct !DISubprogram(name: "other", file: !10, line: 4)
!5 = distinct !DISubprogram(name: "func", file: !10, line: 5)
!10 = !DIFile(filename: "src/test.cc", directory: "$ROOT")
"#],
        &index,
    );
    assert_eq!(
        result.vtable_targets.into_iter().collect::<Vec<_>>(),
        ["alias", "itanium", "macro", "msvc"]
    );
}

#[test]
fn cpp_retains_both_pair_kinds_and_the_first_inlined_workspace_boundary() {
    let template = (
        "src/test.cc",
        20,
        "next",
        "N::next(int)",
        "template <typename T>\nint next(T value)\n{ return value; }",
    );
    let index = DebugIndex::new_cpp([
        ("src/test.cc", 10, "caller", "N::caller", ""),
        template,
        template,
        ("src/test.cc", 30, "drop", "drop_glue", ""),
    ]);
    let result = scan_with_index(
        "cpp-calls",
        &[r#"
define void @caller() !dbg !1 {
  call void @next_int()
  call void @next_long()
  call void @external()
  call void @drop_glue(), !dbg !30
  ret void
}
define void @external() !dbg !4 {
  call void @next_int()
  ret void
}
define void @next_int() !dbg !2 {
  ret void
}
define void @next_long() !dbg !5 {
  ret void
}
define void @drop_glue() !dbg !3 {
  ret void
}
!1 = distinct !DISubprogram(name: "caller", file: !10, line: 10)
!2 = distinct !DISubprogram(name: "next<std::string>", file: !10, line: 21)
!3 = distinct !DISubprogram(name: "rename_before_expansion", file: !10, line: 30)
!4 = distinct !DISubprogram(name: "external", file: !11, line: 4)
!5 = distinct !DISubprogram(name: "next<long>", file: !10, line: 22)
!10 = !DIFile(filename: "src/test.cc", directory: "$ROOT")
!11 = !DIFile(filename: "/stl/algorithm", directory: "")
!30 = !DILocation(line: 30, scope: !2, inlinedAt: !31)
!31 = !DILocation(line: 4, scope: !4, inlinedAt: !32)
!32 = !DILocation(line: 12, scope: !1)
"#],
        &index,
    );
    assert_eq!(result.ambiguous_debug_map, 0);
    assert_eq!(result.unmapped_workspace_definitions, Some(0));
    let kinds: Vec<_> = result
        .pairs
        .iter()
        .map(|p| (p.from.as_str(), p.to.as_str(), p.direct))
        .collect();
    assert_eq!(kinds, [("caller", "next", false), ("caller", "next", true)]);
    assert!(result.mono_targets.contains("drop"));
    assert_eq!(result.pairs[0].sample_ir_chain[0].symbol, "next");
    let json = serde_json::to_value(result).unwrap();
    assert_eq!(json["pairs"][0]["direct"], false);
    assert_eq!(json["pairs"][1]["direct"], true);
}

#[test]
fn cpp_unit_round_trip_omits_self_pairs_and_keeps_only_compiled_definition_ids() {
    let root = std::path::absolute(".").unwrap();
    let root_text = root.to_string_lossy().replace('\\', "/");
    let input = r#"
define void @recursive() !dbg !1 {
  call void @recursive()
  call void @external()
  ret void
}
define void @external() {
  call void @recursive()
  ret void
}
define void @"??_GA@@"() !dbg !2 {
  call void @"??1A@@"()
  ret void
}
define void @"??1A@@"() !dbg !2 {
  call void @recursive()
  ret void
}
!1 = distinct !DISubprogram(name: "recursive", file: !10, line: 10)
!2 = distinct !DISubprogram(name: "~A", file: !10, line: 20)
!3 = !DISubprogram(name: "declaration", file: !10, line: 30)
!10 = !DIFile(filename: "src/test.cc", directory: "$ROOT")
!11 = distinct !DICompileUnit(language: DW_LANG_C_plus_plus, file: !10)
"#
    .replace("$ROOT", &root_text);
    let unit = parse_unit_ir(input.as_bytes(), &root, Lang::Cpp).unwrap();
    let json = serde_json::to_string(&unit).unwrap();
    assert!(!json.contains(&root_text));
    let unit = serde_json::from_str(&json).unwrap();
    let index = DebugIndex::new_cpp([
        ("src/test.cc", 10, "recursive", "recursive", ""),
        ("src/test.cc", 20, "dtor", "A::~A()", ""),
        ("src/test.cc", 30, "declaration", "declaration", ""),
    ]);
    let scan = contract_units(&[unit], &index, Lang::Cpp);
    assert_eq!(scan.defined_ids, ["recursive".into(), "dtor".into()].into());
    assert_eq!(scan.pairs.len(), 1);
    let pair = &scan.pairs[0];
    assert_eq!(
        (&*pair.from, &*pair.to, pair.direct),
        ("dtor", "recursive", true)
    );
    assert_eq!(pair.sample_ir_chain[0].file, Path::new("src/test.cc"));
}

#[test]
fn cpp_separate_programs_keep_same_named_definitions_apart() {
    let index = DebugIndex::new_cpp([
        ("a.cc", 1, "A:main", "main", ""),
        ("a.cc", 2, "A:leaf", "leaf", ""),
        ("b.cc", 1, "B:main", "main", ""),
        ("b.cc", 2, "B:leaf", "leaf", ""),
    ]);
    let ir = r#"
define void @main() !dbg !1 {
  call void @leaf()
  ret void
}
define internal void @leaf() !dbg !2 {
  ret void
}
!1 = !DISubprogram(name: "main", file: !10, line: 1)
!2 = !DISubprogram(name: "leaf", file: !10, line: 2)
!10 = !DIFile(filename: "$FILE", directory: "$ROOT")
"#;
    let result = scan_with_index(
        "separate-programs",
        &[&ir.replace("$FILE", "a.cc"), &ir.replace("$FILE", "b.cc")],
        &index,
    );
    let pairs: Vec<_> = result.pairs.iter().map(|p| (&*p.from, &*p.to)).collect();
    assert_eq!(pairs, [("A:main", "A:leaf"), ("B:main", "B:leaf")]);
}

#[test]
fn invoke_keeps_outermost_inlined_workspace_boundary() {
    let result = scan(
        "inlined",
        &[r#"
define void @caller() !dbg !1 {
  call void @external()
  ret void
}
define internal void @external() !dbg !2 {
  invoke void @add_parents()
          to label %ok unwind label %fail, !dbg !100
ok:
  ret void
fail:
  unreachable
}
define void @add_parents() !dbg !4 {
  ret void
}
!1 = distinct !DISubprogram(name: "caller", file: !10, line: 10)
!2 = distinct !DISubprogram(name: "external", file: !11, line: 20)
!3 = distinct !DISubprogram(name: "next", file: !10, line: 21)
!4 = distinct !DISubprogram(name: "add_parents", file: !10, line: 30)
!5 = distinct !DISubprogram(name: "other", file: !10, line: 40)
!10 = !DIFile(filename: "src/lib.rs", directory: "$ROOT")
!11 = !DIFile(filename: "/cargo/dep/src/lib.rs", directory: "")
!12 = distinct !DICompileUnit(language: DW_LANG_Rust, file: !10)
!100 = !DILocation(line: 31, scope: !5, inlinedAt: !101)
!101 = !DILocation(line: 21, scope: !103, inlinedAt: !102)
!102 = !DILocation(line: 21, scope: !2)
!103 = !DILexicalBlockFile(scope: !104, file: !10, discriminator: 0)
!104 = distinct !DILexicalBlock(scope: !3, file: !10, line: 21)
"#],
    );
    assert_eq!(result.pairs.len(), 1);
    assert_eq!(result.pairs[0].from, "test::caller");
    assert_eq!(result.pairs[0].to, "test::Walk::next");
    assert_eq!(result.pairs[0].sample_ir_chain[0].symbol, "external");
    assert_eq!(
        result.pairs[0].sample_ir_chain[1].symbol,
        "test::Walk::next"
    );
}

#[test]
fn contracts_external_instances_keeps_module_local_keys_and_excludes_drop() {
    let result = scan(
        "calls",
        &[
            r#"
@vtable.0 = private unnamed_addr constant <{ ptr, ptr, ptr, ptr }> <{ ptr @_RINvNtCs7uUmbfRqPp3_4core3ptr13drop_in_placeT, ptr @glue, ptr @"add.par", ptr @alloc_x }>
define void @caller() !dbg !1 {
  call void @helper()
  call void @cross()
  call void @glue()
  call void @_RINvNtCs7uUmbfRqPp3_4core3ptr13drop_in_placeT()
  tail call void %fn()
  call void @llvm.assume(i1 true)
  ret void
}
define private void @helper() {
  call void @"add.par"()
  call void @cross()
  ret void
}
define internal void @"add.par"() !dbg !3 {
  ret void
}
define void @cross() {
  call void @helper()
  ret void
}
define void @glue() !dbg !5 {
  call void @other()
  ret void
}
define void @_RINvNtCs7uUmbfRqPp3_4core3ptr13drop_in_placeT() {
  call void @other()
  ret void
}
define void @other() !dbg !4 {
  ret void
}
define void @ambiguous() !dbg !6 {
  ret void
}
!10 = !DIFile(filename: "src\5Clib.rs", directory: "$ROOT")
!1 = distinct !DISubprogram(name: "caller", file: !10, line: 10)
!3 = distinct !DISubprogram(name: "add_parents<T>", file: !10, line: 30)
!4 = distinct !DISubprogram(name: "other", file: !10, line: 40)
!5 = distinct !DISubprogram(name: "drop_glue", file: !10, line: 50)
!6 = distinct !DISubprogram(name: "collision", file: !10, line: 60)
"#,
            r#"
define private void @helper() {
  call void @other()
  ret void
}
define void @other() !dbg !4 {
  ret void
}
!10 = !DIFile(filename: "src/lib.rs", directory: "$ROOT")
!4 = distinct !DISubprogram(name: "other", file: !10, line: 40)
"#,
        ],
    );
    assert_eq!(result.pairs.len(), 1);
    assert_eq!(result.pairs[0].to, "test::add_parents");
    assert_eq!(
        result.vtable_targets.into_iter().collect::<Vec<_>>(),
        ["test::add_parents"]
    );
    assert_eq!(result.indirect_ssa_calls, 1);
    assert_eq!(result.ambiguous_debug_map, 1);
    assert_eq!(result.unresolved_targets.len(), 2);
    assert!(!result.mono_targets.contains("test::drop_glue"));
}

#[test]
fn closure_calls_belong_to_the_innermost_source_function() {
    let index = atlas_extract::rust_debug_index([
        (
            "src/lib.rs",
            1,
            "owner",
            "fn owner() {\n fn inner() {\n  measure(|| leaf());\n }\n}",
        ),
        (
            "src/lib.rs",
            2,
            "inner",
            "fn inner() {\n measure(|| leaf());\n}",
        ),
        ("src/lib.rs", 6, "measure", ""),
        ("src/lib.rs", 7, "leaf", ""),
        ("src/lib.rs", 8, "async_leaf", ""),
    ]);
    let result = scan_with_index(
        "closure-owner",
        &[r#"
define void @measure() !dbg !1 {
  call void @closure()
  call void @async_leaf(), !dbg !20
}
define void @closure() !dbg !2 {
  call void @leaf()
}
define void @leaf() !dbg !3 {
}
define void @async_leaf() !dbg !4 {
}
!4 = !DISubprogram(name: "async_leaf", file: !10, line: 8)
!5 = !DISubprogram(name: "async_fn$0", file: !10, line: 3)
!20 = !DILocation(line: 3, scope: !5, inlinedAt: !21)
!21 = !DILocation(line: 6, scope: !1)
!1 = !DISubprogram(name: "measure<{closure_env#0}>", file: !10, line: 6)
!2 = !DISubprogram(name: "{closure#0}", file: !10, line: 3)
!3 = !DISubprogram(name: "leaf", file: !10, line: 7)
!10 = !DIFile(filename: "src/lib.rs", directory: "$ROOT")
"#],
        &index,
    );
    let pairs: Vec<_> = result.pairs.iter().map(|p| (&*p.from, &*p.to)).collect();
    assert_eq!(pairs, [("inner", "async_leaf"), ("inner", "leaf")]);
}

#[test]
fn streaming_boundaries_preserve_complete_rust_and_cpp_units() {
    use std::io::BufReader;
    let mut bytes = br#"@vtable.0 = constant { ptr @rust_slot, ptr @alloc_1 }
@_ZTV1A = constant [2 x ptr] [ptr @_ZTI1A, ptr @itanium]
@storage = private constant [2 x ptr] [ptr @"??_R4A@@", ptr @msvc]
@"??_7A@@6B@" = alias ptr, ptr @storage
define internal void @"caller name"() !dbg !4 {
  call void "#
        .to_vec();
    bytes.extend(std::iter::repeat_n(b' ', 300_000));
    bytes.extend_from_slice(b"@long(), !dbg !42\n  call void @bad\xff()\n");
    bytes.extend_from_slice("  \u{2003}musttail call void @unicode()\n".as_bytes());
    bytes.extend_from_slice(
        br#"  %"x=y" = notail call i32 @"quoted target"()
  %p = tail call i32 %cb()
  invoke void @pending()
"#,
    );
    bytes.extend_from_slice(b"  ; invalid \xff\n    to label %ok unwind label %err, !dbg !8\n  \x0bcall void @vertical_tab()\n");
    bytes.extend_from_slice(
        br#"  invoke void @cleared()
  %i = add i32 1, 2
    to label %ok unwind label %err, !dbg !9
  call void @llvm.ignored()
}
!4 = distinct !DISubprogram(name: "caller", file: !5, line: 2)
!8 = !DILocation(line: 3, scope: !4)"#,
    );
    // The original parser numbers physical lines, including ignored and invalid ones.
    let calls = serde_json::json!([
        {"symbol":"long","line":6,"debug":42},
        {"symbol":"unicode","line":8,"debug":null},
        {"symbol":"quoted target","line":9,"debug":null},
        {"symbol":null,"line":10,"debug":null},
        {"symbol":"pending","line":11,"debug":8},
        {"symbol":"vertical_tab","line":14,"debug":null},
        {"symbol":"cleared","line":15,"debug":null}
    ]);
    let crlf: Vec<_> = bytes
        .split(|&b| b == b'\n')
        .collect::<Vec<_>>()
        .join(b"\r\n".as_slice());
    for lang in [Lang::Rust, Lang::Cpp] {
        let expected = serde_json::from_value(serde_json::json!({
            "file":"",
            "definitions":[{"symbol":"caller name","local":true,"debug":4,"calls":calls}],
            "ssa":1,
            "vtable": if lang == Lang::Cpp { vec!["itanium","msvc"] } else { vec![] },
            "cpp_tables": if lang == Lang::Cpp { serde_json::json!({"_ZTV1A":["itanium"],"??_7A@@6B@":["msvc"]}) } else { serde_json::json!({}) },
            "rust_tables": if lang == Lang::Rust { serde_json::json!({"vtable.0":["rust_slot"]}) } else { serde_json::json!({}) },
            "metadata":{"files":{},"unit":null,"subprograms":[[4,5,2,"caller"]],
                        "scopes":{},"locations":{"8":{"scope":4,"parent":null,"line":3}}}
        }))
        .unwrap();
        for input in [&bytes, &crlf] {
            for width in [1, 2, 7, 4096, 262144] {
                let reader = BufReader::with_capacity(width, input.as_slice());
                assert_eq!(
                    parse_unit_ir(reader, Path::new("."), lang).unwrap(),
                    expected,
                    "{lang:?}, width {width}"
                );
            }
        }
    }
}

#[test]
fn forwarded_vtable_operands_belong_to_their_compilation_unit() {
    let module = r#"
@vtable.0 = private constant { ptr, ptr } { ptr @drop_glue, ptr @METHOD }
define void @SOURCE() !dbg !1 {
  call void @attach()
}
define internal void @attach() !dbg !2 {
  invoke void @sink(ptr align 8 @vtable.0)
    to label %ok unwind label %cleanup
}
define void @METHOD() !dbg !3 {
}
define void @drop_glue() !dbg !4 {
}
!1 = distinct !DISubprogram(name: "SOURCE", file: !10, line: LINE1)
!2 = distinct !DISubprogram(name: "attach<T>", file: !11, line: 8)
!3 = distinct !DISubprogram(name: "METHOD", file: !10, line: LINE2)
!4 = distinct !DISubprogram(name: "drop_glue", file: !10, line: 50)
!10 = !DIFile(filename: "src/lib.rs", directory: "$ROOT")
!11 = !DIFile(filename: "/dep/api.rs", directory: "")
"#;
    let first = module
        .replace("SOURCE", "caller")
        .replace("METHOD", "next")
        .replace("LINE1", "10")
        .replace("LINE2", "20");
    let second = module
        .replace("SOURCE", "other")
        .replace("METHOD", "add_parents")
        .replace("LINE1", "40")
        .replace("LINE2", "30");
    let result = scan("vtable-registration", &[&first, &second]);
    assert_eq!(
        result.registrations,
        [
            ("test::caller".into(), "test::Walk::next".into()),
            ("test::other".into(), "test::add_parents".into()),
        ]
        .into_iter()
        .collect()
    );
}

/// A definition in src/test.cc: symbol, internal, subprogram line, calls as (callee, IR line).
type CppDef<'a> = (&'a str, bool, u32, &'a [(&'a str, usize)]);

/// A parsed C++ unit with the given definitions and dead NRVO cleanup lines.
fn cpp_unit(file: &str, defs: &[CppDef<'_>], dead_lines: &[usize]) -> UnitIr {
    let definitions: Vec<_> = defs
        .iter()
        .enumerate()
        .map(|(i, (symbol, local, _, calls))| {
            let calls: Vec<_> = calls
                .iter()
                .map(|(callee, line)| serde_json::json!({"symbol": callee, "debug": null, "line": line}))
                .collect();
            serde_json::json!({"symbol": symbol, "local": local, "debug": i + 1, "calls": calls})
        })
        .collect();
    let subprograms: Vec<_> = defs
        .iter()
        .enumerate()
        .map(|(i, (symbol, _, line, _))| serde_json::json!([i + 1, 100, line, symbol]))
        .collect();
    serde_json::from_value(serde_json::json!({
        "file": file,
        "definitions": definitions,
        "vtable": [],
        "dead_cleanups": dead_lines,
        "ssa": 0,
        "metadata": {"files": {"100": "src/test.cc"}, "unit": null, "subprograms": subprograms,
                     "scopes": {}, "locations": {}}
    }))
    .unwrap()
}

#[test]
fn cpp_dead_cleanups_intersect_only_units_that_define_the_function() {
    let index = DebugIndex::new_cpp([
        ("src/test.cc", 10, "make", "make", ""),
        ("src/test.cc", 20, "dtor", "dtor", ""),
        ("src/test.cc", 30, "other", "other", ""),
    ]);
    // `make` destroys `dtor` only on the NRVO path that never runs (IR line 3).
    let dead = cpp_unit(
        "a.cc",
        &[
            ("make", false, 10, &[("dtor", 3)]),
            ("dtor", false, 20, &[]),
        ],
        &[3],
    );
    let absent = cpp_unit("b.cc", &[("other", false, 30, &[])], &[]);
    let empty = cpp_unit("c.cc", &[("make", false, 10, &[])], &[]);
    let dead_of = |units: &[UnitIr]| {
        let scan = contract_units(units, &index, Lang::Cpp);
        scan.dead_nrvo.get("make").cloned()
    };
    let only_dtor = Some(HashSet::from(["dtor".to_string()]));
    assert_eq!(dead_of(&[dead.clone(), absent.clone()]), only_dtor);
    assert_eq!(dead_of(&[absent, dead.clone()]), only_dtor);
    // A definition with no dead cleanup empties the intersection, first or later.
    assert_eq!(dead_of(&[dead.clone(), empty.clone()]), None);
    assert_eq!(dead_of(&[empty, dead]), None);
}

#[test]
fn cpp_pair_keeps_the_chain_of_the_first_start_that_reaches_it() {
    let index = DebugIndex::new_cpp([
        ("src/test.cc", 10, "helper", "helper", ""),
        ("src/test.cc", 20, "leaf", "leaf", ""),
        ("src/test.cc", 30, "other", "other", ""),
    ]);
    // Each unit has its own internal copy of `helper`; the second one has more calls.
    let one = cpp_unit(
        "a.cc",
        &[
            ("helper", true, 10, &[("leaf", 5)]),
            ("leaf", false, 20, &[]),
        ],
        &[],
    );
    let two = cpp_unit(
        "b.cc",
        &[
            ("helper", true, 10, &[("other", 6), ("leaf", 7)]),
            ("other", false, 30, &[]),
        ],
        &[],
    );
    for (units, file, line) in [
        ([one.clone(), two.clone()], "a.cc", 5),
        ([two, one], "b.cc", 7),
    ] {
        let scan = contract_units(&units, &index, Lang::Cpp);
        let pair = scan
            .pairs
            .iter()
            .find(|p| (&*p.from, &*p.to, p.direct) == ("helper", "leaf", true))
            .unwrap();
        let step = &pair.sample_ir_chain[0];
        assert_eq!((step.file.as_path(), step.line), (Path::new(file), line));
    }
}

#[test]
fn cpp_lambdas_belong_to_their_enclosing_function_not_a_same_line_functor() {
    // `owner` (lines 10-14) holds a local functor `F` and a lambda on line 11, and another lambda
    // on line 12; a namespace-scope lambda (line 25) is called from `user`.
    let index = DebugIndex::new_cpp([
        (
            "src/test.cc",
            10,
            "owner",
            "owner",
            "void owner() {\n\n\n\n}",
        ),
        ("src/test.cc", 11, "F::operator()", "F::operator()", ""),
        ("src/test.cc", 20, "leaf", "leaf", ""),
        ("src/test.cc", 21, "other", "other", ""),
        ("src/test.cc", 30, "user", "user", ""),
    ]);
    let defs: &[(&str, &str, u32, &[&str])] = &[
        (
            "_Z5ownerv",
            "owner",
            10,
            &["_ZZ5ownervENKUlvE_clEv", "_ZZ5ownervENKUlvE0_clEv"],
        ),
        ("_ZZ5ownervENK1FclEv", "operator()", 11, &["_Z5otherv"]),
        ("_ZZ5ownervENKUlvE_clEv", "operator()", 11, &["_Z4leafv"]),
        ("_ZZ5ownervENKUlvE0_clEv", "operator()", 12, &["_Z4leafv"]),
        ("_ZNK3$_0clEv", "operator()", 25, &["_Z5otherv"]),
        ("_Z4userv", "user", 30, &["_ZNK3$_0clEv"]),
        ("_Z4leafv", "leaf", 20, &[]),
        ("_Z5otherv", "other", 21, &[]),
    ];
    let unit: UnitIr = serde_json::from_value(serde_json::json!({
        "file": "a.cc",
        "definitions": defs.iter().enumerate().map(|(i, (symbol, _, line, calls))| serde_json::json!({
            "symbol": symbol, "local": false, "debug": i + 1,
            "calls": calls.iter().map(|c| serde_json::json!({"symbol": c, "debug": null, "line": line})).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "vtable": [],
        "dead_cleanups": [],
        "ssa": 0,
        "metadata": {"files": {"100": "src/test.cc"}, "unit": null, "scopes": {}, "locations": {},
            "subprograms": defs.iter().enumerate().map(|(i, (_, name, line, _))| serde_json::json!([i + 1, 100, line, name])).collect::<Vec<_>>()}
    }))
    .unwrap();
    let scan = contract_units(&[unit], &index, Lang::Cpp);
    let pairs: Vec<_> = scan
        .pairs
        .iter()
        .map(|p| (&*p.from, &*p.to, p.direct))
        .collect();
    assert_eq!(
        pairs,
        [
            ("F::operator()", "other", true),
            ("owner", "leaf", false),
            ("user", "other", false),
        ]
    );
    // a lambda is no unmatched functor: `F::operator()` keeps its negative evidence
    assert!(
        scan.unresolved_targets.is_empty(),
        "{:?}",
        scan.unresolved_targets
    );
}
