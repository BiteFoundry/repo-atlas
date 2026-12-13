//! Function pointers carried through `void *` payloads and called through a cast, and lambdas
//! with no repository callee handed to a `std::function` parameter.
use atlas_common::config::Config;
use atlas_cpp::{Built, Options, build};
use atlas_model::schema::{BaseCommit, Repo};
use serde_json::json;
use std::fs;

fn fixture(name: &str, files: &[(&str, &str)]) -> Built {
    let tmp = std::env::temp_dir().join(format!("atlas-void-{}-{name}", std::process::id()));
    let src = tmp.join("src");
    let mut commands = Vec::new();
    for &(path, contents) in files {
        let file = src.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, contents).unwrap();
        let (cc, std) = if path.ends_with(".c") {
            ("clang", "-std=c11")
        } else if path.ends_with(".cpp") {
            ("clang++", "-std=c++20")
        } else {
            continue;
        };
        commands.push(json!({"directory":src, "file":file, "arguments":[cc,std,"-c",file]}));
    }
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

/// libgit2 `src/util/tsort.c` and `vector.c`, cut down: the comparator rides `void *payload`
/// through `bisort`/`binsearch` and the `tsort_store` record into `tsort_r_cmp`.
const TSORT: &str = r#"
#include <stddef.h>
typedef int (*git__tsort_cmp)(const void *a, const void *b);
typedef int (*git__sort_r_cmp)(const void *a, const void *b, void *payload);

static int binsearch(void **dst, const void *x, size_t size, git__sort_r_cmp cmp, void *payload)
{
	void *lx = dst[0];
	if (cmp(x, lx, payload) < 0)
		return 0;
	return (int)size;
}

static void bisort(void **dst, size_t start, size_t size, git__sort_r_cmp cmp, void *payload)
{
	if (cmp(dst[start - 1], dst[start], payload) <= 0)
		return;
	binsearch(dst, dst[start], size, cmp, payload);
}

struct tsort_store {
	size_t alloc;
	git__sort_r_cmp cmp;
	void *payload;
};

static void merge(void **dst, struct tsort_store *store)
{
	if (store->cmp(dst[0], dst[1], store->payload) > 0)
		dst[0] = dst[1];
}

void git__tsort_r(void **dst, size_t size, git__sort_r_cmp cmp, void *payload)
{
	struct tsort_store _store, *store = &_store;
	if (size < 64) {
		bisort(dst, 1, size, cmp, payload);
		return;
	}
	store->alloc = 0;
	store->cmp = cmp;
	store->payload = payload;
	merge(dst, store);
}

static int tsort_r_cmp(const void *a, const void *b, void *payload)
{
	return ((git__tsort_cmp)payload)(a, b);
}

void git__tsort(void **dst, size_t size, git__tsort_cmp cmp)
{
	git__tsort_r(dst, size, tsort_r_cmp, cmp);
}
"#;

const VECTOR: &str = r#"
#include <stddef.h>
typedef int (*git__tsort_cmp)(const void *a, const void *b);
void git__tsort(void **dst, size_t size, git__tsort_cmp cmp);
typedef int (*git_vector_cmp)(const void *, const void *);
typedef struct git_vector { void **contents; size_t length; git_vector_cmp _cmp; } git_vector;

void git_vector_init(git_vector *v, git_vector_cmp cmp) { v->_cmp = cmp; }
void git_vector_sort(git_vector *v)
{
	if (v->length > 1)
		git__tsort(v->contents, v->length, v->_cmp);
}

static int status_entry_cmp(const void *a, const void *b) { return a < b; }
static int backend_sort_cmp(const void *a, const void *b) { return a > b; }
static int type_size_sort(const void *a, const void *b) { return a != b; }

void status_list(git_vector *v) { git_vector_init(v, status_entry_cmp); git_vector_sort(v); }
void odb_backends(git_vector *v) { git_vector_init(v, backend_sort_cmp); git_vector_sort(v); }
void pack_deltas(void **list, size_t n) { git__tsort(list, n, type_size_sort); }
"#;

/// Plain data through `void *`, beside functions in the same call: `fn(data)` hands the data to
/// the visitors, one of which casts its payload back to a function and calls it.
const DATA: &str = r#"
struct item { int x; };
typedef void (*visit_fn)(void *data);
static void touch(void *data) { ((struct item *)data)->x = 1; }
static void call_opaque(void *data) { ((void (*)(void))data)(); }
static void each(visit_fn fn, void *data) { fn(data); }
void run_items(void)
{
	static int counter;
	struct item it;
	each(touch, &it);
	each(call_opaque, &counter);
}
"#;

fn dyn_edges(b: &Built) -> Vec<(&str, &str)> {
    let name = |id: &str| {
        let f = b.atlas.base.functions.iter().find(|f| f.id == id);
        f.unwrap().name.as_str()
    };
    let edges = b
        .atlas
        .base
        .edges
        .iter()
        .filter(|e| e.kind.as_str() == "dyn");
    let mut found: Vec<_> = edges.map(|e| (name(&e.from), name(&e.to))).collect();
    found.sort();
    found
}

#[test]
fn comparator_rides_void_payload_into_the_cast_call() {
    // Each path alone: the parameters (`bisort` → `binsearch`), the record (`store->payload`).
    for (path, cut, callers) in [
        (
            "param",
            "store->payload = payload;",
            &["git__tsort", "merge"][..],
        ),
        ("record", "bisort(dst, 1, size, cmp, payload);", &["merge"]),
    ] {
        let tsort = TSORT.replace(cut, "");
        assert_ne!(tsort, TSORT);
        let b = fixture(
            path,
            &[("tsort.c", &tsort), ("vector.c", VECTOR), ("data.c", DATA)],
        );
        let mut want: Vec<_> = callers.iter().map(|c| (*c, "tsort_r_cmp")).collect();
        want.extend([
            ("run_items", "call_opaque"),
            ("run_items", "touch"),
            ("tsort_r_cmp", "backend_sort_cmp"),
            ("tsort_r_cmp", "status_entry_cmp"),
            ("tsort_r_cmp", "type_size_sort"),
        ]);
        assert_eq!(dyn_edges(&b), want, "{path}");
    }
}

#[test]
fn data_through_void_payload_makes_no_edge() {
    let b = fixture("data", &[("data.c", DATA)]);
    assert_eq!(
        dyn_edges(&b),
        [("run_items", "call_opaque"), ("run_items", "touch")]
    );
    // the cast-call is a site now, and nothing reaches it
    assert_eq!(b.report.indirect.sites, 2);
    assert_eq!(
        b.report.indirect.unresolved, 1,
        "{:?}",
        b.report.indirect.unresolved_at
    );
}

#[test]
fn leaf_lambda_is_not_an_unresolved_site() {
    let b = fixture(
        "leaf",
        &[(
            "leaf.cpp",
            r#"
#include <functional>
struct Unit { int lb; int rb; };
void Calc(Unit* u, const std::function<void(Unit*, int)>& set_index) {
  set_index(u, 1);
  set_index(u, 2);
}
void Build(Unit* u) {
  Calc(u, [](Unit* x, int i) { x->lb = i; });
  Calc(u, [](Unit* x, int i) { x->rb = i; });
}
"#,
        )],
    );
    assert_eq!(b.report.indirect.sites, 2);
    assert_eq!(
        b.report.indirect.unresolved, 0,
        "{:?}",
        b.report.indirect.unresolved_at
    );
    assert!(targets(&b, "Calc", "dyn").is_empty());
    assert!(targets(&b, "Build", "dyn").is_empty());
}
