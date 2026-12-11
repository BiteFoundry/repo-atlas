//! Stage 3A: the repository symbols a function body names (C1) and its semantic hash (C5), read
//! from temporary sources with libclang.
use atlas_cpp::parse::{Def, Parser, RawRefSymbol, Scope, Tu, Unit};
use atlas_model::schema::RefKind;
use std::fs;
use std::sync::Mutex;

/// One libclang at a time in the process.
static CLANG: Mutex<()> = Mutex::new(());

/// Parses the first of `files` as the one unit of a repository that has all of them.
fn parse(name: &str, files: &[(&str, &str)]) -> Tu {
    let dir = std::env::temp_dir().join(format!("atlas-s3-refs-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    for (rel, code) in files {
        let p = dir.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, code).unwrap();
    }
    let root = atlas_cpp::paths::simplify(dir.canonicalize().unwrap());
    let file = root.join(files[0].0);
    let (cc, std) = if files[0].0.ends_with(".c") {
        ("clang", "-std=c11")
    } else {
        ("clang++", "-std=c++17")
    };
    let unit = Unit {
        args: [cc, std, "-c", &file.to_string_lossy()]
            .map(String::from)
            .to_vec(),
        file,
        dir: root.clone(),
        outputs: Vec::new(),
    };
    let scope = Scope {
        root,
        clang_resource_dir: atlas_cpp::parse::detect_resource_dir(),
        ..Scope::default()
    };
    let tu = {
        let _guard = CLANG.lock().unwrap_or_else(|e| e.into_inner());
        atlas_cpp::libclang_available().expect("libclang");
        Parser::new().expect("libclang").parse(&unit, &scope)
    };
    fs::remove_dir_all(dir).unwrap();
    assert_eq!(tu.error_count, 0, "{name}: {:?}", tu.errors);
    tu
}

fn def<'a>(tu: &'a Tu, name: &str) -> &'a Def {
    tu.defs
        .iter()
        .find(|d| d.name == name)
        .unwrap_or_else(|| panic!("no {name}"))
}

fn symbol<'a>(tu: &'a Tu, name: &str) -> &'a RawRefSymbol {
    tu.ref_symbols
        .iter()
        .find(|s| s.name == name)
        .unwrap_or_else(|| panic!("no symbol {name}: {:?}", tu.ref_symbols))
}

/// The references of function `f` as `(name, line, access)`, by name and line.
fn uses(tu: &Tu, f: &str) -> Vec<(String, u32, u8)> {
    let mut out: Vec<_> = def(tu, f)
        .refs
        .iter()
        .map(|r| {
            (
                tu.ref_symbols[r.sym as usize].name.clone(),
                r.line,
                r.access,
            )
        })
        .collect();
    out.sort();
    out
}

fn sem(name: &str, source: &str) -> String {
    let tu = parse(name, &[("a.c", source)]);
    let hash = def(&tu, "f").sem_hash.clone().expect("sem_hash");
    assert_eq!(hash.len(), 16);
    assert!(
        hash.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    );
    hash
}

const TYPES_H: &str = "#include <stdint.h>
#include <stddef.h>
#define LIMIT 10
typedef struct Point { int x; int y; } Point;
enum Color { Red, Green = 5 };
extern int g_count;
";

#[test]
fn five_kinds_of_repository_symbols_and_no_system_ones() {
    let tu = parse(
        "kinds",
        &[
            (
                "a.c",
                "#include \"inc/types.h\"
int g_count;
int f(Point *p, size_t n) {
    uint32_t v = (uint32_t)n;
    if (p->x > LIMIT) g_count = Green;
    return (int)v + INT32_MAX;
}
",
            ),
            ("inc/types.h", TYPES_H),
        ],
    );
    assert_eq!(
        uses(&tu, "f"),
        [
            ("Color::Green".to_string(), 5, 0),
            ("LIMIT".to_string(), 5, 0),
            ("Point".to_string(), 3, 0),
            ("Point::x".to_string(), 5, 1),
            ("g_count".to_string(), 5, 2),
        ]
    );
    let kinds: Vec<_> = ["Point", "Point::x", "g_count", "Color::Green", "LIMIT"]
        .map(|n| symbol(&tu, n).kind)
        .to_vec();
    assert_eq!(
        kinds,
        [
            RefKind::Type,
            RefKind::Field,
            RefKind::Global,
            RefKind::Enumerator,
            RefKind::Macro
        ]
    );
    // nothing of <stdint.h> and <stddef.h>: size_t, uint32_t, INT32_MAX
    assert_eq!(tu.ref_symbols.len(), 5, "{:?}", tu.ref_symbols);
    assert!(tu.ref_symbols.iter().all(|s| s.file == "inc/types.h"));
    let limit = symbol(&tu, "LIMIT");
    assert_eq!(limit.symbol, "macro:inc/types.h:3:LIMIT");
    assert_eq!(symbol(&tu, "Color::Green").sig, "5");
    assert_eq!(symbol(&tu, "g_count").sig, "int");
    assert_eq!(
        (symbol(&tu, "g_count").line, symbol(&tu, "Point").line),
        (6, 4)
    );
    // sorted by (sym, line)
    let refs = &def(&tu, "f").refs;
    assert!(
        refs.windows(2)
            .all(|w| (w[0].sym, w[0].line) < (w[1].sym, w[1].line))
    );
}

