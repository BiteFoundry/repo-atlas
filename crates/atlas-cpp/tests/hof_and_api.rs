use atlas_cpp::{Built, Options, build};
use atlas_extract::config::Config;
use atlas_model::schema::{BaseCommit, Repo};
use serde_json::json;
use std::{fs, path::Path};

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
        if path.ends_with(".c") || path.ends_with(".cpp") {
            let (cc, std) = if path.ends_with(".c") {
                ("clang", "-std=c11")
            } else {
                ("clang++", "-std=c++20")
            };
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
