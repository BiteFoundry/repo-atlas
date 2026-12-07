//! C2-2: tests, the public API (FFI group) and signal handlers (docs/result-cpp2/C2-2.md).
//!
//! - tests: gtest (`TEST`, `TEST_F`, `TEST_P` with `INSTANTIATE_TEST_SUITE_P`, `TYPED_TEST`,
//!   `TYPED_TEST_P` with `INSTANTIATE_TYPED_TEST_SUITE_P`), Catch2 (`TEST_CASE`,
//!   `TEST_CASE_METHOD`), doctest (`TEST_CASE`), atlas.toml's `[cpp] test_macros`, and ctest's
//!   `add_test`. Found by what the macros expand to (the registration call and the function it
//!   registers), not by their names. Like Rust's `#[test]` functions, test bodies and the code
//!   only tests use leave the graph; a test's `entry` is the graph functions it reaches first
//! - API: a repository function with external linkage declared with C linkage in a public header,
//!   declared with `visibility("default")` or `dllexport`, or a public member of a class marked
//!   so (an attribute or an export macro) in a public header. One FFI command each
//! - signal handlers: a function given to `signal()` or put in a `struct sigaction` given to
//!   `sigaction()`. One `SIGNAL` command each, in the group "내부 트리거" (like Rust's TIMER: code
//!   that starts without a caller in the repository)
//!
//! `scan_children` runs in the parsing process on each translation unit; [`Found`] works on the
//! merged functions in [`crate::assemble`].
use crate::parse::{FnKind, Scope, is_class, is_function, origin};
use crate::{Merged, Targets};
use atlas_model::schema::{Command, Test};
use clang::{Accessibility, Entity, EntityKind, EntityVisitResult, Visibility};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------------------------
// what one translation unit shows

/// A call to a test framework's registration function, written in a repository file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reg {
    /// the called function's name (a constructor's is its class's)
    pub name: String,
    /// the class it is a member of, without template arguments
    pub class: String,
    /// USRs of the declarations of that class's type template arguments
    pub targs: Vec<String>,
    /// the string literals of each argument (`__FILE__` left out)
    pub args: Vec<Vec<String>>,
    /// functions the arguments name
    pub refs: Vec<String>,
    /// the class of the variable or function the call is in
    pub holder: Option<String>,
    pub file: String,
    pub line: u32,
}

/// A namespace-scope variable written by a macro whose initializer names a function: a test
/// registered by a test macro of the repository's own (`[cpp] test_macros`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacroVar {
    pub macro_name: String,
    pub refs: Vec<String>,
    pub strings: Vec<String>,
    pub file: String,
    pub line: u32,
}

/// A class defined in a repository file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Class {
    pub usr: String,
    pub file: String,
    pub line: u32,
    /// marked `visibility("default")` or `dllexport`, or an export macro between `class` and the
    /// name (`class LEVELDB_EXPORT DB`, empty in a static build)
    pub exported: bool,
    pub bases: Vec<String>,
    /// public member functions declared in it: (USR, line of the declaration)
    pub public: Vec<(String, u32)>,
}

/// A function declaration (or definition) with C language linkage or an explicit visibility.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decl {
    pub usr: String,
    pub file: String,
    pub line: u32,
    /// C language linkage: in `extern "C"`, or in a C unit
    pub c: bool,
    /// `default`, `hidden`, `protected` or `dllexport` when written on it
    pub vis: Option<String>,
}

/// A call to the C library's `signal()` (or `bsd_signal`, `sigset`) or `sigaction()`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SigCall {
    pub func: String,
    /// USR of the function it is in
    pub caller: String,
    pub file: String,
    pub line: u32,
    /// the first argument as written
    pub signal: String,
    /// `signal()`: the handler function's USR
    pub handler: Option<String>,
    /// `sigaction()`: the USR of the variable whose address is the second argument
    pub act: Option<String>,
}

/// `v.sa_handler = f` or `v.sa_sigaction = f`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SigAssign {
    pub caller: String,
    pub var: String,
    pub handler: String,
    pub file: String,
    pub line: u32,
}

/// What [`scan`] finds in one translation unit.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Facts {
    pub regs: Vec<Reg>,
    pub macro_vars: Vec<MacroVar>,
    pub classes: Vec<Class>,
    pub decls: Vec<Decl>,
    pub signals: Vec<SigCall>,
    pub assigns: Vec<SigAssign>,
}

/// Registration functions of gtest, Catch2 and doctest, as their macros call them.
const REGISTRATIONS: [&str; 7] = [
    "MakeAndRegisterTestInfo",
    "AddTestPattern",
    "AddTestSuiteInstantiation",
    "Register",
    "AddTestName",
    "AutoReg",
    "regTest",
];
const SIGNAL_FUNCS: [&str; 4] = ["signal", "bsd_signal", "sigset", "sigaction"];

struct Scanner<'a> {
    scope: &'a Scope,
    c_unit: bool,
    files: HashMap<PathBuf, Option<String>>,
    texts: HashMap<PathBuf, Option<String>>,
    out: Facts,
}

pub(crate) fn scan_children(children: &[Entity], scope: &Scope, c_unit: bool) -> Facts {
    let mut s = Scanner {
        scope,
        c_unit,
        files: HashMap::new(),
        texts: HashMap::new(),
        out: Facts::default(),
    };
    s.decls(children);
    s.out
}

fn usr(e: &Entity) -> Option<String> {
    e.get_usr().map(|u| u.0)
}

fn plain(n: &str) -> &str {
    n.split('<').next().unwrap_or(n)
}

