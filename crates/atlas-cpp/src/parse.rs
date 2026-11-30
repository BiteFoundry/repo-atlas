//! One translation unit through libclang: the function definitions in repository files, the calls
//! in their bodies and the virtual methods they override. What a worker process sends back.
use clang::{
    Clang, Entity, EntityKind, EntityVisitResult, Index, Linkage, StorageClass, TemplateArgument,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// A translation unit to parse: the source file and the compiler arguments of its compile
/// command, as `compile_commands.json` has them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unit {
    /// absolute path of the source file
    pub file: PathBuf,
    /// the folder the command runs in
    pub dir: PathBuf,
    /// the whole command line, compiler first
    pub args: Vec<String>,
}

/// What the parser is told about the repository.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Scope {
    /// the repository folder, canonical
    pub root: PathBuf,
    /// path prefixes relative to the root whose definitions are left out
    pub exclude: Vec<String>,
    /// file name endings of generated code (`.pb.cc`): parsed, their functions left out like a
    /// library's (C2-4)
    #[serde(default)]
    pub generated: Vec<String>,
    /// the project's public headers (C3-5): files and folders (ending in `/`) relative to the
    /// root. A library marker in one of them is the project's own library, not a vendored copy
    /// (`vendored.rs`)
    #[serde(default)]
    pub public: Vec<String>,
}

impl Scope {
    /// The path relative to the root of a file inside the repository and not excluded, with `/`.
    /// Windows paths also match in another case or form (`\\?\`, `/`): [`crate::paths::relative`].
    pub fn relative(&self, canonical: &Path) -> Option<String> {
        let rel = crate::paths::relative_to(&self.root, canonical)?;
        if rel.is_empty() || self.exclude.iter().any(|p| rel.starts_with(p.as_str())) {
            return None;
        }
        Some(rel)
    }

    /// A file (relative to the root) among [`Scope::public`].
    pub fn is_public(&self, rel: &str) -> bool {
        self.public
            .iter()
            .any(|p| p == rel || (p.ends_with('/') && rel.starts_with(p.as_str())))
    }

    /// [`Scope::relative`] for a file whose functions are shown: not generated code.
    pub fn shown(&self, canonical: &Path) -> Option<String> {
        self.relative(canonical)
            .filter(|r| !self.generated.iter().any(|g| r.ends_with(g.as_str())))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FnKind {
    Function,
    Method,
    Constructor,
    Destructor,
    Conversion,
}

/// A position in a file: 1-based line, 1-based byte column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct At {
    pub line: u32,
    pub col: u32,
}

/// A call in a function body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Call {
    /// the called function's USR; for a template or a member of a class template, the template's
    pub usr: String,
    /// a virtual call (not qualified, on an object): overrides may run instead
    pub dynamic: bool,
    /// a call in a template that depends on its parameters: the name's only candidates are
    /// taken, not what an instantiation picks
    pub inferred: bool,
    pub at: At,
}

/// An automatic-storage object's scope-exit destructor candidate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImplicitDtor {
    /// the destructor's USR (normalized via `origin`)
    pub usr: String,
    /// true when statements after construction in the same scope unconditionally throw
    /// (cleanup runs only on exception unwinding, never on normal scope exit)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unwind_only: bool,
    /// repo constructor/function USRs called unconditionally during initialization; if any
    /// always throws, construction never completes and this destructor never runs
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub init_calls: Vec<String>,
    /// repo constructor/function USRs called unconditionally after initialization in the same
    /// scope before normal exit; if any always throws, cleanup becomes `unwind_only`
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub after_calls: Vec<String>,
    pub at: At,
}

/// A resolved repository method target for a specialized template receiver binding.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TemplateTarget {
    /// resolved method USR (normalized via `origin`)
    pub usr: String,
    /// whether the call is a virtual dispatch on a reference/pointer receiver
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dynamic: bool,
}

/// A transitive template-to-template forwarding step induced by a concrete specialization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateStep {
    pub from_usr: String,
    pub from_key: String,
    pub to_usr: String,
    pub to_key: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<TemplateTarget>,
}

/// A specialized template call observed at a concrete call site in `Def`, carrying the resolved
/// concrete receiver targets (and any chained forwarding steps) for that caller's binding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateBinding {
    /// the called primary template function's USR (`origin(r)`)
    pub callee_usr: String,
    /// deterministic key identifying the concrete receiver binding(s) (e.g. class USRs)
    pub binding_key: String,
    /// concrete repository method targets resolved directly inside `callee_usr` for this binding
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<TemplateTarget>,
    /// transitive template forwarding steps induced by this specialization
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<TemplateStep>,
    pub at: At,
}

/// A function or method definition in a repository file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Def {
    pub usr: String,
    pub kind: FnKind,
    /// a function template, or a member of a class template
    pub template: bool,
    /// enclosing namespaces and classes, outermost first (anonymous ones left out)
    pub scope: Vec<String>,
    /// how many of `scope` are namespaces (they come first)
    pub namespaces: usize,
    pub name: String,
    /// `(double, int)`, with ` const` for a const method
    pub params: String,
    pub file: String,
    /// where the definition starts (template header, return type) and ends (after its `}`)
    pub start: At,
    pub end: At,
    /// internal linkage: `static`, or in an anonymous namespace
    pub internal: bool,
    /// the comment clang attaches to it (its own or its declaration's), as written
    pub comment: Option<String>,
    /// USRs of the virtual methods it overrides directly
    pub overrides: Vec<String>,
    pub calls: Vec<Call>,
    /// implicit scope-exit destructors for automatic-storage objects in this body
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub implicit_dtors: Vec<ImplicitDtor>,
    /// specialized template receiver bindings observed at call sites in this body
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub template_bindings: Vec<TemplateBinding>,
    /// true when every path through this function/constructor body exits via `throw`
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub always_throws: bool,
    /// repo function/constructor USRs called unconditionally before any normal return in this body
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub must_calls: Vec<String>,
}

/// A virtual method declared in a repository file and what it overrides, for the chain of
/// overrides when a middle class only declares the method.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Virtual {
    pub usr: String,
    pub overrides: Vec<String>,
}

/// Call expressions by what they reach, for the report.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sites {
    pub total: usize,
    /// a function declared in a repository file (whether or not it has a body there)
    pub repo: usize,
    /// a function declared outside: the standard library, system headers, other libraries
    pub external: usize,
    /// through a function pointer, a member pointer, a variable or a lambda
    pub indirect: usize,
    /// a dependent call in a template, to the repository functions its name can mean
    pub dependent: usize,
    /// nothing clang can name: a dependent member call in a template, an unknown function
    pub unresolved: usize,
    /// copy and move constructor calls, mostly implicit, left out
    pub copies: usize,
    /// a conversion or an operator written as a call in a template, naming no function: to a
    /// builtin type (`char(c)`), to a template parameter (`T(x)`), an aggregate's `{…}`, an
    /// operator on pointers or numbers (`node_ != nullptr`) (C3-2)
    #[serde(default)]
    pub conversions: usize,
    /// the unresolved ones that are a member call on an object of a template parameter's type
    /// (`h.on_error(…)` with `H& h`): only an instantiation names the function (C3-2)
    #[serde(default)]
    pub type_param: usize,
    /// `file:line name` of the unresolved ones
    pub unresolved_at: Vec<String>,
}

/// The result of one translation unit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tu {
    /// the source file, relative to the root (or absolute when outside)
    pub file: String,
    /// libclang could not parse it at all
    pub failed: Option<String>,
    /// error diagnostics (the first few as text)
    pub error_count: usize,
    pub errors: Vec<String>,
    pub defs: Vec<Def>,
    pub virtuals: Vec<Virtual>,
    pub sites: Sites,
    /// C (not C++) by the language clang parsed it in
    pub c: bool,
    /// routes, gRPC services and client requests (C2-4)
    #[serde(default, skip_serializing_if = "crate::http::TuHttp::is_empty")]
    pub http: crate::http::TuHttp,
    /// what the CLI commands are made from (C2-3)
    #[serde(default, skip_serializing_if = "crate::cli::Facts::is_empty")]
    pub cli: crate::cli::Facts,
    /// tests, API and signal handlers (C2-2)
    #[serde(default)]
    pub tests_api: crate::tests_api::Facts,
    /// what C2-1 reads for indirect edges
    #[serde(default)]
    pub indirect: crate::indirect::Facts,
    /// every file the unit read: the source file, the files of `-include` and what they include,
    /// as clang names them; what the parse cache checks (C3-1, `cache.rs`)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub includes: Vec<PathBuf>,
    /// an `#include` clang did not find: a later file of that name would change the result, so
    /// the unit is not cached
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub missing_include: bool,
    /// header-only libraries the unit has a copy of in the repository, by namespace (C3-5,
    /// `vendored.rs`): their functions are left out
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vendored: Vec<String>,
}

impl Tu {
    /// Lets go of what this module's lists hold beyond their items (a list read from JSON grows
    /// by doubling, one made here by pushing) and of [`Tu::includes`], which only the parse
    /// cache reads (a result from the cache has none). The main process keeps every unit's
    /// result until they are put together, a large repository's hundreds of them (C3-3).
    pub fn shrink(&mut self) {
        self.includes = Vec::new();
        self.errors.shrink_to_fit();
        self.defs.shrink_to_fit();
        for d in &mut self.defs {
            d.scope.shrink_to_fit();
            d.overrides.shrink_to_fit();
            d.calls.shrink_to_fit();
            d.implicit_dtors.shrink_to_fit();
            d.template_bindings.shrink_to_fit();
            d.must_calls.shrink_to_fit();
        }
        self.virtuals.shrink_to_fit();
        for v in &mut self.virtuals {
            v.overrides.shrink_to_fit();
        }
        self.sites.unresolved_at.shrink_to_fit();
        self.vendored.shrink_to_fit();
    }
}

const ERRORS_KEPT: usize = 5;

/// Whether libclang reads `file` as C with `args`: the last `-x` language, else the file name
/// ending, as clang decides (the compiler itself is not among the arguments libclang gets). Not a
/// declaration's language: libclang reports C for every C-like declaration (`int main()`) of a C++
/// unit too.
pub fn is_c(file: &Path, args: &[String]) -> bool {
    let mut lang: Option<&str> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "-x" {
            lang = it.next().map(String::as_str);
        } else if let Some(l) = a.strip_prefix("-x")
            && !l.is_empty()
        {
            lang = Some(l);
        }
    }
    match lang {
        Some(l) => matches!(l, "c" | "c-header" | "cpp-output"),
        None => file
            .extension()
            .is_some_and(|e| e == "c" || e == "h" || e == "i"),
    }
}

