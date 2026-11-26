// cxxscan: lists function definitions and call sites inside a repository, read with libclang from
// compile_commands.json. Used to make and re-check the sampled call edges in watch/cpp/*.json
// (watch/cpp/README.md). Not part of the cargo workspace and not the C/C++ extractor.
//
//   LIBCLANG_PATH=/usr/lib/llvm-18/lib cxxscan <compile_commands.json> <repo root> <out.json> [skip,prefixes]
use clang::*;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

struct Out {
    root: PathBuf,
    defs: BTreeMap<String, Value>,
    decls_over: BTreeMap<String, HashSet<String>>,
    method_names: BTreeMap<String, Value>,
    calls: Vec<Value>,
    seen_calls: HashSet<String>,
    refs: Vec<Value>,
    seen_refs: HashSet<String>,
    macros: Vec<(PathBuf, u32, u32)>,
}

fn rel(root: &Path, p: &Path) -> Option<String> {
    let p = p.canonicalize().unwrap_or(p.to_path_buf());
    p.strip_prefix(root)
        .ok()
        .map(|r| r.to_string_lossy().into_owned())
}

fn loc_of(e: &Entity) -> Option<(PathBuf, u32, u32, u32)> {
    let l = e.get_location()?.get_file_location();
    Some((l.file?.get_path(), l.line, l.column, l.offset))
}
fn spell_of(e: &Entity) -> Option<(PathBuf, u32, u32)> {
    let l = e.get_location()?.get_spelling_location();
    Some((l.file?.get_path(), l.line, l.offset))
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
            EntityKind::ClassDecl
            | EntityKind::StructDecl
            | EntityKind::ClassTemplate
            | EntityKind::UnionDecl
            | EntityKind::ClassTemplatePartialSpecialization => {
                parts.push(x.get_name().unwrap_or_else(|| "(anon)".into()))
            }
            EntityKind::LinkageSpec => {}
            _ => parts.push(format!("<{:?}>", x.get_kind())),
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

fn base_template<'a>(mut e: Entity<'a>) -> Entity<'a> {
    for _ in 0..8 {
        match e.get_template() {
            Some(t) if t != e => e = t,
            _ => break,
        }
    }
    e
}

fn usr(e: &Entity) -> String {
    e.get_usr().map(|u| u.0).unwrap_or_default()
}

fn fn_info(o: &Out, e: &Entity) -> Value {
    let (f, line, col, _) = loc_of(e).unwrap();
    let range = e.get_range();
    let (sl, el) = range
        .map(|r| {
            (
                r.get_start().get_file_location().line,
                r.get_end().get_file_location().line,
            )
        })
        .unwrap_or((line, line));
    let params: Vec<String> = e
        .get_type()
        .and_then(|t| t.get_argument_types())
        .unwrap_or_default()
        .iter()
        .map(|t| t.get_display_name())
        .collect();
    let sp = spell_of(e);
    json!({
        "usr": usr(e), "kind": format!("{:?}", e.get_kind()), "qual": qual(e), "display": e.get_display_name(),
        "params": params, "const": e.is_const_method(), "file": rel(&o.root, &f), "line": line, "col": col,
        "start": sl, "end": el, "linkage": format!("{:?}", e.get_linkage()), "virtual": e.is_virtual_method(), "pure": e.is_pure_virtual_method(),
        "defaulted": e.is_defaulted(), "static": e.get_storage_class().map(|s| format!("{:?}", s)),
        "spellLine": sp.as_ref().map(|s| s.1), "spellFile": sp.as_ref().and_then(|s| rel(&o.root, &s.0)),
        "overrides": e.get_overridden_methods().unwrap_or_default().iter().map(|m| usr(&base_template(*m))).collect::<Vec<_>>(),
    })
}

fn in_macro(o: &Out, f: &Path, off: u32) -> bool {
    o.macros
        .iter()
        .any(|(mf, s, e)| mf == f && *s <= off && off < *e)
}