impl Scanner<'_> {
    /// The repository file (relative) an entity is written in, by its expansion location.
    fn file_of(&mut self, e: &Entity) -> Option<(String, u32)> {
        let x = e.get_location()?.get_expansion_location();
        let path = x.file?.get_path();
        let rel = match self.files.get(&path) {
            Some(r) => r.clone(),
            None => {
                let canon = crate::paths::canonical(&path);
                let r = self.scope.relative(&canon);
                self.files.insert(path, r.clone());
                r
            }
        };
        rel.map(|r| (r, x.line))
    }

    /// The macro a named declaration is written by: the identifier at its expansion location
    /// when that is not its own name (libclang gives a macro-made name no spelling location of
    /// its own).
    fn macro_of(&mut self, e: &Entity) -> Option<String> {
        let x = e.get_location()?.get_expansion_location();
        let path = x.file?.get_path();
        let text = self
            .texts
            .entry(path.clone())
            .or_insert_with(|| std::fs::read_to_string(&path).ok())
            .as_deref()?;
        let line = text.lines().nth(x.line.checked_sub(1)? as usize)?;
        let rest = line.get(x.column.checked_sub(1)? as usize..)?;
        let word: String = rest
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        (!word.is_empty() && Some(&word) != e.get_name().as_ref()).then_some(word)
    }

    fn c_linkage(&self, e: &Entity) -> bool {
        if self.c_unit {
            return true;
        }
        let mut p = e.get_lexical_parent();
        while let Some(x) = p {
            match x.get_kind() {
                EntityKind::LinkageSpec => return true,
                EntityKind::TranslationUnit => break,
                _ => p = x.get_lexical_parent(),
            }
        }
        false
    }

    fn decls(&mut self, children: &[Entity]) {
        for &e in children {
            let k = e.get_kind();
            match e.get_location() {
                Some(l) if l.is_in_system_header() && self.file_of(&e).is_none() => continue,
                None => continue,
                _ => {}
            }
            if is_function(k) {
                self.function(e);
            } else if k == EntityKind::VarDecl {
                self.variable(e);
            } else if is_class(k) {
                if self.file_of(&e).is_some() {
                    self.class(e);
                    self.decls(&e.get_children());
                }
            } else if matches!(
                k,
                EntityKind::Namespace | EntityKind::LinkageSpec | EntityKind::UnexposedDecl
            ) {
                self.decls(&e.get_children());
            }
        }
    }

    fn function(&mut self, e: Entity) {
        let Some((file, line)) = self.file_of(&e) else {
            return;
        };
        let Some(u) = usr(&e) else { return };
        let mut vis = None;
        for a in e.get_children() {
            match a.get_kind() {
                EntityKind::VisibilityAttr => {
                    vis = Some(
                        match e.get_visibility() {
                            Some(Visibility::Hidden) => "hidden",
                            Some(Visibility::Protected) => "protected",
                            _ => "default",
                        }
                        .to_string(),
                    );
                }
                EntityKind::DllExport => vis = Some("dllexport".into()),
                _ => {}
            }
        }
        let member = e
            .get_semantic_parent()
            .is_some_and(|p| is_class(p.get_kind()));
        let c = self.c_linkage(&e) && !member;
        if c || vis.is_some() {
            self.out.decls.push(Decl {
                usr: u.clone(),
                file: file.clone(),
                line,
                c,
                vis,
            });
        }
        if e.is_definition() {
            let holder = e
                .get_semantic_parent()
                .filter(|p| is_class(p.get_kind()))
                .and_then(|p| usr(&p));
            self.body(e, &u, holder);
        }
    }

    /// Registration calls, signal registrations and `sa_handler` assignments in a body.
    fn body(&mut self, e: Entity, caller: &str, holder: Option<String>) {
        let mut calls = Vec::new();
        let mut assigns = Vec::new();
        e.visit_children(|c, _| {
            match c.get_kind() {
                EntityKind::CallExpr => calls.push(c),
                EntityKind::BinaryOperator => assigns.push(c),
                _ => {}
            }
            EntityVisitResult::Recurse
        });
        for c in calls {
            let Some(r) = c.get_reference() else { continue };
            let name = r.get_name().unwrap_or_default();
            if SIGNAL_FUNCS.contains(&name.as_str()) {
                self.signal_call(c, r, &name, caller);
            } else if REGISTRATIONS.contains(&name.as_str()) {
                self.registration(c, r, holder.clone());
            }
        }
        for a in assigns {
            self.assignment(a, caller);
        }
    }

    fn signal_call(&mut self, c: Entity, callee: Entity, name: &str, caller: &str) {
        // the C library's, not a repository function of the same name
        if self.file_of(&callee).is_some() {
            return;
        }
        let Some((file, line)) = self.file_of(&c) else {
            return;
        };
        let args = c.get_arguments().unwrap_or_default();
        if args.len() < 2 {
            return;
        }
        let mut signal = tokens(&args[0]).join("");
        if signal.is_empty() {
            // inside a macro the arguments have no tokens of their own; the call's first argument
            let t = tokens(&c);
            let open = t.iter().position(|x| x == "(").map_or(0, |i| i + 1);
            signal = t[open.min(t.len())..]
                .iter()
                .take_while(|x| *x != ",")
                .cloned()
                .collect();
        }
        let (mut handler, mut act) = (None, None);
        if name == "sigaction" {
            act = referenced_var(&args[1]);
        } else {
            handler = function_refs(&args[1]).into_iter().next();
        }
        self.out.signals.push(SigCall {
            func: name.to_string(),
            caller: caller.to_string(),
            file,
            line,
            signal,
            handler,
            act,
        });
    }

    fn assignment(&mut self, a: Entity, caller: &str) {
        let kids = a.get_children();
        let (Some(lhs), Some(rhs)) = (kids.first(), kids.get(1)) else {
            return;
        };
        if lhs.get_kind() != EntityKind::MemberRefExpr {
            return;
        }
        let field = lhs.get_name().unwrap_or_default();
        if field != "sa_handler" && field != "sa_sigaction" {
            return;
        }
        let toks = tokens(&a);
        if toks.get(tokens(lhs).len()).map(String::as_str) != Some("=") {
            return;
        }
        let (Some(var), Some(handler)) =
            (referenced_var(lhs), function_refs(rhs).into_iter().next())
        else {
            return;
        };
        let Some((file, line)) = self.file_of(&a) else {
            return;
        };
        self.out.assigns.push(SigAssign {
            caller: caller.to_string(),
            var,
            handler,
            file,
            line,
        });
    }

    fn registration(&mut self, c: Entity, callee: Entity, holder: Option<String>) {
        let Some((file, line)) = self.file_of(&c) else {
            return;
        };
        let parent = callee.get_semantic_parent();
        let class = parent
            .and_then(|p| p.get_name())
            .map(|n| plain(&n).to_string())
            .unwrap_or_default();
        let targs = parent
            .and_then(|p| p.get_type())
            .and_then(|t| t.get_template_argument_types())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|t| t.and_then(|t| t.get_declaration()).and_then(|d| usr(&d)))
            .collect();
        let me = file.rsplit('/').next().unwrap_or(&file).to_string();
        let args = c
            .get_arguments()
            .unwrap_or_default()
            .iter()
            .map(|a| strings(a, &me))
            .collect();
        let name = callee.get_name().unwrap_or_default();
        self.out.regs.push(Reg {
            name: plain(&name).to_string(),
            class,
            targs,
            args,
            refs: function_refs(&c),
            holder,
            file,
            line,
        });
    }

    fn variable(&mut self, e: Entity) {
        let Some((file, line)) = self.file_of(&e) else {
            return;
        };
        let holder = e
            .get_semantic_parent()
            .filter(|p| is_class(p.get_kind()))
            .and_then(|p| usr(&p));
        let mut calls = Vec::new();
        e.visit_children(|c, _| {
            if c.get_kind() == EntityKind::CallExpr {
                calls.push(c);
            }
            EntityVisitResult::Recurse
        });
        for c in calls {
            let Some(r) = c.get_reference() else { continue };
            let name = r.get_name().unwrap_or_default();
            if REGISTRATIONS.contains(&plain(&name)) {
                self.registration(c, r, holder.clone());
            }
        }
        if let Some(m) = self.macro_of(&e) {
            let refs = function_refs(&e);
            if !refs.is_empty() {
                let me = file.rsplit('/').next().unwrap_or(&file).to_string();
                self.out.macro_vars.push(MacroVar {
                    macro_name: m,
                    refs,
                    strings: strings(&e, &me),
                    file,
                    line,
                });
            }
        }
    }

    fn class(&mut self, e: Entity) {
        if !e.is_definition() {
            return;
        }
        let (Some((file, line)), Some(u)) = (self.file_of(&e), usr(&e)) else {
            return;
        };
        let mut exported = false;
        let mut bases = Vec::new();
        let mut public = Vec::new();
        for c in e.get_children() {
            match c.get_kind() {
                EntityKind::VisibilityAttr => {
                    exported |= e.get_visibility() == Some(Visibility::Default);
                }
                EntityKind::DllExport => exported = true,
                EntityKind::BaseSpecifier => {
                    if let Some(b) = c.get_definition().or_else(|| c.get_reference()) {
                        let b = origin(b);
                        if let Some(bu) = usr(&b) {
                            bases.push(bu);
                        }
                    }
                }
                k if is_function(k) => {
                    if c.get_accessibility() == Some(Accessibility::Public)
                        && let (Some(mu), Some(l)) = (usr(&c), c.get_location())
                    {
                        public.push((mu, l.get_expansion_location().line));
                    }
                }
                _ => {}
            }
        }
        // `class NAME_EXPORT Name`: an export macro (empty in a static build) right before the
        // unqualified name; `class ALIGN_AS(64) Name` and `struct Outer::Inner` are not exports
        let name = e.get_name().unwrap_or_default();
        let t = tokens(&e);
        let head = t.iter().position(|x| x == "{").unwrap_or(t.len());
        exported |= t[..head].windows(3).any(|w| {
            matches!(w[0].as_str(), "class" | "struct" | "union")
                && export_macro(&w[1])
                && w[2] == name
        });
        self.out.classes.push(Class {
            usr: u,
            file,
            line,
            exported,
            bases,
            public,
        });
    }
}

