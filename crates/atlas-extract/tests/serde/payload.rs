use atlas_extract::implicit_drop::MirUnit;
use pretty_assertions::assert_eq;

#[test]
fn named_serde_callbacks_follow_concrete_payloads_in_each_direction() {
    use atlas_common::config::Config;
    use atlas_extract::Input;
    use atlas_extract::index::{Def, Document, Index, Info, Kind, Pos, Range, Ref, Sym};
    use atlas_extract::workspace::{Package, Target, Workspace};
    use atlas_model::schema::{BaseCommit, Confidence, EdgeKind, Repo};
    use std::collections::HashMap;

    const SRC: &str = r#"use serde::{Deserialize, Deserializer, Serialize, Serializer, de::DeserializeOwned};

#[derive(Serialize)]
struct Top {
    #[serde(skip_serializing_if = "skip_top")]
    flag: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    opt: Option<bool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    list: Vec<bool>,
}

#[derive(Serialize, Deserialize)]
struct Inner {
    #[serde(skip_serializing_if = "skip_inner", default = "default_inner")]
    flag: bool,
    #[serde(serialize_with = "write_flag", deserialize_with = "read_flag")]
    custom: bool,
    #[serde(with = "codec")]
    shared: bool,
}

#[derive(Serialize, Deserialize)]
struct Outer {
    items: Vec<Option<Box<Inner>>>,
    #[serde(skip)]
    ignored: NeverUsed,
}

#[derive(Serialize, Deserialize)]
struct DecodeOnly {
    #[serde(skip_serializing_if = "skip_decode_only", default = "default_decode_only")]
    flag: bool,
}

#[derive(Serialize, Deserialize)]
struct EncodeOnly {
    #[serde(skip_serializing_if = "skip_encode_only", default = "default_encode_only")]
    flag: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct NeverUsed {
    #[serde(skip_serializing_if = "skip_unused")]
    flag: bool,
}

fn skip_top(_: &bool) -> bool { false }
fn skip_inner(_: &bool) -> bool { false }
fn default_inner() -> bool { false }
fn write_flag<S: Serializer>(v: &bool, s: S) -> Result<S::Ok, S::Error> { v.serialize(s) }
fn read_flag<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> { bool::deserialize(d) }
mod codec {
    use super::*;
    pub fn serialize<S: Serializer>(v: &bool, s: S) -> Result<S::Ok, S::Error> { v.serialize(s) }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> { bool::deserialize(d) }
}
fn skip_decode_only(_: &bool) -> bool { false }
fn default_decode_only() -> bool { false }
fn skip_encode_only(_: &bool) -> bool { false }
fn default_encode_only() -> bool { false }
fn skip_unused(_: &bool) -> bool { false }
fn to_top(top: &Top) { serde_json::to_string(&top); }
fn to_outer(items: Vec<Option<Box<Inner>>>) {
    serde_json::to_value(&Outer { items, ignored: NeverUsed { flag: false } });
}
fn from_outer(s: &str) { serde_json::from_str::<Outer>(s); }
fn from_one(s: &str) { serde_json::from_str::<DecodeOnly>(s); }
fn to_one(val: EncodeOnly) { serde_json::to_writer(std::io::sink(), &val); }
fn load<T: DeserializeOwned>(s: &str) { serde_json::from_str::<T>(s); }
fn save<T: Serialize>(val: T) { serde_json::to_string(&val); }
"#;

    let at = |offset: usize| -> Pos {
        let prefix = &SRC[..offset];
        Pos {
            line: prefix.matches('\n').count() as u32,
            col: (offset - prefix.rfind('\n').map_or(0, |i| i + 1)) as u32,
        }
    };
    let mut defs = Vec::new();
    let mut refs = Vec::new();
    let mut symbols = HashMap::new();
    let mut local_occ = Vec::new();
    for (kind, prefix, names) in [
        (
            Kind::Type,
            "struct ",
            &[
                "Top",
                "Inner",
                "Outer",
                "DecodeOnly",
                "EncodeOnly",
                "NeverUsed",
            ][..],
        ),
        (
            Kind::Function,
            "fn ",
            &[
                "skip_top",
                "skip_inner",
                "default_inner",
                "write_flag",
                "read_flag",
                "codec/serialize",
                "codec/deserialize",
                "skip_decode_only",
                "default_decode_only",
                "skip_encode_only",
                "default_encode_only",
                "skip_unused",
                "to_top",
                "to_outer",
                "from_outer",
                "from_one",
                "to_one",
                "load",
                "save",
            ][..],
        ),
    ] {
        for name in names {
            let short = name.rsplit('/').next().unwrap();
            let start = SRC.find(&format!("{prefix}{short}")).unwrap();
            let suffix = if kind == Kind::Type { "#" } else { "()." };
            let symbol: Sym = format!("rust-analyzer cargo demo 0.1.0 {name}{suffix}").into();
            let pos = at(start + prefix.len());
            let line_end = if short == "to_outer" {
                SRC[start..].find("\n}").unwrap() + start + 2
            } else {
                SRC[start..].find('\n').unwrap() + start
            };
            defs.push(Def {
                symbol: symbol.clone(),
                at: pos,
                range: Range {
                    start: at(start),
                    end: at(line_end),
                },
            });
            symbols.insert(
                symbol.clone(),
                Info {
                    kind,
                    doc: None,
                    sig: None,
                },
            );
            if kind == Kind::Type {
                for (i, _) in SRC.match_indices(short) {
                    if at(i) != pos {
                        refs.push(Ref {
                            at: at(i),
                            symbol: symbol.clone(),
                        });
                    }
                }
            }
        }
    }
    for (name, module) in [
        ("to_string", "ser"),
        ("to_value", "value"),
        ("to_writer", "ser"),
        ("from_str", "de"),
    ] {
        let symbol: Sym = format!("rust-analyzer cargo serde_json 1.0.0 {module}/{name}().").into();
        for (i, _) in SRC.match_indices(&format!("serde_json::{name}")) {
            refs.push(Ref {
                at: at(i + "serde_json::".len()),
                symbol: symbol.clone(),
            });
        }
        symbols.insert(
            symbol,
            Info {
                kind: Kind::Function,
                doc: None,
                sig: None,
            },
        );
    }
    for (name, module, package) in [
        ("Vec", "vec", "alloc"),
        ("Option", "option", "core"),
        ("Box", "boxed", "alloc"),
    ] {
        let symbol: Sym = format!("rust-analyzer cargo {package} 0.0.0 {module}/{name}#").into();
        for (i, _) in SRC.match_indices(&format!("{name}<")) {
            refs.push(Ref {
                at: at(i),
                symbol: symbol.clone(),
            });
        }
        symbols.insert(
            symbol,
            Info {
                kind: Kind::Type,
                doc: None,
                sig: None,
            },
        );
    }
    for (index, (decl, usage)) in [
        ("top: &Top", "&top);"),
        ("val: EncodeOnly", "&val);"),
        ("val: T", "&val);"),
    ]
    .into_iter()
    .enumerate()
    {
        let start = SRC.find(decl).unwrap();
        let use_pos = SRC[start..].find(usage).unwrap() + start + 1;
        let symbol: Sym = format!("local {index}").into();
        local_occ.push((at(start), symbol.clone(), true));
        local_occ.push((at(use_pos), symbol, false));
    }
    local_occ.sort_by_key(|(p, _, _)| *p);
    refs.sort_by_key(|r| r.at);
    let index = Index {
        documents: vec![Document {
            path: "demo/src/lib.rs".into(),
            defs,
            refs,
            locals: local_occ.iter().map(|(p, _, _)| *p).collect(),
            local_occ,
            local_info: HashMap::new(),
        }],
        symbols,
    };
    let workspace = Workspace {
        packages: vec![Package {
            name: "demo".into(),
            dir: "demo".into(),
            targets: vec![Target {
                name: "demo".into(),
                kind: vec!["lib".into()],
                src_path: "demo/src/lib.rs".into(),
                ..Default::default()
            }],
            ..Default::default()
        }],
    };
    let (atlas, _) = atlas_extract::extract_with_mir(
        &Input {
            index: &index,
            workspace: &workspace,
            read: &|p| (p == "demo/src/lib.rs").then(|| SRC.into()),
            repo: Repo {
                name: "demo".into(),
                badge: None,
                example: None,
                version: None,
                lang: None,
                library: None,
            },
            commit: BaseCommit {
                sha: "0000000".into(),
                title: None,
                pr: None,
                merged_at: None,
            },
            config: &Config::default(),
        },
        &Default::default(),
        &[MirUnit {
            package: "demo".into(),
            target_name: "demo".into(),
            root_file: "demo/src/lib.rs".into(),
            text: include_str!("../fixtures/serde-3.mir").into(),
        }],
    );
    let mut callbacks: Vec<_> = atlas
        .base
        .edges
        .iter()
        .filter_map(|e| {
            let via = e.via.as_deref().filter(|via| via.starts_with("serde("))?;
            assert_eq!(e.kind, EdgeKind::Call);
            assert_eq!(e.conf, Some(Confidence::Inferred));
            Some((
                e.from.trim_start_matches("demo::"),
                e.to.trim_start_matches("demo::"),
                via,
            ))
        })
        .collect();
    callbacks.sort_unstable();
    assert_eq!(
        callbacks,
        [
            (
                "from_one",
                "default_decode_only",
                "serde(Deserialize) DecodeOnly"
            ),
            (
                "from_outer",
                "codec::deserialize",
                "serde(Deserialize) Outer"
            ),
            ("from_outer", "default_inner", "serde(Deserialize) Outer"),
            ("from_outer", "read_flag", "serde(Deserialize) Outer"),
            ("to_one", "skip_encode_only", "serde(Serialize) EncodeOnly"),
            ("to_outer", "codec::serialize", "serde(Serialize) Outer"),
            ("to_outer", "skip_inner", "serde(Serialize) Outer"),
            ("to_outer", "write_flag", "serde(Serialize) Outer"),
            ("to_top", "skip_top", "serde(Serialize) Top"),
        ]
    );
}
