// c22scan: lists, with libclang, what the C2-2 answers (tests, public API, signal handlers) are read
// from: function declarations and definitions with their linkage, language linkage and explicit
// visibility, class bases, namespace-scope variables whose initializer registers something, calls
// to the C library's signal() and sigaction() with the handler stored in a struct sigaction, and
// the macro expansions written in repository files. Used to make and re-check the C2-2 entries in
// watch/cpp/*.json and fixtures/cpp-tests/expected.json (docs/result-cpp2/C2-2-design.md). Not part
// of the cargo workspace and not the C/C++ extractor.
//
//   LIBCLANG_PATH=/usr/lib/llvm-18/lib c22scan <compile_commands.json> <repo root> <out.json> [skip,prefixes]
use clang::diagnostic::Severity;
use clang::*;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

struct Out {
    root: PathBuf,
    /// usr|file|line -> declaration record
    decls: BTreeMap<String, Value>,
    classes: BTreeMap<String, Value>,
    vars: BTreeMap<String, Value>,
    signals: BTreeMap<String, Value>,
    macros: BTreeMap<String, Value>,
    /// per translation unit: (file, line, macro name) of expansions in repository files
    tu_macros: Vec<(String, u32, String)>,
    tu: String,
    tu_lang_c: bool,
}

fn rel(root: &Path, p: &Path) -> Option<String> {
    let p = p.canonicalize().unwrap_or(p.to_path_buf());
    p.strip_prefix(root)
        .ok()
        .map(|r| r.to_string_lossy().into_owned())
}

fn loc_of(e: &Entity) -> Option<(PathBuf, u32)> {
    let l = e.get_location()?.get_file_location();
    Some((l.file?.get_path(), l.line))
}

fn qual(e: &Entity) -> String {
    let mut parts = vec![e.get_name().unwrap_or_default()];
    let mut p = e.get_semantic_parent();
    while let Some(x) = p {
        match x.get_kind() {
            EntityKind::TranslationUnit | EntityKind::NotImplemented => break,
            EntityKind::Namespace => parts.push(if x.is_anonymous() {
                "(anon)".into()
            } else {
                x.get_name().unwrap_or_default()
            }),
            EntityKind::LinkageSpec => {}
            _ => parts.push(x.get_name().unwrap_or_else(|| "(anon)".into())),
        }
        p = x.get_semantic_parent();
    }
    parts.reverse();
    parts.join("::")
}

fn is_fn(k: EntityKind) -> bool {
    matches!(
        k,
        EntityKind::FunctionDecl
            | EntityKind::Method
            | EntityKind::Constructor
            | EntityKind::Destructor
            | EntityKind::ConversionFunction
            | EntityKind::FunctionTemplate
    )
}

fn usr(e: &Entity) -> String {
    e.get_usr().map(|u| u.0).unwrap_or_default()
}

/// Declared inside `extern "C"` (or compiled as C)
fn c_linkage(o: &Out, e: &Entity) -> bool {
    if o.tu_lang_c {
        return true;
    }
    let mut p = e.get_lexical_parent();
    while let Some(x) = p {
        if x.get_kind() == EntityKind::LinkageSpec {
            return true;
        }
        if x.get_kind() == EntityKind::TranslationUnit {
            break;
        }
        p = x.get_lexical_parent();
    }
    false
}

fn macro_at(o: &Out, file: &str, line: u32) -> Vec<String> {
    o.tu_macros
        .iter()
        .filter(|(f, l, _)| f == file && *l == line)
        .map(|(_, _, n)| n.clone())
        .collect()
}

fn tokens(e: &Entity) -> Vec<String> {
    e.get_range()
        .map(|r| r.tokenize().iter().map(|t| t.get_spelling()).collect())
        .unwrap_or_default()
}