/// A macro named as an export marker: `TK_API`, `LEVELDB_EXPORT`, `GTEST_API_`, `EXPORT_API`.
fn export_macro(s: &str) -> bool {
    s.bytes()
        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        && s.split('_')
            .any(|w| matches!(w, "EXPORT" | "EXPORTS" | "API" | "DLL" | "EXTERN"))
}

fn tokens(e: &Entity) -> Vec<String> {
    e.get_range()
        .map(|r| r.tokenize().iter().map(|t| t.get_spelling()).collect())
        .unwrap_or_default()
}

/// The USRs of the functions named under `e`, in order (templates mapped to their template).
fn function_refs(e: &Entity) -> Vec<String> {
    let mut out = Vec::new();
    let mut take = |c: Entity| {
        if matches!(
            c.get_kind(),
            EntityKind::DeclRefExpr | EntityKind::MemberRefExpr
        ) && let Some(r) = c.get_reference()
            && is_function(r.get_kind())
            && let Some(u) = usr(&origin(r))
            && !out.contains(&u)
        {
            out.push(u);
        }
    };
    take(*e);
    e.visit_children(|c, _| {
        take(c);
        EntityVisitResult::Recurse
    });
    out
}

/// The variable (or member) an expression like `&act`, `act.sa_handler` or `this->act_` is about.
fn referenced_var(e: &Entity) -> Option<String> {
    let mut found = None;
    let skip = ["sa_handler", "sa_sigaction", "__sigaction_handler"];
    let mut look = |c: Entity| {
        if found.is_none()
            && matches!(
                c.get_kind(),
                EntityKind::DeclRefExpr | EntityKind::MemberRefExpr
            )
            && let Some(r) = c.get_reference()
            && matches!(
                r.get_kind(),
                EntityKind::VarDecl | EntityKind::ParmDecl | EntityKind::FieldDecl
            )
            && !skip.contains(&r.get_name().unwrap_or_default().as_str())
        {
            found = usr(&r);
        }
    };
    look(*e);
    e.visit_children(|c, _| {
        look(c);
        EntityVisitResult::Recurse
    });
    found
}

/// The string literals under `e`, in order, without the ones naming the file (`__FILE__`).
fn strings(e: &Entity, file_name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut take = |c: Entity| {
        if c.get_kind() == EntityKind::StringLiteral {
            let s = match c.evaluate() {
                Some(clang::EvaluationResult::String(s)) => s.to_string_lossy().into_owned(),
                _ => {
                    let d = c.get_display_name().unwrap_or_default();
                    d.trim_matches('"').to_string()
                }
            };
            if !s
                .rsplit_once(['/', '\\'])
                .is_some_and(|(_, leaf)| leaf == file_name)
            {
                out.push(s);
            }
        }
    };
    take(*e);
    e.visit_children(|c, _| {
        take(c);
        EntityVisitResult::Recurse
    });
    out
}

// ---------------------------------------------------------------------------------------------
// what CMake says: installed targets and headers, ctest's tests

#[derive(Debug, Clone, Default)]
pub struct ProjectTarget {
    pub name: String,
    pub executable: bool,
    pub installed: bool,
    /// the files the build makes, absolute
    pub artifacts: Vec<PathBuf>,
}

#[derive(Debug, Clone, Default)]
pub struct CTest {
    pub name: String,
    /// the program, absolute
    pub program: PathBuf,
}

/// The parts of the CMake File API reply and of `CTestTestfile.cmake` C2-2 reads.
#[derive(Debug, Clone, Default)]
pub struct Project {
    /// a File API reply was read
    pub file_api: bool,
    pub targets: Vec<ProjectTarget>,
    /// `install(FILES)` and `install(DIRECTORY)`: files and folders relative to the repository
    pub installed_files: BTreeSet<String>,
    pub installed_dirs: Vec<String>,
    /// the project has install rules of any kind
    pub installs: bool,
    pub ctests: Vec<CTest>,
}

