use atlas_cpp::{Built, Extra, Options, build, build_with, cache::Cache};
use atlas_extract::config::Config;
use atlas_model::schema::{BaseCommit, Repo};
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
};

fn fixture(name: &str, files: &[(&str, &str)], stage: bool) -> Built {
    let tmp = std::env::temp_dir().join(format!("atlas-step2b-{}-{name}", std::process::id()));
    let src = tmp.join("src");
    let build_dir = tmp.join("build");
    let write = |p: &Path, s: &str| {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, s).unwrap();
    };
    let mut commands = Vec::new();
    for &(path, contents) in files {
        let file = src.join(path);
        write(&file, contents);
        let compiler = match path.rsplit('.').next() {
            Some("c") => Some(("clang", "-std=c11")),
            Some("cpp") => Some(("clang++", "-std=c++20")),
            Some("cc") => Some(("clang++", "-std=c++23")),
            _ => None,
        };
        if let Some((cc, std)) = compiler {
            commands.push(
                json!({"directory":src, "file":file,"arguments":[cc,std,"-Iinclude","-c",file]}),
            );
        } else if stage && !path.contains("private") {
            write(&build_dir.join(path), contents);
        }
    }
    if stage {
        let reply = build_dir.join(".cmake/api/v1/reply");
        write(
            &reply.join("index-1.json"),
            &json!({"reply":{"codemodel-v2":{"jsonFile":"model.json"}}}).to_string(),
        );
        write(&reply.join("model.json"), &json!({"paths":{"source":src,"build":build_dir}, "configurations":[{"directories":[{"jsonFile":"dir.json"}],"targets":[]}]}).to_string());
        write(
            &reply.join("dir.json"),
            &json!({"installers":[
                {"type":"file","paths":[{"from":build_dir.join("include/pub.h")}]},
                {"type":"directory","paths":[build_dir.join("include/pub")]}
            ]})
            .to_string(),
        );
    }
    let db = build_dir.join("compile_commands.json");
    write(&db, &serde_json::to_string(&commands).unwrap());
    let b = run(name, src, db);
    fs::remove_dir_all(tmp).unwrap();
    b
}

/// A CMake build of C `files` whose targets `(name, type, sources, links)` are in a File API
/// reply next to the compile commands; a link `order:<target>` is an `add_dependencies` one.
fn cmake_fixture(
    name: &str,
    files: &[(&str, &str)],
    targets: &[(&str, &str, &[&str], &[&str])],
) -> Built {
    let tmp = std::env::temp_dir().join(format!("atlas-step2b-{}-{name}", std::process::id()));
    let reply = tmp.join(".cmake/api/v1/reply");
    fs::create_dir_all(&reply).unwrap();
    let dir = atlas_cpp::paths::simplify(tmp.canonicalize().unwrap());
    let write = |p: &Path, s: String| {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, s).unwrap();
    };
    let mut commands = Vec::new();
    for &(path, contents) in files {
        let file = dir.join(path);
        write(&file, contents.into());
        let args = if path.ends_with(".cpp") || path.ends_with(".cc") {
            json!(["clang++", "-std=c++17", "-c", file])
        } else {
            json!(["clang", "-std=c11", "-c", file])
        };
        commands.push(json!({"directory":dir,"file":file,"arguments":args}));
    }
    let mut list = Vec::new();
    for &(t, kind, sources, links) in targets {
        let deps: Vec<_> = links
            .iter()
            .map(|l| match l.strip_prefix("order:") {
                Some(id) => json!({"id":id,"backtrace":1}),
                None => json!({"id":l,"backtrace":0}),
            })
            .collect();
        let file = format!("{t}.json");
        write(
            &reply.join(&file),
            json!({"name":t,"id":t,"type":kind,"dependencies":deps,
                "sources":sources.iter().map(|s| json!({"path":s})).collect::<Vec<_>>(),
                "backtraceGraph":{"commands":["target_link_libraries","add_dependencies"],
                    "nodes":[{"command":0},{"command":1}]}})
            .to_string(),
        );
        list.push(json!({"id":t,"jsonFile":file}));
    }
    write(
        &reply.join("model.json"),
        json!({"paths":{"source":dir},"configurations":[{"targets":list}]}).to_string(),
    );
    write(
        &reply.join("index-1.json"),
        json!({"reply":{"codemodel-v2":{"jsonFile":"model.json"}}}).to_string(),
    );
    let db = dir.join("compile_commands.json");
    write(&db, serde_json::to_string(&commands).unwrap());
    let b = run(name, dir, db);
    fs::remove_dir_all(tmp).unwrap();
    assert_eq!(b.report.targets_from, "cmake");
    b
}

/// Builds the repository in `dir` with the compile commands `db`, which compile cleanly.
fn run(name: &str, dir: PathBuf, db: PathBuf) -> Built {
    let b = build(&Options {
        dir,
        compile_commands: Some(db),
        jobs: 1,
        worker: None,
        repo: Repo {
            name: name.into(),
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
        config: &Config::default(),
    })
    .unwrap();
    assert_eq!(b.report.units_with_errors, 0, "{:?}", b.report.errors);
    assert!(
        b.report.failed_units.is_empty(),
        "{:?}",
        b.report.failed_units
    );
    b
}

/// The ids of the functions `from` reaches with edges of `kind`.
fn reached<'a>(b: &'a Built, from: &str, kind: &str) -> Vec<&'a str> {
    let mut found: Vec<_> = b
        .atlas
        .base
        .edges
        .iter()
        .filter(|e| e.from == from && e.kind.as_str() == kind)
        .map(|e| e.to.as_str())
        .collect();
    found.sort();
    found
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

#[test]
fn synchronous_callbacks_follow_the_supplying_call() {
    let b = fixture(
        "hof",
        &[
            (
                "hof.c",
                r#"
typedef int (*cmp)(void);
int a(void) { return 1; }
int b(void) { return 2; }
int body(void) { return 3; }
int apply(cmp p) { return body() + p(); }
int wrapper(cmp p) { cmp local = p; return apply(local); }
int caller_a(void) { return wrapper(a); }
int caller_b(void) { return apply(b); }
struct Task { cmp cb; };
static struct Task queue[2];
void enqueue(cmp p) { queue[0].cb = p; }
void submit(void) { enqueue(a); }
void worker(void) { queue[0].cb(); }
"#,
            ),
            (
                "launch.cpp",
                r#"
#include <thread>
extern "C" void worker();
void launch() { std::thread thread(worker); thread.join(); }
"#,
            ),
        ],
        false,
    );
    assert_eq!(targets(&b, "caller_a", "dyn"), ["a"]);
    assert_eq!(targets(&b, "caller_b", "dyn"), ["b"]);
    for f in ["apply", "wrapper", "enqueue", "submit"] {
        assert!(targets(&b, f, "dyn").is_empty(), "{f}");
    }
    assert_eq!(targets(&b, "apply", "call"), ["body"]);
    assert_eq!(targets(&b, "worker", "dyn"), ["a"]);
    assert_eq!(targets(&b, "launch", "spawn"), ["worker"]);
}