fn walk(o: &mut Out, e: Entity, ctx: Option<String>, ctx_name: &str) {
    for c in e.get_children() {
        let k = c.get_kind();
        let mut next_ctx = ctx.clone();
        let mut next_name = ctx_name.to_string();
        if is_fn(k) || k == EntityKind::Method {
            if matches!(
                k,
                EntityKind::Method | EntityKind::Destructor | EntityKind::Constructor
            ) {
                let u = usr(&c);
                let ov: Vec<String> = c
                    .get_overridden_methods()
                    .unwrap_or_default()
                    .iter()
                    .map(|m| usr(&base_template(*m)))
                    .collect();
                if let Some((f, _, _, _)) = loc_of(&c) {
                    if rel(&o.root, &f).is_some() {
                        o.decls_over.entry(u.clone()).or_default().extend(ov);
                        if !o.method_names.contains_key(&u) {
                            let info = fn_info(o, &c);
                            o.method_names.insert(u, info);
                        }
                    }
                }
            }
            if c.is_definition() {
                if let Some((f, _, _, _)) = loc_of(&c) {
                    if rel(&o.root, &f).is_some() {
                        let u = usr(&c);
                        if !o.defs.contains_key(&u) {
                            let info = fn_info(o, &c);
                            o.defs.insert(u.clone(), info);
                        }
                        next_ctx = Some(u);
                        next_name = qual(&c);
                    } else {
                        next_ctx = None;
                    }
                }
            }
        } else if (k == EntityKind::CallExpr) && ctx.is_some() {
            if let Some((f, line, col, off)) = loc_of(&c) {
                if let Some(rf) = rel(&o.root, &f) {
                    let callee = c.get_reference().map(base_template);
                    let (cu, cq, ck) = match &callee {
                        Some(x) => (usr(x), qual(x), format!("{:?}", x.get_kind())),
                        None => (String::new(), String::new(), String::new()),
                    };
                    let key = format!("{}|{}|{}:{}:{}", ctx.as_ref().unwrap(), cu, rf, line, col);
                    if o.seen_calls.insert(key) {
                        let sp = spell_of(&c);
                        let mac = in_macro(o, &f, off);
                        let _ = &sp;
                        let from_body = o.macros.iter().any(|(mf, s, _)| *mf == f && *s == off);
                        let def = callee.and_then(|x| x.get_definition()).map(base_template);
                        let def_loc =
                            def.as_ref()
                                .and_then(|d| loc_of(d))
                                .and_then(|(df, dl, _, _)| {
                                    rel(&o.root, &df).map(|r| format!("{}:{}", r, dl))
                                });
                        o.calls.push(json!({"caller": ctx, "callerName": ctx_name, "callee": cu, "calleeName": cq, "calleeKind": ck,
                            "calleeDef": def_loc, "dynamic": c.is_dynamic_call(), "file": rf, "line": line, "col": col,
                            "macro": mac, "macroBody": from_body, "name": c.get_name()}));
                    }
                }
            }
        } else if k == EntityKind::DeclRefExpr {
            if let Some(r) = c.get_reference() {
                if is_fn(r.get_kind()) {
                    if let Some((f, line, col, _)) = loc_of(&c) {
                        if let Some(rf) = rel(&o.root, &f) {
                            let r = base_template(r);
                            let key = format!("{:?}|{}|{}:{}:{}", ctx, usr(&r), rf, line, col);
                            if o.seen_refs.insert(key) {
                                o.refs.push(json!({"ctx": ctx, "ctxName": ctx_name, "fn": usr(&r), "fnName": qual(&r), "file": rf, "line": line, "col": col}));
                            }
                        }
                    }
                }
            }
        }
        walk(o, c, next_ctx, &next_name);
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
        defs: BTreeMap::new(),
        decls_over: BTreeMap::new(),
        method_names: BTreeMap::new(),
        calls: vec![],
        seen_calls: HashSet::new(),
        refs: vec![],
        seen_refs: HashSet::new(),
        macros: vec![],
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
        if skip
            .iter()
            .any(|s| !s.is_empty() && rf.starts_with(s.as_str()))
        {
            continue;
        }
        let args: Vec<String> = match cmd.get("arguments") {
            Some(Value::Array(v)) => v.iter().map(|x| x.as_str().unwrap().to_string()).collect(),
            _ => shell_split(cmd["command"].as_str().unwrap()),
        };
        let mut pass = vec![];
        let mut i = 1;
        while i < args.len() {
            let x = &args[i];
            if x == "-o" {
                i += 2;
                continue;
            }
            if x == "-c" {
                i += 1;
                continue;
            }
            let p = dir.join(x);
            if p.canonicalize().map(|p| p == file).unwrap_or(false) {
                i += 1;
                continue;
            }
            pass.push(x.clone());
            i += 1;
        }
        std::env::set_current_dir(&dir).unwrap();
        let tu = index
            .parser(&file)
            .arguments(&pass)
            .detailed_preprocessing_record(true)
            .parse();
        let tu = match tu {
            Ok(t) => t,
            Err(e) => {
                eprintln!("parse fail {}: {:?}", rf, e);
                continue;
            }
        };
        let errs: Vec<String> = tu
            .get_diagnostics()
            .iter()
            .filter(|d| d.get_severity() >= clang::diagnostic::Severity::Error)
            .map(|d| d.get_text())
            .take(5)
            .collect();
        // macro expansion ranges in repo files
        o.macros.clear();
        tu.get_entity().visit_children(|c, _| {
            if c.get_kind() == EntityKind::MacroExpansion {
                if let Some(r) = c.get_range() {
                    let s = r.get_start().get_file_location();
                    let e = r.get_end().get_file_location();
                    if let Some(f) = s.file {
                        o.macros.push((
                            f.get_path().canonicalize().unwrap_or(f.get_path()),
                            s.offset,
                            e.offset + 1,
                        ));
                    }
                }
            }
            EntityVisitResult::Continue
        });
        walk(&mut o, tu.get_entity(), None, "");
        eprintln!("{} errors={}", rf, errs.len());
        tus.push(json!({"file": rf, "errors": errs}));
    }
    let res = json!({"tus": tus, "defs": o.defs.values().collect::<Vec<_>>(), "methods": o.method_names.values().collect::<Vec<_>>(),
        "overrides": o.decls_over.iter().map(|(k, v)| (k.clone(), v.iter().cloned().collect::<Vec<_>>())).collect::<HashMap<_, _>>(),
        "calls": o.calls, "refs": o.refs});
    std::fs::write(out_path, serde_json::to_string_pretty(&res).unwrap()).unwrap();
}