impl Project {
    /// Reads `build`'s File API reply and its ctest tests. Anything missing
    /// leaves its part empty.
    pub fn read(build: Option<&Path>, scope: &Scope) -> Self {
        let mut p = Self::default();
        let Some(build) = build else { return p };
        p.read_file_api(build, scope);
        p.read_ctest(build, 0);
        p
    }

    fn read_file_api(&mut self, build: &Path, scope: &Scope) -> Option<()> {
        let reply = build.join(".cmake/api/v1/reply");
        let mut index: Vec<PathBuf> = std::fs::read_dir(&reply)
            .ok()?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("index-") && n.ends_with(".json"))
            })
            .collect();
        index.sort();
        let read = |p: &Path| -> Option<serde_json::Value> {
            serde_json::from_str(&std::fs::read_to_string(p).ok()?).ok()
        };
        let ix = read(&index.pop()?)?;
        let cm = read(&reply.join(ix["reply"]["codemodel-v2"]["jsonFile"].as_str()?))?;
        let source = PathBuf::from(cm["paths"]["source"].as_str().unwrap_or("."));
        let build_root = PathBuf::from(cm["paths"]["build"].as_str().unwrap_or("."));
        let config = cm["configurations"].as_array()?.first()?;
        self.file_api = true;
        for t in config["targets"].as_array().into_iter().flatten() {
            let Some(t) = t["jsonFile"].as_str().and_then(|f| read(&reply.join(f))) else {
                continue;
            };
            let artifacts = t["artifacts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|a| a["path"].as_str())
                .map(|a| {
                    let a = Path::new(a);
                    let a = if a.is_absolute() {
                        a.to_path_buf()
                    } else {
                        build_root.join(a)
                    };
                    std::fs::canonicalize(&a).unwrap_or(a)
                })
                .collect();
            let installed = t.get("install").is_some();
            self.installs |= installed;
            self.targets.push(ProjectTarget {
                name: t["name"].as_str().unwrap_or("").to_string(),
                executable: t["type"].as_str() == Some("EXECUTABLE"),
                installed,
                artifacts,
            });
        }
        let rel = |p: &str, kind: &str| {
            let p = Path::new(p);
            let p = if p.is_absolute() {
                p.to_path_buf()
            } else {
                source.join(p)
            };
            scope
                .relative(&std::fs::canonicalize(&p).unwrap_or_else(|_| p.clone()))
                .or_else(|| {
                    let sub = crate::paths::relative_to(&build_root, &p)?;
                    let source = scope.root.join(sub);
                    match kind {
                        "file" if source.is_file() => (),
                        "directory" if source.is_dir() => (),
                        _ => return None,
                    }
                    scope.relative(&std::fs::canonicalize(source).ok()?)
                })
        };
        for d in config["directories"].as_array().into_iter().flatten() {
            let Some(d) = d["jsonFile"].as_str().and_then(|f| read(&reply.join(f))) else {
                continue;
            };
            for i in d["installers"].as_array().into_iter().flatten() {
                self.installs = true;
                let kind = i["type"].as_str().unwrap_or("");
                for path in i["paths"].as_array().into_iter().flatten() {
                    let from = path
                        .as_str()
                        .or_else(|| path["from"].as_str())
                        .unwrap_or("");
                    let Some(r) = rel(from, kind) else { continue };
                    match kind {
                        "file" => {
                            self.installed_files.insert(r);
                        }
                        "directory" => self.installed_dirs.push(format!("{r}/")),
                        _ => {}
                    }
                }
            }
        }
        Some(())
    }

    /// The `add_test` lines of `CTestTestfile.cmake` and of the folders it names (`subdirs`).
    /// Read from the file rather than from `ctest --show-only`, which leaves out the command of a
    /// program not built yet.
    fn read_ctest(&mut self, dir: &Path, depth: usize) {
        let Ok(text) = std::fs::read_to_string(dir.join("CTestTestfile.cmake")) else {
            return;
        };
        for line in text.lines() {
            let line = line.trim();
            if let Some(rest) = line.strip_prefix("add_test(") {
                let words = cmake_words(rest);
                if let (Some(name), Some(program)) = (words.first(), words.get(1)) {
                    let mut program = PathBuf::from(program);
                    // `add_test(name prog)` (the old form) names a file in this folder (C3-5)
                    if program.is_relative() && program.components().count() == 1 {
                        program = dir.join(program);
                    }
                    self.ctests.push(CTest {
                        name: name.clone(),
                        program: std::fs::canonicalize(&program).unwrap_or(program),
                    });
                }
            } else if let Some(rest) = line.strip_prefix("subdirs(")
                && depth < 32
            {
                for sub in cmake_words(rest) {
                    self.read_ctest(&dir.join(sub), depth + 1);
                }
            }
        }
    }

    /// What [`Project::public`] takes, as files and folders ending in `/` (C3-5, for
    /// [`Scope::public`]).
    pub fn public_paths(&self) -> Vec<String> {
        if self.file_api && self.installs {
            let mut out: Vec<String> = self.installed_files.iter().cloned().collect();
            out.extend(self.installed_dirs.iter().cloned());
            out
        } else {
            vec!["include/".into()]
        }
    }

    /// A header the project installs, or one under `include/` when it has no install rules.
    fn public(&self, file: &str) -> bool {
        if self.file_api && self.installs {
            self.installed_files.contains(file)
                || self
                    .installed_dirs
                    .iter()
                    .any(|d| file.starts_with(d.as_str()))
        } else {
            file.starts_with("include/")
        }
    }
}

/// The arguments of a CMake command line up to its `)`: `[=[x]=]`, `"x"` and bare words.
fn cmake_words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b')' => break,
            c if c.is_ascii_whitespace() => i += 1,
            b'"' => {
                let mut w = Vec::new();
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    if b[i] == b'\\' && i + 1 < b.len() {
                        i += 1;
                    }
                    w.push(b[i]);
                    i += 1;
                }
                i += 1;
                out.push(String::from_utf8_lossy(&w).into_owned());
            }
            b'[' if s[i..].starts_with("[=[") || s[i..].starts_with("[[") => {
                let eq = s[i + 1..].bytes().take_while(|&c| c == b'=').count();
                let open = 2 + eq;
                let close = format!("]{}]", "=".repeat(eq));
                let body = &s[i + open..];
                let end = body.find(&close).unwrap_or(body.len());
                out.push(body[..end].to_string());
                i += open + end + close.len();
            }
            _ => {
                let start = i;
                while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b')' {
                    i += 1;
                }
                out.push(s[start..i].to_string());
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// the rules, on the merged functions

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Graph,
    /// a test body
    Test,
    /// code only tests use
    TestOnly,
}

