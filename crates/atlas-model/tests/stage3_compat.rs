//! F2: the compatibility promise of `repo-atlas/1` across stages. Data made before Stage 3 keeps
//! validating, loading and packing; Stage 3's additive optional fields do the same without a new
//! packed version; anything outside the schema is still refused.

mod common;

use atlas_model::hash::body_hash;
use atlas_model::packed::{decode, decode_with_code, encode};
use atlas_model::{Atlas, validate};
use common::read_json;
use serde_json::{Value, json};

/// The packed header: the name and format version 4.
const MAGIC_V4: &[u8] = b"RATLAS\x04\x00";

fn codes(v: &Value) -> Vec<&'static str> {
    validate(v).errors.iter().map(|i| i.code).collect()
}

/// One function, one edge, one command, with every Stage 3 field.
fn stage3() -> Value {
    let f = |id: &str, hash: &str| {
        json!({
            "id": id, "symbol": format!("c:@F@{id}#"), "crate": "app", "name": id,
            "file": "src/a.cc", "line": 3, "endLine": 9, "summary": "요약",
            "code": "", "hash": hash,
            "semHash": "0123456789abcdef", "semLines": 6, "depHash": "fedcba9876543210",
            "signature": format!("int {id}(int x)"),
            "metrics": {"cyclomatic": 2, "maxNesting": 1, "params": 1},
        })
    };
    json!({
        "schema": "repo-atlas/1",
        "repo": {"name": "stage3", "lang": "cpp"},
        "refs": {
            "symbols": [{"symbol": "c:@g_flag", "name": "g_flag", "kind": "global", "file": "src/a.h", "line": 3}],
            "byFn": {"run": [{"sym": 0, "access": 2, "lines": [5]}]},
        },
        "noCode": true,
        "crates": [{"id": "app", "name": "app"}],
        "base": {
            "commit": {"sha": "a1f3c09"},
            "functions": [f("run", "00112233aabbccdd"), f("step", "ffeeddcc44556677")],
            "edges": [{"from": "run", "to": "step", "kind": "call"}],
            "commands": [{"id": "bin:app", "group": "CLI", "verb": "CLI", "label": "app", "root": "run",
                          "reg": "src/a.cc:3"}],
        },
    })
}

#[test]
fn commandless_library_warns_and_round_trips_in_v4() {
    let mut val = stage3();
    val["base"]["commands"] = json!([]);
    val["repo"]["library"] = json!(true);
    let report = validate(&val);
    assert!(report.ok(), "{:?}", report.errors);
    for code in ["cmd_none", "fn_unreachable"] {
        assert!(report.warnings.iter().any(|w| w.code == code), "{code}");
    }
    let atlas = Atlas::from_value(val).unwrap();
    let (structure, code) = encode(&atlas);
    assert!(structure.starts_with(MAGIC_V4));
    let (back, _) = decode(&structure).unwrap();
    assert_eq!(back.repo.library, Some(true));
    assert!(back.base.commands.is_empty());
    assert_eq!(encode(&back), (structure, code));
}

#[test]
fn missing_or_false_library_still_requires_commands() {
    let mut atlas = Atlas::from_value(stage3()).unwrap();
    atlas.base.commands.clear();
    for library in [None, Some(false)] {
        atlas.repo.library = library;
        let report = validate(&serde_json::to_value(&atlas).unwrap());
        assert!(!report.ok());
        assert!(report.errors.iter().any(|e| e.code == "cmd_none"));
    }
}

