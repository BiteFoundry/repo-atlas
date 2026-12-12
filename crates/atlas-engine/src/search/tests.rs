use super::rank::ln;
use super::terms::{OPERATORS, STOP, query_words};
use super::*;

#[test]
fn particles_are_removed_once_and_hangul_becomes_bigrams() {
    assert_eq!(tokens("객체를 삭제하면 어디야?"), ["객체", "삭제", "어디"]);
    assert_eq!(tokens("부터까지"), ["부터"]);
    assert_eq!(tokens("디스크에서"), ["디스", "스크"]);
    assert_eq!(tokens("키 값"), ["키", "값"]);
    assert_eq!(tokens("x 😀 Put"), ["put"]);
    assert_eq!(tokens("fsync한다"), ["fsync", "한다"]);
    assert!(tokens("   ").is_empty());
}

#[test]
fn identifiers_split_at_snake_and_camel_boundaries() {
    assert_eq!(tokens("wal_append"), ["wal", "append", "wal_append"]);
    assert_eq!(
        tokens("BlockCache::get_or_load"),
        ["block", "cache", "blockcache", "get", "load", "get_or_load"]
    );
    assert_eq!(tokens("SSTable"), ["ss", "table", "sstable"]);
    assert_eq!(tokens("HTMLRenderer"), ["html", "renderer", "htmlrenderer"]);
    assert_eq!(tokens("Where are the chapters"), ["chapter"]);
    assert_eq!(
        tokens("get_404_output_file"),
        ["get", "404", "output", "file", "get_404_output_file"]
    );
    assert_eq!(tokens("process status"), ["process", "status"]);
}

#[test]
fn query_words_keep_hangul_runs_apart() {
    let w = query_words("레이트리밋은 fsync한다 WAL은");
    let terms: Vec<(Vec<&str>, bool)> = w
        .iter()
        .map(|(t, k)| (t.iter().map(String::as_str).collect(), *k))
        .collect();
    assert_eq!(
        terms,
        [
            (vec!["레이", "이트", "트리", "리밋"], true),
            (vec!["fsync"], false),
            (vec!["한다"], true),
            (vec!["wal"], false),
        ]
    );
}

#[test]
fn stop_words_are_sorted_for_binary_search() {
    assert!(STOP.windows(2).all(|w| w[0] < w[1]));
}

#[test]
fn destructors_and_operators_are_one_run() {
    assert_eq!(tokens("~Foo"), ["~foo", "foo"]);
    assert_eq!(
        tokens("Cache::~BlockCache()"),
        ["cache", "~blockcache", "block", "blockcache"]
    );
    assert_eq!(tokens("operator|="), ["operator|=", "operator"]);
    assert_eq!(
        tokens("Mask::operator<=>(const Mask&)"),
        ["mask", "operator<=>", "operator", "const"]
    );
    for op in OPERATORS {
        assert_eq!(
            tokens(&format!("operator{op}x")),
            [&format!("operator{op}"), "operator"],
            "{op}"
        );
    }
    // not a name: a ~ or a symbol away from its word, and other words before a symbol
    assert_eq!(
        tokens("a ~ b, ~1 operator == cooperator=="),
        ["operator", "cooperator"]
    );
    let words: Vec<Vec<String>> = query_words("~Foo operator|=")
        .into_iter()
        .map(|w| w.0)
        .collect();
    assert_eq!(words, [["~foo", "foo"], ["operator|=", "operator"]]);
}

/// Functions `(name, file)`, each its own id, with no edges and no commands.
fn named(names: &[(&str, &str)]) -> atlas_model::Atlas {
    let functions: Vec<serde_json::Value> = (names.iter().enumerate())
        .map(|(i, (name, file))| {
            serde_json::json!({"id": format!("f{i}"), "crate": "app", "name": name, "file": file,
                               "line": 1, "code": "", "hash": ""})
        })
        .collect();
    atlas_model::Atlas::from_value(serde_json::json!({
        "schema": atlas_model::SCHEMA, "repo": {"name": "t"}, "crates": [{"id": "app", "name": "app"}],
        "base": {"commit": {"sha": "abc"}, "functions": functions, "edges": [], "commands": []},
    }))
    .expect("atlas")
}