/// Numbers for the build report.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    /// tests per framework
    pub tests: BTreeMap<String, usize>,
    pub tests_without_entry: usize,
    /// test bodies and code only tests use, left out of the graph
    pub test_functions: usize,
    pub test_only_functions: usize,
    /// targets taken as test programs
    pub test_targets: Vec<String>,
    pub api: usize,
    pub signal_handlers: usize,
    /// test registrations whose function was not found
    pub unmatched: Vec<String>,
}

struct Api {
    def: usize,
    verb: &'static str,
    label: String,
    reg: String,
}

struct Case {
    name: String,
    framework: String,
    /// where the walk for `entry` starts: the body, the fixture's set-up and tear-down
    starts: Vec<usize>,
    /// a ctest of a program that is not a test: its `main` is the entry itself
    direct: Option<usize>,
}

pub(crate) struct Input<'a> {
    pub config: &'a atlas_extract::config::Config,
    pub project: &'a crate::tests_api::Project,
    pub targets: &'a Targets,
    pub unit_owners: &'a [Vec<usize>],
    pub tus: &'a [crate::parse::Tu],
    pub merged: &'a [Merged],
    pub target_of: &'a [usize],
}

/// Roles of the merged functions, the tests, and what the commands need.
pub(crate) struct Found {
    pub roles: Vec<Role>,
    test_units: Vec<bool>,
    cases: Vec<Case>,
    crate_of_case: Vec<usize>,
    api: Vec<Api>,
    /// handler → (signals, first registration)
    signals: Vec<(usize, Vec<String>, String)>,
    pub report: Report,
}

/// The facts of every unit, each once, sorted the way [`Found::new`] reads them.
struct Gathered<'a> {
    regs: Vec<&'a Reg>,
    macro_vars: Vec<&'a MacroVar>,
    classes: HashMap<&'a str, Class>,
    decls: Vec<&'a Decl>,
    sigs: Vec<&'a SigCall>,
    assigns: Vec<&'a SigAssign>,
}

impl<'a> Gathered<'a> {
    /// Gathers the facts of every unit, leaving out the ones an earlier unit showed; a class's
    /// public members are those of all its units.
    fn gather(tus: &'a [crate::parse::Tu]) -> Self {
        let mut regs: Vec<&Reg> = Vec::new();
        let mut macro_vars: Vec<&MacroVar> = Vec::new();
        let mut classes: HashMap<&str, Class> = HashMap::new();
        let mut decls: Vec<&Decl> = Vec::new();
        let mut sigs: Vec<&SigCall> = Vec::new();
        let mut assigns: Vec<&SigAssign> = Vec::new();
        let mut seen = HashSet::new();
        let mut seen_decls = HashSet::new();
        for tu in tus {
            let f = &tu.tests_api;
            for r in &f.regs {
                if seen.insert(("r", r.file.as_str(), r.line, r.name.as_str())) {
                    regs.push(r);
                }
            }
            for v in &f.macro_vars {
                if seen.insert(("v", v.file.as_str(), v.line, v.macro_name.as_str())) {
                    macro_vars.push(v);
                }
            }
            for c in &f.classes {
                let e = classes.entry(c.usr.as_str()).or_insert_with(|| c.clone());
                e.exported |= c.exported;
                // 17-2: the same class from another unit mostly has the same members
                if e.public == c.public {
                    continue;
                }
                for p in &c.public {
                    if !e.public.contains(p) {
                        e.public.push(p.clone());
                    }
                }
            }
            for d in &f.decls {
                if seen_decls.insert((
                    d.file.as_str(),
                    d.line,
                    d.usr.as_str(),
                    d.c,
                    d.vis.as_deref(),
                )) {
                    decls.push(d);
                }
            }
            for s in &f.signals {
                if seen.insert(("s", s.file.as_str(), s.line, s.func.as_str())) {
                    sigs.push(s);
                }
            }
            for a in &f.assigns {
                if seen.insert(("a", a.file.as_str(), a.line, a.var.as_str())) {
                    assigns.push(a);
                }
            }
        }
        // the patterns of parameterized tests first: an instantiation may come before them
        let rank =
            |r: &Reg| usize::from(!matches!(r.name.as_str(), "AddTestPattern" | "AddTestName"));
        regs.sort_by(|a, b| (rank(a), &a.file, a.line).cmp(&(rank(b), &b.file, b.line)));
        sigs.sort_by(|a, b| (&a.file, a.line).cmp(&(&b.file, b.line)));
        Self {
            regs,
            macro_vars,
            classes,
            decls,
            sigs,
            assigns,
        }
    }
}

/// Finds merged functions by USR, by the class they are members of, and test bodies.
struct Lookup<'a> {
    m: &'a [Merged],
    by_usr: HashMap<&'a str, Vec<usize>>,
    classes: &'a HashMap<&'a str, Class>,
}

impl<'a> Lookup<'a> {
    fn new(m: &'a [Merged], classes: &'a HashMap<&'a str, Class>) -> Self {
        let mut by_usr: HashMap<&str, Vec<usize>> = HashMap::new();
        for (k, x) in m.iter().enumerate() {
            by_usr.entry(x.def.usr.as_str()).or_default().push(k);
        }
        Self { m, by_usr, classes }
    }

    /// The definition of USR `u`: the one in `file` if there is one, else the first.
    fn def_of(&self, u: &str, file: &str) -> Option<usize> {
        let list = self.by_usr.get(u)?;
        list.iter()
            .find(|&&k| self.m[k].def.file == file)
            .or(list.first())
            .copied()
    }

    /// The USR of the class function `k` is a member of.
    fn class_of(&self, k: usize) -> Option<&'a str> {
        let u = self.m[k].def.usr.as_str();
        u.rfind("@F@").or_else(|| u.rfind("@FT@")).map(|p| &u[..p])
    }

    /// The `TestBody` member of `class`.
    fn test_body_of(&self, class: &str) -> Option<usize> {
        self.m.iter().position(|x| {
            x.def.name == "TestBody"
                && x.def.usr.starts_with(class)
                && x.def.usr[class.len()..].starts_with("@F@TestBody")
        })
    }

    /// The `TestBody` in `file` whose scope ends with `scope`.
    fn body_named(&self, file: &str, scope: &[String]) -> Option<usize> {
        self.m.iter().position(|x| {
            x.def.name == "TestBody" && x.def.file == file && x.def.scope.ends_with(scope)
        })
    }

    /// A fixture's set-up and tear-down: constructors, destructors, SetUp, TearDown of the
    /// test's class and the repository classes it derives from.
    fn fixture(&self, body: usize) -> Vec<usize> {
        let Some(c) = self.class_of(body) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut stack = vec![c.to_string()];
        let mut done = HashSet::new();
        while let Some(c) = stack.pop() {
            if !done.insert(c.clone()) {
                continue;
            }
            for (k, x) in self.m.iter().enumerate() {
                let d = &x.def;
                let member = d.usr.starts_with(&c) && d.usr[c.len()..].starts_with("@F");
                let setup = matches!(d.kind, FnKind::Constructor | FnKind::Destructor)
                    || ["SetUp", "TearDown", "SetUpTestSuite", "TearDownTestSuite"]
                        .contains(&d.name.as_str());
                if member && setup && k != body {
                    out.push(k);
                }
            }
            if let Some(cl) = self.classes.get(c.as_str()) {
                stack.extend(cl.bases.iter().cloned());
            }
        }
        out
    }

    /// Where the walk of a test with this body starts: the body, then its fixture's.
    fn starts(&self, body: usize) -> Vec<usize> {
        let mut starts = vec![body];
        starts.extend(self.fixture(body));
        starts
    }
}