#[test]
fn reads_and_writes() {
    let tu = parse(
        "access",
        &[(
            "a.cpp",
            "struct S { int a; int b; static int n; };
namespace ns { int g1; }
int g2, g3, g4, g5, g6, g7, g8;
void mutate(int& v);
void peek(const int& v);
void fill(int* p);
void f(S& s) {
    ns::g1 = g2;
    g3 += 1;
    g4++;
    int* p = &g5;
    mutate(g6);
    peek(g7);
    fill(p);
    s.a = s.b;
    --s.b;
    g8 = g8 + S::n;
}
",
        )],
    );
    let got: Vec<_> = uses(&tu, "f")
        .into_iter()
        .filter(|(n, ..)| n != "S")
        .collect();
    let want = [
        ("S::a", 15, 2),
        ("S::b", 15, 1),
        ("S::b", 16, 3),
        ("S::n", 17, 1),
        ("g2", 8, 1),
        ("g3", 9, 3),
        ("g4", 10, 3),
        ("g5", 11, 2),
        ("g6", 12, 2),
        ("g7", 13, 1),
        ("g8", 17, 3),
        ("ns::g1", 8, 2),
    ]
    .map(|(n, line, access)| (n.to_string(), line, access));
    assert_eq!(got, want);
    assert_eq!(symbol(&tu, "S::n").kind, RefKind::Field);
    assert_eq!(tu.refs_op_unknown, 0);
}

#[test]
fn const_globals_and_fields_are_read_not_written() {
    let tu = parse(
        "const-access",
        &[(
            "a.cpp",
            "struct S { mutable int m; static const int kVal; };
extern const int k;
static const int arr[2][3] = {{1, 2, 3}, {4, 5, 6}};
extern int* const g_cptr;
extern const int* g_mptr;
extern const S g_s;
void take(int* p);
void sink(const void* p);
void f() {
    sink(&k);
    sink(&(k));
    sink(&arr);
    sink(&arr[0][0]);
    sink(&g_cptr);
    take(g_cptr);
    sink(&g_mptr);
    sink(&g_s.m);
    sink(&S::kVal);
}
struct C {
    const int c;
    C() : c(1) {}
};
",
        )],
    );
    let got: Vec<_> = uses(&tu, "f")
        .into_iter()
        .filter(|(n, ..)| n != "S")
        .collect();
    // the pointer g_mptr itself can be overwritten through its address, and a mutable member of
    // a const object through its own; the object it is a member of is only read
    let want = [
        ("S::kVal", 18, 1),
        ("S::m", 17, 2),
        ("arr", 12, 1),
        ("arr", 13, 1),
        ("g_cptr", 14, 1),
        ("g_cptr", 15, 1),
        ("g_mptr", 16, 2),
        ("g_s", 17, 1),
        ("k", 10, 1),
        ("k", 11, 1),
    ]
    .map(|(n, line, access)| (n.to_string(), line, access));
    assert_eq!(got, want);
    // a constructor's initializer still writes a const member
    assert_eq!(uses(&tu, "C"), [("C::c".to_string(), 22, 2)]);
    assert_eq!(tu.refs_op_unknown, 0);
}

#[test]
fn sem_lines_count_the_active_lines_of_the_body() {
    let source = format!(
        "int g;
int stubbed(int a) {{
#ifdef DISABLED_FEATURE
{}#else
    int r = a;
    r += 1;
    return r;
#endif
}}
int active(int a) {{
{}    return a;
}}
struct W {{
    int a, b, c;
    W()
        : a(1),
          b(2),
          c(3) {{}}
}};
",
        "    g += a;\n".repeat(40),
        "    a += g;\n".repeat(19),
    );
    let tu = parse("sem-lines", &[("a.cpp", &source)]);
    let stubbed = def(&tu, "stubbed");
    assert!(stubbed.end.line - stubbed.start.line >= 40);
    assert_eq!(stubbed.sem_lines, Some(3));
    assert_eq!(def(&tu, "active").sem_lines, Some(20));
    // the initializers are not in the braces
    assert_eq!(def(&tu, "W").sem_lines, Some(0));
}