/// The arguments libclang gets for `unit`: the command without the compiler, the source file,
/// the output and the dependency-file options; warnings off and every comment kept for summaries.
pub fn clang_args(unit: &Unit) -> Vec<String> {
    let mut out = Vec::new();
    let mut it = unit.args.iter().skip(1).peekable();
    let same_file = |a: &str| {
        let p = Path::new(a);
        let p = if p.is_absolute() {
            p.to_path_buf()
        } else {
            unit.dir.join(p)
        };
        p == unit.file || std::fs::canonicalize(&p).ok() == std::fs::canonicalize(&unit.file).ok()
    };
    while let Some(a) = it.next() {
        match a.as_str() {
            "-c" | "-MD" | "-MMD" | "-MP" | "--" => {}
            "-o" | "-MF" | "-MT" | "-MQ" => {
                it.next();
            }
            _ if a.starts_with("-o") && a.len() > 2 => {}
            _ if !a.starts_with('-') && same_file(a) => {}
            _ => out.push(a.clone()),
        }
    }
    // relative include paths are relative to the command's folder
    let mut fixed = Vec::with_capacity(out.len() + 2);
    let mut i = 0;
    while i < out.len() {
        let a = &out[i];
        let dir_opt = ["-I", "-isystem", "-iquote", "-idirafter", "-include"];
        if dir_opt.contains(&a.as_str()) && i + 1 < out.len() {
            fixed.push(a.clone());
            fixed.push(absolute(&unit.dir, &out[i + 1]));
            i += 2;
            continue;
        }
        if let Some(rest) = a.strip_prefix("-I")
            && !rest.is_empty()
        {
            fixed.push(format!("-I{}", absolute(&unit.dir, rest)));
        } else {
            fixed.push(a.clone());
        }
        i += 1;
    }
    fixed.push("-w".into());
    fixed.push("-fparse-all-comments".into());
    // On Windows MSVC targets Clang enables -fdelayed-template-parsing by default, leaving
    // uninstantiated template bodies without a CompoundStmt in libclang's AST. Disable it for C++
    // units unless the compile command explicitly chose a delayed-template-parsing mode.
    if !is_c(&unit.file, &fixed)
        && !fixed
            .iter()
            .any(|a| a == "-fdelayed-template-parsing" || a == "-fno-delayed-template-parsing")
    {
        fixed.push("-fno-delayed-template-parsing".into());
    }
    fixed
}

fn absolute(dir: &Path, p: &str) -> String {
    let path = Path::new(p);
    if path.is_absolute() {
        p.to_string()
    } else {
        dir.join(path).to_string_lossy().into_owned()
    }
}

/// libclang loaded in this process, kept for every unit it parses.
pub struct Parser {
    clang: Clang,
}

impl Parser {
    /// Loads libclang. Only one may exist in a process at a time, and it must stay on the thread
    /// that made it.
    pub fn new() -> Result<Self, String> {
        Ok(Self {
            clang: Clang::new()?,
        })
    }

    pub fn parse(&self, unit: &Unit, scope: &Scope) -> Tu {
        let mut prof = Profile::start(unit);
        let index = Index::new(&self.clang, false, false);
        let shown = scope
            .relative(&canonical(&unit.file))
            .unwrap_or_else(|| unit.file.to_string_lossy().into_owned());
        let mut tu = Tu {
            file: shown,
            failed: None,
            error_count: 0,
            errors: Vec::new(),
            defs: Vec::new(),
            virtuals: Vec::new(),
            sites: Sites::default(),
            c: false,
            http: Default::default(),
            cli: crate::cli::Facts::default(),
            tests_api: Default::default(),
            indirect: Default::default(),
            includes: Vec::new(),
            missing_include: false,
            vendored: Vec::new(),
        };
        let args = clang_args(unit);
        // relative paths in the arguments and #include are relative to the command's folder;
        // libclang reads them against the process's, so the unit is parsed by absolute paths
        let parsed = index
            .parser(&unit.file)
            .arguments(&args)
            .keep_going(true)
            .detailed_preprocessing_record(true)
            .parse();
        prof.lap("libclang");
        let parsed = match parsed {
            Ok(p) => p,
            Err(e) => {
                tu.failed = Some(format!("{e}"));
                return tu;
            }
        };
        for d in parsed.get_diagnostics() {
            use clang::diagnostic::Severity;
            if matches!(d.get_severity(), Severity::Error | Severity::Fatal) {
                tu.error_count += 1;
                if tu.errors.len() < ERRORS_KEPT {
                    let loc = d.get_location().get_file_location();
                    let at = loc
                        .file
                        .map(|f| {
                            let p = canonical(&f.get_path());
                            let shown = scope
                                .relative(&p)
                                .unwrap_or_else(|| p.to_string_lossy().into_owned());
                            format!("{shown}:{}: ", loc.line)
                        })
                        .unwrap_or_default();
                    tu.errors.push(format!("{at}{}", d.get_text()));
                }
            }
        }
        prof.lap("diagnostics");
        let root = parsed.get_entity();
        tu.vendored = crate::vendored::libraries(root, scope);
        let mut w = Walker {
            scope,
            files: HashMap::new(),
            tu: &mut tu,
            template_infos: HashMap::new(),
        };
        w.walk_decls(root);
        prof.lap("walk");
        tu.http = crate::http::collect(root, scope);
        prof.lap("http");
        tu.indirect = crate::indirect::collect(root, scope, &mut tu.defs);
        prof.lap("indirect");
        tu.c = is_c(&unit.file, &args);
        tu.tests_api = crate::tests_api::scan(root, scope, tu.c);
        (tu.includes, tu.missing_include) = includes(&parsed, unit, &args);
        prof.lap("tests_api");
        drop(parsed);
        prof.lap("dispose");
        prof.finish(&tu);
        tu
    }
}

/// Per-unit phase times on stderr when `ATLAS_CPP_PROFILE` is set (C3-3): one line per unit,
/// `profile <file> <phase>=<seconds> … defs=<n> calls=<n>`. For finding where a large repository's
/// time goes; the data does not change.
struct Profile {
    on: Option<Laps>,
}

/// The time of the phase now running, the unit's file and the phases done.
type Laps = (std::time::Instant, String, Vec<(&'static str, f64)>);

impl Profile {
    fn start(unit: &Unit) -> Self {
        let on = std::env::var_os("ATLAS_CPP_PROFILE").map(|_| {
            (
                std::time::Instant::now(),
                unit.file.to_string_lossy().into_owned(),
                Vec::new(),
            )
        });
        Self { on }
    }

    fn lap(&mut self, phase: &'static str) {
        if let Some((t, _, laps)) = &mut self.on {
            laps.push((phase, t.elapsed().as_secs_f64()));
            *t = std::time::Instant::now();
        }
    }

    fn finish(&self, tu: &Tu) {
        if let Some((_, file, laps)) = &self.on {
            let mut line = format!("profile {file}");
            for (p, s) in laps {
                line.push_str(&format!(" {p}={s:.4}"));
            }
            let calls: usize = tu.defs.iter().map(|d| d.calls.len()).sum();
            line.push_str(&format!(" defs={} calls={calls}", tu.defs.len()));
            eprintln!("{line}");
        }
    }
}

/// The files `parsed` read, starting from the source file and the `-include` and `-imacros`
/// files of `args`, through each file's `#include` directives; and whether a directive named a
/// file clang did not find.
fn includes(parsed: &clang::TranslationUnit, unit: &Unit, args: &[String]) -> (Vec<PathBuf>, bool) {
    let mut roots = vec![unit.file.clone()];
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if (a == "-include" || a == "-imacros")
            && let Some(f) = it.next()
        {
            roots.push(absolute(&unit.dir, f).into());
        }
    }
    let mut seen: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    let mut out = Vec::new();
    let mut missing = false;
    let mut stack: Vec<clang::source::File> = Vec::new();
    for r in roots {
        match parsed.get_file(&r) {
            Some(f) => stack.push(f),
            None => missing = true,
        }
    }
    while let Some(f) = stack.pop() {
        let path = f.get_path();
        if !seen.insert(path.clone()) {
            continue;
        }
        out.push(path);
        for d in f.get_includes() {
            match d.get_file() {
                Some(g) => stack.push(g),
                None => missing = true,
            }
        }
    }
    out.sort();
    (out, missing)
}

fn canonical(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

struct Walker<'a, 'tu> {
    scope: &'a Scope,
    /// file path as clang gives it → relative path (None: outside or excluded)
    files: HashMap<PathBuf, Option<String>>,
    tu: &'a mut Tu,
    /// cached template receiver/forwarding metadata per primary template USR
    template_infos: HashMap<String, TemplateInfo<'tu>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParamTypeSource {
    FnTp(usize),
    ClsTp(usize),
}

#[derive(Debug, Clone)]
struct TemplateMemberCall {
    source: Option<ParamTypeSource>,
    arg_idx: Option<usize>,
    method: String,
    nargs: usize,
    constant: bool,
    by_ref_or_ptr: bool,
}

#[derive(Debug, Clone)]
struct TemplateForward<'tu> {
    callee: Entity<'tu>,
    callee_usr: String,
    arg_sources: Vec<Option<ParamTypeSource>>,
}

#[derive(Debug, Clone, Default)]
struct TemplateInfo<'tu> {
    fn_tp_count: usize,
    cls_tp_count: usize,
    param_sources: Vec<Option<ParamTypeSource>>,
    member_calls: Vec<TemplateMemberCall>,
    forwards: Vec<TemplateForward<'tu>>,
}

#[derive(Debug, Clone)]
struct BoundClass<'tu> {
    class: Entity<'tu>,
    usr: String,
    constant: bool,
}

fn is_function(k: EntityKind) -> bool {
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

fn is_container(k: EntityKind) -> bool {
    matches!(
        k,
        EntityKind::Namespace
            | EntityKind::LinkageSpec
            | EntityKind::ClassDecl
            | EntityKind::StructDecl
            | EntityKind::UnionDecl
            | EntityKind::ClassTemplate
            | EntityKind::ClassTemplatePartialSpecialization
            | EntityKind::UnexposedDecl
            // a friend function defined in its class (`friend bool operator==(…) {…}`, C3-2)
            | EntityKind::FriendDecl
    )
}

fn has_body(e: &Entity) -> bool {
    e.get_children()
        .iter()
        .any(|c| matches!(c.get_kind(), EntityKind::CompoundStmt | EntityKind::TryStmt))
}

/// The entity a use names, mapped to its template: a function template specialization to the
/// template, a member of a class template specialization to the template's member.
fn origin<'tu>(mut e: Entity<'tu>) -> Entity<'tu> {
    for _ in 0..8 {
        match e.get_template() {
            Some(t) if t != e => e = t,
            _ => break,
        }
    }
    e
}