/// The tests the frameworks' registrations name (gtest, Catch2, doctest) and their bodies; a
/// registration whose function is not found goes to `report.unmatched`.
fn registered(regs: &[&Reg], l: &Lookup, report: &mut Report) -> (Vec<Case>, HashSet<usize>) {
    let mut cases: Vec<Case> = Vec::new();
    let mut bodies: HashSet<usize> = HashSet::new();
    let first = |v: &Vec<Vec<String>>, n: usize| v.get(n).and_then(|a| a.first()).cloned();
    let flat = |r: &Reg| -> Vec<String> { r.args.iter().flatten().cloned().collect() };
    // TEST_P patterns (class, suite, name) and TYPED_TEST_P names (suite, name, body)
    let mut patterns: Vec<(String, String, String, usize)> = Vec::new();
    let mut typed_p: Vec<(String, String, usize)> = Vec::new();
    for r in regs {
        let at = format!("{}:{}", r.file, r.line);
        match (r.name.as_str(), r.class.as_str()) {
            ("MakeAndRegisterTestInfo", _) => {
                let (Some(s), Some(n)) = (first(&r.args, 0), first(&r.args, 1)) else {
                    continue;
                };
                match r.holder.as_deref().and_then(|h| l.test_body_of(h)) {
                    Some(b) => {
                        bodies.insert(b);
                        cases.push(Case {
                            name: format!("{s}.{n}"),
                            framework: "gtest".into(),
                            starts: l.starts(b),
                            direct: None,
                        });
                    }
                    None => report.unmatched.push(format!("gtest {s}.{n} {at}")),
                }
            }
            ("AddTestPattern", _) => {
                let (Some(s), Some(n)) = (first(&r.args, 0), first(&r.args, 1)) else {
                    continue;
                };
                match r.holder.as_deref().and_then(|h| l.test_body_of(h)) {
                    Some(b) => {
                        bodies.insert(b);
                        let class = r.holder.clone().unwrap_or_default();
                        patterns.push((class, s, n, b));
                    }
                    None => report.unmatched.push(format!("gtest TEST_P {s}.{n} {at}")),
                }
            }
            ("AddTestSuiteInstantiation", _) => {
                let prefix = first(&r.args, 0).unwrap_or_default();
                let Some(suite) = r.targs.first() else {
                    continue;
                };
                for (class, s, n, b) in &patterns {
                    let derives = l
                        .classes
                        .get(class.as_str())
                        .is_some_and(|c| c.bases.contains(suite));
                    if derives {
                        let starts = l.starts(*b);
                        let p = if prefix.is_empty() {
                            String::new()
                        } else {
                            format!("{prefix}/")
                        };
                        cases.push(Case {
                            name: format!("{p}{s}.{n}/*"),
                            framework: "gtest".into(),
                            starts,
                            direct: None,
                        });
                    }
                }
            }
            ("AddTestName", _) => {
                let f = flat(r);
                let [.., s, n] = f.as_slice() else { continue };
                let scope = [format!("gtest_suite_{s}_"), n.clone()];
                match l.body_named(&r.file, &scope) {
                    Some(b) => {
                        bodies.insert(b);
                        typed_p.push((s.clone(), n.clone(), b));
                    }
                    None => report
                        .unmatched
                        .push(format!("gtest TYPED_TEST_P {s}.{n} {at}")),
                }
            }
            ("Register", c) if c.starts_with("TypeParameterizedTestSuite") => {
                let f = flat(r);
                let (Some(prefix), Some(suite)) = (f.first(), f.get(1)) else {
                    continue;
                };
                for (s, n, b) in &typed_p {
                    if s == suite {
                        cases.push(Case {
                            name: format!("{prefix}/{s}/*.{n}"),
                            framework: "gtest".into(),
                            starts: l.starts(*b),
                            direct: None,
                        });
                    }
                }
            }
            ("Register", c) if c.starts_with("TypeParameterizedTest") => {
                let f = flat(r);
                let (Some(s), Some(n)) = (f.get(1), f.get(2)) else {
                    continue;
                };
                match l.body_named(&r.file, &[format!("{s}_{n}_Test")]) {
                    Some(b) => {
                        bodies.insert(b);
                        cases.push(Case {
                            name: format!("{s}/*.{n}"),
                            framework: "gtest".into(),
                            starts: l.starts(b),
                            direct: None,
                        });
                    }
                    None => report
                        .unmatched
                        .push(format!("gtest TYPED_TEST {s}.{n} {at}")),
                }
            }
            ("AutoReg", _) | ("regTest", _) => {
                let catch = r.name == "AutoReg";
                let name = if catch {
                    r.args.last().and_then(|a| a.first()).cloned()
                } else {
                    first(&r.args, 0)
                };
                let Some(name) = name else { continue };
                match r.refs.iter().find_map(|u| l.def_of(u, &r.file)) {
                    Some(b) => {
                        bodies.insert(b);
                        let starts = if catch { l.starts(b) } else { vec![b] };
                        cases.push(Case {
                            name,
                            framework: if catch { "Catch2" } else { "doctest" }.into(),
                            starts,
                            direct: None,
                        });
                    }
                    None => report.unmatched.push(format!("{} {name} {at}", r.name)),
                }
            }
            _ => {}
        }
    }
    (cases, bodies)
}

/// The tests of the repository's own test macros (atlas.toml's `[cpp] test_macros`).
fn macro_cases(
    macro_vars: &[&MacroVar],
    own: &[String],
    l: &Lookup,
    cases: &mut Vec<Case>,
    bodies: &mut HashSet<usize>,
) {
    for v in macro_vars {
        if !own.contains(&v.macro_name) {
            continue;
        }
        let Some(b) = v.refs.iter().find_map(|u| l.def_of(u, &v.file)) else {
            continue;
        };
        bodies.insert(b);
        let name = v
            .strings
            .first()
            .cloned()
            .unwrap_or_else(|| l.m[b].def.name.clone());
        cases.push(Case {
            name,
            framework: v.macro_name.clone(),
            starts: vec![b],
            direct: None,
        });
    }
}

