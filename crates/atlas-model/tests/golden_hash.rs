//! fixtures/hash/cases.json: the same cases scripts/lib/hash.mjs passes.
mod common;

use atlas_model::hash::{body_hash, normalize};
use pretty_assertions::assert_eq;
use std::collections::{BTreeMap, HashSet};

#[test]
fn hash_cases() {
    let cases = common::read_json("hash/cases.json");
    let cases = cases["cases"].as_array().expect("cases");
    assert!(cases.len() >= 30);
    let mut same: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut differ: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for c in cases {
        let (name, code) = (c["name"].as_str().unwrap(), c["code"].as_str().unwrap());
        assert_eq!(
            normalize(code),
            c["normalized"].as_str().unwrap(),
            "case {name}"
        );
        if let Some(g) = c["sameGroup"].as_str() {
            same.entry(g.into()).or_default().push(body_hash(code));
        }
        if let Some(g) = c["differGroup"].as_str() {
            differ.entry(g.into()).or_default().push(body_hash(code));
        }
    }
    for (g, hs) in same {
        assert_eq!(hs.iter().collect::<HashSet<_>>().len(), 1, "sameGroup {g}");
    }
    for (g, hs) in differ {
        assert_eq!(
            hs.iter().collect::<HashSet<_>>().len(),
            hs.len(),
            "differGroup {g}"
        );
    }
}

#[test]
fn example_data_hashes() {
    let d = common::read_json("strata/atlas-data.json");
    let mut fns: Vec<&serde_json::Value> =
        d["base"]["functions"].as_array().unwrap().iter().collect();
    for c in d["commits"].as_array().unwrap() {
        for k in ["added", "modified"] {
            if let Some(list) = c["delta"]["functions"][k].as_array() {
                fns.extend(list);
            }
        }
    }
    assert_eq!(fns.len(), 69);
    for f in fns {
        assert_eq!(
            body_hash(f["code"].as_str().unwrap()),
            f["hash"].as_str().unwrap(),
            "{}",
            f["id"]
        );
    }
}