#[test]
fn stored_comparators_follow_the_record_through_helpers() {
    let b = fixture(
        "stored",
        &[(
            "stored.c",
            r#"
typedef int (*cmp)(void);
struct Vec { cmp compare; };
struct Box { struct Vec vec; };
int a(void) { return 1; }
int b(void) { return 2; }
void init(struct Vec *v, cmp p) { v->compare = p; }
int apply(cmp p) { return p(); }
int sort(struct Vec *v) { return apply(v->compare); }
int forward(struct Vec *v) { return sort(v); }
int caller_a(void) { struct Box box; struct Vec *v = &box.vec; init(v,a); return forward(v); }
int caller_b(void) { struct Vec v; init(&v,b); return sort(&v); }
int unknown(struct Vec *v) { return sort(v); }
"#,
        )],
        false,
    );
    assert_eq!(targets(&b, "caller_a", "dyn"), ["a"]);
    assert_eq!(targets(&b, "caller_b", "dyn"), ["b"]);
    for f in ["init", "apply", "sort", "forward"] {
        assert!(targets(&b, f, "dyn").is_empty(), "{f}");
    }
    assert_eq!(targets(&b, "unknown", "dyn"), ["a", "b"]);
}

#[test]
fn designated_ops_after_forward_declaration() {
    let b = fixture(
        "ops",
        &[(
            "ops.c",
            r#"
struct ops;
struct obj { const struct ops *ops; };
struct ops { void (*close)(void); int (*read)(void); };
int my_read(void) { return 1; }
const struct ops ops = { .read = my_read };
int run(struct obj *obj) { return obj->ops->read(); }
"#,
        )],
        false,
    );
    assert_eq!(targets(&b, "run", "dyn"), ["my_read"]);
}

#[test]
fn only_callable_wrappers_create_standard_functor_sites() {
    let b = fixture(
        "functor",
        &[(
            "functor.cpp",
            r#"
#include <functional>
#include <random>
void callback() {}
int run(int x) {
    std::mt19937 gen;
    std::function<void()> f = callback;
    f();
    return std::hash<int>{}(x) + gen();
}
"#,
        )],
        false,
    );
    assert_eq!(
        b.report.indirect.unresolved, 0,
        "{:?}",
        b.report.indirect.unresolved_at
    );
    assert_eq!(b.report.indirect.sites, 1);
    assert_eq!(targets(&b, "run", "dyn"), ["callback"]);
}

#[test]
fn file_api_maps_only_the_installed_staged_headers() {
    let b = fixture(
        "headers",
        &[
            ("include/pub.h", "int top(void);"),
            ("include/pub/api.h", "int nested(void);"),
            ("include/private/secret.h", "int secret(void);"),
            (
                "api.c",
                r#"
#include "pub.h"
#include "pub/api.h"
#include "private/secret.h"
int top(void) { return 1; }
int nested(void) { return 2; }
int secret(void) { return 3; }
"#,
            ),
        ],
        true,
    );
    let mut regs: Vec<_> = b
        .atlas
        .base
        .commands
        .iter()
        .filter(|c| c.group == "FFI")
        .map(|c| c.reg.as_deref().unwrap())
        .collect();
    regs.sort();
    assert_eq!(regs, ["include/pub.h:1", "include/pub/api.h:1"]);
}

#[test]
fn cross_unit_table_needs_executable_dispatch() {
    let b = fixture(
        "tool",
        &[
            (
                "cmd.h",
                r#"
typedef struct { const char *name; int (*fn)(int,char **); } cmd;
extern const cmd cmds[], docs[];
const cmd *find_cmd(const char *name);
const cmd *find_doc(const char *name);
"#,
            ),
            (
                "cmd.c",
                r#"
#include "cmd.h"
int strcmp(const char *,const char *);
const cmd *find_cmd(const char *name) {
    for (int i=0; i<2; ++i) if (!strcmp(cmds[i].name,name)) return &cmds[i];
    return 0;
}
const cmd *find_doc(const char *name) {
    for (const cmd *c=docs; c->name; ++c) if (!strcmp(c->name,name)) return c;
    return 0;
}
"#,
            ),
            (
                "main.c",
                r#"
#include "cmd.h"
int init(int n,char **v) { return n; }
int clone_cmd(int n,char **v) { return n; }
int doc(int n,char **v) { return n; }
const cmd cmds[]={{"init",init},{"clone",clone_cmd}};
const cmd docs[]={{"manual",doc},{0,0}};
int puts(const char *);
static const char *name;
void help(void) { for (int i=0;i<2;++i) puts(cmds[i].name); }
int dispatch(int n,char **v) {
    const cmd *command;
    if (n == 2) return find_cmd(name)->fn(n-1,&v[1]);
    if ((command = find_cmd(name))) return command->fn(n,v);
    return 0;
}
int unreachable(int n,char **v) { return find_doc(name)->fn(n,v); }
int main(int n,char **v) { name=v[1]; help(); find_doc(v[1]); return dispatch(n,v); }
"#,
            ),
        ],
        false,
    );
    let mut cmds: Vec<_> = b
        .atlas
        .base
        .commands
        .iter()
        .filter(|c| c.group == "CLI")
        .map(|c| {
            (
                c.label.split_whitespace().last().unwrap(),
                b.atlas
                    .base
                    .functions
                    .iter()
                    .find(|f| f.id == c.root)
                    .unwrap()
                    .name
                    .as_str(),
            )
        })
        .collect();
    cmds.sort();
    assert_eq!(cmds, [("clone", "clone_cmd"), ("init", "init")]);
    assert!(b.report.adapters.command_collisions.is_empty());
}

