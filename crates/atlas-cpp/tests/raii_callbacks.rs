//! Callbacks a scope guard's destructor runs, callbacks taken apart by structured bindings, and
//! callbacks handed through `std::make_shared<T>` to T's constructor.
use atlas_common::config::Config;
use atlas_cpp::{Built, Options, build};
use atlas_model::schema::{BaseCommit, Repo};
use serde_json::json;
use std::fs;

fn fixture(name: &str, source: &str) -> Built {
    let tmp = std::env::temp_dir().join(format!("atlas-raii-{}-{name}", std::process::id()));
    let src = tmp.join("src");
    let file = src.join("main.cpp");
    fs::create_dir_all(&src).unwrap();
    fs::write(&file, source).unwrap();
    let commands =
        [json!({"directory":src, "file":file, "arguments":["clang++","-std=c++20","-c",file]})];
    let db = tmp.join("build/compile_commands.json");
    fs::create_dir_all(db.parent().unwrap()).unwrap();
    fs::write(&db, serde_json::to_string(&commands).unwrap()).unwrap();
    let b = build(&Options {
        dir: src,
        compile_commands: Some(db),
        jobs: 1,
        worker: None,
        repo: Repo {
            name: name.into(),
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
    assert_eq!(b.report.units_with_errors, 0, "{:?}", b.report.errors);
    fs::remove_dir_all(tmp).unwrap();
    b
}

fn targets<'a>(b: &'a Built, name: &str, kind: &str) -> Vec<&'a str> {
    let funcs = &b.atlas.base.functions;
    let from = &funcs.iter().find(|f| f.name == name).unwrap().id;
    let mut found: Vec<_> = b
        .atlas
        .base
        .edges
        .iter()
        .filter(|e| e.from == *from && e.kind.as_str() == kind)
        .map(|e| funcs.iter().find(|f| f.id == e.to).unwrap().name.as_str())
        .collect();
    found.sort();
    found
}

/// RocksDB `util/defer.h`: every function's cleanup lambda went to `Defer::~Defer`, so each
/// function using a `Defer` reached every other one's cleanup.
#[test]
fn scope_guard_runs_only_its_own_constructor_callers_callback() {
    let b = fixture(
        "defer",
        r#"
#include <functional>
#include <utility>
void clean_a() {}
void clean_b() {}
void clean_c() {}
void clean_d() {}
void clean_e() {}
class Defer final {
 public:
  explicit Defer(std::function<void()>&& fn) : fn_(std::move(fn)) {}
  ~Defer() { fn_(); }
 private:
  std::function<void()> fn_;
};
// A lambda's own calls are already its function's calls: functions show the dyn edges.
void alpha() { Defer d(clean_a); }
void beta() { Defer d(clean_b); }
void scoped(std::function<void()> f) { Defer d(std::move(f)); }
void gamma() { scoped(clean_c); }
void lambda() { Defer d([] { clean_a(); }); }
// Brace-initializing a scope guard inside a function template keeps the constructor path.
template <int N>
void templated() { Defer d{clean_d}; }
template <int N>
void templated_lambda() { Defer d{[&] { clean_e(); }}; }
void instantiate_templated() { templated<1>(); templated_lambda<1>(); }

class Hook {
 public:
  explicit Hook(std::function<void()> f) : f_(std::move(f)) {}
  void set(std::function<void()> f) { f_ = std::move(f); }
  ~Hook() { f_(); }
 private:
  std::function<void()> f_;
};
void delta() { Hook h(clean_a); h.set(clean_b); }
"#,
    );
    assert_eq!(targets(&b, "alpha", "dyn"), ["clean_a"]);
    assert_eq!(targets(&b, "beta", "dyn"), ["clean_b"]);
    assert_eq!(targets(&b, "gamma", "dyn"), ["clean_c"]);
    assert_eq!(targets(&b, "templated", "dyn"), ["clean_d"]);
    assert!(targets(&b, "Defer::~Defer", "dyn").is_empty());
    let via: Vec<_> = b
        .atlas
        .base
        .edges
        .iter()
        .filter(|e| e.kind.as_str() == "dyn")
        .collect();
    assert!(
        via.iter()
            .any(|e| e.via.as_deref() == Some("Defer::fn_ 콜백"))
    );
    // a setter writes the field too: the destructor keeps every callback
    assert_eq!(targets(&b, "Hook::~Hook", "dyn"), ["clean_a", "clean_b"]);
    assert!(targets(&b, "delta", "dyn").is_empty());
}

/// RocksDB `compaction_job.cc`: `auto [open_file_func, close_file_func] = CreateFileHandlers(…)`.
#[test]
fn structured_bindings_take_their_own_element() {
    let b = fixture(
        "bindings",
        r#"
#include <functional>
#include <tuple>
#include <utility>
using Fn = std::function<void()>;
void open_file() {}
void close_file() {}
std::pair<Fn, Fn> handlers() {
  const Fn open = [] { open_file(); };
  const Fn close = [] { close_file(); };
  return {open, close};
}
std::pair<Fn, Fn> made() { return std::make_pair(Fn(open_file), Fn(close_file)); }
std::tuple<Fn, Fn> both() { return std::make_tuple(Fn(open_file), Fn(close_file)); }
void opener() { auto [open, close] = handlers(); open(); }
void closer() { const auto& [open, close] = made(); close(); }
void second() { auto [a, b] = both(); b(); }
void run(const Fn& f) { f(); }
void job() { auto [open, close] = handlers(); run(open); }
void inline_pair() { auto [x, y] = std::pair<Fn, Fn>(Fn(open_file), Fn(close_file)); y(); }
"#,
    );
    assert_eq!(targets(&b, "opener", "dyn"), ["open_file"]);
    assert_eq!(targets(&b, "closer", "dyn"), ["close_file"]);
    assert_eq!(targets(&b, "second", "dyn"), ["close_file"]);
    assert_eq!(targets(&b, "job", "dyn"), ["open_file"]);
    assert_eq!(targets(&b, "inline_pair", "dyn"), ["close_file"]);
}

/// RocksDB `db_impl.cc`: `std::make_shared<BlobFilePartitionManager>(…, [vs] { return
/// vs->NewFileNumber(); }, …)`, called later through the `file_number_allocator_` field.
#[test]
fn make_shared_hands_callbacks_to_the_constructor() {
    let b = fixture(
        "make-shared",
        r#"
#include <functional>
#include <memory>
void work() {}
void other() {}
void third() {}
class Worker {
 public:
  Worker(int n, std::function<void()> cb) : n_(n), cb_(std::move(cb)) {}
  void run() { cb_(); }
 private:
  int n_;
  std::function<void()> cb_;
};
void start() { auto w = std::make_shared<Worker>(1, work); w->run(); }
void start_unique() { auto w = std::make_unique<Worker>(2, [] { other(); }); }
void start_alloc() {
  auto w = std::allocate_shared<Worker>(std::allocator<Worker>(), 3, [] { third(); });
}
"#,
    );
    assert_eq!(
        targets(&b, "Worker::run", "dyn"),
        ["other", "third", "work"]
    );
    // the worker calls the callback, `make_shared` does not
    assert_eq!(targets(&b, "start", "call"), ["Worker::run"]);
}
