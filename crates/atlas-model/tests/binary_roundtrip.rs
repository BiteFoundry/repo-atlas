//! The binary form (`ABIN`): it gives back every record, in parts or whole, and refuses a damaged
//! file; and the header reader over it and over JSON.
#![cfg(feature = "binary")]
mod common;

use atlas_model::binary::{self, BinaryAtlas, ReadSections, Source};
use atlas_model::header::{read_header_fields, read_repo_only};
use atlas_model::packed::functions_in_order;
use atlas_model::schema::{REF_READ, RefIndex, RefKind, RefSymbol, RefUse};
use atlas_model::{Atlas, json};
use pretty_assertions::assert_eq;
use std::fs::{self, File};
use std::path::{Path, PathBuf};

fn dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("abin-{name}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// The example with commits, references, and more functions than one block of bodies holds. The
/// first commit changes a function of the base, which has another body there.
fn atlas() -> Atlas {
    let mut atlas = Atlas::from_value(common::read_json("strata/atlas-data.json")).unwrap();
    let first = atlas.base.functions[0].clone();
    for i in 0..600 {
        let mut f = first.clone();
        f.id = format!("more::f{i}");
        f.code = format!("fn f{i}() {{ \"한글 {i}\" }}\n");
        atlas.base.functions.push(f);
    }
    let delta = atlas.commits.as_mut().unwrap()[0].delta.as_mut().unwrap();
    let mut changed = first.clone();
    changed.code = "fn changed() {}".into();
    let functions = delta.functions.as_mut().unwrap();
    functions.modified.get_or_insert_default().push(changed);
    atlas.refs = Some(RefIndex {
        symbols: vec![RefSymbol {
            symbol: "c:@g".into(),
            name: "g".into(),
            kind: RefKind::Global,
            file: "a.c".into(),
            line: 3,
        }],
        by_fn: [(
            first.id,
            vec![RefUse {
                sym: 0,
                access: REF_READ,
                lines: vec![4, 9],
            }],
        )]
        .into(),
    });
    atlas.no_code = Some(false);
    atlas
}

fn source() -> Source {
    Source {
        sha256: [7; 32],
        len: 99,
        tool_version: "1.2.3".into(),
    }
}

fn written(atlas: &Atlas) -> Vec<u8> {
    let (mut out, mut copy) = (Vec::new(), atlas.clone());
    binary::write(&mut out, &mut copy, &source(), true).unwrap();
    assert!(copy == *atlas, "writing leaves the atlas as it was");
    out
}

#[test]
fn every_record_comes_back() {
    let dir = dir("whole");
    let path = dir.join("a.abin");
    for name in [
        "cpp-synth",
        "extract-chan",
        "extract-mini",
        "extract-svc",
        "statechart-strata",
        "strata",
        "synth-small",
    ] {
        let value = common::read_json(&format!("{name}/atlas-data.json"));
        fs::write(&path, written(&Atlas::from_value(value.clone()).unwrap())).unwrap();
        let mut kept = BinaryAtlas::open(&path).unwrap();
        let back = kept.read_atlas(ReadSections::ALL).unwrap();
        assert_eq!(serde_json::to_value(back).unwrap(), value, "{name}");
    }
    let atlas = atlas();
    fs::write(&path, written(&atlas)).unwrap();
    let mut kept = BinaryAtlas::open(&path).unwrap();
    assert_eq!(kept.source(), &source());
    assert!(kept.read_atlas(ReadSections::ALL).unwrap() == atlas);
}

#[test]
fn sections_are_read_apart() {
    let path = dir("parts").join("a.abin");
    let atlas = atlas();
    fs::write(&path, written(&atlas)).unwrap();
    let mut kept = BinaryAtlas::open(&path).unwrap();

    let header = kept.read_header().unwrap();
    assert_eq!((&header.repo, &header.crates), (&atlas.repo, &atlas.crates));
    let graph = kept.read_atlas(ReadSections::GRAPH).unwrap();
    assert!(graph.refs.is_none() && graph.base.edges == atlas.base.edges);
    assert!(graph.tests == atlas.tests);
    assert!(functions_in_order(&graph).all(|f| f.code.is_empty()));
    let refs = ReadSections {
        graph: false,
        refs: true,
        code: false,
    };
    let refs = kept.read_atlas(refs).unwrap();
    assert!(refs.refs == atlas.refs && refs.base.functions.is_empty());

    let codes: Vec<&str> = functions_in_order(&atlas)
        .map(|f| f.code.as_str())
        .collect();
    let last = codes.len() - 1;
    let slots = [last, 0, 300, 255, 256, 0];
    let want = slots.map(|i| codes[i]);
    assert_eq!(kept.read_function_codes(&slots).unwrap(), want);
    assert!(codes.contains(&"fn changed() {}") && codes[0] != "fn changed() {}");
    assert!(kept.read_function_codes(&[codes.len()]).is_err());
}

/// Any byte after the source's fields that is changed is noticed, and so is any missing end.
#[test]
fn damage_is_refused() {
    let path = dir("damage").join("a.abin");
    let bytes = written(&atlas());
    let whole = |bytes: &[u8]| {
        fs::write(&path, bytes).unwrap();
        BinaryAtlas::open(&path).and_then(|mut kept| kept.read_atlas(ReadSections::ALL))
    };
    assert!(whole(&bytes).is_ok());
    let directory = 6 + 2 + 32 + 8 + 2 + source().tool_version.len();
    let step = (bytes.len() - directory) / 200;
    let places = (directory..directory + 4 * 33).chain((directory..bytes.len()).step_by(step));
    for at in places {
        let mut damaged = bytes.clone();
        damaged[at] ^= 0x41;
        assert!(whole(&damaged).is_err(), "byte {at}");
    }
    for len in (0..bytes.len()).step_by(step) {
        assert!(whole(&bytes[..len]).is_err(), "{len} bytes");
    }
}

#[test]
fn only_the_same_content_and_version_hit() {
    let dir = dir("cache");
    let (json, cached) = (dir.join("a.json"), dir.join("a.abin"));
    let mut atlas = atlas();
    let mut text = Vec::new();
    json::write(&mut text, &atlas, 0).unwrap();
    fs::write(&json, &text).unwrap();
    let source = |version: &str| Source::of(&mut File::open(&json).unwrap(), version).unwrap();
    let made_from = source("1");
    assert_eq!(made_from.len, text.len() as u64);
    let hit = |source: &Source| binary::read_cached(&cached, source, ReadSections::ALL);
    assert!(hit(&made_from).is_none());
    binary::publish(&cached, &mut atlas, &made_from).unwrap();
    assert!(hit(&made_from).as_ref() == Some(&atlas));
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 2, "no temporary file");
    assert!(hit(&source("2")).is_none());

    // as long and as old, with another byte
    let modified = fs::metadata(&json).unwrap().modified().unwrap();
    let at = text.len() / 2;
    text[at] ^= 1;
    fs::write(&json, &text).unwrap();
    let file = File::options().write(true).open(&json).unwrap();
    file.set_modified(modified).unwrap();
    drop(file);
    assert!(hit(&source("1")).is_none());

    // what was not validated is no hit
    let mut out = Vec::new();
    binary::write(&mut out, &mut atlas, &made_from, false).unwrap();
    fs::write(&cached, out).unwrap();
    assert!(hit(&made_from).is_none());
}