#[test]
fn heap_struct_fields_and_null_init_stay_isolated() {
    let b = fixture(
        "heap_vec",
        &[(
            "vec.c",
            r#"
typedef int (*cmp_fn)(int, int);
typedef struct { cmp_fn cmp; } vec;
typedef struct { vec hunks; vec paths; vec empty_vec; } bag;
bag *alloc_bag(void);
static int hunk_cmp(int a, int b) { return a - b; }
static int path_cmp(int a, int b) { return b - a; }
static int fallback_cmp(int a, int b) { return a == b; }
static int bsearch_like(cmp_fn cmp) { return cmp(1, 2); }
static void vec_init(vec *v, cmp_fn cmp) { v->cmp = cmp; }
static int vec_search(vec *v) { return bsearch_like(v->cmp ? v->cmp : fallback_cmp); }
static void init_bag(void) {
    bag *b = alloc_bag();
    vec_init(&b->hunks, hunk_cmp);
    vec_init(&b->paths, path_cmp);
    vec_init(&b->empty_vec, (cmp_fn)0);
}
static int use_hunks(bag *b) { return vec_search(&b->hunks); }
static int use_paths(bag *b) { return vec_search(&b->paths); }
static int use_empty(bag *b) { return vec_search(&b->empty_vec); }
static int run_hunks(void) { bag *b = alloc_bag(); return use_hunks(b); }
static int run_paths(void) { bag *b = alloc_bag(); return use_paths(b); }
static int run_empty(void) { bag *b = alloc_bag(); return use_empty(b); }
int main(void) {
    init_bag();
    return run_hunks() + run_paths() + run_empty();
}
"#,
        )],
        false,
    );
    let dyn_of = |name: &str| {
        let mut out: Vec<_> = b
            .atlas
            .base
            .edges
            .iter()
            .filter(|e| e.kind == atlas_model::schema::EdgeKind::Dyn)
            .filter(|e| {
                b.atlas
                    .base
                    .functions
                    .iter()
                    .find(|f| f.id == e.from)
                    .is_some_and(|f| f.name == name)
            })
            .filter_map(|e| {
                b.atlas
                    .base
                    .functions
                    .iter()
                    .find(|f| f.id == e.to)
                    .map(|f| f.name.as_str())
            })
            .collect();
        out.sort();
        out.dedup();
        out
    };
    assert_eq!(dyn_of("run_hunks"), ["hunk_cmp"]);
    assert_eq!(dyn_of("run_paths"), ["path_cmp"]);
    assert!(
        dyn_of("run_empty").is_empty(),
        "got {:?}",
        dyn_of("run_empty")
    );
    assert_eq!(dyn_of("vec_search"), ["fallback_cmp"]);
    assert!(dyn_of("bsearch_like").is_empty());
}

#[test]
fn windows_launchers_and_thread_containers_spawn_the_worker() {
    let b = fixture(
        "thread-wrapper",
        &[
            (
                "thread.hpp",
                r#"
#include <functional>
#ifndef _WIN32
#define __stdcall
#endif
struct Runner {
    std::function<void()> target_;
    template<class F, class... A> Runner(F&& f, A&&... args) {
        auto bound = std::bind(std::forward<F>(f), std::forward<A>(args)...);
        std::function<void()> target = bound;
        start(std::move(target));
    }
    void start(std::function<void()>);
    static unsigned __stdcall trampoline(void *p) { static_cast<Runner*>(p)->target_(); return 0; }
};
using Thread = Runner;
"#,
            ),
            (
                "backend.cpp",
                r#"
#include "thread.hpp"
#ifdef _WIN32
#include <process.h>
#include <windows.h>
#else
#define WINAPI
using DWORD = unsigned long;
extern void _beginthreadex(void*, unsigned, unsigned (*)(void*), void*, unsigned, unsigned*);
extern void CreateThread(void*, unsigned, DWORD (*)(void*), void*, unsigned, DWORD*);
#endif
void Runner::start(std::function<void()> f) { target_ = std::move(f); _beginthreadex(0, 0, &trampoline, this, 0, 0); }
DWORD WINAPI win_proc(void*) { return 0; }
void win_launch() { CreateThread(0, 0, &win_proc, 0, 0, 0); }
struct Observer {
    Observer(void (*notify)()) { notify(); start(); }
    void start() { CreateThread(0, 0, &win_proc, 0, 0, 0); }
};
void observe() {}
void observe_start() { Observer o(observe); }
struct Stored {
    void (*fn)();
    Stored(void (*f)()) : fn(f) { start(); }
    void start() { CreateThread(0, 0, &entry, this, 0, 0); }
    static DWORD WINAPI entry(void *p) { static_cast<Stored*>(p)->fn(); return 0; }
};
void stored_start() { Stored s(observe); }
"#,
            ),
            (
                "launch.cpp",
                r#"
#include "thread.hpp"
#include <thread>
#include <vector>
#include <memory>
void work() {}
struct Job { void go() {} };
void launch(Job *job) { Thread t(&Job::go, job); }
void owned(Job *job) { auto t = std::make_unique<Thread>(&Job::go, job); }
void wrapped(std::vector<Thread>& workers) { workers.emplace_back([] { work(); }); }
void standard(std::vector<std::thread>& workers) { work(); workers.emplace_back([] { work(); }); }
struct Sync { template<class F> Sync(F f) { f(); } };
void sync(std::vector<Sync>& v) { v.emplace_back([] { work(); }); }
"#,
            ),
        ],
        false,
    );
    for (caller, entry) in [
        ("Runner::start", "Runner::trampoline"),
        ("win_launch", "win_proc"),
        ("stored_start", "observe"),
        ("launch", "Job::go"),
        ("owned", "Job::go"),
        ("wrapped", "work"),
        ("standard", "work"),
    ] {
        assert_eq!(targets(&b, caller, "spawn"), [entry], "{caller}");
        assert!(!targets(&b, caller, "call").contains(&entry));
    }
    assert!(targets(&b, "observe_start", "spawn").is_empty());
    assert!(targets(&b, "sync", "spawn").is_empty());
    assert!(targets(&b, "sync", "call").contains(&"work"));
    // the template constructor's parameters carry the entry to the field the trampoline calls
    assert_eq!(
        targets(&b, "Runner::trampoline", "dyn"),
        ["Job::go", "work"]
    );
}