/// The CMake File API's target with the name of target `t`.
fn project_target<'a>(i: &Input<'a>, t: usize) -> Option<&'a ProjectTarget> {
    i.project
        .targets
        .iter()
        .find(|p| p.name == i.targets.list[t].name)
}

/// Test programs (executables not installed that have tests or that ctest runs; without the
/// File API, the units whose file holds a test body) and the role of each merged function.
/// Returns the roles, for each target whether it has framework tests, and for each unit whether
/// only test programs and the libraries only they link compile its file.
fn find_roles(
    i: &Input,
    cases: &[Case],
    bodies: &HashSet<usize>,
    report: &mut Report,
) -> (Vec<Role>, Vec<bool>, Vec<bool>) {
    let m = i.merged;
    let ntargets = i.targets.list.len();
    let mut has_cases = vec![false; ntargets];
    for c in cases {
        has_cases[i.target_of[c.starts[0]]] = true;
    }
    let run_by_ctest = |t: usize| {
        project_target(i, t).is_some_and(|p| {
            i.project
                .ctests
                .iter()
                .any(|c| p.artifacts.contains(&c.program))
        })
    };
    let installed = |t: usize| project_target(i, t).is_some_and(|p| p.installed);
    let test_target: Vec<bool> = (0..ntargets)
        .map(|t| {
            i.project.file_api
                && i.targets.list[t].executable
                && !installed(t)
                && (has_cases[t] || run_by_ctest(t))
        })
        .collect();
    // A library only tests link (C-1): not installed, in a test program's link closure and in no
    // installed target's or other program's. With neither of those, the library is what the
    // repository makes, unless its own files hold tests.
    let linked = i.targets.linked();
    let links = |from: usize, t: usize| linked.get(from).is_some_and(|l| l.contains(&t));
    let product = |t: usize| installed(t) || (i.targets.list[t].executable && !test_target[t]);
    let has_product = (0..ntargets).any(product);
    let test_owner: Vec<bool> = (0..ntargets)
        .map(|t| {
            test_target[t]
                || (i.project.file_api
                    && !i.targets.list[t].executable
                    && !installed(t)
                    && (has_cases[t] || has_product)
                    && (0..ntargets).any(|e| test_target[e] && links(e, t))
                    && !(0..ntargets).any(|p| product(p) && links(p, t)))
        })
        .collect();
    let body_units: HashSet<usize> = bodies
        .iter()
        .flat_map(|&b| m[b].units.iter().copied())
        .collect();
    let test_unit: Vec<bool> = i
        .unit_owners
        .iter()
        .enumerate()
        .map(|(u, owners)| {
            if i.project.file_api {
                // a compile variant owned by both a test and the product is the product's
                !owners.is_empty() && owners.iter().all(|&o| test_owner[o])
            } else {
                body_units.contains(&u)
            }
        })
        .collect();
    let roles: Vec<Role> = m
        .iter()
        .enumerate()
        .map(|(k, x)| {
            if bodies.contains(&k) {
                Role::Test
            } else if !x.units.is_empty() && x.units.iter().all(|&u| test_unit[u]) {
                Role::TestOnly
            } else {
                Role::Graph
            }
        })
        .collect();
    report.test_targets = (0..ntargets)
        .filter(|&t| test_target[t])
        .map(|t| i.targets.list[t].name.clone())
        .collect();
    (roles, has_cases, test_unit)
}

/// ctest: a test program without framework tests is one test, from its main; a program that
/// is not a test (installed) run by ctest is one test whose entry is its main.
fn ctest_cases(i: &Input, has_cases: &[bool], roles: &[Role], cases: &mut Vec<Case>) {
    let m = i.merged;
    let ntargets = i.targets.list.len();
    let main_of = |t: usize| {
        m.iter().enumerate().position(|(k, x)| {
            x.def.name == "main"
                && x.def.scope.is_empty()
                && x.def.kind == FnKind::Function
                && i.target_of[k] == t
        })
    };
    for c in &i.project.ctests {
        let Some(t) = (0..ntargets)
            .find(|&t| project_target(i, t).is_some_and(|p| p.artifacts.contains(&c.program)))
        else {
            continue;
        };
        if has_cases[t] {
            continue;
        }
        let Some(main) = main_of(t) else { continue };
        cases.push(Case {
            name: c.name.clone(),
            framework: "ctest".into(),
            starts: vec![main],
            direct: (roles[main] == Role::Graph).then_some(main),
        });
    }
}

/// The public API: graph functions declared with C linkage in a public header, public members
/// of exported classes in public headers, and functions marked visible or exported.
fn find_api(i: &Input, facts: &Gathered, roles: &[Role]) -> Vec<Api> {
    let mut decls_of: HashMap<&str, Vec<&Decl>> = HashMap::new();
    for d in &facts.decls {
        decls_of.entry(d.usr.as_str()).or_default().push(d);
    }
    // headers first: a definition repeats the attributes of its declaration
    let source = |f: &str| {
        let ext = f.rsplit('.').next().unwrap_or("");
        ["c", "cc", "cpp", "cxx", "c++", "C"].contains(&ext)
    };
    for v in decls_of.values_mut() {
        v.sort_by(|a, b| {
            (source(&a.file), &a.file, a.line).cmp(&(source(&b.file), &b.file, b.line))
        });
    }
    let mut members: HashMap<&str, (&str, u32)> = HashMap::new();
    for c in facts.classes.values() {
        if c.exported && i.project.public(&c.file) {
            for (u, line) in &c.public {
                members
                    .entry(u.as_str())
                    .or_insert((c.file.as_str(), *line));
            }
        }
    }
    let mut api = Vec::new();
    for (k, x) in i.merged.iter().enumerate() {
        let d = &x.def;
        if roles[k] != Role::Graph || d.internal {
            continue;
        }
        let list: &[&Decl] = decls_of.get(d.usr.as_str()).map_or(&[], Vec::as_slice);
        if list.iter().any(|x| x.vis.as_deref() == Some("hidden")) {
            continue;
        }
        let c = list.iter().any(|x| x.c);
        let header = list
            .iter()
            .find(|x| x.c && d.kind == FnKind::Function && i.project.public(&x.file));
        let marked = list
            .iter()
            .find(|x| matches!(x.vis.as_deref(), Some("default" | "dllexport")));
        let member = members.get(d.usr.as_str());
        let reg = if let Some(h) = header {
            Some(format!("{}:{}", h.file, h.line))
        } else if let Some((f, l)) = member {
            Some(format!("{f}:{l}"))
        } else {
            marked.map(|x| format!("{}:{}", x.file, x.line))
        };
        let Some(reg) = reg else { continue };
        let verb = if c { "C" } else { "C++" };
        let label = if c {
            d.name.clone()
        } else {
            let mut p = d.scope.clone();
            p.push(d.name.clone());
            p.join("::")
        };
        api.push(Api {
            def: k,
            verb,
            label,
            reg,
        });
    }
    api
}

