use super::*;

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