#[test]
fn registered_array_entries_reach_direct_and_atomic_readers() {
    let b = fixture(
        "shutdown",
        &[(
            "runtime.c",
            r#"
typedef void (*hook)(void);
#include <stdatomic.h>
static hook hooks[8], other[8];
static _Atomic(hook) atomic_hooks[8];
void atomic_add(hook cb, int i) { atomic_hooks[i] = cb; }
void standard_take(int i) { hook cb = atomic_exchange(&atomic_hooks[i], 0); cb(); }
void add(hook cb, int i) { hooks[i] = cb; }
void first(void) {}
void second(void) {}
void unrelated(void) {}
void setup(void) { atomic_add(second, 2); add(first, 1); hooks[2] = second; other[0] = unrelated; }
hook read_hook(int i) { return hooks[i]; }
void direct(int i) { hook cb = read_hook(i); cb(); }
#define TAKE(x) __atomic_exchange_n(&(x), 0, __ATOMIC_SEQ_CST)
void macro_take(int i) { hook cb = TAKE(hooks[i]); cb(); }
void builtin(int i) { hook cb = __atomic_exchange_n(&hooks[i], 0, __ATOMIC_SEQ_CST); cb(); }
#ifdef _WIN32
#include <intrin.h>
#else
extern void *_InterlockedExchangePointer(void *volatile *, void *);
#endif
static void *swap(void *volatile *p, void *v) { return _InterlockedExchangePointer(p,v); }
#define SWAP(v, n) swap((void *volatile *)&(v), n)
void drain_other(int i) { hook cb = SWAP(other[i], 0); cb(); }
void shutdown(int i) { hook cb; cb = SWAP(hooks[i], 0); if (cb) cb(); }
"#,
        )],
        false,
    );
    assert_eq!(targets(&b, "standard_take", "dyn"), ["second"]);
    assert_eq!(targets(&b, "drain_other", "dyn"), ["unrelated"]);
    for caller in ["direct", "builtin", "macro_take", "shutdown"] {
        assert_eq!(targets(&b, caller, "dyn"), ["first", "second"], "{caller}");
    }
}

#[test]
fn field_dispatch_requires_initialization_from_every_caller() {
    let b = fixture(
        "comparators",
        &[
            ("include/api.h", "struct Vec; int api(struct Vec *);"),
            (
                "vector.c",
                r#"
#include "api.h"
typedef int (*cmp)(void);
struct Vec { cmp compare; };
int a(void) { return 1; }
int b(void) { return 2; }
int other(void) { return 3; }
int fallback(void) { return 4; }
void init(struct Vec *v, cmp fn) { v->compare = fn; }
int uniq(struct Vec *v) { cmp fn; fn = v->compare ? v->compare : fallback; return fn(); }
int unknown(struct Vec *v) { return v->compare(); }
struct Box { struct Vec v; };
int nested(struct Vec *v) { return v->compare(); }
int nested_uses(void) { struct Box x={{a}}, y; init(&y.v,b); return nested(&x.v) + nested(&y.v); }
int copied(struct Vec *v) { return v->compare(); }
int modified(struct Vec *v) { return v->compare(); }
void external_mutator(struct Vec *);
int api(struct Vec *v) { return v->compare(); }
int escaped(struct Vec *v) { return v->compare(); }
int (*entry)(struct Vec *) = escaped;
int nullable(struct Vec *v) { cmp fn = v->compare ? v->compare : fallback; return fn(); }
int use_a(void) { struct Vec x; init(&x,a); return uniq(&x) + unknown(&x) + api(&x) + escaped(&x); }
int use_b(void) { struct Vec x; x.compare=b; return uniq(&x); }
int copy(struct Vec *v) { struct Vec x; init(&x,a); x = *v; return copied(&x); }
int mutate(void) { struct Vec x; init(&x,a); external_mutator(&x); return modified(&x); }
int opaque(struct Vec *v) { return unknown(v); }
int use_null(void) { struct Vec x; init(&x,0); return nullable(&x); }
void unrelated(void) { struct Vec x; init(&x,other); }
"#,
            ),
        ],
        false,
    );
    assert_eq!(targets(&b, "uniq", "dyn"), ["a", "b"]);
    assert_eq!(targets(&b, "nested", "dyn"), ["a", "b"]);
    assert_eq!(targets(&b, "nullable", "dyn"), ["fallback"]);
    for caller in ["unknown", "api", "escaped", "copied", "modified"] {
        assert_eq!(targets(&b, caller, "dyn"), ["a", "b", "other"], "{caller}");
    }
}

#[test]
fn field_dispatch_follows_forwarded_receivers_to_their_callers() {
    let b = fixture(
        "pqueue",
        &[
            (
                "include/api.h",
                "struct vector; int api_push(struct vector *);",
            ),
            (
                "pqueue.c",
                r#"
#include "api.h"
typedef int (*cmp_fn)(const void *, const void *);
struct vector { cmp_fn _cmp; };
typedef struct vector vector;
typedef vector pqueue;
struct walk { pqueue iterator_time; };
struct walk *alloc_walk(void);
void external_mutator(pqueue *);
int time_cmp(const void *a, const void *b) { return a < b; }
int gen_cmp(const void *a, const void *b) { return a > b; }
int queue_cmp(const void *a, const void *b) { return a == b; }
int name_cmp(const void *a, const void *b) { return a != b; }
int vector_init(vector *v, cmp_fn cmp) { v->_cmp = cmp; return 0; }
int pqueue_init(pqueue *pq, cmp_fn cmp) { return vector_init(pq, cmp); }
static int pqueue_up(pqueue *pq) { return pq->_cmp(0, 0); }
int pqueue_insert(pqueue *pq) { return pqueue_up(pq) + pq->_cmp(0, 0); }
static int finish(pqueue *list) { return pqueue_insert(list); }
static int sift(pqueue *pq, int n) { return n ? sift(pq, n - 1) : pq->_cmp(0, 0); }
static int heap_push(pqueue *pq) { return pq->_cmp(0, 0); }
int api_push(struct vector *pq) { return heap_push(pq); }
static int heap_pop(pqueue *pq) { return pq->_cmp(0, 0); }
static int pop_fwd(pqueue *pq) { return heap_pop(pq); }
int describe(void) { pqueue list; pqueue_init(&list, time_cmp); return finish(&list) + heap_push(&list); }
int graph(void) { pqueue pq; pqueue_init(&pq, gen_cmp); return pqueue_insert(&pq) + sift(&pq, 2); }
int enqueue(struct walk *w) { return pqueue_insert(&w->iterator_time); }
int revwalk(void) { struct walk *w = alloc_walk(); pqueue_init(&w->iterator_time, queue_cmp); return enqueue(w); }
int mutated(void) { pqueue q; pqueue_init(&q, time_cmp); external_mutator(&q); return pop_fwd(&q); }
int api_user(void) { pqueue q; pqueue_init(&q, gen_cmp); return api_push(&q); }
int topo(int by_time) { pqueue q; cmp_fn c = 0; if (by_time) c = time_cmp; pqueue_init(&q, c); return pqueue_insert(&q); }
int names(void) { vector v; vector_init(&v, name_cmp); return 0; }
"#,
            ),
        ],
        false,
    );
    for f in ["pqueue_up", "pqueue_insert"] {
        assert_eq!(
            targets(&b, f, "dyn"),
            ["gen_cmp", "queue_cmp", "time_cmp"],
            "{f}"
        );
    }
    assert_eq!(targets(&b, "sift", "dyn"), ["gen_cmp"]);
    // An open forwarder or an opaque record keeps every comparator.
    for f in ["heap_push", "heap_pop"] {
        assert_eq!(
            targets(&b, f, "dyn"),
            ["gen_cmp", "name_cmp", "queue_cmp", "time_cmp"],
            "{f}"
        );
    }
}