/// Signal handlers in the graph whose registration is in the graph: (handler, signals, first
/// registration), in the order of the registrations.
fn signal_handlers(
    facts: &Gathered,
    l: &Lookup,
    roles: &[Role],
) -> Vec<(usize, Vec<String>, String)> {
    let mut handlers: Vec<(usize, Vec<String>, String)> = Vec::new();
    for s in &facts.sigs {
        let handler = match (&s.handler, &s.act) {
            (Some(h), _) => Some(h.clone()),
            (None, Some(v)) => facts
                .assigns
                .iter()
                .filter(|a| {
                    a.caller == s.caller && &a.var == v && a.file == s.file && a.line <= s.line
                })
                .max_by_key(|a| a.line)
                .map(|a| a.handler.clone()),
            _ => None,
        };
        let Some(h) = handler.and_then(|h| l.def_of(&h, &s.file)) else {
            continue;
        };
        let caller_graph = l
            .by_usr
            .get(s.caller.as_str())
            .is_none_or(|l| l.iter().any(|&k| roles[k] == Role::Graph));
        if roles[h] != Role::Graph || !caller_graph {
            continue;
        }
        let at = format!("{}:{}", s.file, s.line);
        match handlers.iter_mut().find(|x| x.0 == h) {
            Some(x) => {
                if !x.1.contains(&s.signal) {
                    x.1.push(s.signal.clone());
                }
            }
            None => handlers.push((h, vec![s.signal.clone()], at)),
        }
    }
    handlers
}

impl Found {
    pub fn new(i: &Input) -> Self {
        let mut report = Report::default();
        let facts = Gathered::gather(i.tus);
        let l = Lookup::new(i.merged, &facts.classes);
        let (mut cases, mut bodies) = registered(&facts.regs, &l, &mut report);
        let own: &[String] = i
            .config
            .cpp
            .as_ref()
            .map_or(&[], |c| c.test_macros.as_slice());
        macro_cases(&facts.macro_vars, own, &l, &mut cases, &mut bodies);
        let mut seen_case = HashSet::new();
        cases.retain(|c| seen_case.insert((c.name.clone(), c.starts[0])));

        let (roles, has_cases, test_units) = find_roles(i, &cases, &bodies, &mut report);
        ctest_cases(i, &has_cases, &roles, &mut cases);
        let crate_of_case = cases.iter().map(|c| i.target_of[c.starts[0]]).collect();
        for c in &cases {
            *report.tests.entry(c.framework.clone()).or_default() += 1;
        }
        report.test_functions = roles.iter().filter(|r| **r == Role::Test).count();
        report.test_only_functions = roles.iter().filter(|r| **r == Role::TestOnly).count();

        let api = find_api(i, &facts, &roles);
        report.api = api.len();
        let handlers = signal_handlers(&facts, &l, &roles);
        report.signal_handlers = handlers.len();
        Self {
            roles,
            test_units,
            cases,
            crate_of_case,
            api,
            signals: handlers,
            report,
        }
    }

    pub fn graph(&self, k: usize) -> bool {
        self.roles[k] == Role::Graph
    }

    pub fn test_units(&self) -> &[bool] {
        &self.test_units
    }

    /// The tests, with the graph functions each reaches first through code only tests use.
    /// `adj[k]`: the functions `k` calls.
    pub fn tests(&mut self, adj: &[Vec<usize>], ids: &[String], targets: &Targets) -> Vec<Test> {
        let mut out = Vec::new();
        for (c, &t) in self.cases.iter().zip(&self.crate_of_case) {
            let mut entry = Vec::new();
            if let Some(d) = c.direct {
                entry.push(ids[d].clone());
            } else {
                let mut seen: HashSet<usize> = c.starts.iter().copied().collect();
                let mut stack = c.starts.clone();
                let mut found = BTreeSet::new();
                while let Some(f) = stack.pop() {
                    for &to in &adj[f] {
                        if !seen.insert(to) {
                            continue;
                        }
                        match self.roles[to] {
                            Role::Graph => {
                                found.insert(to);
                            }
                            Role::TestOnly => stack.push(to),
                            Role::Test => {}
                        }
                    }
                }
                entry.extend(found.into_iter().map(|k| ids[k].clone()));
            }
            self.report.tests_without_entry += usize::from(entry.is_empty());
            out.push(Test {
                id: None,
                name: c.name.clone(),
                krate: Some(targets.list[t].name.clone()),
                kind: None,
                framework: Some(c.framework.clone()),
                entry: Some(entry),
                deps: None,
                entry_ctx: None,
                unresolved: None,
                input_files: None,
                since: None,
            });
        }
        out
    }

    /// FFI and SIGNAL commands. `summary` gives a function's summary by its index.
    pub fn commands(
        &self,
        ids: &[String],
        merged: &[Merged],
        summary: &dyn Fn(usize) -> Option<String>,
    ) -> Vec<Command> {
        let mut out: Vec<Command> = Vec::new();
        let mut count: HashMap<String, usize> = HashMap::new();
        for a in &self.api {
            *count.entry(format!("{} {}", a.verb, a.label)).or_default() += 1;
        }
        for a in &self.api {
            let mut label = a.label.clone();
            if count[&format!("{} {label}", a.verb)] > 1 {
                label.push_str(&merged[a.def].def.params);
            }
            out.push(Command {
                id: format!("{} {label}", a.verb),
                group: "FFI".into(),
                verb: a.verb.into(),
                label,
                root: ids[a.def].clone(),
                desc: summary(a.def),
                reg: Some(a.reg.clone()),
            });
        }
        for (h, sigs, at) in &self.signals {
            let d = &merged[*h].def;
            let mut p = d.scope.clone();
            p.push(d.name.clone());
            out.push(Command {
                id: format!("SIGNAL {}", ids[*h]),
                group: "내부 트리거".into(),
                verb: "SIGNAL".into(),
                label: format!("{} ({})", p.join("::"), sigs.join(", ")),
                root: ids[*h].clone(),
                desc: summary(*h),
                reg: Some(at.clone()),
            });
        }
        out
    }
}
