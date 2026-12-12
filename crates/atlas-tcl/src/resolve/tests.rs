use super::*;

#[test]
fn globs_match_paths() {
    assert!(matches_glob("tests/**/*.tcl", "tests/smoke.tcl"));
    assert!(matches_glob("tests/**/*.tcl", "tests/a/b/smoke.tcl"));
    assert!(matches_glob("**/*.test", "x/y.test"));
    assert!(matches_glob("t?st/*.tcl", "test/a.tcl"));
    assert!(!matches_glob("tests/*.tcl", "tests/a/smoke.tcl"));
    assert!(!matches_glob("tests/**/*.tcl", "scripts/app.tcl"));
}

#[test]
fn test_scripts_keep_their_commands_out_of_the_graph() {
    let files = Scripts::from([
        (
            "scripts/app.tcl".to_owned(),
            "proc run {} { store read }\n".to_owned(),
        ),
        (
            "tests/smoke.tcl".to_owned(),
            "proc helper {} { engine_step }\n\
                 if {[ready]} { store read }\n\
                 foreach x {1 2} { store write; store read }\n\
                 test t-1 {desc} -setup { boot } -body { run } -result ok\n\
                 test t-2 {desc} { legacy } ok\n"
                .to_owned(),
        ),
    ]);
    let graph = extract(&files, &["tests/**/*.tcl".to_owned()]);
    assert!(
        graph
            .functions
            .values()
            .all(|f| f.file == "scripts/app.tcl")
    );
    assert!(!graph.export.scripts.contains_key("tests/smoke.tcl"));
    let [script] = graph.export.test_scripts.as_slice() else {
        panic!("one test script");
    };
    assert_eq!(
        (&*script.file, &*script.name),
        ("tests/smoke.tcl", "tests/smoke")
    );
    let commands: Vec<_> = script
        .commands
        .iter()
        .map(|(name, arg)| format!("{name} {}", arg.as_deref().unwrap_or("")))
        .collect();
    assert_eq!(
        commands,
        [
            "engine_step ",
            "ready ",
            "store read",
            "store write",
            "boot ",
            "run ",
            "legacy "
        ]
    );
}