#[test]
fn member_pointer_to_pure_virtual_reaches_its_overrides() {
    let b = fixture(
        "pure",
        &[(
            "shards.cpp",
            r#"
struct Shard { virtual ~Shard() = default; virtual int usage() const = 0; virtual int pinned() const = 0; };
struct Lru : Shard { int usage() const override { return 1; } int pinned() const override { return 2; } };
struct Clock : Shard { int usage() const override { return 3; } int pinned() const override { return 4; } };
int sum(const Shard& s, int (Shard::*fn)() const) { return (s.*fn)(); }
int total_usage(const Shard& s) { return sum(s, &Shard::usage); }
int total_pinned(const Shard& s) { return sum(s, &Shard::pinned); }
"#,
        )],
        false,
    );
    assert_eq!(
        targets(&b, "total_usage", "dyn"),
        ["Clock::usage", "Lru::usage"]
    );
    assert_eq!(
        targets(&b, "total_pinned", "dyn"),
        ["Clock::pinned", "Lru::pinned"]
    );
}

#[test]
fn lambdas_stored_into_function_fields_reach_their_callees() {
    let b = fixture(
        "lambda",
        &[(
            "blob.cpp",
            r#"
#include <functional>
#include <utility>
struct Versions { long NewFileNumber() { return 7; } long Last() { return 8; } };
long Unused() { return 9; }
struct Tag { Tag() = default; Tag(const Tag&) {} };
Tag tag;
struct Builder {
  Builder(Versions* versions)
      : Builder([versions]() { auto later = [] { return Unused(); }; Tag copy = tag; return versions->NewFileNumber(); }, 0) {}
  Builder(std::function<long()> gen, int) : gen_(std::move(gen)) {}
  long Add() { return gen_(); }
  std::function<long()> gen_;
};
using Callback = std::function<bool(int)>;
struct Cache {
  void SetEvictionCallback(Callback&& fn) { cb_ = std::move(fn); }
  Callback cb_;
};
struct Shard {
  explicit Shard(const Callback* cb) : cb_(*cb) {}
  bool Evict(int k) { return cb_(k); }
  const Callback& cb_;
};
Shard* MakeShard(Cache* c) { return new Shard(&c->cb_); }
struct Adapter {
  Cache* target_;
  bool EvictionHandler(int k) { return k > 0; }
  void Install() { target_->SetEvictionCallback([this](int k) { return EvictionHandler(k); }); }
};
using Provider = std::function<long(int)>;
struct Transformer {
  Transformer(const Provider& p) : p_(p) {}
  long Run() { return p_(1); }
  const Provider& p_;
};
long Settings(int) { return 1; }
long Transform(const Provider& p) { Transformer t(p); return t.Run(); }
long Write() { auto provider = [&](int id) { return Settings(id); }; return Transform(provider); }
"#,
        )],
        false,
    );
    assert_eq!(
        targets(&b, "Builder::Add", "dyn"),
        ["Versions::NewFileNumber"]
    );
    assert_eq!(
        targets(&b, "Shard::Evict", "dyn"),
        ["Adapter::EvictionHandler"]
    );
    assert_eq!(targets(&b, "Transformer::Run", "dyn"), ["Settings"]);
}

#[test]
fn opaque_records_pool_only_their_own_callback_consumers() {
    let b = fixture(
        "opaque-hof",
        &[(
            "hof.c",
            r#"
typedef int (*cmp)(void);
struct Vec { cmp compare; };
int a(void) { return 1; }
int b(void) { return 2; }
void init(struct Vec *v, cmp p) { v->compare = p; }
void external_mutator(struct Vec *);
int apply(cmp p) { return p(); }
int sort_mixed(struct Vec *v) { return apply(v->compare); }
int sort_opaque(struct Vec *v) { return apply(v->compare); }
int known(void) { struct Vec x; init(&x, a); return sort_mixed(&x); }
int mutated(void) { struct Vec x; init(&x, 0); external_mutator(&x); return sort_mixed(&x); }
int only_mutated(void) { struct Vec x; init(&x, a); external_mutator(&x); return sort_opaque(&x); }
void other(void) { struct Vec x; init(&x, b); }
"#,
        )],
        false,
    );
    // An outside function may have stored any of the field's functions in the record.
    assert_eq!(targets(&b, "known", "dyn"), ["a"]);
    assert_eq!(targets(&b, "mutated", "dyn"), ["a", "b"]);
    assert!(targets(&b, "sort_mixed", "dyn").is_empty());
    // With every consumer's record opaque, the pooled functions stay at the caller.
    assert_eq!(targets(&b, "sort_opaque", "dyn"), ["a", "b"]);
    assert!(targets(&b, "only_mutated", "dyn").is_empty());
    assert!(targets(&b, "apply", "dyn").is_empty());
}

