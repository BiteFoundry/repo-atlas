//! Behaviour the per-file \`oxc_ast\` lowering must keep: JSONC \`tsconfig.json\`, path aliases,
//! JSDoc summaries, non-ASCII offsets, lone surrogates and deeply nested input.
use atlas_model::schema::{BaseCommit, Repo};
use atlas_ts::{Built, Options, build};
use std::path::PathBuf;

fn build_files(name: &str, files: &[(&str, &str)]) -> Built {
    let dir: PathBuf = std::env::temp_dir().join(format!("atlas-ts-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (path, source) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, source).unwrap();
    }
    let built = build(&Options {
        dir: dir.clone(),
        repo: Repo {
            name: name.into(),
            lang: None,
            badge: None,
            example: None,
            version: None,
            library: None,
        },
        commit: BaseCommit {
            sha: "test".into(),
            title: None,
            pr: None,
            merged_at: None,
        },
        exclude: vec![],
    })
    .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    built
}

fn edges_from<'a>(built: &'a Built, from: &str) -> Vec<&'a str> {
    built
        .atlas
        .base
        .edges
        .iter()
        .filter(|e| e.from == from)
        .map(|e| e.to.as_str())
        .collect()
}

fn function<'a>(built: &'a Built, id: &str) -> &'a atlas_model::schema::Function {
    built
        .atlas
        .base
        .functions
        .iter()
        .find(|f| f.id == id)
        .unwrap_or_else(|| panic!("no function {id}"))
}

#[test]
fn jsonc_tsconfig_paths_and_base_url_resolve_imports() {
    let built = build_files(
        "alias",
        &[
            (
                "tsconfig.json",
                r#"{
  // compiler settings (JSONC)
  "compilerOptions": {
    /* base for bare specifiers */
    "baseUrl": "src",
    "paths": {
      "@lib/*": ["lib/*",],
      "@app": ["app/main"],
    },
  },
}
"#,
            ),
            ("src/lib/util.ts", "export function util() { return 1; }\n"),
            ("src/app/main.ts", "export function start() { return 2; }\n"),
            ("src/shared.ts", "export function shared() { return 3; }\n"),
            (
                "src/index.ts",
                r#"import { util } from "@lib/util";
import { start } from "@app";
import { shared } from "shared";
export function run() { return util() + start() + shared(); }
"#,
            ),
        ],
    );
    let mut targets = edges_from(&built, "src/index::run");
    targets.sort_unstable();
    assert_eq!(
        targets,
        [
            "src/app/main::start",
            "src/lib/util::util",
            "src/shared::shared"
        ]
    );
}

#[test]
fn jsdoc_summaries_skip_tags_and_keep_non_ascii() {
    let built = build_files(
        "jsdoc",
        &[(
            "docs.ts",
            r#"/**
 * @internal
 * Leading tag lines are skipped.
 */
export function tagged() {}
/** 한글 요약 😀 */
export function korean() {}
/** Arrow summary. */
export const arrow = () => 1;
export class Widget {
  /** Method summary. */
  render() { return 1; }
}
"#,
        )],
    );
    for (id, summary) in [
        ("docs::tagged", "Leading tag lines are skipped."),
        ("docs::korean", "한글 요약 😀"),
        ("docs::arrow", "Arrow summary."),
        ("docs::Widget.render", "Method summary."),
    ] {
        assert_eq!(
            function(&built, id).summary.as_deref(),
            Some(summary),
            "{id}"
        );
    }
}

#[test]
fn non_ascii_offsets_and_lone_surrogates() {
    let built = build_files(
        "unicode",
        &[(
            "uni.ts",
            r#"// 주석: 이모지 😀 와 한자 漢字
const label = "😀 é";
export function first() { return "한글"; }
export function load(id: string) { return fetch(`/api/\uD800/${id}`); }
test("\uD800 lone", first);
test("pair \uD83D\uDE00", first);
app.get("/한글/😀", first);
"#,
        )],
    );
    let first = function(&built, "uni::first");
    assert_eq!(first.line, 3);
    assert_eq!(first.code, r#"function first() { return "한글"; }"#);
    let tests: Vec<_> = built
        .atlas
        .tests
        .as_ref()
        .unwrap()
        .iter()
        .map(|t| t.name.as_str())
        .collect();
    assert_eq!(tests, ["\u{FFFD} lone", "pair 😀"]);
    let command = &built.atlas.base.commands[0];
    assert_eq!(command.label, "/한글/😀");
    assert_eq!(command.reg.as_deref(), Some("uni.ts:7"));
    let http = &built.export.http_calls[0];
    assert_eq!((http.path.as_str(), http.line), ("/api/\u{FFFD}/*", 4));
}

#[test]
fn deeply_nested_input_builds() {
    let depth = 150;
    let mut source = format!(
        "function f(x: unknown) {{ return x; }}\nexport function calls() {{ return {}0{}; }}\n",
        "f(".repeat(depth),
        ")".repeat(depth)
    );
    source += &format!(
        "export const sum = () => {};\n",
        vec!["f(1)"; 500].join(" + ")
    );
    source += &format!(
        "export const nested = {}0{};\n",
        "[".repeat(depth),
        "]".repeat(depth)
    );
    for i in 0..40 {
        source += &format!("const a{i} = () => {{\n");
    }
    source += "f(0);\n";
    for i in (0..40).rev() {
        source += &format!("}};\na{i}();\n");
    }
    let built = build_files("deep", &[("deep.ts", &source)]);
    assert_eq!(edges_from(&built, "deep::calls"), ["deep::f"]);
    assert_eq!(edges_from(&built, "deep::sum"), ["deep::f"]);
    let innermost = (1..40).fold("deep::a0".to_owned(), |id, i| format!("{id}.<locals>.a{i}"));
    assert_eq!(edges_from(&built, &innermost), ["deep::f"]);
}
