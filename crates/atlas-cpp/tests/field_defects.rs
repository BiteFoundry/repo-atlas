use atlas_common::config::Config;
use atlas_cpp::{Options, build};
use atlas_model::schema::{BaseCommit, Repo};
use serde_json::json;
use std::fs;

#[test]
fn cmake_header_id_survives_reordered_and_missing_units() {
    let dir = std::env::temp_dir().join(format!("atlas-cpp-header-id-{}", std::process::id()));
    let reply = dir.join("build/.cmake/api/v1/reply");
    fs::create_dir_all(&reply).unwrap();
    fs::create_dir_all(dir.join("src/zeta")).unwrap();
    fs::write(dir.join("root.hpp"), "inline void fallback() {}").unwrap();
    fs::write(dir.join("src/zeta/near.hpp"), "inline void nearest() {}").unwrap();
    fs::write(
        dir.join("src/shared.hpp"),
        "inline int shared() { return 1; }",
    )
    .unwrap();
    let source = |name: &str| {
        if name == "zeta" {
            "src/zeta/zeta.cpp"
        } else {
            "src/alpha.cpp"
        }
    };
    let targets = ["zeta", "alpha"].map(|name| {
        let file = source(name);
        fs::write(
            dir.join(file),
            format!("#include \"src/shared.hpp\"\n#include \"src/zeta/near.hpp\"\n#include \"root.hpp\"\nint {name}() {{ return shared(); }}\n"),
        )
        .unwrap();
        let target = format!("{name}.json");
        fs::write(
            reply.join(&target),
            json!({"name":name, "type":"STATIC_LIBRARY","sources":[{"path":file}]}).to_string(),
        )
        .unwrap();
        json!({"jsonFile":target})
    });
    fs::write(
        reply.join("model.json"),
        json!({"paths":{"source":dir}, "configurations":[{"targets":targets}]}).to_string(),
    )
    .unwrap();
    fs::write(
        reply.join("index-1.json"),
        json!({"reply":{"codemodel-v2":{"jsonFile":"model.json"}}}).to_string(),
    )
    .unwrap();

    for names in [
        &["zeta", "alpha"][..],
        &["alpha", "zeta"],
        &["zeta"],
        &["alpha"],
    ] {
        let db = dir.join("build/compile_commands.json");
        let entries: Vec<_> = names
            .iter()
            .map(|name| {
                let file = dir.join(source(name));
                json!({"directory":dir, "file":file, "arguments":["clang++","-I",dir,"-c",file]})
            })
            .collect();
        fs::write(&db, serde_json::to_vec(&entries).unwrap()).unwrap();
        let built = build(&Options {
            dir: dir.clone(),
            compile_commands: Some(db),
            jobs: 1,
            worker: None,
            repo: Repo {
                name: "fixture".into(),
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
        })
        .unwrap();
        assert_eq!(built.report.targets_from, "cmake");
        assert_eq!(
            built.report.units_with_errors, 0,
            "{:?}",
            built.report.errors
        );
        let id = |file: &str| {
            built
                .atlas
                .base
                .functions
                .iter()
                .find(|f| f.file == file)
                .unwrap()
                .id
                .as_str()
        };
        assert_eq!(id("src/shared.hpp"), "alpha::shared", "{names:?}");
        assert_eq!(id("src/zeta/near.hpp"), "zeta::nearest", "{names:?}");
        // A7: headers near no target's sources keep their own top folder regardless of TU subset.
        assert_eq!(id("root.hpp"), "fixture::fallback", "{names:?}");
    }
    fs::remove_dir_all(dir).unwrap();
}
