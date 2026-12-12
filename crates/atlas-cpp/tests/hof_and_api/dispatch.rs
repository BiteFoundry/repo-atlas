use super::*;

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