#[test]
fn header_fields_are_read_without_the_rest() {
    let dir = dir("header");
    let path = dir.join("a");
    let mut atlas = atlas();
    atlas.no_code = Some(true);
    fs::write(&path, written(&atlas)).unwrap();
    assert_eq!(read_repo_only(&path).unwrap(), atlas.repo);
    let fields = read_header_fields(&path).unwrap();
    assert_eq!((fields.repo, fields.no_code), (atlas.repo, Some(true)));

    // (text, whether `repo` alone is read, `noCode` when the fields before `base` are)
    for (text, repo, fields) in [
        (
            r#"{"schema": 1, "repo": {"name": "r"}, "noCode": true, "base": {]"#,
            true,
            Some(Some(true)),
        ),
        (
            r#"{"repo": {"name": "r"}, "base": {}, "noCode": true}"#,
            true,
            Some(None),
        ),
        (
            r#"{"base": {}, "repo": {"name": "r"}, oops"#,
            true,
            Some(None),
        ),
        (r#"{"repo": {"name": "r"}}"#, true, Some(None)),
        (r#"{"repo": {"name": "r"}, oops"#, true, None),
        (r#"{"repo": {"nam": "r"}, "base": {}}"#, false, None),
        (r#"{"base": {}}"#, false, None),
        ("", false, None),
    ] {
        fs::write(&path, text).unwrap();
        assert_eq!(read_repo_only(&path).is_ok(), repo, "{text}");
        let got = read_header_fields(&path).ok().map(|f| f.no_code);
        assert_eq!(got, fields, "{text}");
    }
}
