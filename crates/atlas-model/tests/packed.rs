//! The packed form gives back the same atlas, with or without its code part.

use atlas_model::Atlas;
use atlas_model::packed::{
    CODE_CHUNK, Code, code_chunks, decode, decode_with_code, encode, functions_in_order,
};

const FIXTURES: [(&str, &str); 4] = [
    (
        "strata",
        include_str!("../../../fixtures/strata/atlas-data.json"),
    ),
    (
        "synth-small",
        include_str!("../../../fixtures/synth-small/atlas-data.json"),
    ),
    (
        "extract-mini",
        include_str!("../../../fixtures/extract-mini/atlas-data.json"),
    ),
    (
        "extract-svc",
        include_str!("../../../fixtures/extract-svc/atlas-data.json"),
    ),
];

#[test]
fn round_trip() {
    for (name, text) in FIXTURES {
        let atlas = Atlas::from_json(text).unwrap();
        let (structure, code) = encode(&atlas);
        assert_eq!(
            decode_with_code(&structure, &code).unwrap(),
            strip_unpacked(&atlas),
            "{name}"
        );
        // without the code part: everything but the bodies, and the bodies by number
        let (bare, lens) = decode(&structure).unwrap();
        let bodies: Vec<&str> = functions_in_order(&atlas)
            .map(|f| f.code.as_str())
            .collect();
        assert_eq!(lens.len(), bodies.len(), "{name}");
        assert!(
            functions_in_order(&bare).all(|f| f.code.is_empty()),
            "{name}"
        );
        let c = Code::whole(&lens, &code).unwrap();
        for (i, b) in bodies.iter().enumerate() {
            assert_eq!(c.get(i), Some(*b), "{name} {i}");
        }
        // one chunk at a time, last first
        let chunks = code_chunks(&lens, &code).unwrap();
        assert_eq!(chunks.len(), lens.len().div_ceil(CODE_CHUNK));
        assert_eq!(chunks.concat(), code);
        let mut c = Code::new(&lens);
        for (k, chunk) in chunks.iter().enumerate().rev() {
            assert!(!c.has(k));
            c.add(k, chunk.to_vec()).unwrap();
            for (i, b) in bodies.iter().enumerate() {
                let got = c.get(i);
                if Code::chunk_of(i) >= k {
                    assert_eq!(got, Some(*b), "{name} {i}");
                } else {
                    assert_eq!(got, None, "{name} {i}");
                }
            }
        }
        // the same atlas packs to the same bytes
        assert_eq!(encode(&atlas), (structure.clone(), code), "{name}");
        assert!(
            structure.len() < text.len() / 2,
            "{name}: {} of {}",
            structure.len(),
            text.len()
        );
    }
}

#[test]
fn damage_is_an_error_not_a_panic() {
    let atlas = Atlas::from_json(FIXTURES[0].1).unwrap();
    let (structure, code) = encode(&atlas);
    assert!(decode(b"not packed").is_err());
    for cut in [8, 9, 20, structure.len() / 2, structure.len() - 1] {
        assert!(decode(&structure[..cut]).is_err(), "cut at {cut}");
    }
    let mut extra = structure.clone();
    extra.push(0);
    assert!(decode(&extra).is_err());
    let (_, lens) = decode(&structure).unwrap();
    assert!(Code::whole(&lens, &code[..code.len() - 1]).is_err());
    let mut c = Code::new(&lens);
    let first = code_chunks(&lens, &code).unwrap()[0].to_vec();
    assert!(c.add(0, first[1..].to_vec()).is_err());
    assert!(c.add(99, first.clone()).is_err());
    c.add(0, first).unwrap();
    // flip bytes through the columns: whatever comes back, nothing panics
    for at in (structure.len() / 3..structure.len()).step_by(97) {
        let mut bad = structure.clone();
        bad[at] ^= 0x5a;
        let _ = decode(&bad);
    }
}

/// More functions than one chunk holds: strata's functions ten times over, under new ids.
#[test]
fn bodies_across_chunks() {
    let mut atlas = Atlas::from_json(FIXTURES[0].1).unwrap();
    let one = atlas.base.functions.clone();
    for k in 1..10 {
        atlas
            .base
            .functions
            .extend(one.iter().cloned().map(|mut f| {
                f.id = format!("{}#{k}", f.id);
                f.code = format!("{}\n// copy {k}", f.code);
                f
            }));
    }
    let (structure, code) = encode(&atlas);
    assert_eq!(decode_with_code(&structure, &code).unwrap(), atlas);
    let (_, lens) = decode(&structure).unwrap();
    let chunks = code_chunks(&lens, &code).unwrap();
    assert!(chunks.len() >= 3, "{} chunks", chunks.len());
    let bodies: Vec<&str> = functions_in_order(&atlas)
        .map(|f| f.code.as_str())
        .collect();
    let mut c = Code::new(&lens);
    c.add(1, chunks[1].to_vec()).unwrap();
    for (i, b) in bodies.iter().enumerate() {
        let want = (Code::chunk_of(i) == 1).then_some(*b);
        assert_eq!(c.get(i), want, "{i}");
    }
    // a chunk is checked against its own lengths
    assert!(c.add(2, chunks[1].to_vec()).is_err() || chunks[1].len() == chunks[2].len());
}