fn first<'a>(atlas: &'a atlas_model::Atlas, query: &str) -> &'a str {
    let hits = search(atlas_model::History::new(atlas).snapshot(0), query);
    &hits
        .first()
        .unwrap_or_else(|| panic!("no hit: {query}"))
        .function
        .name
}

#[test]
fn a_destructor_or_operator_asked_by_name_comes_first() {
    let mut names = vec![("Foo::Foo", "a.cc"), ("Foo", "a.cc"), ("foo", "a.cc")];
    names.extend((0..20).map(|_| ("Foo::operator==", "a.cc")));
    names.extend([
        ("FooBar::~FooBar", "a.cc"),
        ("Foo::operator|", "a.cc"),
        ("Foo::operator|=", "a.cc"),
    ]);
    names.push(("LongerNameOf::Foo::~Foo", "a.cc"));
    let atlas = named(&names);
    assert_eq!(first(&atlas, "~Foo"), "LongerNameOf::Foo::~Foo");
    assert_eq!(first(&atlas, "operator|="), "Foo::operator|=");
    assert_eq!(first(&atlas, "Foo operator|"), "Foo::operator|");
}

#[test]
fn search_in_filters_before_the_top_candidates_are_taken() {
    let mut names: Vec<(&str, &str)> = (0..30).map(|_| ("flush", "src/a.cc")).collect();
    names.push(("flush_all_of_the_pending_buffers", "lib/b.cc"));
    let atlas = named(&names);
    let view = crate::View::new(atlas_model::History::new(&atlas).snapshot(0));
    assert!(
        view.search("flush")
            .iter()
            .all(|h| h.function.file == "src/a.cc")
    );
    let lib = view.search_in("flush", |f| f.file.starts_with("lib/"));
    let found: Vec<&str> = lib.iter().map(|h| h.function.name.as_str()).collect();
    assert_eq!(found, ["flush_all_of_the_pending_buffers"]);
    assert_eq!(view.search_in("flush", |_| true), view.search("flush"));
}

/// The terms and postings of the functions added from `atlas`'s last snapshot in `parts` ranges
/// at a time, `step` functions at a time.
fn terms_in_parts(path: &str, atlas: &atlas_model::Atlas, cases: &[(usize, usize)]) {
    let engine = crate::Engine::new(atlas).expect("engine");
    let h = engine.history();
    let snapshot = h.snapshot(h.len() - 1);
    let n = snapshot.functions.len();
    let mut one = SearchIndex::empty(&snapshot);
    (one.seen).add(&mut one.t, &one.functions, 0, n);
    for &(parts, step) in cases {
        let mut ix = SearchIndex::empty(&snapshot);
        while ix.done < n {
            let end = (ix.done + step).min(n);
            ix.add_parts(end, parts);
            ix.done = end;
        }
        assert!(ix.t == one.t, "{path}: {parts} parts, {step} at a time");
    }
}

/// Functions shared out among threads, in any number of parts and steps, are numbered and
/// posted as when one thread adds them one after another.
#[test]
fn functions_added_in_parts_index_the_same() {
    let cases = [
        (2, usize::MAX),
        (3, usize::MAX),
        (7, usize::MAX),
        (2, 5),
        (4, 7),
        (9, 3),
    ];
    // destructors and operators: runs remembered per part, the same terms in the same order
    let names = [
        "Foo::~Foo",
        "Foo::operator|=",
        "Bar::~Bar",
        "Bar::operator|=",
        "Foo::operator()",
        "~Foo",
    ];
    let names: Vec<(&str, &str)> = (0..60).map(|i| (names[i % names.len()], "a.cc")).collect();
    terms_in_parts("symbols", &named(&names), &cases);
    for name in [
        "strata",
        "synth-small",
        "extract-svc",
        "cpp-synth",
        "statechart-strata",
    ] {
        let path = format!(
            "{}/../../fixtures/{name}/atlas-data.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        let atlas = atlas_model::Atlas::from_json(&text).expect("atlas");
        terms_in_parts(&path, &atlas, &cases);
    }
}

#[test]
fn ln_matches_std_closely() {
    for x in [1e-300, 0.001, 0.5, 1.0, 1.5, 2.0, 3.0, 10.0, 56789.5, 1e300] {
        let (a, b) = (ln(x), x.ln());
        assert!((a - b).abs() <= 1e-14 * b.abs().max(1.0), "{x}: {a} {b}");
    }
    assert_eq!(ln(1.0), 0.0);
}
