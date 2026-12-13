use super::fixture::{
    ALT_RT_SRC, APP_ALPHA_SRC, APP_BETA_SRC, APP_OTHER_ONLY_SRC, APP_SILENT_SRC, CORE_RT_SRC,
    TEST_CAPTURE_SRC, bin_doc, build_alt_rt_doc, build_core_rt_doc, build_test_capture_doc,
    log_sym, pkg, reference, sym,
};
use atlas_common::config::Config;
use atlas_extract::Input;
use atlas_extract::index::Index;
use atlas_extract::workspace::Workspace;
use atlas_model::schema::{BaseCommit, Confidence, EdgeKind, Repo};
use std::collections::{HashMap, HashSet};

#[test]
fn runtime_logger_connects_in_matching_program_without_flush_or_test_leakage() {
    let mut symbols = HashMap::new();
    let documents = vec![
        build_core_rt_doc(&mut symbols),
        build_alt_rt_doc(&mut symbols),
        bin_doc(
            "app-alpha/src/main.rs",
            "app-alpha",
            APP_ALPHA_SRC,
            vec![
                reference(
                    APP_ALPHA_SRC,
                    sym("core-rt", "install_file_sink()."),
                    "install_file_sink()",
                    0,
                    0,
                ),
                reference(
                    APP_ALPHA_SRC,
                    sym("core-rt", "install_fake_crate_logger()."),
                    "install_fake_crate_logger()",
                    0,
                    0,
                ),
                reference(APP_ALPHA_SRC, log_sym("macros/info!"), "log::info!", 0, 5),
                reference(
                    APP_ALPHA_SRC,
                    sym("other-log", "macros/info!"),
                    "other_log::info!",
                    0,
                    11,
                ),
            ],
            &mut symbols,
        ),
        build_test_capture_doc(&mut symbols),
        bin_doc(
            "app-beta/src/main.rs",
            "app-beta",
            APP_BETA_SRC,
            vec![
                reference(
                    APP_BETA_SRC,
                    sym("alt-rt", "install_json_sink()."),
                    "install_json_sink()",
                    0,
                    0,
                ),
                reference(APP_BETA_SRC, log_sym("macros/warn!"), "log::warn!", 0, 5),
            ],
            &mut symbols,
        ),
        bin_doc(
            "app-silent/src/main.rs",
            "app-silent",
            APP_SILENT_SRC,
            vec![reference(
                APP_SILENT_SRC,
                log_sym("macros/info!"),
                "log::info!",
                0,
                5,
            )],
            &mut symbols,
        ),
        bin_doc(
            "app-other-only/src/main.rs",
            "app-other-only",
            APP_OTHER_ONLY_SRC,
            vec![
                reference(
                    APP_OTHER_ONLY_SRC,
                    sym("core-rt", "install_file_sink()."),
                    "install_file_sink()",
                    0,
                    0,
                ),
                reference(
                    APP_OTHER_ONLY_SRC,
                    sym("other-log", "macros/info!"),
                    "other_log::info!",
                    0,
                    11,
                ),
            ],
            &mut symbols,
        ),
    ];

    let ws = Workspace {
        packages: vec![
            pkg("alt-rt", "lib", "alt-rt/src/lib.rs", &[]),
            pkg("app-alpha", "bin", "app-alpha/src/main.rs", &["core-rt"]),
            pkg(
                "app-beta",
                "bin",
                "app-beta/src/main.rs",
                &["core-rt", "alt-rt"],
            ),
            pkg(
                "app-other-only",
                "bin",
                "app-other-only/src/main.rs",
                &["core-rt"],
            ),
            pkg("app-silent", "bin", "app-silent/src/main.rs", &["core-rt"]),
            pkg("core-rt", "lib", "core-rt/src/lib.rs", &[]),
        ],
    };
    let index = Index { documents, symbols };
    let read = |p: &str| match p {
        "core-rt/src/lib.rs" => Some(CORE_RT_SRC.to_string()),
        "alt-rt/src/lib.rs" => Some(ALT_RT_SRC.to_string()),
        "app-alpha/src/main.rs" => Some(APP_ALPHA_SRC.to_string()),
        "app-alpha/tests/capture.rs" => Some(TEST_CAPTURE_SRC.to_string()),
        "app-beta/src/main.rs" => Some(APP_BETA_SRC.to_string()),
        "app-silent/src/main.rs" => Some(APP_SILENT_SRC.to_string()),
        "app-other-only/src/main.rs" => Some(APP_OTHER_ONLY_SRC.to_string()),
        _ => None,
    };

    let (atlas, _) = atlas_extract::extract(&Input {
        index: &index,
        workspace: &ws,
        read: &read,
        repo: Repo {
            name: "log-demo".into(),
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

    let edge = |from: &str, to: &str| {
        atlas
            .base
            .edges
            .iter()
            .find(|e| e.from == from && e.to == to)
    };
    let reachable_from = |root: &str| -> HashSet<String> {
        let mut seen = HashSet::from([root.to_string()]);
        let mut stack = vec![root.to_string()];
        while let Some(u) = stack.pop() {
            for e in atlas.base.edges.iter().filter(|e| e.from == u) {
                if seen.insert(e.to.clone()) {
                    stack.push(e.to.clone());
                }
            }
        }
        seen
    };

    // 1. Positive: app_alpha::main -> <FileSink as Log>::log (dyn, inferred) -> DiskWriter::write_entry
    let alpha_log = edge("app_alpha::main", "core_rt::<FileSink as Log>::log")
        .expect("app_alpha::main should connect to FileSink::log");
    assert_eq!(alpha_log.kind, EdgeKind::Dyn);
    assert_eq!(alpha_log.conf, Some(Confidence::Inferred));
    assert_eq!(alpha_log.via.as_deref(), Some("log::info!"));

    let alpha_reach = reachable_from("app_alpha::main");
    assert!(alpha_reach.contains("core_rt::DiskWriter::write_entry"));

    // 2. Negative: normal emission must never connect to flush, and registration itself must not
    // create edges to log/enabled/flush.
    assert!(edge("app_alpha::main", "core_rt::<FileSink as Log>::flush").is_none());
    assert!(!alpha_reach.contains("core_rt::<FileSink as Log>::flush"));
    assert!(!alpha_reach.contains("core_rt::DiskWriter::flush_disk"));
    assert!(
        edge(
            "core_rt::install_file_sink",
            "core_rt::<FileSink as Log>::log"
        )
        .is_none()
    );
    assert!(
        edge(
            "core_rt::install_file_sink",
            "core_rt::<FileSink as Log>::flush"
        )
        .is_none()
    );

    // 3. Negative: test loggers (integration test CaptureSink and uncalled TestSink) and
    // other-crate FakeSink must not be connected from app_alpha::main.
    assert!(edge("app_alpha::main", "core_rt::<TestSink as Log>::log").is_none());
    assert!(edge("app_alpha::main", "core_rt::<FakeSink as Log>::log").is_none());
    assert!(!alpha_reach.iter().any(|f| f.contains("CaptureSink")));
    assert!(!alpha_reach.iter().any(|f| f.contains("TestSink")));
    assert!(!alpha_reach.iter().any(|f| f.contains("FakeSink")));

    // 4. Program isolation: app_beta connects only to JsonSink::log (not FileSink::log),
    // app_alpha does not connect to JsonSink::log, app_silent connects to neither.
    assert!(edge("app_alpha::main", "alt_rt::<JsonSink as Log>::log").is_none());
    let beta_log = edge("app_beta::main", "alt_rt::<JsonSink as Log>::log")
        .expect("app_beta::main should connect to JsonSink::log");
    assert_eq!(beta_log.kind, EdgeKind::Dyn);
    assert_eq!(beta_log.conf, Some(Confidence::Inferred));
    assert!(edge("app_beta::main", "core_rt::<FileSink as Log>::log").is_none());
    assert!(edge("app_silent::main", "core_rt::<FileSink as Log>::log").is_none());
    assert!(edge("app_silent::main", "alt_rt::<JsonSink as Log>::log").is_none());

    // 5. Negative: other_log::info! in a program that registered FileSink does not emit a log edge.
    assert!(edge("app_other_only::main", "core_rt::<FileSink as Log>::log").is_none());

    // 6. Positive: non-log crate-root library trait callback with Box::new(r) still works.
    let cb = edge(
        "core_rt::run_crate_root_callback",
        "core_rt::<BoxedRunner as Runner>::run",
    )
    .expect("crate-root library callback with Box::new should connect");
    assert_eq!(cb.kind, EdgeKind::Dyn);
    assert_eq!(cb.conf, Some(Confidence::Inferred));
}