#[test]
fn same_usr_definitions_follow_the_callers_file_and_unit() {
    // One folder target: the two `static` helpers share a USR, as do the two headers' functions.
    let b = fixture(
        "same-usr",
        &[
            (
                "lib/a/util.c",
                "static int helper(void) { return 1; }\nint run_a(void) { return helper(); }\n",
            ),
            (
                "lib/b/util.c",
                "static int helper(void) { return 2; }\nint run_b(void) { return helper(); }\n",
            ),
            (
                "lib/a/inline.h",
                "static inline int shared(void) { return 1; }\n",
            ),
            (
                "lib/b/inline.h",
                "static inline int shared(void) { return 2; }\n",
            ),
            (
                "lib/a/use.c",
                "#include \"inline.h\"\nint use_a(void) { return shared(); }\n",
            ),
            (
                "lib/b/use.c",
                "#include \"inline.h\"\nint use_b(void) { return shared(); }\n",
            ),
        ],
        false,
    );
    for d in ["a", "b"] {
        let helper = format!("lib::helper@lib/{d}/util.c");
        assert_eq!(reached(&b, &format!("lib::run_{d}"), "call"), [helper]);
        let shared = format!("lib::shared@lib/{d}/inline.h");
        assert_eq!(reached(&b, &format!("lib::use_{d}"), "call"), [shared]);
    }
}

const PROGRAM: &str = r#"
typedef struct { const char *name; int (*fn)(int, char **); } cmd;
int impl(void);
int cb(void);
int handler(int, char **);
int strcmp(const char *, const char *);
static int call(int (*f)(void)) { return f(); }
static const cmd WORDs[] = {{"WORD", handler}};
int main(int n, char **v) {
    for (int i = 0; i < 1; ++i)
        if (!strcmp(WORDs[i].name, v[1])) return WORDs[i].fn(n, v);
    return impl() + call(cb);
}
"#;

const LIBRARY: &str = "int impl(void) { return N; }\nint cb(void) { return N; }\nint handler(int n, char **v) { return n + N; }\n";

#[test]
fn same_usr_definitions_follow_the_programs_links() {
    // `app2` links `libb` through an interface library and only waits for `liba`.
    let b = cmake_fixture(
        "links",
        &[
            ("liba/impl.c", &LIBRARY.replace('N', "1")),
            ("libb/impl.c", &LIBRARY.replace('N', "2")),
            ("app1/start.c", &PROGRAM.replace("WORD", "start")),
            ("app2/stop.c", &PROGRAM.replace("WORD", "stop")),
        ],
        &[
            ("app1", "EXECUTABLE", &["app1/start.c"], &["liba"]),
            (
                "app2",
                "EXECUTABLE",
                &["app2/stop.c"],
                &["iface", "order:liba"],
            ),
            ("iface", "INTERFACE_LIBRARY", &[], &["libb"]),
            ("liba", "STATIC_LIBRARY", &["liba/impl.c"], &[]),
            ("libb", "STATIC_LIBRARY", &["libb/impl.c"], &[]),
        ],
    );
    for (app, word, lib) in [("app1", "start", "liba"), ("app2", "stop", "libb")] {
        let main = format!("{app}::main");
        let call = [format!("{app}::call"), format!("{lib}::impl")];
        assert_eq!(reached(&b, &main, "call"), call);
        // a callback and a table entry declared in the program's unit
        let dyns = [format!("{lib}::cb"), format!("{lib}::handler")];
        assert_eq!(reached(&b, &main, "dyn"), dyns);
        let label = format!("{app} {word}");
        let command = b.atlas.base.commands.iter().find(|c| c.label == label);
        let handler = format!("{lib}::handler");
        assert_eq!(command.map(|c| c.root.as_str()), Some(handler.as_str()));
    }
}

#[test]
fn std_array_table_follows_programs_links() {
    let program = r#"
#include <array>
#include <cstring>
#include <vector>
struct Cmd { const char *name; int (*fn)(int, char **); };
int handler(int, char **);
static const std::array<Cmd, 1> cmds{{ {"run", static_cast<int (*)(int, char **)>(handler)} }};
static const std::vector<Cmd> extra{ {"status", handler} };
int main(int n, char **v) {
    for (size_t i = 0; i < cmds.size(); ++i)
        if (!std::strcmp(cmds[i].name, v[1])) return cmds[i].fn(n, v);
    for (size_t i = 0; i < extra.size(); ++i)
        if (!std::strcmp(extra[i].name, v[1])) return extra[i].fn(n, v);
    return 0;
}
"#;
    let b = cmake_fixture(
        "links-array",
        &[
            (
                "liba/impl.cpp",
                "int handler(int n, char **) { return n + 1; }\n",
            ),
            (
                "libb/impl.cpp",
                "int handler(int n, char **) { return n + 2; }\n",
            ),
            ("app/main.cpp", program),
        ],
        &[
            (
                "app",
                "EXECUTABLE",
                &["app/main.cpp"],
                &["iface", "order:liba"],
            ),
            ("iface", "INTERFACE_LIBRARY", &[], &["libb"]),
            ("liba", "STATIC_LIBRARY", &["liba/impl.cpp"], &[]),
            ("libb", "STATIC_LIBRARY", &["libb/impl.cpp"], &[]),
        ],
    );
    for label in ["app run", "app status"] {
        let command = b.atlas.base.commands.iter().find(|c| c.label == label);
        assert_eq!(
            command.map(|c| c.root.as_str()),
            Some("libb::handler"),
            "{label}"
        );
    }
}

#[test]
fn values_returned_read_or_chosen_are_called_with_the_outer_arguments() {
    let b = fixture(
        "outer",
        &[(
            "outer.cpp",
            r#"
#include <map>
#include <vector>
using Cb = void (*)();
using Setup = void (*)(int);
using Sink = void (*)(Cb);
void leaf() {}
void f1() {}
void g1() {}
void setup(int) {}
void sink(Cb cb) { cb(); }
void sink2(Cb cb) { cb(); }
Setup saved;
Sink factory(Setup s) { saved = s; return sink; }
void later() { saved(1); }
void use_ret() { factory(setup)(leaf); }
void use_cond(bool ok) { (ok ? f1 : g1)(); }
std::map<int, Sink> table;
std::vector<Cb> list;
void fill() { table[1] = sink2; list.push_back(f1); }
void use_map(int k) { table[k](leaf); }
void use_vec(int i) { list[i](); }
struct Obj { Cb fp; };
void set_obj(Obj& o) { o.fp = g1; }
void use_field(Obj& o) { (o.fp)(); }
template <class T> void dep(T a) { a.b()(); }
"#,
        )],
        false,
    );
    assert_eq!(targets(&b, "use_ret", "dyn"), ["sink"]);
    assert_eq!(targets(&b, "use_ret", "call"), ["factory"]);
    assert_eq!(targets(&b, "sink", "dyn"), ["leaf"]);
    // the outer argument is not the factory's
    assert_eq!(targets(&b, "later", "dyn"), ["setup"]);
    assert_eq!(targets(&b, "use_cond", "dyn"), ["f1", "g1"]);
    assert_eq!(targets(&b, "use_map", "dyn"), ["sink2"]);
    assert!(targets(&b, "use_map", "call").is_empty());
    assert_eq!(targets(&b, "sink2", "dyn"), ["leaf"]);
    assert_eq!(targets(&b, "use_vec", "dyn"), ["f1"]);
    assert_eq!(targets(&b, "use_field", "dyn"), ["g1"]);
    assert_eq!(
        b.report.indirect.unresolved, 0,
        "{:?}",
        b.report.indirect.unresolved_at
    );
    assert_eq!(b.report.call_sites.indirect, 8, "{:?}", b.report.call_sites);
}