impl<'tu> Walker<'_, 'tu> {
    /// The file an entity is written in (its expansion location), relative to the root. A
    /// repository file counts even when an `-isystem` path reaches it (CMake gives test targets
    /// the repository root that way).
    fn file_of(&mut self, e: &Entity) -> Option<String> {
        let loc = e.get_location()?;
        let file = loc.get_expansion_location().file?;
        let path = file.get_path();
        if let Some(r) = self.files.get(&path) {
            return r.clone();
        }
        let r = self.scope.shown(&canonical(&path));
        self.files.insert(path, r.clone());
        r
    }

    fn in_repo(&mut self, e: &Entity) -> bool {
        self.file_of(e).is_some()
    }

    fn walk_decls(&mut self, parent: Entity<'tu>) {
        for e in parent.get_children() {
            let k = e.get_kind();
            if !is_container(k) && !is_function(k) {
                continue;
            }
            // whole namespaces of system headers are skipped at once
            match e.get_location() {
                Some(l) if l.is_in_system_header() && !self.in_repo(&e) => continue,
                None => continue,
                _ => {}
            }
            if is_function(k) {
                self.function(e);
                continue;
            }
            // a namespace can be reopened in repository files after a system header's part, so
            // it is entered wherever it is written; a class only in a repository file
            let open = matches!(
                k,
                EntityKind::Namespace | EntityKind::LinkageSpec | EntityKind::UnexposedDecl
            );
            if open || self.in_repo(&e) {
                self.walk_decls(e);
            }
        }
    }

    fn function(&mut self, e: Entity<'tu>) {
        let Some(file) = self.file_of(&e) else { return };
        if crate::vendored::of(&e, &self.tu.vendored) {
            return;
        }
        if e.is_virtual_method() && !e.is_definition() {
            if let Some(usr) = e.get_usr() {
                self.tu.virtuals.push(Virtual {
                    usr: usr.0,
                    overrides: overridden(&e),
                });
            }
            return;
        }
        if !e.is_definition() || e.is_defaulted() || !has_body(&e) {
            return;
        }
        let Some(usr) = e.get_usr() else { return };
        let Some(range) = e.get_range() else { return };
        let (s, t) = (
            range.get_start().get_expansion_location(),
            range.get_end().get_expansion_location(),
        );
        let kind = match e.get_kind() {
            EntityKind::Method => FnKind::Method,
            EntityKind::Constructor => FnKind::Constructor,
            EntityKind::Destructor => FnKind::Destructor,
            EntityKind::ConversionFunction => FnKind::Conversion,
            EntityKind::FunctionTemplate => match e.get_semantic_parent().map(|p| p.get_kind()) {
                Some(
                    EntityKind::ClassDecl
                    | EntityKind::StructDecl
                    | EntityKind::ClassTemplate
                    | EntityKind::ClassTemplatePartialSpecialization
                    | EntityKind::UnionDecl,
                ) => FnKind::Method,
                _ => FnKind::Function,
            },
            _ => FnKind::Function,
        };
        let name = plain_name(&e.get_name().unwrap_or_default());
        let display = e.get_display_name().unwrap_or_default();
        let mut params = display
            .strip_prefix(name.as_str())
            .filter(|p| p.starts_with('('))
            .map(str::to_string)
            .unwrap_or_else(|| format!("({})", arg_types(&e).join(", ")));
        if e.is_const_method() {
            params.push_str(" const");
        }
        let (scope, namespaces, anonymous, in_template) = scope_of(&e);
        let internal = anonymous
            || matches!(
                e.get_linkage(),
                Some(Linkage::Internal | Linkage::UniqueExternal)
            );
        let mut calls = Vec::new();
        let mut template_bindings = Vec::new();
        self.calls(e, &mut calls, &mut template_bindings);
        let mut implicit_dtors = Vec::new();
        let (always_throws, must_calls) = self.body_throw_summary(&e);
        self.collect_implicit_dtors(e, &mut implicit_dtors);
        let key = crate::cli::FnRef {
            usr: usr.0.clone(),
            file: file.clone(),
            line: s.line,
        };
        let libs = self.tu.vendored.clone();
        let cli = crate::cli::scan(e, key, &mut |x| {
            self.file_of(x).filter(|_| !crate::vendored::of(x, &libs))
        });
        self.tu.cli.append(cli);
        self.tu.defs.push(Def {
            usr: usr.0,
            kind,
            template: in_template || e.get_kind() == EntityKind::FunctionTemplate,
            scope,
            namespaces,
            name,
            params,
            file,
            start: At {
                line: s.line,
                col: s.column,
            },
            end: At {
                line: t.line,
                col: t.column,
            },
            internal,
            comment: e.get_comment(),
            overrides: overridden(&e),
            calls,
            implicit_dtors,
            template_bindings,
            always_throws,
            must_calls,
        });
    }

    /// Every call expression under `e`, lambdas and local classes included.
    fn calls(
        &mut self,
        e: Entity<'tu>,
        out: &mut Vec<Call>,
        template_bindings: &mut Vec<TemplateBinding>,
    ) {
        let mut found: Vec<Entity> = Vec::new();
        e.visit_children(|c, _| {
            if c.get_kind() == EntityKind::CallExpr {
                found.push(c);
            }
            EntityVisitResult::Recurse
        });
        for c in found {
            let sites = &mut self.tu.sites;
            sites.total += 1;
            let at = c.get_location().map(|l| l.get_expansion_location()).map_or(
                At { line: 0, col: 0 },
                |l| At {
                    line: l.line,
                    col: l.column,
                },
            );
            let Some(r) = c.get_reference() else {
                let callee = c.get_children().into_iter().next();
                let mut candidates = callee.as_ref().and_then(overload_set).unwrap_or_default();
                // C3-2: a member call or a construction in a template, looked up in the class
                // its object's type names
                let mut found = Dependent::Unknown;
                if candidates.is_empty() {
                    found = self.dependent(&c, callee.as_ref(), &e);
                    match &found {
                        Dependent::Candidates(list) => candidates = list.clone(),
                        Dependent::Conversion => {
                            self.tu.sites.conversions += 1;
                            continue;
                        }
                        _ => {}
                    }
                }
                let mut usrs = Vec::new();
                for d in &candidates {
                    let d = origin(*d);
                    if is_function(d.get_kind())
                        && self.in_repo(&d)
                        && let Some(u) = d.get_usr()
                    {
                        usrs.push(u.0);
                    }
                }
                if !usrs.is_empty() {
                    self.tu.sites.dependent += 1;
                    for usr in usrs {
                        out.push(Call {
                            usr,
                            dynamic: false,
                            inferred: true,
                            at,
                        });
                    }
                    continue;
                }
                if !candidates.is_empty() || matches!(found, Dependent::Outside) {
                    // a dependent call whose name only means functions outside (`memcpy`), a
                    // member of a class outside (`std::vector<T>::push_back`)
                    self.tu.sites.external += 1;
                    continue;
                }
                self.tu.sites.unresolved += 1;
                if matches!(found, Dependent::TypeParam) {
                    self.tu.sites.type_param += 1;
                }
                let file = c
                    .get_location()
                    .and_then(|l| l.get_expansion_location().file)
                    .and_then(|f| self.scope.relative(&canonical(&f.get_path())))
                    .unwrap_or_default();
                let name = called_name(&c).unwrap_or_default();
                self.tu
                    .sites
                    .unresolved_at
                    .push(format!("{file}:{} {name}", at.line));
                continue;
            };
            if !is_function(r.get_kind()) {
                self.tu.sites.indirect += 1;
                continue;
            }
            if r.is_copy_constructor() || r.is_move_constructor() {
                self.tu.sites.copies += 1;
                continue;
            }
            if r.get_kind() == EntityKind::Method
                && r.get_name().as_deref() == Some("operator()")
                && r.get_semantic_parent()
                    .is_some_and(|p| p.get_name().is_none())
            {
                // a lambda called by name: its body is part of the function around it
                self.tu.sites.indirect += 1;
                continue;
            }
            let r_spec = r;
            let r = origin(r_spec);
            if !self.in_repo(&r) {
                self.tu.sites.external += 1;
                // a virtual call to a method declared outside (a generated gRPC stub interface)
                // can still reach the repository's overrides of it
                if c.is_dynamic_call()
                    && !on_value_object(&c)
                    && r.get_kind() == EntityKind::Method
                    && let Some(usr) = r.get_usr()
                {
                    out.push(Call {
                        usr: usr.0,
                        dynamic: true,
                        inferred: false,
                        at,
                    });
                }
                continue;
            }
            self.tu.sites.repo += 1;
            let Some(usr) = r.get_usr() else { continue };
            if r_spec != r {
                self.resolve_template_specialization(&c, r_spec, r, &usr.0, at, template_bindings);
            }
            out.push(Call {
                usr: usr.0,
                dynamic: c.is_dynamic_call() && !on_value_object(&c),
                inferred: false,
                at,
            });
        }
    }

    /// Inspects a specialized template call `c` (`r_spec` before `origin`, `r` after `origin`)
    /// to resolve type-parameter receiver method calls (and chained template forwarding) for this
    /// caller's concrete receiver bindings.
    fn resolve_template_specialization(
        &mut self,
        c: &Entity<'tu>,
        r_spec: Entity<'tu>,
        r: Entity<'tu>,
        callee_usr: &str,
        at: At,
        out: &mut Vec<TemplateBinding>,
    ) {
        let r_def = r.get_definition().unwrap_or(r);
        if !has_body(&r_def) {
            return;
        }
        let info = self.template_info(r_def, callee_usr);
        if info.member_calls.is_empty() && info.forwards.is_empty() {
            return;
        }
        // 1. Primary: template arguments exposed on the specialized cursor before `origin`.
        let mut fn_bindings: Vec<Option<BoundClass<'tu>>> = vec![None; info.fn_tp_count];
        if let Some(targs) = r_spec.get_template_arguments() {
            for (i, ta) in targs.into_iter().enumerate() {
                if i >= fn_bindings.len() {
                    break;
                }
                if let TemplateArgument::Type(ty) = ta
                    && let Some(bound) = bound_class_of(ty)
                {
                    fn_bindings[i] = Some(bound);
                }
            }
        }
        // 2. Class template arguments when calling a method of a specialized class template.
        let mut cls_bindings: Vec<Option<BoundClass<'tu>>> = vec![None; info.cls_tp_count];
        if info.cls_tp_count > 0
            && let Some(parent) = r_spec.get_semantic_parent()
            && origin(parent) != parent
            && let Some(targs) = parent
                .get_type()
                .and_then(|t| t.get_template_argument_types())
        {
            for (i, ty) in targs.into_iter().enumerate() {
                if i >= cls_bindings.len() {
                    break;
                }
                if let Some(bound) = ty.and_then(bound_class_of) {
                    cls_bindings[i] = Some(bound);
                }
            }
        }
        // 3. Fallback: concrete parameter types on `r_spec` and actual call argument types on `c`.
        let spec_args = r_spec.get_arguments().unwrap_or_default();
        let call_args = c.get_arguments().unwrap_or_default();
        let arg_len = spec_args.len().max(call_args.len());
        let arg_bindings: Vec<Option<BoundClass<'tu>>> = (0..arg_len)
            .map(|i| {
                spec_args
                    .get(i)
                    .and_then(|a| a.get_type())
                    .and_then(bound_class_of)
                    .or_else(|| {
                        call_args
                            .get(i)
                            .and_then(|a| a.get_type())
                            .and_then(bound_class_of)
                    })
            })
            .collect();
        for (arg_idx, src) in info.param_sources.iter().enumerate() {
            let Some(src) = *src else { continue };
            let Some(bound) = arg_bindings.get(arg_idx).and_then(|b| b.as_ref()) else {
                continue;
            };
            match src {
                ParamTypeSource::FnTp(i) if i < fn_bindings.len() && fn_bindings[i].is_none() => {
                    fn_bindings[i] = Some(bound.clone());
                }
                ParamTypeSource::ClsTp(i)
                    if i < cls_bindings.len() && cls_bindings[i].is_none() =>
                {
                    cls_bindings[i] = Some(bound.clone());
                }
                _ => {}
            }
        }

        let binding_key = template_binding_key(&fn_bindings, &cls_bindings, &arg_bindings, &info);
        let targets =
            self.resolve_member_calls(&info, &fn_bindings, &cls_bindings, &arg_bindings);
        let mut steps = Vec::new();
        let mut visited = HashSet::from([(callee_usr.to_string(), binding_key.clone())]);
        self.resolve_forwards(
            callee_usr,
            &binding_key,
            &info,
            &fn_bindings,
            &cls_bindings,
            0,
            &mut visited,
            &mut steps,
        );
        out.push(TemplateBinding {
            callee_usr: callee_usr.to_string(),
            binding_key,
            targets,
            steps,
            at,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_forwards(
        &mut self,
        from_usr: &str,
        from_key: &str,
        info: &TemplateInfo<'tu>,
        fn_bindings: &[Option<BoundClass<'tu>>],
        cls_bindings: &[Option<BoundClass<'tu>>],
        depth: usize,
        visited: &mut HashSet<(String, String)>,
        steps: &mut Vec<TemplateStep>,
    ) {
        if depth >= 6 {
            return;
        }
        for fwd in &info.forwards {
            let callee_def = fwd.callee.get_definition().unwrap_or(fwd.callee);
            if !has_body(&callee_def) {
                continue;
            }
            let next_info = self.template_info(callee_def, &fwd.callee_usr);
            if next_info.member_calls.is_empty() && next_info.forwards.is_empty() {
                continue;
            }
            let mut next_arg_bindings: Vec<Option<BoundClass<'tu>>> =
                vec![None; fwd.arg_sources.len()];
            let mut next_fn_bindings: Vec<Option<BoundClass<'tu>>> =
                vec![None; next_info.fn_tp_count];
            let next_cls_bindings: Vec<Option<BoundClass<'tu>>> =
                vec![None; next_info.cls_tp_count];
            for (arg_idx, src) in fwd.arg_sources.iter().enumerate() {
                let bound = src.and_then(|s| match s {
                    ParamTypeSource::FnTp(i) => fn_bindings.get(i).and_then(|b| b.clone()),
                    ParamTypeSource::ClsTp(i) => cls_bindings.get(i).and_then(|b| b.clone()),
                });
                if let Some(b) = bound {
                    next_arg_bindings[arg_idx] = Some(b.clone());
                    if let Some(Some(ParamTypeSource::FnTp(ti))) =
                        next_info.param_sources.get(arg_idx)
                        && *ti < next_fn_bindings.len()
                        && next_fn_bindings[*ti].is_none()
                    {
                        next_fn_bindings[*ti] = Some(b);
                    }
                }
            }
            let next_key = template_binding_key(
                &next_fn_bindings,
                &next_cls_bindings,
                &next_arg_bindings,
                &next_info,
            );
            let targets = self.resolve_member_calls(
                &next_info,
                &next_fn_bindings,
                &next_cls_bindings,
                &next_arg_bindings,
            );
            steps.push(TemplateStep {
                from_usr: from_usr.to_string(),
                from_key: from_key.to_string(),
                to_usr: fwd.callee_usr.clone(),
                to_key: next_key.clone(),
                targets,
            });
            if visited.insert((fwd.callee_usr.clone(), next_key.clone())) {
                self.resolve_forwards(
                    &fwd.callee_usr,
                    &next_key,
                    &next_info,
                    &next_fn_bindings,
                    &next_cls_bindings,
                    depth + 1,
                    visited,
                    steps,
                );
            }
        }
    }

    fn resolve_member_calls(
        &mut self,
        info: &TemplateInfo<'tu>,
        fn_bindings: &[Option<BoundClass<'tu>>],
        cls_bindings: &[Option<BoundClass<'tu>>],
        arg_bindings: &[Option<BoundClass<'tu>>],
    ) -> Vec<TemplateTarget> {
        let mut out = Vec::new();
        for tmc in &info.member_calls {
            let bound = tmc
                .source
                .and_then(|s| match s {
                    ParamTypeSource::FnTp(i) => fn_bindings.get(i).and_then(|b| b.as_ref()),
                    ParamTypeSource::ClsTp(i) => cls_bindings.get(i).and_then(|b| b.as_ref()),
                })
                .or_else(|| tmc.arg_idx.and_then(|i| arg_bindings.get(i).and_then(|b| b.as_ref())));
            let Some(bound) = bound else { continue };
            if !self.in_repo(&bound.class) {
                continue;
            }
            let mut list = members(bound.class, &tmc.method, tmc.nargs, 0);
            let constant = tmc.constant || bound.constant;
            if constant && list.iter().any(|k| k.is_const_method()) {
                list.retain(|k| k.is_const_method());
            }
            for m in list {
                let dynamic = m.is_virtual_method() && tmc.by_ref_or_ptr;
                let m = origin(m);
                if is_function(m.get_kind())
                    && self.in_repo(&m)
                    && let Some(u) = m.get_usr()
                {
                    let target = TemplateTarget {
                        usr: u.0,
                        dynamic,
                    };
                    if !out.contains(&target) {
                        out.push(target);
                    }
                }
            }
        }
        out.sort();
        out.dedup();
        out
    }

    /// Collects and caches type-parameter receiver member calls and template forwarding calls in
    /// template definition `def`.
    fn template_info(&mut self, def: Entity<'tu>, usr: &str) -> TemplateInfo<'tu> {
        if let Some(cached) = self.template_infos.get(usr) {
            return cached.clone();
        }
        let fn_tps: Vec<String> = def
            .get_children()
            .into_iter()
            .filter(|c| c.get_kind() == EntityKind::TemplateTypeParameter)
            .map(|c| c.get_name().unwrap_or_default())
            .collect();
        let cls_tps: Vec<String> = def
            .get_semantic_parent()
            .filter(|p| {
                matches!(
                    p.get_kind(),
                    EntityKind::ClassTemplate | EntityKind::ClassTemplatePartialSpecialization
                )
            })
            .map(|p| {
                p.get_children()
                    .into_iter()
                    .filter(|c| c.get_kind() == EntityKind::TemplateTypeParameter)
                    .map(|c| c.get_name().unwrap_or_default())
                    .collect()
            })
            .unwrap_or_default();
        let lookup_tp = |name: &str| -> Option<ParamTypeSource> {
            fn_tps
                .iter()
                .position(|n| n == name)
                .map(ParamTypeSource::FnTp)
                .or_else(|| {
                    cls_tps
                        .iter()
                        .position(|n| n == name)
                        .map(ParamTypeSource::ClsTp)
                })
        };
        let parms: Vec<Entity<'tu>> = def
            .get_children()
            .into_iter()
            .filter(|c| c.get_kind() == EntityKind::ParmDecl)
            .collect();
        let param_sources: Vec<Option<ParamTypeSource>> = parms
            .iter()
            .map(|p| {
                p.get_type()
                    .and_then(peel_type_param_name)
                    .and_then(|n| lookup_tp(&n))
            })
            .collect();

        let mut call_exprs: Vec<Entity<'tu>> = Vec::new();
        def.visit_children(|c, _| {
            if c.get_kind() == EntityKind::CallExpr {
                call_exprs.push(c);
            }
            EntityVisitResult::Recurse
        });

        let mut member_calls = Vec::new();
        let mut forwards = Vec::new();
        for c in call_exprs {
            if c.get_reference().is_some() {
                continue;
            }
            let callee = c.get_children().into_iter().next();
            let nargs = call_nargs(&c, callee.as_ref());
            // Case 1: dependent member call on a template type parameter (`h.process()`, `p->f()`).
            if let Some(mref) = callee.filter(|k| k.get_kind() == EntityKind::MemberRefExpr) {
                if let Some(base) = mref.get_children().first()
                    && let Some(t) = base.get_type()
                    && class_of(t).is_none()
                    && is_type_param(t)
                    && let Some(method) = member_name(&mref)
                {
                    let source = peel_type_param_name(t).and_then(|n| lookup_tp(&n));
                    let arg_idx = base_param_index(base, &parms);
                    if source.is_some() || arg_idx.is_some() {
                        member_calls.push(TemplateMemberCall {
                            source,
                            arg_idx,
                            method,
                            nargs,
                            constant: is_const_object(t),
                            by_ref_or_ptr: base_is_ref_or_ptr(base, t),
                        });
                    }
                }
                continue;
            }
            // Case 2: dependent call forwarding a template type parameter to another repo template
            // function (`inner(h)`).
            let Some(candidates) = callee.as_ref().and_then(overload_set) else {
                continue;
            };
            let args = c.get_arguments().unwrap_or_default();
            let arg_sources: Vec<Option<ParamTypeSource>> = args
                .iter()
                .map(|a| {
                    a.get_type()
                        .and_then(peel_type_param_name)
                        .and_then(|n| lookup_tp(&n))
                })
                .collect();
            if arg_sources.iter().all(Option::is_none) {
                continue;
            }
            for cand in candidates {
                let cand = origin(cand);
                if cand.get_kind() == EntityKind::FunctionTemplate
                    && self.in_repo(&cand)
                    && takes(&cand, nargs)
                    && let Some(cu) = cand.get_usr()
                    && cu.0 != usr
                {
                    forwards.push(TemplateForward {
                        callee: cand,
                        callee_usr: cu.0,
                        arg_sources: arg_sources.clone(),
                    });
                }
            }
        }
        let info = TemplateInfo {
            fn_tp_count: fn_tps.len(),
            cls_tp_count: cls_tps.len(),
            param_sources,
            member_calls,
            forwards,
        };
        self.template_infos.insert(usr.to_string(), info.clone());
        info
    }

    /// Summary of whether `e`'s body always exits via `throw`, plus the repo function/constructor
    /// USRs called unconditionally before any normal exit (for cross-TU propagation).
    fn body_throw_summary(&mut self, e: &Entity) -> (bool, Vec<String>) {
        let Some(body) = function_body(e) else {
            return (false, Vec::new());
        };
        let mut seen = HashSet::new();
        if let Some(u) = e.get_usr() {
            seen.insert(u.0);
        }
        let flow = self.stmt_flow(&body, 0, &mut seen);
        let mut must_calls = Vec::new();
        if !flow.always_throws {
            self.stmt_must_calls(&body, &mut must_calls);
            dedup_preserve(&mut must_calls);
        }
        (flow.always_throws, must_calls)
    }

    /// Collects implicit scope-exit destructor candidates for automatic-storage local objects
    /// (and by-value parameters) in `e`.
    fn collect_implicit_dtors(&mut self, e: Entity, out: &mut Vec<ImplicitDtor>) {
        let Some(body) = function_body(&e) else {
            return;
        };
        let mut seen = HashSet::new();
        if let Some(u) = e.get_usr() {
            seen.insert(u.0);
        }
        let body_flow = self.stmt_flow(&body, 0, &mut seen);
        let mut body_must_calls = Vec::new();
        if !body_flow.always_throws && !body_flow.normal_exit {
            self.stmt_must_calls(&body, &mut body_must_calls);
            dedup_preserve(&mut body_must_calls);
        }
        // Direct by-value parameters of `e` are owned automatic objects whose construction already
        // finished in the caller.
        for child in e.get_children() {
            if child.get_kind() == EntityKind::ParmDecl
                && let Some(usr) = child
                    .get_type()
                    .and_then(owned_value_class)
                    .and_then(|c| self.user_destructor(c))
            {
                out.push(ImplicitDtor {
                    usr,
                    unwind_only: body_flow.always_throws,
                    init_calls: Vec::new(),
                    after_calls: body_must_calls.clone(),
                    at: at_of(&child),
                });
            }
        }
        self.walk_dtors_stmt(body, out);
    }

    fn walk_dtors_stmt(&mut self, stmt: Entity, out: &mut Vec<ImplicitDtor>) {
        match stmt.get_kind() {
            EntityKind::CompoundStmt => {
                let stmts = stmt.get_children();
                for (i, s) in stmts.iter().enumerate() {
                    if s.get_kind() == EntityKind::DeclStmt {
                        let vars: Vec<Entity> = s
                            .get_children()
                            .into_iter()
                            .filter(|c| c.get_kind() == EntityKind::VarDecl)
                            .collect();
                        let mut stopped = false;
                        for (vi, var) in vars.iter().enumerate() {
                            let mut seen = HashSet::new();
                            let init_throws = self.var_init_always_throws(var, 0, &mut seen);
                            // Recurse into any lambdas inside the initializer even if outer init
                            // doesn't produce an automatic destructor.
                            self.walk_dtors_lambdas(*var, out);
                            if init_throws {
                                stopped = true;
                                break;
                            }
                            if is_automatic_var(var)
                                && let Some(usr) = var
                                    .get_type()
                                    .and_then(owned_value_class)
                                    .and_then(|c| self.user_destructor(c))
                            {
                                let mut init_calls = Vec::new();
                                self.var_init_must_calls(var, &mut init_calls);
                                dedup_preserve(&mut init_calls);
                                let (unwind_only, after_calls) =
                                    self.after_scope_throw_info(&vars[vi + 1..], &stmts[i + 1..]);
                                out.push(ImplicitDtor {
                                    usr,
                                    unwind_only,
                                    init_calls,
                                    after_calls,
                                    at: at_of(var),
                                });
                            }
                        }
                        if stopped {
                            break;
                        }
                        continue;
                    }
                    self.walk_dtors_stmt(*s, out);
                    let mut seen = HashSet::new();
                    if !self.stmt_flow(s, 0, &mut seen).falls_through {
                        break;
                    }
                }
            }
            EntityKind::TryStmt => {
                for c in stmt.get_children() {
                    self.walk_dtors_stmt(c, out);
                }
            }
            EntityKind::CatchStmt => {
                let kids = stmt.get_children();
                let body = kids.iter().rfind(|c| !c.is_declaration()).copied();
                for c in &kids {
                    if is_automatic_var(c)
                        && let Some(usr) = c
                            .get_type()
                            .and_then(owned_value_class)
                            .and_then(|cls| self.user_destructor(cls))
                    {
                        let (unwind_only, after_calls) = match body {
                            Some(b) => self.after_scope_throw_info(&[], &[b]),
                            None => (false, Vec::new()),
                        };
                        out.push(ImplicitDtor {
                            usr,
                            unwind_only,
                            init_calls: Vec::new(),
                            after_calls,
                            at: at_of(c),
                        });
                    }
                }
                if let Some(b) = body {
                    self.walk_dtors_stmt(b, out);
                }
            }
            EntityKind::IfStmt
            | EntityKind::WhileStmt
            | EntityKind::ForStmt
            | EntityKind::DoStmt
            | EntityKind::SwitchStmt
            | EntityKind::ForRangeStmt => {
                let kids = stmt.get_children();
                for (i, c) in kids.iter().enumerate() {
                    match c.get_kind() {
                        EntityKind::DeclStmt => {
                            let vars: Vec<Entity> = c
                                .get_children()
                                .into_iter()
                                .filter(|v| v.get_kind() == EntityKind::VarDecl)
                                .collect();
                            for var in vars {
                                let mut seen = HashSet::new();
                                self.walk_dtors_lambdas(var, out);
                                if self.var_init_always_throws(&var, 0, &mut seen) {
                                    break;
                                }
                                if is_automatic_var(&var)
                                    && let Some(usr) = var
                                        .get_type()
                                        .and_then(owned_value_class)
                                        .and_then(|cls| self.user_destructor(cls))
                                {
                                    let mut init_calls = Vec::new();
                                    self.var_init_must_calls(&var, &mut init_calls);
                                    dedup_preserve(&mut init_calls);
                                    out.push(ImplicitDtor {
                                        usr,
                                        unwind_only: false,
                                        init_calls,
                                        after_calls: Vec::new(),
                                        at: at_of(&var),
                                    });
                                }
                            }
                        }
                        EntityKind::VarDecl => {
                            let mut seen = HashSet::new();
                            self.walk_dtors_lambdas(*c, out);
                            if !self.var_init_always_throws(c, 0, &mut seen)
                                && is_automatic_var(c)
                                && let Some(usr) = c
                                    .get_type()
                                    .and_then(owned_value_class)
                                    .and_then(|cls| self.user_destructor(cls))
                            {
                                let mut init_calls = Vec::new();
                                self.var_init_must_calls(c, &mut init_calls);
                                dedup_preserve(&mut init_calls);
                                // For `if (Guard g = ...; cond) body`, remaining children aren't
                                // guaranteed to throw unless both branches do; conservative normal.
                                let _ = i;
                                out.push(ImplicitDtor {
                                    usr,
                                    unwind_only: false,
                                    init_calls,
                                    after_calls: Vec::new(),
                                    at: at_of(c),
                                });
                            }
                        }
                        _ => self.walk_dtors_stmt(*c, out),
                    }
                }
            }
            EntityKind::LambdaExpr => {
                if let Some(body) = function_body(&stmt) {
                    self.walk_dtors_stmt(body, out);
                }
            }
            _ => {
                if stmt.is_statement() {
                    for c in stmt.get_children() {
                        self.walk_dtors_stmt(c, out);
                    }
                } else {
                    self.walk_dtors_lambdas(stmt, out);
                }
            }
        }
    }

    fn walk_dtors_lambdas(&mut self, expr: Entity, out: &mut Vec<ImplicitDtor>) {
        let mut lambdas = Vec::new();
        expr.visit_children(|c, _| {
            if c.get_kind() == EntityKind::LambdaExpr {
                lambdas.push(c);
                EntityVisitResult::Continue
            } else {
                EntityVisitResult::Recurse
            }
        });
        for lam in lambdas {
            if let Some(body) = function_body(&lam) {
                self.walk_dtors_stmt(body, out);
            }
        }
    }

    /// Analyzes the remaining variable declarations in the same `DeclStmt` plus the remaining
    /// statements in the same `CompoundStmt` after an object finishes construction.
    fn after_scope_throw_info(
        &mut self,
        rem_vars: &[Entity],
        rem_stmts: &[Entity],
    ) -> (bool, Vec<String>) {
        let mut seen = HashSet::new();
        let mut falls_through = true;
        let mut normal_exit = false;
        let mut after_calls = Vec::new();
        for var in rem_vars {
            if !falls_through {
                break;
            }
            if self.var_init_always_throws(var, 0, &mut seen) {
                falls_through = false;
                break;
            }
            if !normal_exit {
                self.var_init_must_calls(var, &mut after_calls);
            }
        }
        for s in rem_stmts {
            if !falls_through {
                break;
            }
            let f = self.stmt_flow(s, 0, &mut seen);
            if !normal_exit && !f.normal_exit {
                self.stmt_must_calls(s, &mut after_calls);
            }
            normal_exit |= f.normal_exit;
            falls_through = f.falls_through;
        }
        let always_throws = !falls_through && !normal_exit;
        if always_throws || normal_exit {
            after_calls.clear();
        } else {
            dedup_preserve(&mut after_calls);
        }
        (always_throws, after_calls)
    }

    /// Finds the user-declared (non-defaulted, non-deleted) destructor declared directly on
    /// concrete class `class` (or its primary class template), when declared in the repository.
    fn user_destructor(&mut self, class: Entity) -> Option<String> {
        let def = class.get_definition().unwrap_or(class);
        let dtor = find_destructor(def).or_else(|| {
            let primary = origin(def);
            (primary != def).then(|| find_destructor(primary)).flatten()
        })?;
        let dtor = origin(dtor);
        if !self.in_repo(&dtor) {
            return None;
        }
        dtor.get_usr().map(|u| u.0)
    }

    fn stmt_flow(&mut self, stmt: &Entity, depth: usize, seen: &mut HashSet<String>) -> Flow {
        match stmt.get_kind() {
            EntityKind::ThrowExpr => Flow::ALWAYS_THROWS,
            EntityKind::ReturnStmt => {
                if stmt
                    .get_children()
                    .iter()
                    .any(|c| self.expr_always_throws(c, depth, seen))
                {
                    Flow::ALWAYS_THROWS
                } else {
                    Flow::NORMAL_EXIT
                }
            }
            EntityKind::BreakStmt | EntityKind::ContinueStmt | EntityKind::GotoStmt => {
                Flow::NORMAL_EXIT
            }
            EntityKind::CompoundStmt => {
                let mut ft = true;
                let mut ne = false;
                for c in stmt.get_children() {
                    if !ft {
                        break;
                    }
                    let cf = self.stmt_flow(&c, depth, seen);
                    ne |= cf.normal_exit;
                    ft = cf.falls_through;
                }
                Flow {
                    falls_through: ft,
                    normal_exit: ne,
                    always_throws: !ft && !ne,
                }
            }
            EntityKind::IfStmt => {
                let kids = stmt.get_children();
                let (cond, then_s, else_s) = match kids.len() {
                    0 => (None, None, None),
                    1 => (Some(kids[0]), None, None),
                    2 => (Some(kids[0]), Some(kids[1]), None),
                    3 => (Some(kids[0]), Some(kids[1]), Some(kids[2])),
                    n => (Some(kids[n - 3]), Some(kids[n - 2]), Some(kids[n - 1])),
                };
                if cond.is_some_and(|c| self.expr_always_throws(&c, depth, seen)) {
                    return Flow::ALWAYS_THROWS;
                }
                let tf = then_s.map_or(Flow::FALL_THROUGH, |t| self.stmt_flow(&t, depth, seen));
                let ef = else_s.map_or(Flow::FALL_THROUGH, |e| self.stmt_flow(&e, depth, seen));
                Flow {
                    falls_through: tf.falls_through || ef.falls_through,
                    normal_exit: tf.normal_exit || ef.normal_exit,
                    always_throws: tf.always_throws && ef.always_throws,
                }
            }
            EntityKind::TryStmt => {
                let kids = stmt.get_children();
                let Some(try_body) = kids.first() else {
                    return Flow::FALL_THROUGH;
                };
                let bf = self.stmt_flow(try_body, depth, seen);
                let catches: Vec<Entity> = kids
                    .iter()
                    .skip(1)
                    .copied()
                    .filter(|c| c.get_kind() == EntityKind::CatchStmt)
                    .collect();
                if catches.is_empty() {
                    return bf;
                }
                let catch_flows: Vec<Flow> = catches
                    .iter()
                    .map(|c| {
                        c.get_children()
                            .into_iter()
                            .rfind(|k| !k.is_declaration())
                            .map_or(Flow::FALL_THROUGH, |b| self.stmt_flow(&b, depth, seen))
                    })
                    .collect();
                let any_ft = catch_flows.iter().any(|f| f.falls_through);
                let any_ne = catch_flows.iter().any(|f| f.normal_exit);
                let all_throw = catch_flows.iter().all(|f| f.always_throws);
                Flow {
                    falls_through: bf.falls_through || any_ft,
                    normal_exit: bf.normal_exit || any_ne,
                    always_throws: bf.always_throws && all_throw,
                }
            }
            EntityKind::DeclStmt => {
                for c in stmt.get_children() {
                    if c.get_kind() == EntityKind::VarDecl
                        && self.var_init_always_throws(&c, depth, seen)
                    {
                        return Flow::ALWAYS_THROWS;
                    }
                }
                Flow::FALL_THROUGH
            }
            EntityKind::NullStmt => Flow::FALL_THROUGH,
            EntityKind::WhileStmt
            | EntityKind::ForStmt
            | EntityKind::DoStmt
            | EntityKind::SwitchStmt
            | EntityKind::ForRangeStmt => Flow::FALL_THROUGH,
            _ => {
                if self.expr_always_throws(stmt, depth, seen) {
                    Flow::ALWAYS_THROWS
                } else {
                    Flow::FALL_THROUGH
                }
            }
        }
    }

    fn var_init_always_throws(
        &mut self,
        var: &Entity,
        depth: usize,
        seen: &mut HashSet<String>,
    ) -> bool {
        var.get_children()
            .iter()
            .filter(|c| c.is_expression())
            .any(|c| self.expr_always_throws(c, depth, seen))
    }

    fn expr_always_throws(
        &mut self,
        expr: &Entity,
        depth: usize,
        seen: &mut HashSet<String>,
    ) -> bool {
        match expr.get_kind() {
            EntityKind::ThrowExpr => true,
            EntityKind::LambdaExpr => false,
            EntityKind::ConditionalOperator => {
                let kids = expr.get_children();
                if kids.first().is_some_and(|c| self.expr_always_throws(c, depth, seen)) {
                    return true;
                }
                kids.len() >= 3
                    && self.expr_always_throws(&kids[1], depth, seen)
                    && self.expr_always_throws(&kids[2], depth, seen)
            }
            EntityKind::BinaryOperator => {
                // Only LHS is unconditionally evaluated (avoids short-circuiting `&&`/`||`).
                expr.get_children()
                    .first()
                    .is_some_and(|c| self.expr_always_throws(c, depth, seen))
            }
            EntityKind::CallExpr => {
                if expr
                    .get_children()
                    .iter()
                    .any(|c| self.expr_always_throws(c, depth, seen))
                {
                    return true;
                }
                if depth >= 6 {
                    return false;
                }
                let Some(r) = expr.get_reference() else {
                    return false;
                };
                if !is_function(r.get_kind()) {
                    return false;
                }
                let def = r.get_definition().unwrap_or(r);
                if !has_body(&def) {
                    return false;
                }
                let Some(usr) = origin(def).get_usr() else {
                    return false;
                };
                if !seen.insert(usr.0.clone()) {
                    return false;
                }
                let res = function_body(&def)
                    .is_some_and(|b| self.stmt_flow(&b, depth + 1, seen).always_throws);
                seen.remove(&usr.0);
                res
            }
            _ => expr
                .get_children()
                .iter()
                .filter(|c| c.is_expression())
                .any(|c| self.expr_always_throws(c, depth, seen)),
        }
    }

    fn var_init_must_calls(&mut self, var: &Entity, out: &mut Vec<String>) {
        for c in var.get_children() {
            if c.is_expression() {
                self.expr_must_calls(&c, out);
            }
        }
    }

    fn stmt_must_calls(&mut self, stmt: &Entity, out: &mut Vec<String>) {
        match stmt.get_kind() {
            EntityKind::CompoundStmt => {
                let mut seen = HashSet::new();
                for c in stmt.get_children() {
                    let f = self.stmt_flow(&c, 0, &mut seen);
                    if !f.normal_exit {
                        self.stmt_must_calls(&c, out);
                    }
                    if f.normal_exit || !f.falls_through {
                        break;
                    }
                }
            }
            EntityKind::DeclStmt => {
                for c in stmt.get_children() {
                    if c.get_kind() == EntityKind::VarDecl {
                        self.var_init_must_calls(&c, out);
                    }
                }
            }
            EntityKind::IfStmt => {
                // Only the condition runs unconditionally.
                if let Some(cond) = stmt.get_children().first() {
                    self.expr_must_calls(cond, out);
                }
            }
            EntityKind::ReturnStmt => {
                for c in stmt.get_children() {
                    if c.is_expression() {
                        self.expr_must_calls(&c, out);
                    }
                }
            }
            EntityKind::TryStmt
            | EntityKind::WhileStmt
            | EntityKind::ForStmt
            | EntityKind::DoStmt
            | EntityKind::SwitchStmt
            | EntityKind::ForRangeStmt
            | EntityKind::BreakStmt
            | EntityKind::ContinueStmt
            | EntityKind::GotoStmt
            | EntityKind::NullStmt => {}
            _ => {
                if stmt.is_expression() {
                    self.expr_must_calls(stmt, out);
                }
            }
        }
    }

    fn expr_must_calls(&mut self, expr: &Entity, out: &mut Vec<String>) {
        match expr.get_kind() {
            EntityKind::LambdaExpr => {}
            EntityKind::ConditionalOperator | EntityKind::BinaryOperator => {
                if let Some(lhs) = expr.get_children().first() {
                    self.expr_must_calls(lhs, out);
                }
            }
            EntityKind::CallExpr => {
                for c in expr.get_children() {
                    if c.is_expression() {
                        self.expr_must_calls(&c, out);
                    }
                }
                if let Some(r) = expr.get_reference()
                    && is_function(r.get_kind())
                    && !r.is_copy_constructor()
                    && !r.is_move_constructor()
                {
                    let r = origin(r);
                    if self.in_repo(&r)
                        && let Some(usr) = r.get_usr()
                    {
                        out.push(usr.0);
                    }
                }
            }
            _ => {
                for c in expr.get_children() {
                    if c.is_expression() {
                        self.expr_must_calls(&c, out);
                    }
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Flow {
    falls_through: bool,
    normal_exit: bool,
    always_throws: bool,
}

impl Flow {
    const FALL_THROUGH: Self = Self {
        falls_through: true,
        normal_exit: false,
        always_throws: false,
    };
    const NORMAL_EXIT: Self = Self {
        falls_through: false,
        normal_exit: true,
        always_throws: false,
    };
    const ALWAYS_THROWS: Self = Self {
        falls_through: false,
        normal_exit: false,
        always_throws: true,
    };
}

fn at_of(e: &Entity) -> At {
    e.get_location().map(|l| l.get_expansion_location()).map_or(
        At { line: 0, col: 0 },
        |l| At {
            line: l.line,
            col: l.column,
        },
    )
}

fn function_body<'tu>(e: &Entity<'tu>) -> Option<Entity<'tu>> {
    e.get_children()
        .into_iter()
        .find(|c| matches!(c.get_kind(), EntityKind::CompoundStmt | EntityKind::TryStmt))
}

fn dedup_preserve(list: &mut Vec<String>) {
    let mut seen = HashSet::new();
    list.retain(|s| seen.insert(s.clone()));
}

fn is_automatic_var(e: &Entity) -> bool {
    e.get_kind() == EntityKind::VarDecl
        && e.get_tls_kind().is_none()
        && matches!(
            e.get_storage_class(),
            None | Some(StorageClass::None | StorageClass::Auto | StorageClass::Register)
        )
}

fn find_destructor<'tu>(owner: Entity<'tu>) -> Option<Entity<'tu>> {
    owner.get_children().into_iter().find(|c| {
        c.get_kind() == EntityKind::Destructor && !c.is_defaulted() && !is_deleted_decl(c)
    })
}

fn is_deleted_decl(e: &Entity) -> bool {
    if has_body(e) {
        return false;
    }
    let Some(range) = e.get_range() else {
        return false;
    };
    let tokens: Vec<String> = range
        .tokenize()
        .into_iter()
        .map(|t| t.get_spelling())
        .collect();
    tokens.windows(2).any(|w| w[0] == "=" && w[1] == "delete")
}

/// The concrete class owned by value by type `t` (unwrapping typedefs, elaborated types, and
/// arrays, but NEVER pointers or references).
fn owned_value_class<'tu>(mut t: clang::Type<'tu>) -> Option<Entity<'tu>> {
    for _ in 0..TYPE_DEPTH {
        use clang::TypeKind as K;
        match t.get_kind() {
            K::Pointer | K::LValueReference | K::RValueReference => return None,
            K::ConstantArray | K::IncompleteArray | K::VariableArray => {
                t = t.get_element_type()?;
                continue;
            }
            _ => {}
        }
        let d = t.get_declaration()?;
        match d.get_kind() {
            EntityKind::TypedefDecl | EntityKind::TypeAliasDecl => {
                t = d.get_typedef_underlying_type()?;
            }
            k if is_class(k) => return Some(d),
            _ => return None,
        }
    }
    None
}

fn bound_class_of<'tu>(t: clang::Type<'tu>) -> Option<BoundClass<'tu>> {
    let class = class_of(t)?;
    let def = class.get_definition().unwrap_or(class);
    let usr = origin(def).get_usr()?.0;
    Some(BoundClass {
        class: def,
        usr,
        constant: is_const_object(t),
    })
}

fn template_binding_key(
    fn_bindings: &[Option<BoundClass>],
    cls_bindings: &[Option<BoundClass>],
    arg_bindings: &[Option<BoundClass>],
    info: &TemplateInfo,
) -> String {
    let mut parts = Vec::new();
    for (i, b) in fn_bindings.iter().enumerate() {
        let val = b.as_ref().map_or("_", |x| x.usr.as_str());
        let cv = if b.as_ref().is_some_and(|x| x.constant) {
            ":const"
        } else {
            ""
        };
        parts.push(format!("f{i}={val}{cv}"));
    }
    for (i, b) in cls_bindings.iter().enumerate() {
        let val = b.as_ref().map_or("_", |x| x.usr.as_str());
        let cv = if b.as_ref().is_some_and(|x| x.constant) {
            ":const"
        } else {
            ""
        };
        parts.push(format!("c{i}={val}{cv}"));
    }
    if parts.is_empty() || info.member_calls.iter().any(|m| m.source.is_none()) {
        for (i, b) in arg_bindings.iter().enumerate() {
            let val = b.as_ref().map_or("_", |x| x.usr.as_str());
            parts.push(format!("a{i}={val}"));
        }
    }
    parts.join(",")
}

fn call_nargs(c: &Entity, callee: Option<&Entity>) -> usize {
    c.get_arguments().map_or_else(
        || {
            let kids = c.get_children();
            let skip = usize::from(callee.is_some_and(|k| k.is_expression()));
            kids.iter().skip(skip).filter(|k| k.is_expression()).count()
        },
        |a| a.len(),
    )
}

/// The template type parameter name peeled from a dependent type (`const Handler&` -> `"Handler"`).
fn peel_type_param_name(mut t: clang::Type) -> Option<String> {
    use clang::TypeKind as K;
    for _ in 0..TYPE_DEPTH {
        match t.get_kind() {
            K::Pointer | K::LValueReference | K::RValueReference => {
                t = t.get_pointee_type()?;
            }
            K::Unexposed | K::Dependent => {
                if t.get_declaration().is_some() {
                    return None;
                }
                let raw = t.get_display_name();
                let ident = raw
                    .split_whitespace()
                    .find(|w| !matches!(*w, "const" | "volatile" | "typename" | "struct" | "class"))?;
                let ident = ident.trim_end_matches(['&', '*']);
                if !ident.is_empty()
                    && ident.chars().all(|c| c.is_alphanumeric() || c == '_')
                    && ident.chars().next().is_some_and(|c| !c.is_ascii_digit())
                {
                    return Some(ident.to_string());
                }
                return None;
            }
            _ => return None,
        }
    }
    None
}

fn base_param_index(base: &Entity, parms: &[Entity]) -> Option<usize> {
    let mut cur = *base;
    for _ in 0..4 {
        if !matches!(cur.get_kind(), EntityKind::UnexposedExpr | EntityKind::ParenExpr) {
            break;
        }
        match cur.get_children().into_iter().next() {
            Some(next) => cur = next,
            None => break,
        }
    }
    if cur.get_kind() != EntityKind::DeclRefExpr {
        return None;
    }
    let r = cur.get_reference()?;
    if r.get_kind() != EntityKind::ParmDecl {
        return None;
    }
    parms.iter().position(|p| p == &r)
}

fn base_is_ref_or_ptr(base: &Entity, t: clang::Type) -> bool {
    use clang::TypeKind as K;
    if matches!(t.get_kind(), K::Pointer | K::LValueReference | K::RValueReference) {
        return true;
    }
    let mut cur = *base;
    for _ in 0..4 {
        if !matches!(cur.get_kind(), EntityKind::UnexposedExpr | EntityKind::ParenExpr) {
            break;
        }
        match cur.get_children().into_iter().next() {
            Some(next) => cur = next,
            None => break,
        }
    }
    if matches!(cur.get_kind(), EntityKind::DeclRefExpr | EntityKind::MemberRefExpr)
        && let Some(r) = cur.get_reference()
        && let Some(rt) = r.get_type()
    {
        return matches!(
            rt.get_kind(),
            K::Pointer | K::LValueReference | K::RValueReference
        );
    }
    false
}

/// What a dependent call in a template names, found from the types written in the template
/// (C3-2). libclang does not show the bodies of instantiations, so the class a type names is
/// looked up as written: its primary template's members.
enum Dependent<'tu> {
    /// the class's methods (or constructors) of that name and number of arguments
    Candidates(Vec<Entity<'tu>>),
    /// names no function: a conversion to a builtin type, a template parameter, an aggregate, or
    /// an operator on builtin types
    Conversion,
    /// a member of a class outside the repository
    Outside,
    /// a member call on an object of a template parameter's type
    TypeParam,
    Unknown,
}

const TYPE_DEPTH: usize = 8;

impl<'tu> Walker<'_, 'tu> {
    /// The functions a dependent call `c` in function `around` can mean, by the types written:
    /// `s.size()` on a `basic_string_view<Char>` names that template's `size` methods,
    /// `view<Char>(p, n)` its constructors.
    fn dependent(
        &mut self,
        c: &Entity<'tu>,
        callee: Option<&Entity<'tu>>,
        around: &Entity<'tu>,
    ) -> Dependent<'tu> {
        // libclang counts the arguments of a call, not of a dependent construction
        // (`Action<F>(p)`): those are the expressions after the type
        let nargs = c.get_arguments().map_or_else(
            || {
                let kids = c.get_children();
                let skip = usize::from(callee.is_some_and(|k| k.is_expression()));
                kids.iter().skip(skip).filter(|k| k.is_expression()).count()
            },
            |a| a.len(),
        );
        // an operator on operands of builtin types (`node_ != nullptr` with a `Node*`): no
        // function. On a class or a parameter's type it stays unknown: which `operator==`
        // runs depends on the instantiation
        let kids = c.get_children();
        if let Some(op) = kids.iter().position(|k| {
            k.get_reference().is_some_and(|r| {
                r.get_kind() == EntityKind::OverloadedDeclRef
                    && r.get_name().is_some_and(|n| n.starts_with("operator"))
            })
        }) && op > 0
        {
            let operands: Vec<&Entity> = kids
                .iter()
                .enumerate()
                .filter(|(i, k)| *i != op && k.is_expression())
                .map(|(_, k)| k)
                .collect();
            if !operands.is_empty()
                && operands
                    .iter()
                    .all(|k| k.get_type().is_some_and(is_builtin_operand))
            {
                return Dependent::Conversion;
            }
            if operands
                .iter()
                .any(|k| k.get_type().is_some_and(is_type_param))
            {
                return Dependent::TypeParam;
            }
            return Dependent::Unknown;
        }
        // a member call: `x.f(…)`, `p->f(…)`, `f(…)` on this
        if let Some(callee) = callee.filter(|k| k.get_kind() == EntityKind::MemberRefExpr) {
            if let Some(list) = callee
                .get_reference()
                .filter(|r| r.get_kind() == EntityKind::OverloadedDeclRef)
                .and_then(|r| r.get_overloaded_declarations())
                .filter(|l| !l.is_empty())
            {
                return Dependent::Candidates(list);
            }
            let Some(name) = member_name(callee) else {
                return Dependent::Unknown;
            };
            // a const object (`const view<Char>& s`, `this` in a const method) only takes const
            // methods
            let (class, constant) = match callee.get_children().first() {
                Some(base) => {
                    let Some(t) = base.get_type() else {
                        return Dependent::Unknown;
                    };
                    match class_of(t) {
                        Some(d) => (d, is_const_object(t)),
                        None if is_type_param(t) => return Dependent::TypeParam,
                        None => return Dependent::Unknown,
                    }
                }
                // implicit `this`: the class of the method around the call
                None => match around.get_semantic_parent() {
                    Some(p) if is_class(p.get_kind()) => (p, around.is_const_method()),
                    _ => return Dependent::Unknown,
                },
            };
            if !self.in_repo(&class) {
                return Dependent::Outside;
            }
            let mut list = members(class, &name, nargs, 0);
            if constant && list.iter().any(|k| k.is_const_method()) {
                list.retain(|k| k.is_const_method());
            }
            return if list.is_empty() {
                Dependent::Unknown
            } else {
                Dependent::Candidates(list)
            };
        }
        // a construction or a conversion: `T(x)`, `char(c)`, `view<Char>(p, n)`, `S<T>{a, b}`
        let Some(t) = c.get_type() else {
            return Dependent::Unknown;
        };
        if t.get_kind() == clang::TypeKind::Dependent {
            return Dependent::Unknown;
        }
        let first = c
            .get_range()
            .and_then(|r| r.tokenize().first().map(|t| t.get_spelling()));
        if first.as_deref().is_some_and(is_builtin_type_word) {
            return Dependent::Conversion;
        }
        let Some(class) = class_of(t) else {
            return if is_type_param(t) {
                Dependent::Conversion
            } else {
                Dependent::Unknown
            };
        };
        if !self.in_repo(&class) {
            return Dependent::Outside;
        }
        let all = constructors(class);
        if all.is_empty() {
            return Dependent::Conversion;
        }
        let list: Vec<Entity> = all
            .into_iter()
            .filter(|k| !k.is_copy_constructor() && !k.is_move_constructor())
            .filter(|k| takes(k, nargs))
            .collect();
        if list.is_empty() {
            Dependent::Unknown
        } else {
            Dependent::Candidates(list)
        }
    }
}

fn is_class(k: EntityKind) -> bool {
    matches!(
        k,
        EntityKind::ClassDecl
            | EntityKind::StructDecl
            | EntityKind::UnionDecl
            | EntityKind::ClassTemplate
            | EntityKind::ClassTemplatePartialSpecialization
    )
}

/// The class (or class template) a type names: through pointers, references, typedefs and
/// `Elaborated` types. A specialization of a class template that is still dependent names the
/// template.
fn class_of<'tu>(mut t: clang::Type<'tu>) -> Option<Entity<'tu>> {
    for _ in 0..TYPE_DEPTH {
        use clang::TypeKind as K;
        if matches!(
            t.get_kind(),
            K::Pointer | K::LValueReference | K::RValueReference
        ) {
            t = t.get_pointee_type()?;
            continue;
        }
        let d = t.get_declaration()?;
        match d.get_kind() {
            EntityKind::TypedefDecl | EntityKind::TypeAliasDecl => {
                t = d.get_typedef_underlying_type()?;
            }
            k if is_class(k) => return Some(d),
            _ => return None,
        }
    }
    None
}

/// Whether an object of type `t` (or the one it points or refers to) is const.
fn is_const_object(mut t: clang::Type) -> bool {
    use clang::TypeKind as K;
    // the pointer's own `const` (`T* const p`) does not make the object const
    for _ in 0..TYPE_DEPTH {
        match t.get_kind() {
            K::Pointer | K::LValueReference | K::RValueReference => match t.get_pointee_type() {
                Some(p) => t = p,
                None => return false,
            },
            _ => return t.is_const_qualified(),
        }
    }
    false
}

/// A type that is (a pointer or reference to) a template's type parameter: nothing written says
/// what it is.
fn is_type_param(mut t: clang::Type) -> bool {
    use clang::TypeKind as K;
    for _ in 0..TYPE_DEPTH {
        match t.get_kind() {
            K::Pointer | K::LValueReference | K::RValueReference => match t.get_pointee_type() {
                Some(p) => t = p,
                None => return false,
            },
            K::Unexposed => return t.get_declaration().is_none(),
            _ => return false,
        }
    }
    false
}

/// The member a dependent member expression names (`s.size`, `p->template get<T>`): libclang
/// gives it no name, so it is read from the tokens after the object's.
fn member_name(callee: &Entity) -> Option<String> {
    let all = callee.get_range()?.tokenize();
    let skip = match callee.get_children().first() {
        Some(base) => base.get_range()?.tokenize().len(),
        None => 0,
    };
    let mut rest = all.iter().skip(skip).map(|t| t.get_spelling());
    loop {
        let w = rest.next()?;
        match w.as_str() {
            "." | "->" | "template" => continue,
            _ if w.chars().all(|c| c.is_alphanumeric() || c == '_')
                && w.chars().next().is_some_and(|c| !c.is_ascii_digit()) =>
            {
                // a qualified member (`x.Base::f`) is left to the unknown
                return match rest.next().as_deref() {
                    Some("::") => None,
                    _ => Some(w),
                };
            }
            _ => return None,
        }
    }
}

/// The methods named `name` that take `nargs` arguments in `class`, else in its bases (a name
/// found in the class hides the bases').
fn members<'tu>(class: Entity<'tu>, name: &str, nargs: usize, depth: usize) -> Vec<Entity<'tu>> {
    if depth > TYPE_DEPTH {
        return Vec::new();
    }
    let mut named = Vec::new();
    let mut bases = Vec::new();
    for k in class.get_children() {
        match k.get_kind() {
            EntityKind::Method | EntityKind::FunctionTemplate | EntityKind::ConversionFunction
                if k.get_name().as_deref() == Some(name) =>
            {
                named.push(k)
            }
            EntityKind::BaseSpecifier => bases.push(k),
            _ => {}
        }
    }
    if !named.is_empty() {
        return named.into_iter().filter(|k| takes(k, nargs)).collect();
    }
    let mut out = Vec::new();
    for b in bases {
        if let Some(d) = b.get_type().and_then(class_of) {
            out.extend(members(d, name, nargs, depth + 1));
        }
    }
    out
}

