use crate::direct::{merge_call_sites, populate_dyn_candidates};
use crate::gather::Gather;
use crate::parse::{Def, FnKind, Scope, Tu, Unit};
use crate::placement::{function_targets, shared_dirs};
use crate::records::{dep_hashes, hex16, ref_index, sem_hash_of};
use crate::report::{current_peak_rss_bytes, label_at};
use crate::targets::{compile_config_of, top_folder};
use crate::worker::{WorkerMeta, worker_meta_line};
use crate::{
    Merged, Targets, comment_text, compdb, cut, doc_comment, parse, parse_proc_status_vmhwm,
};
use atlas_model::schema::{CallSite, Confidence, Edge, EdgeKind};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::PathBuf;

#[test]
fn worker_meta_line_round_trips_and_is_not_a_result() {
    let meta = WorkerMeta {
        worker_peak_rss_bytes: 123_456_789,
    };
    let line = serde_json::to_string(&meta).unwrap();
    assert_eq!(line, r#"{"workerPeakRssBytes":123456789}"#);
    assert_eq!(worker_meta_line(&format!("{line}\n")), Some(123_456_789));
    assert_eq!(worker_meta_line(""), None);
    let tu = serde_json::to_string(&Tu::default()).unwrap();
    assert_eq!(worker_meta_line(&tu), None);
    let peak = parse_proc_status_vmhwm("VmPeak:\t 9 kB\nVmHWM:\t    2048 kB\n");
    assert_eq!(peak, Some(2048 * 1024));
    assert_eq!(
        current_peak_rss_bytes().is_some(),
        cfg!(target_os = "linux")
    );
}

#[test]
fn comments_lose_their_markers() {
    assert_eq!(comment_text("/// The area.\n/// More."), "The area.\nMore.");
    assert_eq!(
        comment_text("/**\n * Runs it.\n *\n * Then.\n */"),
        "Runs it.\n\nThen."
    );
    assert_eq!(comment_text("// Prints."), "Prints.");
    assert_eq!(comment_text("/* Runs the tool. */"), "Runs the tool.");
    assert_eq!(doc_comment("/** @page Ex Read it. */"), None);
    assert_eq!(
        doc_comment("/// \\brief Reads it."),
        Some("Reads it.".into())
    );
    assert_eq!(doc_comment("//"), None);
}

#[test]
fn unresolved_labels_name_their_place() {
    assert_eq!(label_at("a/b.h:82 T::kName"), Some(("a/b.h", 82)));
    assert_eq!(label_at("my dir/b.h:7 new Foo"), Some(("my dir/b.h", 7)));
    assert_eq!(label_at("C:/x/b.h:103 103:7"), Some(("C:/x/b.h", 103)));
    assert_eq!(label_at(":5 f"), Some(("", 5)));
}

#[test]
fn definitions_are_cut_and_dedented() {
    let src = "namespace a {\n    int f(int x) {\n        return x;\n    }\n    int g() { return 1; }  // c\n}\n";
    let at = |line, col| parse::At { line, col };
    assert_eq!(
        cut(src, at(2, 5), at(4, 6)).as_deref(),
        Some("int f(int x) {\n    return x;\n}")
    );
    assert_eq!(
        cut(src, at(5, 5), at(5, 26)).as_deref(),
        Some("int g() { return 1; }")
    );
    assert_eq!(cut(src, at(9, 1), at(9, 2)), None);
}

#[test]
fn a_header_near_no_sources_uses_its_top_folder() {
    let root = std::env::temp_dir();
    let target = |name: &str, executable, source: &str| compdb::Target {
        name: name.into(),
        executable,
        sources: vec![root.join(source)],
        ..Default::default()
    };
    let mut targets = Targets {
        list: vec![
            target("a_bin", true, "tools/a.cc"),
            target("y_lib", false, "util/y.cc"),
            target("z_lib", false, "src/z.cc"),
        ],
        from_cmake: true,
        from: "cmake",
        by_file: [("tools/a.cc", 0), ("util/y.cc", 1), ("src/z.cc", 2)]
            .into_iter()
            .map(|(f, t)| (f.to_string(), vec![t]))
            .collect(),
    };
    let at = parse::At { line: 1, col: 1 };
    let def = Def {
        usr: "c:@F@f#".into(),
        kind: FnKind::Function,
        template: false,
        scope: Vec::new(),
        namespaces: 0,
        name: "f".into(),
        params: "()".into(),
        file: "include/pub.h".into(),
        start: at,
        end: at,
        body_line: None,
        internal: false,
        comment: None,
        overrides: Vec::new(),
        calls: Vec::new(),
        implicit_dtors: Vec::new(),
        dead_dtors: Vec::new(),
        template_bindings: Vec::new(),
        qualifiers: Vec::new(),
        access: None,
        decl_site: None,
        override_refs: Vec::new(),
        unresolved_at: Vec::new(),
        external_at: Vec::new(),
        cond_at: Vec::new(),
        refs: Vec::new(),
        sem_hash: None,
        sem_lines: None,
    };
    // read by the program's unit, the first library's one and two of the second library's
    let merged = [Merged {
        def,
        units: vec![0, 1, 2, 3],
        calls: Vec::new(),
        implicit_dtors: Vec::new(),
        template_bindings: Vec::new(),
        refs: BTreeMap::new(),
        clean_sem_hashes: BTreeSet::new(),
        all_sem_hashes: BTreeSet::new(),
        external_at: BTreeSet::new(),
    }];
    let scope = Scope {
        root: root.clone(),
        ..Scope::default()
    };
    let units = [Some(0), Some(1), Some(2), Some(2)];
    let got = function_targets(&mut targets, &scope, &merged, &units, "top");
    assert_eq!(targets.list[got[0]].name, "include");
}

#[test]
fn listed_header_keeps_cmake_owner_and_multi_variant_splits_target() {
    let root = PathBuf::from("/repo");
    let target = |name: &str, executable: bool, src: &str| compdb::Target {
        name: name.into(),
        executable,
        kind: if executable {
            "EXECUTABLE"
        } else {
            "STATIC_LIBRARY"
        }
        .into(),
        sources: vec![root.join(src)],
        ..Default::default()
    };
    let mut targets = Targets {
        list: vec![
            target("cli", true, "src/cli/main.c"),
            target("util", false, "src/util/alloc.h"),
            target("prod_a", false, "src/shared.cpp"),
            target("prod_b", false, "src/shared.cpp"),
        ],
        from_cmake: true,
        from: "cmake",
        by_file: [
            ("src/cli/main.c", vec![0]),
            ("src/util/alloc.h", vec![1]),
            ("src/shared.cpp", vec![2, 3]),
        ]
        .into_iter()
        .map(|(f, ts)| (f.to_string(), ts))
        .collect(),
    };
    let mk_def = |usr: &str, file: &str, name: &str| Def {
        usr: usr.into(),
        kind: FnKind::Function,
        template: false,
        scope: Vec::new(),
        namespaces: 0,
        name: name.into(),
        params: "()".into(),
        file: file.into(),
        start: parse::At { line: 1, col: 1 },
        end: parse::At { line: 1, col: 1 },
        body_line: None,
        internal: true,
        comment: None,
        overrides: Vec::new(),
        calls: Vec::new(),
        implicit_dtors: Vec::new(),
        dead_dtors: Vec::new(),
        template_bindings: Vec::new(),
        qualifiers: Vec::new(),
        access: None,
        decl_site: None,
        override_refs: Vec::new(),
        unresolved_at: Vec::new(),
        external_at: Vec::new(),
        cond_at: Vec::new(),
        refs: Vec::new(),
        sem_hash: None,
        sem_lines: None,
    };
    let merged = [
        // Header listed under `util`, compiled in `cli`'s TU: must stay `util`, not `cli`.
        Merged {
            def: mk_def("c:@F@git__free", "src/util/alloc.h", "git__free"),
            units: vec![0],
            calls: Vec::new(),
            implicit_dtors: Vec::new(),
            template_bindings: Vec::new(),
            refs: BTreeMap::new(),
            clean_sem_hashes: BTreeSet::new(),
            all_sem_hashes: BTreeSet::new(),
            external_at: BTreeSet::new(),
        },
        // Multi-variant primary source listed under both `prod_a` and `prod_b`: follows unit.
        Merged {
            def: mk_def("c:@F@run", "src/shared.cpp", "run"),
            units: vec![1],
            calls: Vec::new(),
            implicit_dtors: Vec::new(),
            template_bindings: Vec::new(),
            refs: BTreeMap::new(),
            clean_sem_hashes: BTreeSet::new(),
            all_sem_hashes: BTreeSet::new(),
            external_at: BTreeSet::new(),
        },
        Merged {
            def: mk_def("c:@F@run", "src/shared.cpp", "run"),
            units: vec![2],
            calls: Vec::new(),
            implicit_dtors: Vec::new(),
            template_bindings: Vec::new(),
            refs: BTreeMap::new(),
            clean_sem_hashes: BTreeSet::new(),
            all_sem_hashes: BTreeSet::new(),
            external_at: BTreeSet::new(),
        },
    ];
    let scope = Scope {
        root,
        ..Scope::default()
    };
    let units = [Some(0), Some(2), Some(3)];
    let got = function_targets(&mut targets, &scope, &merged, &units, "top");
    assert_eq!(targets.list[got[0]].name, "util");
    assert_eq!(targets.list[got[1]].name, "prod_a");
    assert_eq!(targets.list[got[2]].name, "prod_b");
}

#[test]
fn folders_and_paths() {
    assert_eq!(shared_dirs("a/b/c.h", "a/b/d.cpp"), 2);
    assert_eq!(shared_dirs("a/c.h", "b/d.cpp"), 0);
    assert_eq!(top_folder("src/x.c", "r"), "src");
    assert_eq!(top_folder("x.c", "r"), "r");
}

#[test]
fn compile_config_is_deterministic_from_args_only() {
    let mk = |file: &str, args: &[&str]| {
        (
            file.to_string(),
            Unit {
                file: PathBuf::from(file),
                dir: PathBuf::from("/repo"),
                args: args.iter().map(|s| s.to_string()).collect(),
                outputs: Vec::new(),
            },
        )
    };
    let u1 = mk(
        "a.cpp",
        &[
            "clang++",
            "--target=x86_64-linux-gnu",
            "-std=c++20",
            "-DCOMMON=1",
            "-DVER=2",
            "-DONLY_A",
        ],
    );
    let u2 = mk(
        "b.c",
        &[
            "clang",
            "-target",
            "x86_64-linux-gnu",
            "-std=c11",
            "-DCOMMON",
            "-DVER=2",
            "-DONLY_B",
            "-UONLY_A",
        ],
    );
    let fwd = compile_config_of(&[u1.clone(), u2.clone()]).unwrap();
    let rev = compile_config_of(&[u2, u1]).unwrap();
    assert_eq!(fwd, rev);
    assert_eq!(fwd.target.as_deref(), Some("x86_64-linux-gnu"));
    assert_eq!(
        fwd.stds.as_deref(),
        Some(&["c++20".to_string(), "c11".to_string()][..])
    );
    assert_eq!(
        fwd.defines.as_deref(),
        Some(&["COMMON".to_string(), "VER=2".to_string()][..])
    );
    assert_eq!(fwd.define_sets, Some(2));
}

#[test]
fn merge_call_sites_keeps_the_deepest_loop_and_shared_guards_at_a_position() {
    let site = |line, col, loop_depth| CallSite {
        line,
        col: Some(col),
        loop_depth,
        cond: None,
    };
    let g = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let v = vec![
        (site(7, 5, Some(1)), g(&["[a]", "[b]"])),
        (site(3, 9, None), g(&[])),
        (site(7, 5, Some(2)), g(&["[a]"])),
        (site(7, 5, None), g(&["[a]", "[b]"])),
        (site(3, 9, None), g(&[])),
    ];
    let guarded = CallSite {
        cond: Some("[a]".into()),
        ..site(7, 5, Some(2))
    };
    assert_eq!(merge_call_sites(v), vec![site(3, 9, None), guarded]);
}

#[test]
fn populate_dyn_candidates_uses_min_across_sites_and_skips_siteless() {
    let mk_edge = |from: &str, to: &str, kind: EdgeKind, sites: Option<Vec<CallSite>>| Edge {
        from: from.into(),
        to: to.into(),
        kind,
        cond: None,
        via: None,
        conf: Some(Confidence::Inferred),
        ctx: None,
        sites,
        candidates: None,
    };
    let site = |line, col| CallSite {
        line,
        col: Some(col),
        loop_depth: None,
        cond: None,
    };
    let mut edges = vec![
        // site (10, 5) has 2 dyn targets (A, B); site (20, 5) has 3 dyn targets (A, B, C)
        mk_edge(
            "f",
            "A",
            EdgeKind::Dyn,
            Some(vec![site(10, 5), site(20, 5)]),
        ),
        mk_edge(
            "f",
            "B",
            EdgeKind::Dyn,
            Some(vec![site(10, 5), site(20, 5)]),
        ),
        mk_edge("f", "C", EdgeKind::Dyn, Some(vec![site(20, 5)])),
        // siteless dyn edge (e.g., implicit dtor) must omit candidates
        mk_edge("f", "D", EdgeKind::Dyn, None),
        // call edge at same site must not inflate dyn count or get candidates
        mk_edge("f", "E", EdgeKind::Call, Some(vec![site(10, 5)])),
    ];
    populate_dyn_candidates(&mut edges);
    assert_eq!(edges[0].candidates, Some(2));
    assert_eq!(edges[1].candidates, Some(2));
    assert_eq!(edges[2].candidates, Some(3));
    assert_eq!(edges[3].candidates, None);
    assert_eq!(edges[4].candidates, None);
}

#[test]
fn gather_merge_keeps_refs_union_and_order_independent_sem_hashes() {
    use atlas_model::schema::RefKind;
    let mk_def = |refs: Vec<parse::RawRefUse>, sem_hash: &str| Def {
        usr: "c:@F@hdr_fn#".into(),
        kind: FnKind::Function,
        template: false,
        scope: vec![],
        namespaces: 0,
        name: "hdr_fn".into(),
        params: "()".into(),
        file: "inc/hdr.h".into(),
        start: parse::At { line: 5, col: 1 },
        end: parse::At { line: 10, col: 1 },
        body_line: Some(5),
        internal: false,
        comment: None,
        overrides: vec![],
        calls: vec![],
        implicit_dtors: vec![],
        dead_dtors: vec![],
        template_bindings: vec![],
        qualifiers: vec![],
        access: None,
        decl_site: None,
        override_refs: vec![],
        unresolved_at: vec![],
        external_at: vec![],
        cond_at: vec![],
        refs,
        sem_hash: Some(sem_hash.into()),
        sem_lines: None,
    };
    let sym_a = parse::RawRefSymbol {
        symbol: "c:@g_a".into(),
        name: "g_a".into(),
        kind: RefKind::Global,
        file: "inc/hdr.h".into(),
        line: 1,
        sig: "int".into(),
    };
    let sym_b = parse::RawRefSymbol {
        symbol: "c:@g_b".into(),
        name: "g_b".into(),
        kind: RefKind::Global,
        file: "inc/hdr.h".into(),
        line: 2,
        sig: "int".into(),
    };
    let tu1 = Tu {
        file: "src/a.cc".into(),
        ref_symbols: vec![sym_a.clone()],
        defs: vec![mk_def(
            vec![parse::RawRefUse {
                sym: 0,
                access: 1,
                line: 7,
            }],
            "aaaa1111bbbb2222",
        )],
        ..Tu::default()
    };
    let tu2 = Tu {
        file: "src/b.cc".into(),
        ref_symbols: vec![sym_b.clone(), sym_a.clone()],
        defs: vec![mk_def(
            vec![
                parse::RawRefUse {
                    sym: 1,
                    access: 2,
                    line: 7,
                },
                parse::RawRefUse {
                    sym: 0,
                    access: 1,
                    line: 8,
                },
            ],
            "cccc3333dddd4444",
        )],
        ..Tu::default()
    };
    let mut g = Gather::new(vec![vec![0], vec![0]], vec![0, 0], HashSet::new());
    g.add(tu1);
    g.add(tu2);
    assert_eq!(g.ref_symbols.len(), 2);
    assert_eq!(g.merged.len(), 1);
    let m = &g.merged[0];
    // sym_a at line 7 was read (1) in tu1 and written (2) in tu2 -> OR'd to 3
    assert_eq!(m.refs.get(&(0, 7)), Some(&3));
    // sym_b at line 8 was remapped from local 0 -> global 1
    assert_eq!(m.refs.get(&(1, 8)), Some(&1));
    assert_eq!(
        m.clean_sem_hashes.iter().cloned().collect::<Vec<_>>(),
        vec!["aaaa1111bbbb2222", "cccc3333dddd4444"]
    );
}

fn reference_units() -> Vec<Tu> {
    use atlas_model::schema::RefKind;
    // each unit counts its own active lines: here, as many as it has references
    let def = |name: &str, line: u32, refs: Vec<(u32, u8, u32)>, sem: &str| Def {
        sem_lines: Some(refs.len() as u32),
        usr: format!("c:@F@{name}#"),
        kind: FnKind::Function,
        template: false,
        scope: vec![],
        namespaces: 0,
        name: name.into(),
        params: "()".into(),
        file: "inc/hdr.h".into(),
        start: parse::At { line, col: 1 },
        end: parse::At {
            line: line + 5,
            col: 1,
        },
        body_line: Some(line),
        internal: false,
        comment: None,
        overrides: vec![],
        calls: vec![],
        implicit_dtors: vec![],
        dead_dtors: vec![],
        template_bindings: vec![],
        qualifiers: vec![],
        access: None,
        decl_site: None,
        override_refs: vec![],
        unresolved_at: vec![],
        external_at: vec![],
        cond_at: vec![],
        refs: (refs.into_iter())
            .map(|(sym, access, line)| parse::RawRefUse { sym, access, line })
            .collect(),
        sem_hash: Some(sem.into()),
    };
    let sym = |name: &str, kind: RefKind, line: u32, sig: &str| parse::RawRefSymbol {
        symbol: format!("c:@{name}"),
        name: name.into(),
        kind,
        file: "inc/hdr.h".into(),
        line,
        sig: sig.into(),
    };
    let (g_a, g_b) = (
        sym("g_a", RefKind::Global, 1, "int"),
        sym("g_b", RefKind::Global, 2, ""),
    );
    let ty = sym("T", RefKind::Type, 3, "struct");
    // one header's f and g seen by three units, each with its own symbol numbers
    vec![
        Tu {
            file: "src/a.cc".into(),
            ref_symbols: vec![g_a.clone(), ty.clone()],
            defs: vec![
                def("f", 10, vec![(0, 1, 12), (1, 0, 11)], "aaaa"),
                def("g", 20, vec![], "gggg"),
            ],
            ..Tu::default()
        },
        Tu {
            file: "src/b.cc".into(),
            ref_symbols: vec![ty.clone(), g_b.clone(), g_a.clone()],
            defs: vec![
                def("g", 20, vec![(1, 2, 22)], "gggg"),
                def("f", 10, vec![(2, 2, 12), (2, 1, 13), (0, 0, 11)], "bbbb"),
            ],
            ..Tu::default()
        },
        Tu {
            file: "src/c.cc".into(),
            ref_symbols: vec![sym("g_b", RefKind::Global, 2, "long")],
            defs: vec![def("g", 20, vec![(0, 1, 23)], "gggg")],
            ..Tu::default()
        },
    ]
}

#[test]
fn refs_sem_hash_and_dep_hash_do_not_depend_on_unit_order() {
    let built = |order: [usize; 3]| {
        let mut g = Gather::new(vec![vec![0]; 3], vec![0; 3], HashSet::new());
        let mut tus: Vec<Option<Tu>> = reference_units().into_iter().map(Some).collect();
        for u in order {
            g.add(tus[u].take().expect("each unit once"));
        }
        let ids: Vec<String> = g.merged.iter().map(|m| m.def.name.clone()).collect();
        let edge: Edge =
            serde_json::from_value(serde_json::json!({"from": "f", "to": "g", "kind": "call"}))
                .expect("an edge");
        let refs = ref_index(&g.merged, &ids, &|_| true, &g.ref_symbols);
        let dep = dep_hashes(&g.merged, &ids, &[edge], &g.ref_symbols);
        let hashes: BTreeMap<String, (Option<String>, String)> = (g.merged.iter().zip(dep))
            .map(|(m, dep)| (m.def.name.clone(), (sem_hash_of(m), dep)))
            .collect();
        let lines: BTreeMap<String, Option<u32>> = (g.merged.iter())
            .map(|m| (m.def.name.clone(), m.def.sem_lines))
            .collect();
        (serde_json::to_string(&refs).expect("json"), hashes, lines)
    };
    let first = built([0, 1, 2]);
    assert_eq!(first, built([2, 1, 0]));
    assert_eq!(first, built([1, 2, 0]));
    let (refs, hashes, lines) = first;
    // the most active lines any unit saw
    assert_eq!((lines["f"], lines["g"]), (Some(3), Some(1)));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&refs).expect("json"),
        serde_json::json!({
            "symbols": [
                {"symbol": "c:@g_a", "name": "g_a", "kind": "global", "file": "inc/hdr.h", "line": 1},
                {"symbol": "c:@g_b", "name": "g_b", "kind": "global", "file": "inc/hdr.h", "line": 2},
                {"symbol": "c:@T", "name": "T", "kind": "type", "file": "inc/hdr.h", "line": 3},
            ],
            "byFn": {
                "f": [{"sym": 0, "access": 3, "lines": [12, 13]}, {"sym": 2, "lines": [11]}],
                "g": [{"sym": 1, "access": 3, "lines": [22, 23]}],
            },
        })
    );
    // f's units disagree: a hash of both; g's agree: theirs. Every function has a depHash
    assert_eq!(hashes["f"].0, Some(hex16(&["aaaa".into(), "bbbb".into()])));
    assert_eq!(hashes["g"].0.as_deref(), Some("gggg"));
    assert!(hashes.values().all(|(_, dep)| dep.len() == 16));
    assert_ne!(hashes["f"].1, hashes["g"].1);
}