/// Function references, called names, string literals and constructed types under `e`.
fn inside(e: &Entity, refs: &mut Vec<Value>, calls: &mut Vec<String>, strings: &mut Vec<String>) {
    e.visit_children(|c, _| {
        match c.get_kind() {
            EntityKind::DeclRefExpr | EntityKind::MemberRefExpr => {
                if let Some(r) = c.get_reference() {
                    if is_fn(r.get_kind()) {
                        refs.push(json!({"usr": usr(&r), "qual": qual(&r)}));
                    }
                }
            }
            EntityKind::CallExpr => {
                if let Some(r) = c.get_reference() {
                    calls.push(qual(&r));
                }
            }
            EntityKind::StringLiteral => strings.push(c.get_display_name().unwrap_or_default()),
            _ => {}
        }
        EntityVisitResult::Recurse
    });
}

fn walk(o: &mut Out, e: Entity, func: Option<String>) {
    for c in e.get_children() {
        let k = c.get_kind();
        let here = loc_of(&c).and_then(|(f, l)| rel(&o.root, &f).map(|r| (r, l)));
        let mut next_fn = func.clone();
        if is_fn(k) {
            if let Some((rf, line)) = &here {
                let mut vis_attr = None;
                for a in c.get_children() {
                    match a.get_kind() {
                        EntityKind::VisibilityAttr => vis_attr = Some(format!("{:?}", c.get_visibility())),
                        EntityKind::DllExport => vis_attr = Some("dllexport".into()),
                        _ => {}
                    }
                }
                let u = usr(&c);
                let key = format!("{}|{}|{}", u, rf, line);
                let bases: Vec<String> = vec![];
                let mac = macro_at(o, rf, *line);
                let cl = c_linkage(o, &c);
                let tu = o.tu.clone();
                o.decls.entry(key).or_insert_with(|| {
                    json!({"usr": u, "qual": qual(&c), "display": c.get_display_name(), "kind": format!("{:?}", k),
                        "file": rf, "line": line, "def": c.is_definition(), "defaulted": c.is_defaulted(),
                        "linkage": format!("{:?}", c.get_linkage()), "cLinkage": cl,
                        "visAttr": vis_attr, "vis": format!("{:?}", c.get_visibility()),
                        "access": c.get_accessibility().map(|a| format!("{a:?}")),
                        "macro": mac, "bases": bases, "tu": tu})
                });
            }
            if c.is_definition() {
                next_fn = Some(qual(&c));
            }
        } else if matches!(k, EntityKind::ClassDecl | EntityKind::StructDecl | EntityKind::ClassTemplate)
            && c.is_definition()
        {
            if let Some((rf, line)) = &here {
                let bases: Vec<String> = c
                    .get_children()
                    .iter()
                    .filter(|b| b.get_kind() == EntityKind::BaseSpecifier)
                    .map(|b| {
                        b.get_definition()
                            .or_else(|| b.get_reference())
                            .map(|d| qual(&d))
                            .unwrap_or_else(|| b.get_display_name().unwrap_or_default())
                    })
                    .collect();
                let mac = macro_at(o, rf, *line);
                o.classes.entry(format!("{}|{}", qual(&c), rf)).or_insert_with(|| {
                    json!({"qual": qual(&c), "file": rf, "line": line, "bases": bases, "macro": mac})
                });
            }
        } else if k == EntityKind::VarDecl && func.is_none() {
            if let Some((rf, line)) = &here {
                let (mut refs, mut calls, mut strings) = (vec![], vec![], vec![]);
                inside(&c, &mut refs, &mut calls, &mut strings);
                if !calls.is_empty() || !refs.is_empty() {
                    let ty = c.get_type().map(|t| t.get_display_name()).unwrap_or_default();
                    let mac = macro_at(o, rf, *line);
                    o.vars.entry(format!("{}|{}|{}", qual(&c), rf, line)).or_insert_with(|| {
                        json!({"qual": qual(&c), "type": ty, "file": rf, "line": line, "calls": calls,
                            "fnRefs": refs, "strings": strings, "macro": mac})
                    });
                }
            }
        } else if k == EntityKind::CallExpr {
            if let (Some(r), Some((rf, line))) = (c.get_reference(), &here) {
                let name = r.get_name().unwrap_or_default();
                let outside = loc_of(&r).map(|(f, _)| rel(&o.root, &f).is_none()).unwrap_or(true);
                if (name == "signal" || name == "sigaction" || name == "bsd_signal" || name == "sigset") && outside {
                    let args: Vec<Value> = c
                        .get_arguments()
                        .unwrap_or_default()
                        .iter()
                        .map(|a| {
                            let (mut refs, mut calls, mut strings) = (vec![], vec![], vec![]);
                            inside(a, &mut refs, &mut calls, &mut strings);
                            if matches!(a.get_kind(), EntityKind::DeclRefExpr) {
                                if let Some(r) = a.get_reference() {
                                    if is_fn(r.get_kind()) {
                                        refs.push(json!({"usr": usr(&r), "qual": qual(&r)}));
                                    }
                                }
                            }
                            json!({"tokens": tokens(a), "fnRefs": refs})
                        })
                        .collect();
                    o.signals.entry(format!("{}:{}:{}", rf, line, name)).or_insert_with(|| {
                        json!({"call": qual(&r), "file": rf, "line": line, "caller": func, "args": args,
                            "tokens": tokens(&c)})
                    });
                }
            }
        } else if k == EntityKind::BinaryOperator {
            // `x.sa_handler = f` / `x.sa_sigaction = f` (glibc spells the field through a macro)
            let kids = c.get_children();
            if let (Some(lhs), Some(rhs), Some((rf, line))) = (kids.first(), kids.get(1), &here) {
                let field = lhs.get_name().unwrap_or_default();
                let toks = tokens(&c);
                let lt = tokens(lhs).len();
                if lhs.get_kind() == EntityKind::MemberRefExpr
                    && (field == "sa_handler" || field == "sa_sigaction")
                    && toks.get(lt).map(|t| t == "=").unwrap_or(false)
                {
                    let (mut refs, mut calls, mut strings) = (vec![], vec![], vec![]);
                    inside(rhs, &mut refs, &mut calls, &mut strings);
                    if let Some(r) = rhs.get_reference() {
                        if is_fn(r.get_kind()) {
                            refs.push(json!({"usr": usr(&r), "qual": qual(&r)}));
                        }
                    }
                    o.signals.entry(format!("{}:{}:assign", rf, line)).or_insert_with(|| {
                        json!({"call": "=", "field": field, "lhs": tokens(lhs), "file": rf, "line": line,
                            "caller": func, "fnRefs": refs, "rhs": tokens(rhs)})
                    });
                }
            }
        }
        walk(o, c, next_fn);
    }
}

