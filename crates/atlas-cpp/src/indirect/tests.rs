use super::*;

#[test]
fn macro_operands_in_reverse_source_order_use_token_fallback() {
    let _guard = crate::lock();
    let clang = clang::Clang::new().unwrap();
    let index = clang::Index::new(&clang, false, false);
    let src = "#define STORE(x) x = b\nvoid f(int a, int b) { STORE(a); }\n";
    let tu = index
        .parser("macro.c")
        .unsaved(&[clang::Unsaved::new("macro.c", src)])
        .parse()
        .unwrap();
    let mut seen = false;
    tu.get_entity().visit_children(|e, _| {
        if e.get_kind() == EntityKind::BinaryOperator {
            let kids = e.get_children();
            let end = kids[0].get_range().unwrap().get_end().get_file_location();
            let start = kids[1].get_range().unwrap().get_start().get_file_location();
            assert!(end.offset > start.offset);
            let spelled = tokens(&e).into_iter().nth(tokens(&kids[0]).len());
            assert!(spelled.is_some());
            assert_eq!(binop(&e), spelled);
            seen = true;
        }
        EntityVisitResult::Recurse
    });
    assert!(seen);
}

#[test]
fn header_tokens_with_macros_at_either_end() {
    let _guard = crate::lock();
    let clang = clang::Clang::new().unwrap();
    let index = clang::Index::new(&clang, false, false);
    let header = "#define ONE 1\n#define ID(x) x\n#define B ID(b)\n\
                      static inline int g(int a, int b) {\n\
                      int p = a + b;\n\
                      int q = ONE + a;\n\
                      int r = a + ONE;\n\
                      int s = a + B;\n\
                      return p + q + r + s;\n\
                      }\n";
    let dir = std::env::temp_dir().join(format!("atlas-cpp-h-tokens-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("h.h"), header).unwrap();
    std::fs::write(dir.join("main.c"), "#include \"h.h\"\n").unwrap();
    let tu = index.parser(dir.join("main.c")).parse().unwrap();
    let mut seen = Vec::new();
    tu.get_entity().visit_children(|e, _| {
        if e.get_kind() == EntityKind::BinaryOperator {
            seen.push(tokens(&e).join(" "));
        }
        EntityVisitResult::Recurse
    });
    drop(tu);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(
        seen,
        [
            "a + b",
            "ONE + a",
            "a + ONE",
            "a + B",
            "p + q + r + s",
            "p + q + r",
            "p + q",
        ]
    );
}

/// Parses and resolves a one-file repository with real libclang.
pub(crate) fn resolved_graph(name: &str, source: &str) -> (crate::parse::Tu, Resolved) {
    crate::libclang_available().expect("libclang");
    let dir = std::env::temp_dir().join(format!("atlas-cpp-ind-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.cpp"), source).unwrap();
    let root = std::fs::canonicalize(&dir).unwrap();
    let file = root.join("a.cpp");
    let scope = Scope {
        root: root.clone(),
        clang_resource_dir: crate::parse::detect_resource_dir(),
        ..Scope::default()
    };
    let unit = crate::parse::Unit {
        args: vec![
            "clang++".into(),
            "-std=c++20".into(),
            "-c".into(),
            file.display().to_string(),
        ],
        file,
        dir: root,
        outputs: Vec::new(),
    };
    let tu = {
        let _guard = crate::lock();
        crate::parse::Parser::new().unwrap().parse(&unit, &scope)
    };
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(tu.error_count, 0, "{:?}", tu.errors);
    let mut tus = vec![tu];
    crate::member_ptr::bind(&mut tus, &[]);
    let defs = &tus[0].defs;
    let r = resolve(
        &tus,
        &Graph {
            defs: defs
                .iter()
                .map(|d| (d.usr.as_str(), d.file.as_str(), d.start.line, 0))
                .collect(),
            def_units: vec![&[0][..]; defs.len()],
            unit_targets: &[Some(0)],
            linked: &[BTreeSet::new()],
            bases: &FxHashMap::default(),
            test_units: &[],
        },
    );
    (tus.pop().unwrap(), r)
}

fn resolved(name: &str, source: &str) -> (crate::parse::Tu, Vec<String>) {
    let (tu, r) = resolved_graph(name, source);
    let defs = &tu.defs;
    let name = |i: usize| {
        [&defs[i].scope[..], std::slice::from_ref(&defs[i].name)]
            .concat()
            .join("::")
    };
    let mut edges: Vec<String> = r
        .edges
        .iter()
        .filter(|e| matches!(e.kind, EdgeKind::Dyn))
        .map(|e| format!("{} -> {}", name(e.from), name(e.to)))
        .collect();
    edges.sort();
    edges.dedup();
    (tu, edges)
}

#[test]
fn macro_body_access_inside_arithmetic() {
    let (tu, _) = resolved(
        "macro-arithmetic",
        r#"
int g1, g4;
#define SET(v) (g1 = (v))
#define ADD(a,b) ((a) + (b))
int f() { return SET(3) + ADD(g4,1) * 2; }
"#,
    );
    let f = tu.defs.iter().find(|d| d.name == "f").unwrap();
    let globals: Vec<_> = f
        .refs
        .iter()
        .filter_map(|r| {
            let n = tu.ref_symbols[r.sym as usize].name.as_str();
            n.starts_with('g').then_some((n, r.access))
        })
        .collect();
    assert_eq!(globals, [("g1", 2), ("g4", 1)]);
}

#[test]
fn logical_and_in_a_macro_body() {
    let _guard = crate::lock();
    let clang = clang::Clang::new().unwrap();
    let index = clang::Index::new(&clang, false, false);
    let src = "#define BOTH(x,y) ((x) && (y))\nint f(int p, int q) { return BOTH(p,q); }\n";
    let tu = index
        .parser("both.c")
        .unsaved(&[clang::Unsaved::new("both.c", src)])
        .parse()
        .unwrap();
    let mut ops = Vec::new();
    tu.get_entity().visit_children(|e, _| {
        if e.get_kind() == EntityKind::BinaryOperator {
            ops.push(binop(&e));
        }
        EntityVisitResult::Recurse
    });
    assert_eq!(ops, [Some("&&".into())]);
}

#[test]
fn iterator_into_a_map_of_functions_reads_its_slot() {
    let (tu, edges) = resolved(
        "iter",
        r#"
#include <cstdint>
#include <map>
#include <unordered_map>
typedef void (*Handler)(void*);
void on_exit(void*) {}
void unrelated(void*) {}
struct Reg {
  std::unordered_map<uint32_t, Handler> handler_map_;
  std::unordered_map<uint32_t, Handler> other_;
  void Set(uint32_t id, Handler h) { handler_map_[id] = h; }
  void Other() { other_[2] = unrelated; }
  Handler Get(uint32_t id) {
    auto iter = handler_map_.find(id);
    if (iter == handler_map_.end()) return nullptr;
    return iter->second;
  }
};
Reg reg;
void setup() { reg.Set(1, on_exit); }
void reclaim(void* p) {
  Handler h = reg.Get(1);
  if (h) h(p);
}
int count(std::map<int, int>& m) {
  auto it = m.find(1);
  return it->second;
}
"#,
    );
    assert_eq!(edges, ["reclaim -> on_exit"]);
    let to = |end: &str| tu.indirect.flows.iter().any(|f| f.to.ends_with(end));
    assert!(to("@iter"));
    assert!(!to("@it"));
}

#[test]
fn atomic_function_pointers() {
    let (_, edges) = resolved(
        "atomic",
        r#"
#include <atomic>
typedef void (*Fn)();
void a() {}
void b() {}
void c() {}
void d() {}
void e() {}
void z() {}
std::atomic<Fn> s, x, w, g;
std::atomic<int> n;
void set_s() { s.store(a); }
void call_s() { Fn f = s.load(); f(); }
void swap_x() { Fn old = x.exchange(b); old(); }
void call_x() { Fn f = x.load(); f(); }
void cas_w() { Fn expected = nullptr; w.compare_exchange_weak(expected, c); }
void call_w() { Fn f = w.load(); f(); }
void set_g() { g.store(e); }
void cas_g() { Fn expected = nullptr; g.compare_exchange_strong(expected, d); expected(); }
void ints() { Fn f = z; n.store(n.load() + n.exchange(2)); f(); }
"#,
    );
    assert_eq!(
        edges,
        [
            "call_s -> a",
            "call_w -> c",
            "call_x -> b",
            "cas_g -> d",
            "cas_g -> e",
            "ints -> z",
            "swap_x -> b",
        ]
    );
}

#[test]
fn fresh_heap_objects_keep_their_own_fields() {
    let (_, edges) = resolved(
        "fresh",
        r#"
#include <cstdlib>
#include <memory>
typedef void (*Fn)();
void f1() {}
void f2() {}
void f3() {}
void f4() {}
void f5() {}
void f6() {}
void f7() {}
void f8() {}
void g1() {}
void g2() {}
struct R { Fn fp; };
struct S { Fn fp; };
void use_new() {
  R* p = new R{f1};
  R* q = new R{f2};
  p->fp();
  delete q;
  delete p;
}
void use_malloc() {
  R* p = (R*)malloc(sizeof(R));
  R* q = (R*)malloc(sizeof(R));
  p->fp = f3;
  q->fp = f4;
  free(q);
  p->fp();
  free(p);
}
void use_make() {
  auto u = std::make_unique<R>(f5);
  auto v = std::make_shared<R>(f6);
  u->fp();
}
void use_get() {
  std::unique_ptr<R> s = std::make_unique<R>();
  auto t = std::make_unique<R>();
  s->fp = f7;
  t->fp = f8;
  s.get()->fp();
}
void reassign() {
  S* p = new S{g1};
  S* q = p;
  p = new S{g2};
  q->fp();
}
"#,
    );
    assert_eq!(
        edges,
        [
            "reassign -> g1",
            "use_get -> f7",
            "use_make -> f5",
            "use_malloc -> f3",
            "use_new -> f1",
        ]
    );
}

#[test]
fn functions_written_as_template_arguments() {
    let (_, edges) = resolved(
        "nttp",
        r#"
#include <memory>
struct B {
  void f(int*) {}
  void g(int*) {}
  void h(int*) {}
};
void free_a(B*, int*) {}
void free_b(B*, int*) {}
template <typename T, typename Owner, void (Owner::*Fn)(T*)>
struct ManagedPtr {
  Owner* owner_;
  T* ptr_;
  void Free() { (owner_->*Fn)(ptr_); }
};
template <typename T, typename Owner, auto Fn>
struct Cleanup {
  Cleanup(Owner* o, T* p) : owner_(o), ptr_(p) {}
  Owner* owner_;
  T* ptr_;
  void Free() { Fn(owner_, ptr_); }
};
using P = ManagedPtr<int, B, &B::f>;
std::unique_ptr<ManagedPtr<int, B, &B::g>> nested;
typedef Cleanup<int, B, free_a> C;
Cleanup<int, B, &free_b> made(nullptr, nullptr);
void take(B* b) { (b->*(&B::h))(nullptr); }
"#,
    );
    assert_eq!(
        edges,
        [
            "Cleanup::Free -> free_a",
            "Cleanup::Free -> free_b",
            "ManagedPtr::Free -> B::f",
            "ManagedPtr::Free -> B::g",
            "take -> B::h",
        ]
    );
}

#[test]
fn periods() {
    let t = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    assert_eq!(
        period_ms(
            "sleep_for",
            &t(&["std", "::", "chrono", "::", "milliseconds", "(", "10", ")"])
        ),
        Some(10)
    );
    assert_eq!(period_ms("sleep_for", &t(&["2s"])), Some(2000));
    assert_eq!(period_ms("sleep_for", &t(&["d"])), None);
    assert_eq!(period_ms("sleep", &t(&["5"])), Some(5000));
    assert_eq!(period_ms("usleep", &t(&["250000"])), Some(250));
    assert_eq!(period_label(10), "10ms");
    assert_eq!(period_label(120_000), "2분");
}

fn function(usr: &str) -> Val {
    Val::Fn {
        usr: usr.into(),
        def: None,
        dynamic: false,
    }
}

fn argument_site(callee: Val, values: Vec<Val>) -> Site {
    Site {
        owner: 0,
        at: At { line: 2, col: 1 },
        kind: SiteKind::Dyn,
        from: vec![callee],
        args: vec![(1, values)],
        moved: vec![],
        in_lambda: false,
        constructor: None,
        lambda: false,
        inline_timer: false,
        elem: None,
        name: None,
        callback: false,
        what: String::new(),
    }
}

fn slot_flow(to: &str, from: &str) -> Flow {
    Flow {
        local: false,
        field_default: false,
        to: to.into(),
        from: vec![Val::Slot(from.into())],
        table: None,
        virt: None,
    }
}

fn propagate(sites: Vec<Site>, initial: Vec<Flow>) -> (HashMap<String, Held>, Next) {
    let mut tu = crate::parse::Tu::default();
    tu.indirect.owners.push(Owner {
        usr: "caller".into(),
        file: "a.cpp".into(),
        line: 1,
    });
    tu.indirect.sites = sites;
    tu.indirect.flows = initial;
    let tus = [tu];
    let g = Graph {
        defs: vec![
            ("caller", "a.cpp", 1, 0),
            ("first", "a.cpp", 2, 0),
            ("second", "a.cpp", 3, 0),
            ("handler", "a.cpp", 4, 0),
        ],
        def_units: vec![&[0]; 4],
        unit_targets: &[Some(0)],
        linked: &[BTreeSet::new()],
        bases: &FxHashMap::default(),
        test_units: &[],
    };
    let ix = Index::new(&g, vec![true]);
    let (mut held, mut next) = flows(&tus, &ix);
    let work = held.keys().cloned().collect();
    fixpoint(&mut held, &next, work);
    bind_args((&tus, &thread_ctors(&tus)), &ix, &mut held, &mut next);
    (held, next)
}

#[test]
fn duplicate_argument_slots_keep_sorted_initial_links_then_new_targets() {
    let slot = Val::Slot("src".into());
    let site = argument_site(function("first"), vec![slot.clone(), slot, Val::Leaf]);
    let (_, next) = propagate(
        vec![site.clone(), site],
        vec![
            slot_flow("z", "src"),
            slot_flow("a", "src"),
            slot_flow("z", "src"),
        ],
    );
    assert_eq!(
        next["src"].iter().collect::<Vec<_>>(),
        ["a", "z", "p:first#1"]
    );
    assert_eq!(next[LEAF].iter().collect::<Vec<_>>(), ["p:first#1"]);
}

#[test]
fn cyclic_parameter_slots_propagate_new_direct_values() {
    let first = argument_site(function("first"), vec![Val::Slot("p:second#1".into())]);
    let second = argument_site(
        function("second"),
        vec![Val::Slot("p:first#1".into()), function("handler")],
    );
    let (held, _) = propagate(vec![first, second], vec![]);
    assert_eq!(held["p:first#1"], Held::from([(3, None)]));
    assert_eq!(held["p:second#1"], held["p:first#1"]);
}

#[test]
fn existing_site_binds_a_second_target_discovered_next_round() {
    // The first call initially reaches only first. The later call feeds second
    // into its callee slot through a parameter and a flow.
    let mut site = argument_site(
        function("first"),
        vec![function("handler"), Val::Slot("src".into())],
    );
    site.from.push(Val::Slot("callee".into()));
    let feeder = argument_site(function("caller"), vec![function("second")]);
    let (held, next) = propagate(vec![site, feeder], vec![slot_flow("callee", "p:caller#1")]);
    assert_eq!(held["p:first#1"], Held::from([(3, None)]));
    assert_eq!(held["p:second#1"], held["p:first#1"]);
    assert_eq!(
        next["src"].iter().collect::<Vec<_>>(),
        ["p:first#1", "p:second#1"]
    );
}

#[test]
fn a_call_two_units_show_stays_for_both_only_when_its_function_depends_on_the_unit() {
    // both units compile the caller; `two` is defined once in each target
    let call = |callee: &str| CallFact {
        owner: 0,
        usr: "run".into(),
        dynamic: false,
        fwd: false,
        actuals: vec![(0, None, vec![function(callee)])],
        in_lambda: false,
        obj: None,
        obj_t: None,
    };
    let tus = [0, 1].map(|_| {
        let mut tu = crate::parse::Tu::default();
        tu.indirect.owners.push(Owner {
            usr: "caller".into(),
            file: "a.cpp".into(),
            line: 1,
        });
        tu.indirect.calls = vec![call("one"), call("two")];
        tu
    });
    let g = Graph {
        defs: vec![
            ("caller", "a.cpp", 1, 0),
            ("run", "a.cpp", 2, 0),
            ("one", "b.cpp", 1, 0),
            ("two", "b.cpp", 2, 0),
            ("two", "c.cpp", 1, 1),
        ],
        def_units: vec![&[0, 1], &[0, 1], &[0, 1], &[0], &[1]],
        unit_targets: &[Some(0), Some(1)],
        linked: &[BTreeSet::new(), BTreeSet::new()],
        bases: &FxHashMap::default(),
        test_units: &[],
    };
    let ix = Index::new(&g, vec![true; 2]);
    let held = &mut Slots::default();
    let bindings = Bindings::new(&tus, &ix, held);
    let calls = bindings.calls_once(&ix, 1).unwrap();
    let units: Vec<_> = (calls.iter())
        .map(|&(_, unit, call)| (unit, &call.actuals[0].2[0]))
        .collect();
    let (one, two) = (function("one"), function("two"));
    assert_eq!(units, [(0, &one), (0, &two), (1, &two)]);
    // a parameter called in `run` reaches each unit's own definition
    let mut pairs = bindings.attributed(&ix, held, 1, 0, &Val::Slot("p:run#0".into()));
    dedup(&mut pairs);
    assert_eq!(pairs, [(0, 2), (0, 3), (0, 4)]);
}
