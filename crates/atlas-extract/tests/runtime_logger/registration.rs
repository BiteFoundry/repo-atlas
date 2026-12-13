use super::fixture::{
    CORE_RT_SRC, REG_ONLY_MAIN_SRC, bin_doc, build_core_rt_doc, pkg, reference, sym,
};
use atlas_common::config::Config;
use atlas_extract::Input;
use atlas_extract::index::Index;
use atlas_extract::workspace::Workspace;
use atlas_model::schema::{BaseCommit, Repo};
use std::collections::{HashMap, HashSet};

#[test]
fn logger_registration_only_creates_no_write_path() {
    let mut symbols = HashMap::new();
    let documents = vec![
        build_core_rt_doc(&mut symbols),
        bin_doc(
            "app-reg-only/src/main.rs",
            "app-reg-only",
            REG_ONLY_MAIN_SRC,
            vec![reference(
                REG_ONLY_MAIN_SRC,
                sym("core-rt", "install_file_sink()."),
                "install_file_sink()",
                0,
                0,
            )],
            &mut symbols,
        ),
    ];
    let ws = Workspace {
        packages: vec![
            pkg(
                "app-reg-only",
                "bin",
                "app-reg-only/src/main.rs",
                &["core-rt"],
            ),
            pkg("core-rt", "lib", "core-rt/src/lib.rs", &[]),
        ],
    };
    let index = Index { documents, symbols };
    let read = |p: &str| match p {
        "core-rt/src/lib.rs" => Some(CORE_RT_SRC.to_string()),
        "app-reg-only/src/main.rs" => Some(REG_ONLY_MAIN_SRC.to_string()),
        _ => None,
    };

    let (atlas, _) = atlas_extract::extract(&Input {
        index: &index,
        workspace: &ws,
        read: &read,
        repo: Repo {
            name: "reg-only".into(),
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
    });

    assert!(
        atlas
            .base
            .edges
            .iter()
            .all(|e| e.to != "core_rt::<FileSink as Log>::log"
                && e.to != "core_rt::<FileSink as Log>::flush"
                && e.to != "core_rt::<FileSink as Log>::enabled"),
        "registration without emission must not create incoming edges to FileSink Log methods: {:?}",
        atlas.base.edges
    );
    let mut seen = HashSet::from(["app_reg_only::main".to_string()]);
    let mut stack = vec!["app_reg_only::main".to_string()];
    while let Some(u) = stack.pop() {
        for e in atlas.base.edges.iter().filter(|e| e.from == u) {
            if seen.insert(e.to.clone()) {
                stack.push(e.to.clone());
            }
        }
    }
    assert!(!seen.contains("core_rt::<FileSink as Log>::log"));
    assert!(!seen.contains("core_rt::<FileSink as Log>::flush"));
    assert!(!seen.contains("core_rt::DiskWriter::write_entry"));
    assert!(!seen.contains("core_rt::DiskWriter::flush_disk"));
}