/// The constructors written in `class` (constructor templates too).
fn constructors(class: Entity) -> Vec<Entity> {
    class
        .get_children()
        .into_iter()
        .filter(|k| {
            k.get_kind() == EntityKind::Constructor
                || (k.get_kind() == EntityKind::FunctionTemplate
                    && k.get_template_kind() == Some(EntityKind::Constructor))
        })
        .collect()
}

/// Whether function `f` can take `n` arguments: between its parameters without and with
/// defaults, or any number for `...` and parameter packs.
fn takes(f: &Entity, n: usize) -> bool {
    let params: Vec<Entity> = f
        .get_children()
        .into_iter()
        .filter(|k| k.get_kind() == EntityKind::ParmDecl)
        .collect();
    if f.is_variadic()
        || params.iter().any(|p| {
            p.get_range()
                .is_some_and(|r| r.tokenize().iter().any(|t| t.get_spelling() == "..."))
        })
    {
        return true;
    }
    // a parameter with a default value has the value's expression under it
    let required = params
        .iter()
        .filter(|p| !p.get_children().iter().any(|k| k.is_expression()))
        .count();
    (required..=params.len()).contains(&n)
}

/// An operand a builtin operator takes: a pointer, `nullptr`, an enum or an arithmetic type.
fn is_builtin_operand(t: clang::Type) -> bool {
    use clang::TypeKind as K;
    matches!(
        t.get_canonical_type().get_kind(),
        K::Pointer
            | K::MemberPointer
            | K::Nullptr
            | K::Enum
            | K::Bool
            | K::CharS
            | K::CharU
            | K::SChar
            | K::UChar
            | K::WChar
            | K::Char16
            | K::Char32
            | K::Short
            | K::UShort
            | K::Int
            | K::UInt
            | K::Long
            | K::ULong
            | K::LongLong
            | K::ULongLong
            | K::Float
            | K::Double
            | K::LongDouble
    )
}

