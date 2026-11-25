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
            atlas,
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