#[test]
fn legacy_stage0_to_stage2_fixtures_stay_valid_and_packable() {
    for name in ["strata", "synth-small", "cpp-synth"] {
        let val = read_json(&format!("{name}/atlas-data.json"));
        let report = validate(&val);
        assert!(report.ok(), "{name}: {:?}", report.errors);
        let atlas = Atlas::from_value(val).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!((atlas.refs.as_ref(), atlas.no_code), (None, None), "{name}");
        for f in atlas_model::packed::functions_in_order(&atlas) {
            assert!(
                f.sem_hash.is_none()
                    && f.sem_lines.is_none()
                    && f.dep_hash.is_none()
                    && f.signature.is_none()
                    && f.metrics.is_none(),
                "{name} {}",
                f.id
            );
        }
        let (structure, code) = encode(&atlas);
        assert!(structure.starts_with(MAGIC_V4), "{name}");
        // nothing of pre-Stage 3 data but the refactoring-only fields is left out of the pack
        let back = decode_with_code(&structure, &code).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(back.base.functions.len(), atlas.base.functions.len());
        assert_eq!(encode(&back), (structure, code), "{name}");
    }
}

#[test]
fn stage3_full_and_no_code_atlases_validate_load_and_pack() {
    let val = stage3();
    assert_eq!(codes(&val), [] as [&str; 0]);
    let atlas = Atlas::from_value(val.clone()).unwrap();
    // every field survives typed loading: writing it back gives the same JSON
    assert_eq!(serde_json::to_value(&atlas).unwrap(), val);
    assert_eq!(atlas.no_code, Some(true));
    assert_eq!(atlas.refs.as_ref().unwrap().symbols.len(), 1);
    let run = &atlas.base.functions[0];
    assert_eq!(run.sem_hash.as_deref(), Some("0123456789abcdef"));
    assert_eq!(run.sem_lines, Some(6));
    assert_eq!(run.dep_hash.as_deref(), Some("fedcba9876543210"));
    assert_eq!(run.signature.as_deref(), Some("int run(int x)"));
    assert_eq!(run.metrics.as_ref().unwrap().cyclomatic, 2);

    let (structure, code) = encode(&atlas);
    assert!(structure.starts_with(MAGIC_V4));
    let (bare, lens) = decode(&structure).unwrap();
    assert_eq!(lens, [0, 0]);
    assert_eq!(bare.base.functions.len(), 2);
    let back = decode_with_code(&structure, &code).unwrap();
    assert_eq!(back.base.functions[0].hash, "00112233aabbccdd");

    // the same atlas with its bodies: the hash is checked against the code again
    let mut full = stage3();
    full.as_object_mut().unwrap().remove("noCode");
    for f in full["base"]["functions"].as_array_mut().unwrap() {
        let body = format!("{} {{ return x; }}", f["signature"].as_str().unwrap());
        f["hash"] = body_hash(&body).into();
        f["code"] = body.into();
    }
    assert_eq!(codes(&full), [] as [&str; 0]);
    let atlas = Atlas::from_value(full.clone()).unwrap();
    assert_eq!(serde_json::to_value(&atlas).unwrap(), full);
    let (structure, code) = encode(&atlas);
    assert!(structure.starts_with(MAGIC_V4));
    let back = decode_with_code(&structure, &code).unwrap();
    assert_eq!(back.base.functions[1].code, atlas.base.functions[1].code);
}

#[test]
fn unknown_fields_and_invalid_no_code_are_rejected() {
    let mut root = stage3();
    root["stage4"] = json!(true);
    let mut function = stage3();
    function["base"]["functions"][0]["sumary"] = json!("오타");
    for bad in [root, function] {
        assert!(codes(&bad).contains(&"field_unknown"), "{:?}", codes(&bad));
        assert!(Atlas::from_value(bad).is_err());
    }

    let mut not_hex = stage3();
    not_hex["base"]["functions"][0]["hash"] = json!("not-a-hash");
    assert_eq!(codes(&not_hex), ["fn_hash_mismatch"]);

    // without noCode an empty body must hash like any other body
    let mut no_flag = stage3();
    no_flag.as_object_mut().unwrap().remove("noCode");
    assert_eq!(codes(&no_flag), ["fn_hash_mismatch", "fn_hash_mismatch"]);
}