fn is_builtin_type_word(w: &str) -> bool {
    matches!(
        w,
        "char"
            | "wchar_t"
            | "char8_t"
            | "char16_t"
            | "char32_t"
            | "bool"
            | "short"
            | "int"
            | "long"
            | "signed"
            | "unsigned"
            | "float"
            | "double"
    )
}

/// A virtual call on an object that is not a pointer or reference (`Circle c; c.area()`,
/// a member `env_.f()` of class type): the object's own type is known, so it is not dynamic.
/// `clang_Cursor_isDynamicCall` says true for these too.
fn on_value_object(c: &Entity) -> bool {
    let Some(callee) = c.get_children().into_iter().next() else {
        return false;
    };
    if callee.get_kind() != EntityKind::MemberRefExpr {
        return false;
    }
    let Some(mut base) = callee.get_children().into_iter().next() else {
        return false;
    };
    // `UnexposedExpr` wraps implicit casts
    for _ in 0..4 {
        if base.get_kind() != EntityKind::UnexposedExpr {
            break;
        }
        match base.get_children().into_iter().next() {
            Some(b) => base = b,
            None => return false,
        }
    }
    if !matches!(
        base.get_kind(),
        EntityKind::DeclRefExpr | EntityKind::MemberRefExpr
    ) {
        return false;
    }
    let Some(d) = base.get_reference() else {
        return false;
    };
    if !matches!(
        d.get_kind(),
        EntityKind::VarDecl | EntityKind::ParmDecl | EntityKind::FieldDecl
    ) {
        return false;
    }
    d.get_type()
        .map(|t| t.get_canonical_type())
        .is_some_and(|t| t.get_kind() == clang::TypeKind::Record)
}

