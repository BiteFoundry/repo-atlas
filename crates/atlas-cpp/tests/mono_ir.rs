use atlas_cpp::{Extra, Options, cache::Cache};
use atlas_extract::config::Config;
use atlas_model::schema::{BaseCommit, Confidence, EdgeKind, Repo};
use serde_json::json;
use std::{env, fs, path::Path, process::Command};

#[test]
fn cached_ir_promotes_a_call_through_an_excluded_header_and_filters_template_overloads() {
    if !Command::new("clang++")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
    {
        eprintln!("SKIP: clang++ is unavailable");
        return;
    }
    let dir = env::temp_dir().join(format!("atlas-cpp-mono-ir-{}", std::process::id()));
    let cache = Cache::open(&dir.join("cache")).unwrap();
    let config = Config::from_toml("[cpp]\nexclude = ['adapter.hpp']\n").unwrap();
    let build = |root: &Path, config: &Config| {
        fs::create_dir_all(root).unwrap();
        let file = root.join("main.cpp");
        fs::write(
            &file,
            r#"#include "adapter.hpp"
int leaf(int n) { return n + 1; }

template<class U> struct View {};
template<class T> struct Receiver {
    int get(int id, int fallback = 1) const { return id + fallback; }
    int get(int id) { return id; }
    template<class U> int get(View<U>) const { return 2; }
    int get() const { return 3; }
};
template<class T> int dormant(const Receiver<T>& r, int id) {
    return r.get(id);
}

int main() { return adapter<leaf>(1); }

#include "iface.hpp"
int First::run() { return 1; }
First anchor;
int invoke_any(Root* p) { return p->run(); }
"#,
        )
        .unwrap();
        fs::write(
            root.join("adapter.hpp"),
            "template<int (*F)(int)> int adapter(int n) { return F(n); }\n",
        )
        .unwrap();
        fs::write(root.join("iface.hpp"), "struct Root { virtual int run() = 0; };\nstruct First : Root { int run() override; };\nstruct Later : Root { int run() override; };\n").unwrap();
        let other = root.join("later.cpp");
        fs::write(
            &other,
            "#include \"iface.hpp\"\nint Later::run() { return 2; }\n",
        )
        .unwrap();
        let db = root.join("compile_commands.json");
        fs::write(
            &db,
            json!([file, other].map(|file| json!({
                "directory": root,
                "file": file,
                "arguments": ["clang++", "-std=c++17", "-c", file],
            })))
            .to_string(),
        )
        .unwrap();
        atlas_cpp::build_with(
            &Options {
                dir: root.into(),
                compile_commands: Some(db),
                worker: None,
                jobs: 1,
                repo: Repo {
                    name: "mono-ir".into(),
                    badge: None,
                    example: None,
                    version: None,
                    lang: None,
                },
                commit: BaseCommit {
                    sha: "0000000".into(),
                    title: None,
                    pr: None,
                    merged_at: None,
                },
                config,
            },
            &Extra {
                cache: Some(&cache),
                cmake_build: None,
            },
        )
        .unwrap()
    };
    let first = dir.join("first");
    let included = build(&first, &Config::default());
    assert_eq!(included.report.cache.unwrap().stored, 2);
    assert!(
        included
            .atlas
            .base
            .functions
            .iter()
            .any(|f| f.file == "adapter.hpp")
    );
    let cold = build(&first, &config);
    let stats = cold.report.cache.as_ref().unwrap();
    assert_eq!((stats.parsed, stats.hits), (1, 1));
    assert!(
        cold.atlas
            .base
            .functions
            .iter()
            .all(|f| f.file != "adapter.hpp")
    );
    let root = dir.join("second");
    let warm = build(&root, &config);
    let unrelated = Config::from_toml("[cpp]\nexclude = ['adapter.hpp', 'tools/']\n").unwrap();
    assert_eq!(build(&root, &unrelated).report.cache.unwrap().hits, 2);
    assert_eq!(
        build(&root, &Config::default()).report.cache.unwrap().hits,
        2
    );
    assert_eq!(build(&root, &config).report.cache.unwrap().hits, 2);
    fs::remove_dir_all(&dir).unwrap();
    assert_eq!(warm.report.cache.as_ref().unwrap().hits, 2);
    assert_eq!(warm.atlas.base.edges, cold.atlas.base.edges);
    assert_eq!(cold.report.units_with_errors, 0, "{:?}", cold.report.errors);

    for implementation in ["First::run", "Later::run"] {
        assert!(
            cold.atlas
                .base
                .edges
                .iter()
                .any(|edge| edge.from.ends_with("::invoke_any")
                    && edge.to.ends_with(implementation)
                    && edge.kind == EdgeKind::Dyn),
            "missing virtual edge to {implementation}"
        );
    }

    let id_at = |line| {
        cold.atlas
            .base
            .functions
            .iter()
            .find(|f| f.file == "main.cpp" && f.line == line)
            .unwrap()
            .id
            .as_str()
    };
    let main = id_at(15);
    let leaf = id_at(2);
    let edge = cold
        .atlas
        .base
        .edges
        .iter()
        .find(|e| e.from == main && e.to == leaf)
        .unwrap();
    assert_eq!(edge.kind, EdgeKind::Call);
    assert_eq!(edge.conf, Some(Confidence::Inferred));
    assert_eq!(edge.via.as_deref(), Some("mono"));

    let dormant = id_at(11);
    let targets: Vec<_> = cold
        .atlas
        .base
        .edges
        .iter()
        .filter(|edge| edge.from == dormant)
        .map(|edge| edge.to.as_str())
        .collect();
    assert_eq!(targets, [id_at(6)]);
}