/// Splits a compile command string like a POSIX shell (quotes and backslash escapes).
fn shell_split(s: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur: Option<String> = None;
    let mut q: Option<char> = None;
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match q {
            Some('\'') => {
                if c == '\'' {
                    q = None
                } else {
                    cur.get_or_insert_with(String::new).push(c)
                }
            }
            Some(_) => match c {
                '"' => q = None,
                '\\' if matches!(it.peek(), Some('"' | '\\' | '$' | '`')) => {
                    cur.get_or_insert_with(String::new).push(it.next().unwrap())
                }
                _ => cur.get_or_insert_with(String::new).push(c),
            },
            None => match c {
                c if c.is_whitespace() => {
                    if let Some(x) = cur.take() {
                        out.push(x)
                    }
                }
                '\'' | '"' => {
                    cur.get_or_insert_with(String::new);
                    q = Some(c)
                }
                '\\' => {
                    if let Some(n) = it.next() {
                        cur.get_or_insert_with(String::new).push(n)
                    }
                }
                _ => cur.get_or_insert_with(String::new).push(c),
            },
        }
    }
    if let Some(x) = cur {
        out.push(x)
    }
    out
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let db_path = PathBuf::from(&a[1]);
    let root = PathBuf::from(&a[2]).canonicalize().unwrap();
    let out_path = &a[3];
    let skip: Vec<String> = a
        .get(4)
        .map(|s| s.split(',').map(String::from).collect())
        .unwrap_or_default();
    let db: Value = serde_json::from_str(&std::fs::read_to_string(&db_path).unwrap()).unwrap();
    let clang = Clang::new().unwrap();
    let index = Index::new(&clang, false, false);
    let mut o = Out {
        root: root.clone(),
        decls: BTreeMap::new(),
        classes: BTreeMap::new(),
        vars: BTreeMap::new(),
        signals: BTreeMap::new(),
        macros: BTreeMap::new(),
        tu_macros: vec![],
        tu: String::new(),
        tu_lang_c: false,
    };
    let mut tus = vec![];
    let mut done = HashSet::new();
    for cmd in db.as_array().unwrap() {
        let dir = PathBuf::from(cmd["directory"].as_str().unwrap());
        let file = dir.join(cmd["file"].as_str().unwrap());
        let file = file.canonicalize().unwrap_or(file);
        if !done.insert(file.clone()) {
            continue;
        }
        let rf = rel(&root, &file).unwrap_or_default();
        if skip.iter().any(|s| !s.is_empty() && rf.starts_with(s.as_str())) {
            continue;
        }
        let args: Vec<String> = match cmd.get("arguments") {
            Some(v) => v.as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect(),
            None => shell_split(cmd["command"].as_str().unwrap()),
        };
        // drop the compiler, -c, -o <out> and the source file itself
        let mut pass = vec![];
        let mut i = 1;
        while i < args.len() {
            let x = &args[i];
            if x == "-o" {
                i += 2;
                continue;
            }
            if x == "-c" || dir.join(x).canonicalize().map(|p| p == file).unwrap_or(false) {
                i += 1;
                continue;
            }
            pass.push(x.clone());
            i += 1;
        }
        std::env::set_current_dir(&dir).unwrap();
        let tu = match index
            .parser(&file)
            .arguments(&pass)
            .detailed_preprocessing_record(true)
            .parse()
        {
            Ok(t) => t,
            Err(e) => {
                eprintln!("parse fail {}: {:?}", rf, e);
                continue;
            }
        };
        o.tu = rf.clone();
        o.tu_lang_c = rf.ends_with(".c");
        o.tu_macros.clear();
        for c in tu.get_entity().get_children() {
            if c.get_kind() == EntityKind::MacroExpansion {
                if let Some((f, l)) = loc_of(&c) {
                    if let Some(r) = rel(&root, &f) {
                        let name = c.get_name().unwrap_or_default();
                        o.macros
                            .entry(format!("{}:{}:{}", r, l, name))
                            .or_insert_with(|| json!({"file": r, "line": l, "name": name}));
                        o.tu_macros.push((r, l, name));
                    }
                }
            }
        }
        let errors: Vec<String> = tu
            .get_diagnostics()
            .iter()
            .filter(|d| d.get_severity() >= Severity::Error)
            .map(|d| d.get_text())
            .collect();
        eprintln!("{} errors={}", rf, errors.len());
        tus.push(json!({"file": rf, "errors": errors}));
        walk(&mut o, tu.get_entity(), None);
    }
    let out = json!({
        "tus": tus,
        "decls": o.decls.values().collect::<Vec<_>>(),
        "classes": o.classes.values().collect::<Vec<_>>(),
        "vars": o.vars.values().collect::<Vec<_>>(),
        "signals": o.signals.values().collect::<Vec<_>>(),
        "macros": o.macros.values().collect::<Vec<_>>(),
    });
    std::fs::write(out_path, serde_json::to_string_pretty(&out).unwrap()).unwrap();
}