/// The declarations an unresolved name in a template can mean: the `OverloadedDeclRef` under the
/// callee expression (`f(x)`, `ns::f(x)`), not a member of a dependent object.
fn overload_set<'tu>(callee: &Entity<'tu>) -> Option<Vec<Entity<'tu>>> {
    let mut found = None;
    if callee.get_kind() == EntityKind::OverloadedDeclRef {
        return callee.get_overloaded_declarations();
    }
    if callee.get_kind() == EntityKind::MemberRefExpr {
        return None;
    }
    callee.visit_children(|c, _| match c.get_kind() {
        EntityKind::OverloadedDeclRef => {
            found = c.get_overloaded_declarations();
            EntityVisitResult::Break
        }
        EntityKind::MemberRefExpr | EntityKind::CallExpr => EntityVisitResult::Continue,
        _ => EntityVisitResult::Recurse,
    });
    found
}

/// The call as written up to its first `(` (`f`, `x.f`, `new T`), for the report.
fn called_name(c: &Entity) -> Option<String> {
    let tokens = c.get_range()?.tokenize();
    let words: Vec<String> = tokens
        .iter()
        .map(|t| t.get_spelling())
        .take_while(|t| t != "(")
        .take(8)
        .collect();
    let mut s = String::new();
    for w in &words {
        let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
        if word(s.chars().last()) && word(w.chars().next()) {
            s.push(' ');
        }
        s.push_str(w);
    }
    (!s.is_empty()).then_some(s)
}