#[test]
fn library_callbacks_are_called_only_at_their_position() {
    let b = fixture(
        "api",
        &[(
            "api.cc",
            r#"
#include <algorithm>
#include <cstdlib>
#include <functional>
#include <utility>
#include <vector>
using Cmp = int (*)(const void*, const void*);
using Less = bool (*)(int, int);
int by_size(const void*, const void*) { return 0; }
int by_name(const void*, const void*) { return 1; }
bool less_than(int a, int b) { return a < b; }
void task() {}
int ret_task() { return 1; }
void sink(void (*)()) {}
Cmp pick_cmp() { return by_name; }
struct Opts { Less less; };
void c_sort(int* xs, size_t n) { Cmp cmp = by_size; qsort(xs, n, sizeof(int), cmp); }
void ret_sort(int* xs, size_t n) { qsort(xs, n, sizeof(int), pick_cmp()); }
void std_sort(std::vector<int>& v, Opts& o) { o.less = less_than; std::sort(v.begin(), v.end(), o.less); }
void inv() { auto cb = task; std::invoke(cb); }
void inv_r() { auto cb = ret_task; std::invoke_r<int>(cb); }
void inv_sink() { auto cb = task; std::invoke(sink, cb); }
void find_it(std::vector<void (*)()>& v) { std::find(v.begin(), v.end(), &task); }
void cmp_null() { std::function<void()> sf = task; if (sf == nullptr) {} }
void free_it() { auto out = (void (**)())malloc(8); *out = task; free(out); }
void swap_it() { auto a = task; auto b = task; std::swap(a, b); }
void pair_it() { auto p = std::make_pair(&task, 1); }
"#,
        )],
        false,
    );
    for (caller, called) in [
        ("c_sort", &["by_size"][..]),
        ("ret_sort", &["by_name", "pick_cmp"]),
        ("std_sort", &["less_than"]),
        ("inv", &["task"]),
        ("inv_r", &["ret_task"]),
        ("inv_sink", &["sink"]),
    ] {
        assert_eq!(targets(&b, caller, "call"), called, "{caller}");
    }
    for f in ["find_it", "cmp_null", "free_it", "swap_it", "pair_it"] {
        assert!(targets(&b, f, "call").is_empty(), "{f}");
    }
}

#[test]
fn virtual_method_addresses_reach_overrides_unless_qualified() {
    let b = fixture(
        "virtual",
        &[(
            "virt.cpp",
            r#"
#include <functional>
#include <thread>
struct Base { virtual ~Base() = default; virtual void h() {} };
struct Derived : Base { void h() override {} };
void via_pm(Base& b, void (Base::*pm)()) { (b.*pm)(); }
void use_pm(Base& b) { via_pm(b, &Base::h); }
void use_bind(Base* p) { auto b = std::bind(&Base::h, p); b(); }
void use_thread(Base* p) { std::thread t(&Base::h, p); t.join(); }
void run_lambda(const std::function<void()>& f) { f(); }
void use_qualified(Base& b) { run_lambda([&b] { b.Base::h(); }); }
void use_dynamic(Base& b) { run_lambda([&b] { b.h(); }); }
"#,
        )],
        false,
    );
    for f in ["use_pm", "use_bind", "use_dynamic"] {
        assert_eq!(targets(&b, f, "dyn"), ["Base::h", "Derived::h"], "{f}");
    }
    assert_eq!(
        targets(&b, "use_thread", "spawn"),
        ["Base::h", "Derived::h"]
    );
    assert!(targets(&b, "use_qualified", "dyn").is_empty());
    assert_eq!(
        targets(&b, "use_qualified", "call"),
        ["Base::h", "run_lambda"]
    );
    for f in ["via_pm", "run_lambda"] {
        assert!(targets(&b, f, "dyn").is_empty(), "{f}");
    }
}

#[test]
fn lambdas_stand_for_the_values_they_call() {
    let b = fixture(
        "lambda-values",
        &[
            (
                "lam.cpp",
                r#"
#include <functional>
using Cb = void (*)();
void work() {}
void other() {}
void never() {}
void run(const std::function<void()>& f) { f(); }
void cap(Cb cb) { run([cb] { cb(); }); }
void use_cap() { cap(work); }
void sf_call(std::function<void()> sf) { run([sf] { sf(); }); }
void use_sf() { sf_call(other); }
struct S { void m() {} };
void pm_call(S& s, void (S::*pm)()) { run([&] { (s.*pm)(); }); }
void use_pm(S& s) { pm_call(s, &S::m); }
void nested() { run([] { auto inner = [] { never(); }; }); }
"#,
            ),
            (
                "mixed.cpp",
                r#"
#include <cstdio>
#include <functional>
using Cb = void (*)();
void run2(const std::function<void()>& f) { f(); }
void unknown_cb(Cb cb) { run2([cb] { puts("x"); cb(); }); }
"#,
            ),
        ],
        false,
    );
    // the lambda's caller and the caller that supplies the value both reach it; `run` does not
    for (f, to) in [
        ("cap", "work"),
        ("use_cap", "work"),
        ("sf_call", "other"),
        ("use_sf", "other"),
        ("pm_call", "S::m"),
        ("use_pm", "S::m"),
    ] {
        assert_eq!(targets(&b, f, "dyn"), [to], "{f}");
    }
    assert!(targets(&b, "run", "dyn").is_empty());
    // a lambda the outer one only makes is not called
    assert!(targets(&b, "nested", "dyn").is_empty());
    // a lambda calling a value nobody supplies is no leaf: its site stays unresolved
    assert_eq!(
        b.report.indirect.unresolved_at,
        ["mixed.cpp:5 f", "mixed.cpp:6 cb"]
    );
}

