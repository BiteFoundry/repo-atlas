use super::*;

#[test]
fn spawn_arguments_survive_cache_round_trip() {
    let tmp = std::env::temp_dir().join(format!("atlas-cb-spawn-cache-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let src = tmp.join("src");
    let cache_dir = tmp.join("cache");
    fs::create_dir_all(&src).unwrap();
    let file = src.join("spawn.cpp");
    fs::write(
        &file,
        r#"
#include <functional>
#include <thread>
using Cb = void (*)();
void task_a() {}
void task_b() {}
struct Worker { void run(Cb& cb) { cb(); } };
void start_member(Worker& w) {
    Cb cb = task_a;
    std::thread t(&Worker::run, &w, std::ref(cb));
    t.join();
}
void j_worker(std::stop_token, Cb cb) { cb(); }
void start_jthread() { std::jthread t(j_worker, task_b); }
"#,
    )
    .unwrap();
    let db = tmp.join("compile_commands.json");
    fs::write(
        &db,
        serde_json::to_vec(&[json!({
            "directory": src,
            "file": file,
            "arguments": ["clang++", "-std=c++20", "-c", file],
        })])
        .unwrap(),
    )
    .unwrap();
    let opts = Options {
        dir: src,
        compile_commands: Some(db),
        jobs: 1,
        worker: None,
        repo: Repo {
            name: "spawn_cache".into(),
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
    };
    let cache = Cache::open(&cache_dir).unwrap();
    let extra = Extra {
        cache: Some(&cache),
        ..Extra::default()
    };
    let cold = build_with(&opts, &extra).unwrap();
    let warm = build_with(&opts, &extra).unwrap();
    assert_eq!(cold.report.units_with_errors, 0, "{:?}", cold.report.errors);
    assert_eq!(warm.report.units_with_errors, 0, "{:?}", warm.report.errors);
    assert_eq!(cold.report.cache.as_ref().unwrap().parsed, 1);
    assert_eq!(cold.report.cache.as_ref().unwrap().stored, 1);
    assert_eq!(warm.report.cache.as_ref().unwrap().hits, 1);
    assert_eq!(warm.report.cache.as_ref().unwrap().parsed, 0);
    for built in [&cold, &warm] {
        assert_eq!(targets(built, "start_member", "spawn"), ["Worker::run"]);
        assert_eq!(targets(built, "Worker::run", "dyn"), ["task_a"]);
        assert_eq!(targets(built, "start_jthread", "spawn"), ["j_worker"]);
        assert_eq!(targets(built, "j_worker", "dyn"), ["task_b"]);
        assert!(built.report.indirect.unresolved_at.is_empty());
    }
    fs::remove_dir_all(&tmp).unwrap();
}