#[test]
fn operators_in_macro_bodies() {
    let tu = parse(
        "macro-ops",
        &[(
            "a.c",
            "int g1, g2, g3, g4;
#define SET(v) (g1 = (v))
#define BUMP() (++g2)
#define POST(x) ((x)++)
#define ADD(a, b) ((a) + (b))
int f(void) {
    SET(3);
    BUMP();
    POST(g3);
    return ADD(g4, 1);
}
",
        )],
    );
    let globals: Vec<_> = uses(&tu, "f")
        .into_iter()
        .filter(|(n, ..)| n.starts_with('g'))
        .collect();
    // the operators are read where the macros are defined; a postfix one in a macro's body is
    // not found, and its operand counts as read
    let want = [("g1", 7, 2), ("g2", 8, 3), ("g3", 9, 1), ("g4", 10, 1)]
        .map(|(n, line, access)| (n.to_string(), line, access));
    assert_eq!(globals, want);
    assert_eq!(tu.refs_op_unknown, 1);
    let source = "#define ADD(a, b) ((a) + (b))
int f(int x) { return ADD(x, 1); }
";
    assert_ne!(
        sem("macro-op-plus", source),
        sem("macro-op-minus", &source.replace('+', "-"))
    );
}

#[test]
fn nested_macro_expansion_probe() {
    let tu = parse(
        "nested",
        &[(
            "a.c",
            "#define INNER(x) ((x) + 1)
#define OUTER(y) INNER(y)
int f(int a) {
    return OUTER(a);
}
",
        )],
    );
    // libclang (seen with LLVM 23.1.5) gives the unit a MacroExpansion for OUTER only: the INNER that
    // OUTER's body expands has none, at the call or at OUTER's definition
    assert_eq!(uses(&tu, "f"), [("OUTER".to_string(), 4, 0)]);
    assert_eq!(tu.ref_symbols.len(), 1);
    assert_eq!(tu.ref_symbols[0].symbol, "macro:a.c:2:OUTER");
}

const BASE: &str = "#define K 1
int g;
int f(int a) { int t = a + K; return t + g; }
";

#[test]
fn sem_hash_ignores_layout_comments_and_local_names() {
    let base = sem("sem-base", BASE);
    let layout = "#define K 1
int g;
/* what f does */
int f(int a)
{
    int t = a + K; // the sum
    return t   +   g;
}
";
    assert_eq!(sem("sem-layout", layout), base);
    let renamed = "#define K 1
int g;
int f(int x) { int u = x + K; return u + g; }
";
    assert_eq!(sem("sem-renamed", renamed), base);
}

#[test]
fn sem_hash_changes_with_operator_constant_and_target() {
    let base = sem("sem-base2", BASE);
    let changed = [
        ("op", BASE.replace("t + g", "t - g")),
        ("macro", BASE.replace("#define K 1", "#define K 2")),
        ("target", BASE.replace("t + g", "t + a")),
        (
            "flow",
            BASE.replace("return t + g;", "if (t) return t + g; return 0;"),
        ),
    ];
    for (what, source) in changed {
        assert_ne!(sem(&format!("sem-{what}"), &source), base, "{what}");
    }
}

#[test]
fn sig_follows_the_declaration() {
    let source = "#define K 1
struct P { int x; };
enum E { A = 1 };
int f(struct P *p) { return p->x + K + A; }
";
    let sigs = |name: &str, source: &str| {
        let tu = parse(name, &[("a.c", source)]);
        ["K", "P::x", "P", "E::A"].map(|n| symbol(&tu, n).sig.clone())
    };
    let base = sigs("sig-base", source);
    assert_eq!(sigs("sig-same", source), base);
    let edits = [
        ("#define K 1", "#define K 2", 0),
        ("int x;", "long x;", 1),
        ("int x;", "int x; int y;", 2),
        ("A = 1", "A = 2", 3),
    ];
    for (from, to, changed) in edits {
        let got = sigs(&format!("sig-{changed}"), &source.replace(from, to));
        assert_ne!(got[changed], base[changed], "{to}");
        if changed != 1 {
            let same: Vec<_> = (0..4).filter(|i| got[*i] == base[*i]).collect();
            assert_eq!(same.len(), 3, "{to}: {got:?}");
        }
    }
}