fn strip_unpacked(atlas: &Atlas) -> Atlas {
    let mut a = atlas.clone();
    a.refs = None;
    a.file_hashes = None;
    let clear_fn = |f: &mut atlas_model::schema::Function| {
        f.end_line = None;
        f.unresolved_calls = None;
        f.indirect_calls = None;
        f.unindexed_calls = None;
        f.external_calls = None;
        f.meta = None;
        f.partial = None;
        f.sem_hash = None;
        f.sem_lines = None;
        f.dep_hash = None;
        f.signature = None;
        f.metrics = None;
    };
    let clear_edge = |e: &mut atlas_model::schema::Edge| {
        e.sites = None;
        e.candidates = None;
    };
    for f in &mut a.base.functions {
        clear_fn(f);
    }
    for e in &mut a.base.edges {
        clear_edge(e);
    }
    if let Some(commits) = &mut a.commits {
        for c in commits {
            if let Some(delta) = &mut c.delta {
                if let Some(df) = &mut delta.functions {
                    if let Some(v) = &mut df.added {
                        v.iter_mut().for_each(clear_fn);
                    }
                    if let Some(v) = &mut df.modified {
                        v.iter_mut().for_each(clear_fn);
                    }
                }
                if let Some(de) = &mut delta.edges
                    && let Some(v) = &mut de.added
                {
                    v.iter_mut().for_each(clear_edge);
                }
            }
        }
    }
    a
}

#[test]
fn stage1_snapshot_survives_pack_and_viewer_unused_metadata_strips() {
    use atlas_model::schema::{CallSite, DeclSite, OverrideRef, SnapshotMeta, SymbolMeta};
    let mut atlas = Atlas::from_json(FIXTURES[0].1).unwrap();
    atlas.snapshot = Some(SnapshotMeta {
        id: "P4:14679153".into(),
        label: Some("post-fix".into()),
        tool_version: Some("0.2.0".into()),
    });
    atlas.compile_config = Some(atlas_model::schema::CompileConfig {
        units: vec!["src/main.cpp".into()],
        target: Some("x86_64-linux-gnu".into()),
        stds: Some(vec!["cpp:c++17".into()]),
        defines: Some(vec!["NDEBUG".into()]),
        define_sets: Some(1),
    });
    atlas.surfaces = Some(vec![atlas_model::schema::PublicSurface {
        kind: "tcl_command".into(),
        name: "report_timing".into(),
        handlers: vec![atlas.base.functions[0].id.clone()],
        reg: Some("src/reg.cpp:10".into()),
        detail: None,
    }]);
    atlas.base.functions[0].end_line = Some(42);
    atlas.base.functions[0].unresolved_calls = Some(1);
    atlas.base.functions[0].indirect_calls = Some(0);
    atlas.base.functions[0].meta = Some(SymbolMeta {
        access: Some("public".into()),
        qualifiers: Some(vec!["virtual".into()]),
        decl_site: Some(DeclSite {
            file: "inc/a.h".into(),
            line: 3,
            col: Some(2),
        }),
        overrides: Some(vec![OverrideRef {
            symbol: "c:@F@base#".into(),
            name: "Base::f".into(),
        }]),
    });
    atlas.base.functions[0].partial = Some(true);
    atlas.base.functions[0].sem_hash = Some("0123456789abcdef".into());
    atlas.base.functions[0].sem_lines = Some(12);
    atlas.base.functions[0].dep_hash = Some("fedcba9876543210".into());
    atlas.base.functions[0].signature = Some("fn f()".into());
    atlas.base.functions[0].metrics = Some(atlas_model::schema::FunctionMetrics {
        cyclomatic: 2,
        max_nesting: 1,
        params: 0,
        loop_depth: Some(2),
    });
    atlas.no_code = Some(false);
    atlas.refs = Some(atlas_model::schema::RefIndex {
        symbols: vec![atlas_model::schema::RefSymbol {
            symbol: "c:@S@Foo@FI@x".into(),
            name: "Foo::x".into(),
            kind: atlas_model::schema::RefKind::Field,
            file: "inc/a.h".into(),
            line: 7,
        }],
        by_fn: [(
            atlas.base.functions[0].id.clone(),
            vec![atlas_model::schema::RefUse {
                sym: 0,
                access: 3,
                lines: vec![12],
            }],
        )]
        .into_iter()
        .collect(),
    });
    atlas.file_hashes = Some([("src/a.cc".into(), "0".repeat(32))].into_iter().collect());
    atlas.base.functions[0].unindexed_calls = Some(1);
    atlas.base.functions[0].external_calls = Some(2);
    atlas.base.edges[0].sites = Some(vec![CallSite {
        line: 10,
        col: Some(5),
        loop_depth: Some(1),
        cond: Some("[x]".into()),
    }]);
    atlas.base.edges[0].candidates = Some(3);
    let (structure, code) = encode(&atlas);
    let decoded = decode_with_code(&structure, &code).unwrap();
    assert_eq!(decoded.snapshot, atlas.snapshot);
    assert_eq!(decoded.compile_config, atlas.compile_config);
    assert_eq!(decoded, strip_unpacked(&atlas));
}
