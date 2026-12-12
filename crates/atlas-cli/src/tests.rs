use super::*;
use serde_json::Value;

#[test]
fn streaming_value_matches_golden_bytes_and_compacts_deep_nesting() {
    let shallow = serde_json::json!({"z": ["\n\"\\한글", {}], "a": []});
    let mut bytes = Vec::new();
    write_json_value(&mut bytes, &shallow).unwrap();
    assert_eq!(bytes, (json_value_pretty(&shallow) + "\n").as_bytes());

    let deep = serde_json::json!({
        "base": {
            "edges": [
                {"from": "a", "to": "b", "sites": [{"line": 10, "col": 2}]}
            ]
        }
    });
    let mut deep_bytes = Vec::new();
    write_json_value(&mut deep_bytes, &deep).unwrap();
    let text = String::from_utf8(deep_bytes).unwrap();
    assert!(
        text.contains("\"sites\": [{\"line\":10,\"col\":2}]"),
        "{text}"
    );
    assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), deep);
}

#[test]
fn language_aliases_select_the_expected_extractor() {
    for (alias, expected) in [
        ("rs", Lang::Rust),
        ("c", Lang::Cpp),
        ("c++", Lang::Cpp),
        ("cxx", Lang::Cpp),
        ("go", Lang::Go),
        ("golang", Lang::Go),
        ("py", Lang::Python),
        ("tk", Lang::Tcl),
        ("ts", Lang::Ts),
        ("typescript", Lang::Ts),
        ("js", Lang::Ts),
        ("javascript", Lang::Ts),
    ] {
        let cli = Cli::try_parse_from(["repo-atlas", "build", ".", "--lang", alias]).unwrap();
        assert!(
            matches!(cli.command, Command::Build(args) if args.lang == Some(expected)),
            "{alias}"
        );
    }
}

#[test]
fn detect_typescript_preserves_backend_priority() {
    let dir = std::env::temp_dir().join(format!("atlas-detect-ts-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let markers = ["tsconfig.json", "package.json", "app.ts", "app.js"];
    for name in markers {
        let file = dir.join(name);
        std::fs::write(&file, "").unwrap();
        assert_eq!(detect_lang(&dir, false), Lang::Ts, "{name}");
        std::fs::remove_file(file).unwrap();
    }
    let priority = [
        ("script.tcl", Lang::Tcl),
        ("app.ts", Lang::Ts),
        ("pyproject.toml", Lang::Python),
        ("go.mod", Lang::Go),
        ("CMakeLists.txt", Lang::Cpp),
        ("Cargo.toml", Lang::Rust),
    ];
    for (name, expected) in priority {
        std::fs::write(dir.join(name), "").unwrap();
        assert_eq!(detect_lang(&dir, false), expected);
    }
    for (name, _) in priority {
        std::fs::remove_file(dir.join(name)).unwrap();
    }
    std::fs::remove_dir(dir).unwrap();
}
