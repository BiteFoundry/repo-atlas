use super::fixture::{extract_from, fn_def};
use atlas_extract::index::{Document, Index, Info, Kind};
use atlas_extract::workspace::{Package, Target, Workspace};
use pretty_assertions::assert_eq;
use std::collections::HashMap;

#[test]
fn colliding_test_ids_follow_document_order() {
    let paths = ["src/a.rs", "src/b.rs", "src/c.rs"];
    let workspace = Workspace {
        packages: vec![Package {
            name: "demo".into(),
            targets: vec![Target {
                name: "demo".into(),
                kind: vec!["lib".into()],
                src_path: "src/lib.rs".into(),
                ..Default::default()
            }],
            ..Default::default()
        }],
    };
    let inputs = ["a.txt", "b.txt", "c.txt"];
    let mut index = Index::default();
    let mut files = HashMap::new();
    for (path, input) in paths.into_iter().zip(inputs) {
        let source = format!("#[test]\nfn check() {{ let _ = include_str!(\"{input}\"); }}\n");
        let def = fn_def(&source, "demo", "", "check", Some("#[test]"));
        index.symbols.insert(
            def.symbol.clone(),
            Info {
                kind: Kind::Function,
                doc: None,
                sig: None,
            },
        );
        index.documents.push(Document {
            path: path.into(),
            defs: vec![def],
            refs: vec![],
            locals: vec![],
            local_occ: vec![],
            local_info: HashMap::new(),
        });
        files.insert(path, source);
    }
    let atlas = extract_from(&workspace, &index, &files, "a000001");
    let tests = atlas.tests.as_ref().unwrap();
    for (test, input) in tests.iter().zip(inputs) {
        assert_eq!(
            test.input_files.as_ref().unwrap(),
            &[format!("src/{input}")]
        );
    }
    let ids: Vec<_> = tests.iter().map(|t| t.id.as_deref().unwrap()).collect();
    assert_eq!(
        ids,
        [
            "demo::lib:demo::check",
            "demo::lib:demo::check#2",
            "demo::lib:demo::check#3"
        ]
    );
}