/// A function's name without the template arguments clang writes on a class template's
/// constructor (`Box<T>` → `Box`); operators keep theirs.
fn plain_name(n: &str) -> String {
    if n.starts_with("operator") || n.starts_with("~operator") {
        return n.to_string();
    }
    match n.find('<') {
        Some(i) if n.ends_with('>') => n[..i].to_string(),
        _ => n.to_string(),
    }
}

fn arg_types(e: &Entity) -> Vec<String> {
    e.get_arguments()
        .unwrap_or_default()
        .iter()
        .map(|a| {
            a.get_type()
                .map(|t| t.get_display_name())
                .unwrap_or_default()
        })
        .collect()
}

fn overridden(e: &Entity) -> Vec<String> {
    e.get_overridden_methods()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|m| origin(m).get_usr().map(|u| u.0))
        .collect()
}

/// The named namespaces and classes around `e`, outermost first, and how many of them are
/// namespaces; whether one of them is an anonymous namespace; whether one is a class template.
fn scope_of(e: &Entity) -> (Vec<String>, usize, bool, bool) {
    let mut parts = Vec::new();
    let mut namespaces = 0;
    let mut anonymous = false;
    let mut template = false;
    let mut p = e.get_semantic_parent();
    while let Some(x) = p {
        match x.get_kind() {
            EntityKind::TranslationUnit => break,
            EntityKind::Namespace => match x.get_name() {
                Some(n) if !x.is_anonymous() => {
                    parts.push(n);
                    namespaces += 1;
                }
                _ => anonymous = true,
            },
            EntityKind::ClassTemplate | EntityKind::ClassTemplatePartialSpecialization => {
                template = true;
                if let Some(n) = x.get_name() {
                    parts.push(n);
                }
            }
            EntityKind::ClassDecl | EntityKind::StructDecl | EntityKind::UnionDecl => {
                if let Some(n) = x.get_name() {
                    parts.push(n);
                }
            }
            _ => {}
        }
        p = x.get_semantic_parent();
    }
    parts.reverse();
    (parts, namespaces, anonymous, template)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(file: &str, args: &[&str]) -> Unit {
        Unit {
            file: PathBuf::from(file),
            dir: PathBuf::from("."),
            args: args.iter().map(|s| (*s).to_string()).collect(),
        }
    }

    #[test]
    fn clang_args_disables_delayed_template_parsing_for_cpp_only() {
        let cpp = clang_args(&unit(
            "src/a.cpp",
            &["clang++", "-std=c++17", "-c", "src/a.cpp"],
        ));
        assert!(cpp.iter().any(|a| a == "-fno-delayed-template-parsing"));

        let c = clang_args(&unit("src/a.c", &["clang", "-std=c11", "-c", "src/a.c"]));
        assert!(!c.iter().any(|a| a == "-fno-delayed-template-parsing"));

        let forced_cpp = clang_args(&unit("src/a.c", &["clang++", "-x", "c++", "-c", "src/a.c"]));
        assert!(
            forced_cpp
                .iter()
                .any(|a| a == "-fno-delayed-template-parsing")
        );

        let explicit = clang_args(&unit(
            "src/a.cpp",
            &[
                "clang++",
                "-std=c++17",
                "-fdelayed-template-parsing",
                "-c",
                "src/a.cpp",
            ],
        ));
        assert!(explicit.iter().any(|a| a == "-fdelayed-template-parsing"));
        assert!(
            !explicit
                .iter()
                .any(|a| a == "-fno-delayed-template-parsing")
        );
    }

    #[test]
    fn uninstantiated_template_method_definition_is_parsed() {
        if crate::libclang_available().is_err() {
            return;
        }
        let dir =
            std::env::temp_dir().join(format!("atlas-cpp-delayed-tpl-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let header = dir.join("box.hpp");
        let source = dir.join("use.cpp");
        std::fs::write(
            &header,
            "namespace demo {\n\
             template <typename T>\n\
             class Box {\n\
              public:\n\
               T used() const { return v_; }\n\
               T unused(T fallback) const { return ok_ ? v_ : fallback; }\n\
               T& unused_ref() { return v_; }\n\
              private:\n\
               T v_;\n\
               bool ok_;\n\
             };\n\
             }\n",
        )
        .expect("write header");
        std::fs::write(
            &source,
            "#include \"box.hpp\"\n\
             int run() { demo::Box<int> b{}; return b.used(); }\n",
        )
        .expect("write source");

        let root = std::fs::canonicalize(&dir).expect("canonical");
        let scope = Scope {
            root: root.clone(),
            exclude: Vec::new(),
            generated: Vec::new(),
            public: Vec::new(),
        };
        let u = Unit {
            file: std::fs::canonicalize(&source).expect("canonical source"),
            dir: root.clone(),
            args: vec![
                "clang++".into(),
                "-std=c++17".into(),
                format!("-I{}", root.display()),
                "-c".into(),
                source.display().to_string(),
            ],
        };
        let parser = Parser::new().expect("libclang");
        let tu = parser.parse(&u, &scope);
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(tu.error_count, 0, "{:?}", tu.errors);
        let names: Vec<String> = tu
            .defs
            .iter()
            .map(|d| format!("{}::{}{}", d.scope.join("::"), d.name, d.params))
            .collect();
        assert!(
            names.iter().any(|n| n == "demo::Box::unused(T) const"),
            "missing uninstantiated Box::unused: {names:?}"
        );
        assert!(
            names.iter().any(|n| n == "demo::Box::unused_ref()"),
            "missing uninstantiated Box::unused_ref: {names:?}"
        );
    }
}