#[test]
fn thread_starts_pass_their_arguments_to_the_workers_parameters() {
    let spawn_src = r#"
#include <functional>
#include <future>
#include <stop_token>
#include <thread>
#ifdef _WIN32
#include <process.h>
#include <windows.h>
extern "C" int pthread_create(void*, const void*, void *(*)(void *), void *);
#else
#include <pthread.h>
#define WINAPI
#define __stdcall
using DWORD = unsigned long;
extern "C" unsigned long _beginthreadex(void*, unsigned, unsigned (*)(void*), void*, unsigned, unsigned*);
extern "C" void* CreateThread(void*, unsigned long, DWORD (*)(void*), void*, unsigned long, DWORD*);
#endif
using Cb = void (*)();
void job1() {} void job2() {} void job3() {} void job4() {} void job5() {} void job6() {} void job7() {} void job8() {}
void *p_entry(void *arg) { reinterpret_cast<Cb>(arg)(); return nullptr; }
void p_start() {
#ifdef _WIN32
    long t;
#else
    pthread_t t;
#endif
    pthread_create(&t, nullptr, p_entry, reinterpret_cast<void *>(job1));
}
DWORD WINAPI w_entry(void *arg) { reinterpret_cast<Cb>(arg)(); return 0; }
void w_start() { CreateThread(0, 0, &w_entry, reinterpret_cast<void *>(job2), 0, 0); }
unsigned __stdcall b_entry(void *arg) { reinterpret_cast<Cb>(arg)(); return 0; }
void b_start() { _beginthreadex(0, 0, &b_entry, reinterpret_cast<void *>(job3), 0, 0); }
struct B { void run(Cb& cb) { cb(); } void empty() {} };
void m_start(B& b) { Cb cb = job4; std::thread t(&B::run, &b, std::ref(cb)); t.join(); std::thread e(&B::empty, &b); e.join(); }
void j_entry(std::stop_token st, Cb cb) { cb(); }
void j_plain(Cb cb) { cb(); }
void j_start() { std::jthread t(j_entry, job5); std::jthread u(j_plain, job6); }
void a_entry(Cb cb) { cb(); }
void a_start() { auto f = std::async(std::launch::async, a_entry, job7); }
void h_entry(Cb cb) { cb(); }
struct Holder { template <class F, class... A> Holder(F f, A... a) {} };
void h_start() { Holder h(h_entry, job8); }
"#;
    let b = fixture("spawn-args", &[("spawn.cpp", spawn_src)], false);
    for (start, entries) in [
        ("p_start", &["p_entry"][..]),
        ("w_start", &["w_entry"]),
        ("b_start", &["b_entry"]),
        ("m_start", &["B::empty", "B::run"]),
        ("j_start", &["j_entry", "j_plain"]),
        ("a_start", &["a_entry"]),
    ] {
        assert_eq!(targets(&b, start, "spawn"), entries, "{start}");
    }
    for (entry, job) in [
        ("p_entry", "job1"),
        ("w_entry", "job2"),
        ("b_entry", "job3"),
        ("B::run", "job4"),
        ("j_entry", "job5"),
        ("j_plain", "job6"),
        ("a_entry", "job7"),
    ] {
        assert_eq!(targets(&b, entry, "dyn"), [job], "{entry}");
    }
    // a constructor that starts no thread hands nothing to the function it is given
    assert!(targets(&b, "h_start", "spawn").is_empty());
    assert!(targets(&b, "h_entry", "dyn").is_empty());
    let h_line = spawn_src
        .lines()
        .position(|l| l.contains("void h_entry("))
        .unwrap()
        + 1;
    assert_eq!(
        b.report.indirect.unresolved_at,
        [format!("spawn.cpp:{h_line} cb")]
    );
}

#[test]
fn atomic_immediate_calls_and_make_unique_integrate_cleanly() {
    let b = fixture(
        "atomic_immediate",
        &[(
            "atom.cpp",
            r#"
#include <atomic>
#include <memory>
using Fn = void (*)();
void f1() {}
void f2() {}
void f3() {}
std::atomic<Fn> g_cb{f1};
void call_load() { g_cb.load()(); }
void call_exchange() { g_cb.exchange(f2)(); }
struct Holder { Fn fp; };
void use_make() {
    auto h = std::make_unique<Holder>(Holder{f3});
    h->fp();
}
"#,
        )],
        false,
    );
    assert_eq!(targets(&b, "call_load", "dyn"), ["f1", "f2"]);
    assert_eq!(targets(&b, "call_exchange", "dyn"), ["f1", "f2"]);
    assert_eq!(targets(&b, "use_make", "dyn"), ["f3"]);
    assert!(
        targets(&b, "use_make", "call").is_empty(),
        "make_unique should not emit a Call edge: {:?}",
        targets(&b, "use_make", "call")
    );
    assert!(b.report.indirect.unresolved_at.is_empty());
}

#[test]
fn nttp_virtual_member_pointer_expands_overrides() {
    let b = fixture(
        "nttp_virtual",
        &[(
            "managed.cpp",
            r#"
struct Compressor {
    virtual ~Compressor() = default;
    virtual void ReleaseWorkingArea(void* p) {}
    virtual void Keep(void* p) {}
};
struct LZ4Compressor : Compressor {
    void ReleaseWorkingArea(void* p) override {}
    void Keep(void* p) override {}
};
struct ZstdCompressor : Compressor {
    void ReleaseWorkingArea(void* p) override {}
};
template <class T, class Owner, void (Owner::*Fn)(T*)>
struct ManagedPtr {
    Owner* owner_ = nullptr;
    T* ptr_ = nullptr;
    void Free() {
        if (ptr_) {
            (owner_->*Fn)(ptr_);
        }
    }
};
using CompressorArea = ManagedPtr<void, Compressor, &Compressor::ReleaseWorkingArea>;
void use_area(CompressorArea& a) { a.Free(); }
"#,
        )],
        false,
    );
    assert_eq!(
        targets(&b, "ManagedPtr::Free", "dyn"),
        [
            "Compressor::ReleaseWorkingArea",
            "LZ4Compressor::ReleaseWorkingArea",
            "ZstdCompressor::ReleaseWorkingArea",
        ]
    );
    assert!(b.report.indirect.unresolved_at.is_empty());
}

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
