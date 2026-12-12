//! One translation unit through libclang: the function definitions in repository files, the calls
//! in their bodies and the virtual methods they override. What a worker process sends back.
use crate::sfinae;
use atlas_extract::mono_ir::{self, Lang, UnitIr};
use clang::{
    Clang, Entity, EntityKind, EntityVisitResult, Index, Linkage, StorageClass, TemplateArgument,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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
    /// object output path(s) from the compilation database before flag normalization
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<PathBuf>,
}

/// What the parser is told about the repository.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Scope {
    /// the repository folder, normalized (canonical unless `symlinks_keep` is set)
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
    /// preserve symlink paths instead of resolving them via `std::fs::canonicalize`
    #[serde(default)]
    pub symlinks_keep: bool,
    /// extra source roots outside `root`, with optional label (`@label/...`)
    #[serde(default)]
    pub include_roots: Vec<(Option<String>, PathBuf)>,
    /// overlay directory shadowing files under `root` without mutating the base checkout
    #[serde(default)]
    pub overlay: Option<PathBuf>,
    /// generated Clang `-ivfsoverlay` YAML path for the active overlay
    #[serde(default)]
    pub vfs_overlay: Option<PathBuf>,
    /// Probed arguments restoring the default C++ search path under the VFS.
    #[serde(default)]
    pub vfs_cxx_tail: Vec<String>,
    /// explicit or probed Clang builtin resource directory (`-resource-dir`)
    #[serde(default)]
    pub clang_resource_dir: Option<PathBuf>,
    /// skip second-pass Clang LLVM IR (`mono_ir`) compilation for faster AST-only indexing
    #[serde(default)]
    pub no_ir: bool,
    /// optional comment labels prioritized for function summaries
    #[serde(default)]
    pub summary_labels: Option<Vec<String>>,
    /// custom C/C++ command registrar patterns (C8)
    #[serde(default)]
    pub command_registrars: Vec<atlas_extract::config::CommandRegistrar>,
    /// application variable definition/read patterns (C8)
    #[serde(default)]
    pub app_vars: Option<atlas_extract::config::AppVarConfig>,
    /// message emission patterns (C8)
    #[serde(default)]
    pub messages: Option<atlas_extract::config::MessageConfig>,
}

impl Scope {
    /// Normalizes a raw path according to this scope's symlink mode (always stripping Windows `\\?\`).
    pub fn normalize(&self, path: &Path) -> PathBuf {
        crate::paths::normalize_path(path, self.symlinks_keep)
    }

    /// Resolves a file path through the active overlay if an overlaid copy exists.
    pub fn resolve_disk_path(&self, path: &Path) -> PathBuf {
        crate::vfs::resolve_disk_path(&self.root, self.overlay.as_deref(), path)
    }

    /// Reads a source/header file through the active overlay when present.
    pub fn read_to_string(&self, path: &Path) -> std::io::Result<String> {
        std::fs::read_to_string(self.resolve_disk_path(path))
    }

    /// Checks whether a source/header file exists in either the overlay or the base checkout.
    pub fn exists(&self, path: &Path) -> bool {
        self.resolve_disk_path(path).is_file()
    }

    /// The path relative to the root (or an `--include-root` as `@label/...`) of a file inside
    /// scope and not excluded, with `/`. Normalizes `raw` internally according to `symlinks_keep`.
    pub fn relative(&self, raw: &Path) -> Option<String> {
        let norm = self.normalize(raw);
        let rel = if let Some(r) = crate::paths::relative_to(&self.root, &norm) {
            r
        } else {
            self.include_roots.iter().find_map(|(label, dir)| {
                let sub = crate::paths::relative_to(dir, &norm)?;
                if sub.is_empty() {
                    return None;
                }
                let prefix = crate::vfs::include_root_prefix(label.as_deref(), dir);
                Some(format!("{prefix}/{sub}"))
            })?
        };
        if rel.is_empty() || self.excluded(&rel) {
            return None;
        }
        Some(rel)
    }

    pub(crate) fn excluded(&self, rel: &str) -> bool {
        self.exclude.iter().any(|p| rel.starts_with(p.as_str()))
    }

    /// A file (relative to the root) among [`Scope::public`].
    pub fn is_public(&self, rel: &str) -> bool {
        self.public
            .iter()
            .any(|p| p == rel || (p.ends_with('/') && rel.starts_with(p.as_str())))
    }

    /// [`Scope::relative`] for a file whose functions are shown: not generated code.
    pub fn shown(&self, raw: &Path) -> Option<String> {
        self.relative(raw)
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

/// Static receiver before Clang's implicit derived-to-base conversion, and its value origin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receiver {
    #[serde(rename = "recv_slot")]
    pub origin: crate::poly::Origin,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recv_class: Option<String>,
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
    #[serde(flatten)]
    pub recv_slot: Option<Receiver>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) pending: Vec<crate::tpl_inst::PendingConstraint>,
    /// Name of the top-level macro whose expansion produced this call (A5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub macro_name: Option<String>,
    /// How many `for` / range-`for` / `while` / `do` statements of the body enclose the call.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub loop_depth: u32,
}

/// An automatic-storage object's scope-exit destructor candidate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImplicitDtor {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) base_cleanup: bool,
    /// a virtual destructor dispatch on a polymorphic handle (e.g. `unique_ptr<Base>`)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dynamic: bool,
    /// static receiver and slot origin for polymorphic handle destruction
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recv_slot: Option<Receiver>,
    /// the destructor's USR (normalized via `origin`)
    pub usr: String,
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

fn is_zero_usize(v: &usize) -> bool {
    *v == 0
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

fn is_zero_u8(v: &u8) -> bool {
    *v == 0
}

/// One repository non-call symbol observed while parsing a TU (C1, C5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawRefSymbol {
    pub symbol: String,
    pub name: String,
    pub kind: atlas_model::schema::RefKind,
    pub file: String,
    pub line: u32,
    /// Stable signature fingerprint for `depHash` (type spelling, enum value, macro token hash).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sig: String,
}

/// One function-body reference to a local `Tu::ref_symbols` entry (C1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawRefUse {
    pub sym: u32,
    /// Access bitmask for fields/globals (`0=none, 1=read, 2=write, 3=read|write`).
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    pub access: u8,
    /// 1-based expansion line inside the function body.
    pub line: u32,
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
    /// 1-based line where the AST body (`CompoundStmt` / `TryStmt`) begins
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_line: Option<u32>,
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
    /// destructors of automatic locals whose construction provably always throws, so `-O0` IR
    /// cleanup does not resurrect dead destructors
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dead_dtors: Vec<String>,
    /// specialized template receiver bindings observed at call sites in this body
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub template_bindings: Vec<TemplateBinding>,
    /// C++ qualifiers (`virtual`, `pure`, `static`, `const`, `noexcept`; excludes `override`)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub qualifiers: Vec<String>,
    /// member accessibility (`public` | `protected` | `private`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<String>,
    /// canonical declaration location `(rel_file, line, col)` when distinct from this definition
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decl_site: Option<(String, u32, u32)>,
    /// directly overridden base methods as `(usr, qualified_name)`
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub override_refs: Vec<(String, String)>,
    /// unresolved call locations inside this definition (merged across TUs by `At` set-union)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unresolved_at: Vec<At>,
    /// non-call symbol references inside this function body (C1)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refs: Vec<RawRefUse>,
    /// post-preprocessing normalized AST hash of this definition body (C5)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sem_hash: Option<String>,
    /// distinct active source lines in the post-preprocessing function body (C10)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sem_lines: Option<u32>,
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

/// Diagnostic categories counted per translation unit (A6).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorCategories {
    #[serde(default)]
    pub missing_header: usize,
    #[serde(default)]
    pub undeclared: usize,
    #[serde(default)]
    pub other: usize,
}

impl ErrorCategories {
    pub fn is_empty(&self) -> bool {
        self.missing_header == 0 && self.undeclared == 0 && self.other == 0
    }
    pub fn add(&mut self, other: &Self) {
        self.missing_header += other.missing_header;
        self.undeclared += other.undeclared;
        self.other += other.other;
    }
}

/// The result of one translation unit.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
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
    /// Compiled definitions and call evidence, with checkout-relative debug paths.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ir: Option<UnitIr>,
    /// A qualified unit has either IR or the driver/read error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ir_error: Option<String>,
    /// routes, gRPC services and client requests (C2-4)
    #[serde(default, skip_serializing_if = "crate::http::TuHttp::is_empty")]
    pub http: crate::http::TuHttp,
    /// what the CLI commands are made from (C2-3)
    #[serde(default, skip_serializing_if = "crate::cli::Facts::is_empty")]
    pub cli: crate::cli::Facts,
    #[serde(default, skip_serializing_if = "crate::tcl_bridge::Facts::is_empty")]
    pub tcl: crate::tcl_bridge::Facts,
    #[serde(default, skip_serializing_if = "crate::py_bridge::Facts::is_empty")]
    pub py: crate::py_bridge::Facts,
    /// tests, API and signal handlers (C2-2)
    #[serde(default)]
    pub tests_api: crate::tests_api::Facts,
    /// what C2-1 reads for indirect edges
    #[serde(default)]
    pub indirect: crate::indirect::Facts,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub member_ptr: Vec<crate::member_ptr::Fact>,
    #[serde(default, skip_serializing_if = "crate::poly::Facts::is_empty")]
    pub poly: crate::poly::Facts,
    #[serde(default, skip_serializing_if = "crate::tpl_inst::Facts::is_empty")]
    pub tpl_inst: crate::tpl_inst::Facts,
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
    /// True when the unit needed IR (or could not evaluate eligibility) but IR emission was
    /// skipped because of AST errors or missing includes (A6).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ir_skipped: bool,
    /// Counts of error/fatal diagnostics classified by root cause (A6).
    #[serde(default, skip_serializing_if = "ErrorCategories::is_empty")]
    pub error_categories: ErrorCategories,
    /// Repository non-call symbols referenced by definitions in this TU (C1).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ref_symbols: Vec<RawRefSymbol>,
    /// Operator expressions whose read/write kind could not be resolved even via spelling fallback.
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub refs_op_unknown: usize,
}

impl Tu {
    /// `callback`: the unit hands a repository callable to a standard algorithm's template.
    fn needs_ir(&self, scope: &Scope, callback: bool) -> bool {
        !scope.no_ir
            && !self.missing_include
            && self.error_count == 0
            && self.wants_ir(scope, callback)
    }

    /// The unit has evidence only IR resolves, whether or not it compiled cleanly.
    fn wants_ir(&self, scope: &Scope, callback: bool) -> bool {
        callback
            || self.sites.unresolved > 0
            || self.sites.dependent > 0
            || (!self.c && self.sites.indirect > 0)
            || self
                .includes
                .iter()
                .filter_map(|p| crate::paths::relative_to(&scope.root, p))
                .any(|rel| scope.excluded(&rel))
    }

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
            d.dead_dtors.shrink_to_fit();
            d.template_bindings.shrink_to_fit();
            d.refs.shrink_to_fit();
        }
        self.ref_symbols.shrink_to_fit();
        self.virtuals.shrink_to_fit();
        for v in &mut self.virtuals {
            v.overrides.shrink_to_fit();
        }
        self.sites.unresolved_at.shrink_to_fit();
        self.tcl.shrink();
        self.py.shrink();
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
        p == unit.file
            || crate::paths::normalize_path(&p, false)
                == crate::paths::normalize_path(&unit.file, false)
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

/// Stable clang arguments for `unit` under `scope` (shared by libclang, IR, PCH, and cache keys).
/// Excludes transient `-ivfsoverlay` temp paths.
pub fn clang_args_for_scope(unit: &Unit, scope: &Scope) -> Vec<String> {
    let mut args = clang_args(unit);
    // F3: the builtin headers of the clang that parses, unless the command names its own
    if !args
        .iter()
        .any(|a| a == "-resource-dir" || a.starts_with("-resource-dir="))
        && let Some(dir) = &scope.clang_resource_dir
    {
        args.push("-resource-dir".into());
        args.push(dir.to_string_lossy().into_owned());
    }
    args
}

/// Checks once whether libclang can resolve `<stddef.h>` and `<stdarg.h>` with `sample`'s flags
/// without injecting `-resource-dir`. Returns `true` when those builtin headers are missing.
pub fn probe_needs_resource_dir(sample: &Unit) -> bool {
    let _guard = crate::lock();
    let Ok(clang) = Clang::new() else {
        return true;
    };
    let raw = clang_args(sample);
    let mut args = Vec::with_capacity(raw.len());
    let mut it = raw.into_iter();
    while let Some(a) = it.next() {
        if matches!(a.as_str(), "-include" | "-imacros" | "-include-pch") {
            let _ = it.next();
        } else if !a.starts_with("-include") && !a.starts_with("-imacros") {
            args.push(a);
        }
    }
    let ext = sample
        .file
        .extension()
        .and_then(|e| e.to_str())
        .filter(|e| !e.is_empty())
        .unwrap_or("cpp");
    let probe =
        std::env::temp_dir().join(format!("atlas-resource-probe-{}.{ext}", std::process::id()));
    if std::fs::write(&probe, "#include <stddef.h>\n#include <stdarg.h>\n").is_err() {
        return true;
    }
    let index = Index::new(&clang, false, false);
    let parsed = index
        .parser(&probe)
        .arguments(&args)
        .keep_going(true)
        .parse();
    let _ = std::fs::remove_file(&probe);
    let Ok(parsed) = parsed else {
        return true;
    };
    parsed.get_diagnostics().into_iter().any(|d| {
        use clang::diagnostic::Severity;
        if !matches!(d.get_severity(), Severity::Error | Severity::Fatal) {
            return false;
        }
        let text = d.get_text().to_lowercase();
        (text.contains("stddef.h") || text.contains("stdarg.h"))
            && ["file not found", "cannot open", "no such file"]
                .iter()
                .any(|w| text.contains(w))
    })
}

/// What `clang -print-resource-dir` says, for the clang beside libclang; asked once.
pub fn detect_resource_dir() -> Option<PathBuf> {
    static DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let out = Command::new(driver("clang")?)
            .arg("-print-resource-dir")
            .output()
            .ok()?;
        let dir = String::from_utf8(out.stdout).ok()?;
        (out.status.success() && !dir.trim().is_empty()).then(|| PathBuf::from(dir.trim()))
    })
    .clone()
}

/// Rewrites repo-internal include flags to the canonical spelling used by `OverlayVfs::prepare`
/// so Clang's string-matched `-ivfsoverlay` still matches Windows 8.3 short paths (`RUNNER~1`).
fn normalize_overlay_include_args(args: &mut [String], scope: &Scope) {
    const OPTS: &[&str] = &["-I", "-isystem", "-iquote", "-idirafter", "-include"];
    let rewrite = |raw: &str| -> Option<String> {
        let norm = scope.normalize(Path::new(raw));
        crate::paths::relative_to(&scope.root, &norm)?;
        Some(norm.to_string_lossy().replace('\\', "/"))
    };
    let mut i = 0;
    while i < args.len() {
        if OPTS.contains(&args[i].as_str()) && i + 1 < args.len() {
            if let Some(norm) = rewrite(&args[i + 1]) {
                args[i + 1] = norm;
            }
            i += 2;
            continue;
        }
        if let Some(rest) = args[i].strip_prefix("-I")
            && !rest.is_empty()
            && let Some(norm) = rewrite(rest)
        {
            args[i] = format!("-I{norm}");
        }
        i += 1;
    }
}

/// Clang arguments including transient tail flags (such as `-ivfsoverlay`) for actual invocation.
pub fn clang_args_with_tail(unit: &Unit, scope: &Scope) -> Vec<String> {
    let mut args = clang_args_for_scope(unit, scope);
    if let Some(vfs) = &scope.vfs_overlay {
        normalize_overlay_include_args(&mut args, scope);
        args.push("-ivfsoverlay".into());
        args.push(vfs.to_string_lossy().into_owned());
        if !is_c(&unit.file, &args) && uses_default_cxx_stdlib(&args) {
            args.extend_from_slice(&scope.vfs_cxx_tail);
        }
    }
    args
}

pub(crate) fn uses_default_cxx_stdlib(args: &[String]) -> bool {
    const OVERRIDES: &[&str] = &[
        "-nostdinc",
        "-nostdinc++",
        "-nobuiltininc",
        "--gcc-toolchain",
        "--sysroot",
        "-stdlib",
        "-target",
        "--target",
    ];
    !args.iter().any(|arg| {
        let flag = arg.split_once('=').map_or(arg.as_str(), |(flag, _)| flag);
        OVERRIDES.contains(&flag) || arg.starts_with("-isysroot")
    })
}

pub(crate) fn probe_vfs_cxx_tail(sample: &Unit, scope: &Scope) -> Vec<String> {
    let _guard = crate::lock();
    let Ok(clang) = Clang::new() else {
        return Vec::new();
    };
    let index = Index::new(&clang, false, false);
    let file = sample.dir.join("atlas-vfs-probe.cpp");
    let probe = |args: &[String]| {
        let unsaved = clang::Unsaved::new(&file, "#include <cstddef>\n");
        let tu = index
            .parser(&file)
            .arguments(args)
            .unsaved(&[unsaved])
            .parse()
            .ok()?;
        Some(
            tu.get_diagnostics()
                .into_iter()
                .filter(|d| d.get_severity() >= clang::diagnostic::Severity::Error)
                .map(|d| d.get_text())
                .collect::<Vec<_>>(),
        )
    };
    if probe(&clang_args_for_scope(sample, scope)).as_deref() != Some(&[]) {
        return Vec::new();
    }
    let args = clang_args_with_tail(sample, scope);
    let missing = |errors: Vec<String>| {
        errors
            .iter()
            .any(|e| e.contains("'cstddef' file not found"))
    };
    if !probe(&args).is_some_and(missing) {
        return Vec::new();
    }
    let works = |tail: &[String]| probe(&[args.as_slice(), tail].concat()).as_deref() == Some(&[]);
    let search = driver("clang++")
        .and_then(|driver| {
            Command::new(driver)
                .args(["-v", "-x", "c++", "-", "-fsyntax-only"])
                .stdin(Stdio::null())
                .output()
                .ok()
        })
        .map(|out| String::from_utf8_lossy(&out.stderr).into_owned())
        .unwrap_or_default();
    let installation = search
        .lines()
        .find_map(|l| l.strip_prefix("Selected GCC installation: "))
        .and_then(|p| std::fs::canonicalize(p.trim()).ok());
    let gcc = installation
        .as_deref()
        .and_then(|p| p.ancestors().find(|p| p.ends_with("lib/gcc")));
    let prefix = gcc.and_then(|p| p.parent()?.parent()).or_else(|| {
        Path::new("/usr/lib/gcc")
            .is_dir()
            .then_some(Path::new("/usr"))
    });
    if let Some(prefix) = prefix {
        let tail = vec![format!("--gcc-toolchain={}", prefix.display())];
        if works(&tail) {
            return tail;
        }
    }
    let mut lines = search.lines();
    lines.find(|l| l.contains("#include <...> search starts here:"));
    let dirs = lines.take_while(|l| l.starts_with(' ') && !l.contains("lib/clang/"));
    let tail: Vec<_> = dirs
        .map(str::trim)
        .filter(|p| p.contains("c++"))
        .flat_map(|p| ["-isystem".into(), p.into()])
        .collect();
    if works(&tail) { tail } else { Vec::new() }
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
    c_driver: Option<PathBuf>,
    cpp_driver: Option<PathBuf>,
}

impl Parser {
    /// Loads libclang. Only one may exist in a process at a time, and it must stay on the thread
    /// that made it.
    pub fn new() -> Result<Self, String> {
        Ok(Self {
            clang: Clang::new()?,
            c_driver: driver("clang"),
            cpp_driver: driver("clang++"),
        })
    }

    pub fn parse(&self, unit: &Unit, scope: &Scope) -> Tu {
        let mut prof = Profile::start(unit);
        let index = Index::new(&self.clang, false, false);
        let shown = scope
            .relative(&unit.file)
            .unwrap_or_else(|| unit.file.to_string_lossy().into_owned());
        let mut tu = Tu {
            file: shown,
            ..Tu::default()
        };
        let args = clang_args_with_tail(unit, scope);
        // relative paths in the arguments and #include are relative to the command's folder;
        // libclang reads them against the process's, so the unit is parsed by absolute paths
        let parsed = index
            .parser(&unit.file)
            .ignore_non_errors_from_included_files(true)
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
                let text = d.get_text().to_lowercase();
                let has = |words: &[&str]| words.iter().any(|w| text.contains(w));
                let cats = &mut tu.error_categories;
                if has(&["file not found", "cannot open", "no such file"]) {
                    cats.missing_header += 1;
                } else if has(&[
                    "undeclared",
                    "not declared",
                    "unknown type name",
                    "does not name a type",
                ]) {
                    cats.undeclared += 1;
                } else {
                    cats.other += 1;
                }
                if tu.errors.len() < ERRORS_KEPT {
                    let loc = d.get_location().get_file_location();
                    let at = loc
                        .file
                        .map(|f| {
                            let p = scope.normalize(&f.get_path());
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
        let mut decls = Vec::new();
        let mut directives = HashMap::new();
        // where a macro written in a repository file starts expanding → its name (A5); the
        // outermost of nested expansions comes first and is kept
        let mut macro_expansions = HashMap::new();
        let mut macro_files: HashMap<(u64, u64, u64), bool> = HashMap::new();
        // every macro expansion written in a repository file, for the references (C1)
        let mut expansions = Vec::new();
        root.visit_children(|child, _| {
            match child.get_kind() {
                EntityKind::InclusionDirective => {
                    if let Some(source) = child
                        .get_location()
                        .and_then(|l| l.get_expansion_location().file)
                    {
                        let targets: &mut Vec<_> = directives.entry(source.get_path()).or_default();
                        targets.push(child.get_file().map(|f| f.get_path()));
                    }
                }
                EntityKind::MacroExpansion => {
                    if let Some(exp) = child.get_location().map(|l| l.get_expansion_location())
                        && let Some(file) = exp.file
                        && let id = file.get_id()
                        && *macro_files
                            .entry(id)
                            .or_insert_with(|| scope.relative(&file.get_path()).is_some())
                        && let Some(name) = child.get_name()
                    {
                        expansions.push((id, exp.line, child));
                        macro_expansions
                            .entry((id, exp.line, exp.column))
                            .or_insert(name);
                    }
                }
                EntityKind::MacroDefinition => {}
                _ => decls.push(child),
            }
            EntityVisitResult::Continue
        });
        tu.c = is_c(&unit.file, &args);
        tu.vendored = crate::vendored::libraries_in(&decls, scope);
        let mut w = Walker {
            scope,
            files: HashMap::new(),
            tu: &mut tu,
            template_infos: HashMap::new(),
            base_arguments: HashMap::new(),
            poly: crate::poly::Collect::new(scope),
            external_template_cb: false,
            unresolved: Vec::new(),
            macro_expansions,
            refs: crate::refs::Refs::new(scope, expansions),
            user_destructors: HashMap::new(),
        };
        // Base specializations bind typed lambda parameters even without a direct caller.
        let mut functions = Vec::new();
        w.walk_decls(root, &decls, &mut functions);
        for f in functions {
            w.function(f);
        }
        let callback = w.external_template_cb;
        w.tu.poly = w.poly.facts;
        w.tu.ref_symbols = w.refs.symbols;
        w.tu.refs_op_unknown = w.refs.op_unknown;
        prof.lap("walk");
        tu.http = crate::http::collect_children(&decls, scope, &tu.vendored);
        prof.lap("http");
        tu.indirect = crate::indirect::collect_children(&decls, scope, &mut tu.defs);
        prof.lap("indirect");
        tu.tests_api = crate::tests_api::scan_children(&decls, scope, tu.c);
        prof.lap("tests_api");
        tu.tcl = crate::tcl_bridge::collect(&decls, scope);
        prof.lap("tcl");
        tu.py = crate::py_bridge::collect(&decls, scope);
        prof.lap("py");
        (tu.includes, tu.missing_include) = includes(&parsed, unit, &args, directives);
        prof.lap("includes");
        drop(parsed);
        prof.lap("dispose");
        if !tu.needs_ir(scope, callback) {
            // eligibility is not known to be false when the unit did not compile cleanly
            tu.ir_skipped = tu.missing_include || tu.error_count > 0;
        } else {
            let driver = if tu.c {
                &self.c_driver
            } else {
                &self.cpp_driver
            };
            let name = if tu.c { "clang" } else { "clang++" };
            match driver
                .as_ref()
                .ok_or_else(|| format!("{name} driver missing"))
                .and_then(|d| emit_ir(unit, scope, &args, d).map_err(|e| format!("{name}: {e}")))
            {
                Ok(ir) => tu.ir = Some(ir),
                Err(reason) => tu.ir_error = Some(reason),
            }
        }
        prof.lap("mono_ir");
        prof.finish(&tu);
        tu
    }
}

pub(crate) fn driver(name: &str) -> Option<PathBuf> {
    let driver = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let beside_libclang = std::env::var_os("LIBCLANG_PATH")
        .map(PathBuf::from)
        .or_else(crate::libclang::extra_dir)
        .and_then(|dir| {
            let dir = if dir.is_file() { dir.parent()? } else { &dir };
            let sibling_bin = dir.join("../bin");
            [dir, sibling_bin.as_path()]
                .into_iter()
                .map(|dir| dir.join(&driver))
                .find(|path| path.is_file())
        });
    beside_libclang
        .or_else(|| {
            std::env::split_paths(&std::env::var_os("PATH")?)
                .map(|dir| dir.join(&driver))
                .find(|p| p.is_file())
        })
        .and_then(|p| std::path::absolute(p).ok())
}

fn emit_ir(unit: &Unit, scope: &Scope, args: &[String], driver: &Path) -> std::io::Result<UnitIr> {
    let mut cmd = Command::new(driver);
    cmd.current_dir(&unit.dir).args(args);
    if args.iter().any(|a| a == "-include-pch") {
        cmd.args(["-Xclang", "-detailed-preprocessing-record"]);
    }
    let mut clang = cmd
        .args([
            "-S",
            "-emit-llvm",
            "-gline-tables-only",
            // Keep complete-object constructors/destructors visible to the IR call graph, and keep
            // the compile command's -O* macros (for PCH compatibility) without running LLVM passes
            // or emitting lifetime markers that break NRVO dead-destructor matching.
            "-Xclang",
            "-mno-constructor-aliases",
            "-Xclang",
            "-disable-llvm-optzns",
            "-Xclang",
            "-disable-lifetime-markers",
            "-w",
            "-Wno-error",
            "-o",
            "-",
        ])
        .arg(&unit.file)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = clang.stdout.take().unwrap();
    std::thread::scope(|s| {
        let ir = s.spawn(move || {
            mono_ir::parse_unit_ir(
                BufReader::with_capacity(256 * 1024, stdout),
                &scope.root,
                Lang::Cpp,
            )
        });
        let output = clang.wait_with_output()?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let reason = stderr
                .lines()
                .find(|l| l.contains("error:"))
                .or_else(|| stderr.lines().next())
                .unwrap_or("");
            return Err(std::io::Error::other(format!(
                "{} {}",
                output.status,
                reason.chars().take(320).collect::<String>()
            )));
        }
        ir.join().expect("IR reader")
    })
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
fn includes(
    parsed: &clang::TranslationUnit,
    unit: &Unit,
    args: &[String],
    mut directives: HashMap<PathBuf, Vec<Option<PathBuf>>>,
) -> (Vec<PathBuf>, bool) {
    let mut roots = vec![unit.file.clone()];
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if (a == "-include" || a == "-imacros")
            && let Some(f) = it.next()
        {
            roots.push(absolute(&unit.dir, f).into());
        }
    }
    let mut seen = HashSet::new();
    let mut missing = false;
    let mut stack = Vec::new();
    for r in roots {
        match parsed.get_file(&r) {
            Some(f) => stack.push(f.get_path()),
            None => missing = true,
        }
    }
    while let Some(path) = stack.pop() {
        let targets = directives.remove(&path).unwrap_or_default();
        seen.insert(path);
        for target in targets {
            match target {
                Some(path) => stack.push(path),
                None => missing = true,
            }
        }
    }
    let mut out: Vec<_> = seen.into_iter().collect();
    out.sort();
    (out, missing)
}

/// Unique clang file identity (`clang_getFileUniqueID`).
pub(crate) type FileId = (u64, u64, u64);

struct Walker<'a, 'tu> {
    scope: &'a Scope,
    /// clang file unique ID → relative path (None: outside or excluded)
    files: HashMap<FileId, Option<String>>,
    tu: &'a mut Tu,
    /// cached template receiver/forwarding metadata per primary template USR
    template_infos: HashMap<String, TemplateInfo<'tu>>,
    base_arguments: HashMap<Entity<'tu>, Vec<Entity<'tu>>>,
    poly: crate::poly::Collect<'a, 'tu>,
    /// a standard algorithm runs a repository lambda or functor: only IR shows the call
    external_template_cb: bool,
    /// where the calls of the function being read stay unresolved (`Def::unresolved_at`)
    unresolved: Vec<At>,
    /// (file unique ID, line, column) where a macro written in the repository expands → its name (A5)
    macro_expansions: HashMap<(FileId, u32, u32), String>,
    /// the repository symbols the functions name, and their semantic hashes (C1, C5)
    refs: crate::refs::Refs<'a, 'tu>,
    /// cached user-declared destructor USR per class entity
    user_destructors: HashMap<Entity<'tu>, Option<String>>,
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
    /// `T::make()`: only a static method
    static_only: bool,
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

pub(crate) fn is_function(k: EntityKind) -> bool {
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

pub(crate) fn is_container(k: EntityKind) -> bool {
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

/// Visit declarations inside nested containers in libclang's traversal order,
/// skipping system-header containers outside `scope`.
pub(crate) fn visit_decls<'tu>(
    children: &[Entity<'tu>],
    scope: &Scope,
    mut visit: impl FnMut(Entity<'tu>),
) {
    let mut system_in_repo: HashMap<(u64, u64, u64), bool> = HashMap::new();
    let mut enter = |e: Entity<'tu>| {
        if is_container(e.get_kind()) {
            match e.get_location() {
                Some(l) if l.is_in_system_header() => {
                    let in_repo = l.get_expansion_location().file.is_some_and(|f| {
                        *system_in_repo
                            .entry(f.get_id())
                            .or_insert_with(|| scope.shown(&f.get_path()).is_some())
                    });
                    if in_repo {
                        EntityVisitResult::Recurse
                    } else {
                        EntityVisitResult::Continue
                    }
                }
                _ => EntityVisitResult::Recurse,
            }
        } else {
            visit(e);
            EntityVisitResult::Continue
        }
    };
    for &e in children {
        if enter(e) == EntityVisitResult::Recurse {
            e.visit_children(|child, _| enter(child));
        }
    }
}

fn has_body(e: &Entity) -> bool {
    e.get_children()
        .iter()
        .any(|c| matches!(c.get_kind(), EntityKind::CompoundStmt | EntityKind::TryStmt))
}

/// The entity a use names, mapped to its template: a function template specialization to the
/// template, a member of a class template specialization to the template's member.
pub(crate) fn origin<'tu>(mut e: Entity<'tu>) -> Entity<'tu> {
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
        self.file_ref(e).map(str::to_owned)
    }

    fn file_ref(&mut self, e: &Entity) -> Option<&str> {
        let file = e.get_location()?.get_expansion_location().file?;
        self.files
            .entry(file.get_id())
            .or_insert_with(|| self.scope.shown(&file.get_path()))
            .as_deref()
    }

    fn in_repo(&mut self, e: &Entity) -> bool {
        self.file_ref(e).is_some()
    }

    /// The macro whose body wrote the call `expr`: the call starts where the macro expands. A
    /// call written in a macro's argument (`WRAP(g())`) starts in the file instead.
    fn macro_name_at(&self, expr: &Entity) -> Option<String> {
        if self.macro_expansions.is_empty() || expr.get_kind() != EntityKind::CallExpr {
            return None;
        }
        let loc = expr.get_location()?;
        let (exp, fl) = (loc.get_expansion_location(), loc.get_file_location());
        let id = exp.file?.get_id();
        if (exp.line, exp.column) != (fl.line, fl.column) || fl.file.map(|f| f.get_id()) != Some(id)
        {
            return None;
        }
        self.macro_expansions
            .get(&(id, exp.line, exp.column))
            .cloned()
    }

    fn collect_tpl_inst(&mut self, e: Entity<'tu>) {
        let mut facts = std::mem::take(&mut self.tu.tpl_inst);
        facts.collect(e, &mut |primary| self.in_repo(primary));
        self.tu.tpl_inst = facts;
    }

    fn walk_decls(
        &mut self,
        parent: Entity<'tu>,
        children: &[Entity<'tu>],
        functions: &mut Vec<Entity<'tu>>,
    ) {
        for &e in children {
            let k = e.get_kind();
            if !self.tu.c
                && matches!(k, EntityKind::FieldDecl | EntityKind::VarDecl)
                && self.in_repo(&e)
            {
                self.poly.variable(e, parent);
                e.visit_children(|child, _| {
                    crate::member_ptr::row(child, &mut self.tu.member_ptr);
                    self.collect_tpl_inst(child);
                    EntityVisitResult::Recurse
                });
            }
            if !self.tu.c && self.in_repo(&e) {
                if matches!(
                    k,
                    EntityKind::ClassDecl
                        | EntityKind::StructDecl
                        | EntityKind::ClassTemplate
                        | EntityKind::ClassTemplatePartialSpecialization
                ) && e.is_definition()
                {
                    self.poly.record(e);
                }
                if k == EntityKind::BaseSpecifier
                    && let Some(ty) = e.get_type()
                    && let Some(primary) = class_of(ty)
                        .map(origin)
                        .filter(|c| c.get_kind() == EntityKind::ClassTemplate && self.in_repo(c))
                {
                    for (param, arg) in
                        class_template_arguments(primary.get_definition().unwrap_or(primary), ty)
                    {
                        if let Some(class) = class_of(arg) {
                            let classes = self.base_arguments.entry(param).or_default();
                            if !classes.contains(&class) {
                                classes.push(class);
                            }
                        }
                    }
                }
                self.collect_tpl_inst(e);
            }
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
                functions.push(e);
                continue;
            }
            // a namespace can be reopened in repository files after a system header's part, so
            // it is entered wherever it is written; a class only in a repository file
            let open = matches!(
                k,
                EntityKind::Namespace | EntityKind::LinkageSpec | EntityKind::UnexposedDecl
            );
            if open || self.in_repo(&e) {
                self.walk_decls(e, &e.get_children(), functions);
            }
        }
    }

    fn function(&mut self, e: Entity<'tu>) {
        let Some(file) = self.file_of(&e) else { return };
        if crate::vendored::of(&e, &self.tu.vendored) {
            return;
        }
        if !self.tu.c {
            for p in e
                .get_children()
                .into_iter()
                .filter(|c| c.get_kind() == EntityKind::ParmDecl)
            {
                self.collect_tpl_inst(p);
            }
        }
        if !e.is_definition() && virtual_like(&e) {
            if !self.tu.c {
                self.poly.declaration(e);
            }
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
        self.poly.constructor(e);
        if !self.tu.c {
            self.poly.function(e);
        }
        self.calls(e, &mut calls, &mut template_bindings);
        let unresolved_at = std::mem::take(&mut self.unresolved);
        let access = e.get_accessibility().map(|a| {
            match a {
                clang::Accessibility::Public => "public",
                clang::Accessibility::Protected => "protected",
                clang::Accessibility::Private => "private",
            }
            .to_string()
        });
        let qualifiers = [
            (e.is_virtual_method(), "virtual"),
            (e.is_pure_virtual_method(), "pure"),
            (
                e.is_static_method() || e.get_storage_class() == Some(clang::StorageClass::Static),
                "static",
            ),
            (e.is_const_method(), "const"),
            (
                e.get_exception_specification()
                    == Some(clang::ExceptionSpecification::BasicNoexcept),
                "noexcept",
            ),
        ]
        .into_iter()
        .filter(|(on, _)| *on)
        .map(|(_, q)| q.to_string())
        .collect();
        // the declaration clang calls canonical (the first one), when it is not this definition
        let canon = e.get_canonical_entity();
        let decl_site = (canon != e)
            .then(|| self.file_of(&canon))
            .flatten()
            .map(|f| (f, at_of(&canon)))
            .filter(|(f, at)| (f.as_str(), at.line) != (file.as_str(), s.line))
            .map(|(f, at)| (f, at.line, at.col));
        let mut override_refs: Vec<(String, String)> = e
            .get_overridden_methods()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|m| {
                let mut name = scope_of(&m).0;
                name.push(plain_name(&m.get_name()?));
                Some((origin(m).get_usr()?.0, name.join("::")))
            })
            .collect();
        override_refs.sort();
        override_refs.dedup();
        let mut implicit_dtors = Vec::new();
        let mut dead_dtors = Vec::new();
        if !self.tu.c {
            self.collect_implicit_dtors(e, &mut implicit_dtors, &mut dead_dtors);
        }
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
        let (refs, sem_hash, sem_lines) = self.refs.function(e, s.line, t.line);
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
            body_line: function_body(&e).map(|b| at_of(&b).line).filter(|&l| l > 0),
            internal,
            comment: e.get_comment(),
            overrides: overridden(&e),
            calls,
            implicit_dtors,
            dead_dtors,
            template_bindings,
            qualifiers,
            access,
            decl_site,
            override_refs,
            unresolved_at,
            refs,
            sem_hash: Some(sem_hash),
            sem_lines: Some(sem_lines),
        });
    }

    /// Every call expression under `e`, lambdas and local classes included.
    fn calls(
        &mut self,
        e: Entity<'tu>,
        out: &mut Vec<Call>,
        template_bindings: &mut Vec<TemplateBinding>,
    ) {
        let mut found = Vec::new();
        // `delete` / `delete[]` of a class without a user-provided destructor: its members' and bases'
        let mut implicit = Vec::new();
        // source ranges of the loop statements, to count the ones around each call
        let mut loops = Vec::new();
        e.visit_children(|c, _| {
            if matches!(
                c.get_kind(),
                EntityKind::ForStmt
                    | EntityKind::ForRangeStmt
                    | EntityKind::WhileStmt
                    | EntityKind::DoStmt
            ) && let Some(r) = c.get_range()
            {
                let (start, end) = (
                    r.get_start().get_expansion_location(),
                    r.get_end().get_expansion_location(),
                );
                loops.push(((start.line, start.column), (end.line, end.column)));
            }
            if !self.tu.c {
                crate::member_ptr::row(c, &mut self.tu.member_ptr);
                self.collect_tpl_inst(c);
            }
            if c.get_kind() == EntityKind::CallExpr {
                found.push((c, c.get_reference()));
            } else if c.get_kind() == EntityKind::DeleteExpr
                && let Some(class) = c.get_children().iter().find_map(|arg| {
                    owned_value_class(arg.get_type()?.get_canonical_type().get_pointee_type()?)
                })
            {
                let dtor = class_members(class)
                    .into_iter()
                    .find(|m| m.get_kind() == EntityKind::Destructor);
                if dtor.is_none_or(|d| d.is_defaulted()) {
                    implicit.push((c, class));
                }
                found.extend(dtor.map(|d| (c, Some(d))));
            }
            EntityVisitResult::Recurse
        });
        let loop_depth = |at: At| {
            let at = (at.line, at.col);
            loops.iter().filter(|(s, e)| *s <= at && at <= *e).count() as u32
        };
        for (c, class) in implicit {
            for (_, usr) in self.destructors_run(vec![class]).0 {
                out.push(Call {
                    usr,
                    dynamic: false,
                    inferred: false,
                    at: at_of(&c),
                    recv_slot: None,
                    pending: Vec::new(),
                    macro_name: None,
                    loop_depth: loop_depth(at_of(&c)),
                });
            }
        }
        for (c, reference) in found {
            let sites = &mut self.tu.sites;
            sites.total += 1;
            let at = c.get_location().map(|l| l.get_expansion_location()).map_or(
                At { line: 0, col: 0 },
                |l| At {
                    line: l.line,
                    col: l.column,
                },
            );
            // a value a call returns or a subscript reads, called (`get_fn()()`, `v[i]()`): libclang
            // names the inner call's function
            if reference.is_some_and(|r| r.get_kind() != EntityKind::Constructor)
                && c.get_children().first().is_some_and(|first| {
                    crate::indirect::strip(*first).get_kind() == EntityKind::CallExpr
                        && pointer_callee(first)
                })
            {
                sites.indirect += 1;
                continue;
            }
            let Some(r) = reference else {
                let children = c.get_children();
                // In operator syntax libclang can put the overload reference after the operand.
                let callee = operator_callee(&children, &c).or_else(|| children.first().copied());
                let dispatch = children
                    .first()
                    .copied()
                    .and_then(|op| crate::member_ptr::dispatch(e, c, op, at));
                if dispatch.is_some() || callee.as_ref().is_some_and(pointer_callee) {
                    self.tu.member_ptr.extend(dispatch);
                    sites.indirect += 1;
                    continue;
                }
                // an operator on pointers and numbers (`vect_ == other.vect_` with `T* vect_`) is
                // the builtin one, whatever `operator==` its name finds
                if callee
                    .and_then(|k| k.get_reference()?.get_name())
                    .and_then(|n| n.strip_prefix("operator").map(str::to_string))
                    .is_some_and(|op| op.chars().all(|ch| "+-*/%^&|~!=<>".contains(ch)))
                    && c.get_arguments()
                        .is_some_and(|args| args.iter().all(|arg| scalar_operand(arg, Some(&e))))
                {
                    sites.conversions += 1;
                    continue;
                }
                let mut candidates = callee.as_ref().and_then(overload_set).unwrap_or_default();
                // C3-2: a member call or a construction in a template, looked up in the class
                // its object's type names
                let mut found = Dependent::Unknown;
                let mut dispatch = None;
                if candidates.is_empty() {
                    found = self.dependent(&c, callee.as_ref(), &e);
                    match &found {
                        Dependent::Candidates(list, class) => {
                            candidates = list.clone();
                            dispatch = *class;
                        }
                        Dependent::Lambda(methods) => {
                            candidates.extend(methods.iter().map(|(m, _)| *m))
                        }
                        Dependent::Conversion => {
                            self.tu.sites.conversions += 1;
                            continue;
                        }
                        _ => {}
                    }
                }
                if !candidates.is_empty() {
                    filter_overloads(&mut candidates, &c, callee.as_ref());
                }
                // `&Helper::Delete`, `&fwd<T>`: the builtin `&` once no `operator&` the name finds
                // takes one operand, as a function has no class or enum type for one to take
                if candidates.is_empty()
                    && callee
                        .as_ref()
                        .and_then(|k| k.get_reference()?.get_name())
                        .as_deref()
                        == Some("operator&")
                    && let Some([operand]) = c.get_arguments().as_deref()
                    && function_address(operand)
                {
                    self.tu.sites.conversions += 1;
                    continue;
                }
                let outside = !candidates.is_empty() || matches!(found, Dependent::Outside);
                let viable: Vec<_> = match found {
                    Dependent::Lambda(ref methods) => methods
                        .iter()
                        .filter(|(m, _)| candidates.contains(m))
                        .map(|(m, class)| (*m, Some(*class)))
                        .collect(),
                    _ => candidates.into_iter().map(|m| (m, dispatch)).collect(),
                };
                let before = out.len();
                for (candidate, class) in viable {
                    let d = origin(candidate);
                    if is_function(d.get_kind())
                        && self.in_repo(&d)
                        && let Some(u) = d.get_usr()
                    {
                        let dynamic = class.is_some() && virtual_like(&candidate);
                        out.push(Call {
                            usr: u.0,
                            dynamic,
                            inferred: true,
                            at,
                            recv_slot: class.filter(|_| dynamic).map(|class| Receiver {
                                origin: crate::poly::Origin::Top,
                                recv_class: class.get_usr().map(|u| u.0),
                            }),
                            pending: crate::tpl_inst::constraints(e, c, d),
                            macro_name: None,
                            loop_depth: loop_depth(at),
                        });
                    }
                }
                if out.len() != before {
                    self.tu.sites.dependent += 1;
                    continue;
                }
                if outside {
                    // a dependent call whose name only means functions outside (`memcpy`), a
                    // member of a class outside (`std::vector<T>::push_back`)
                    self.tu.sites.external += 1;
                    continue;
                }
                self.tu.sites.unresolved += 1;
                self.unresolved.push(at);
                if matches!(found, Dependent::TypeParam) {
                    self.tu.sites.type_param += 1;
                }
                let file = c
                    .get_location()
                    .and_then(|l| l.get_expansion_location().file)
                    .and_then(|f| self.scope.relative(&f.get_path()))
                    .unwrap_or_default();
                let name = called_name(&c).unwrap_or_else(|| format!("{}:{}", at.line, at.col));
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
            let dynamic = if c.get_kind() == EntityKind::DeleteExpr {
                r.is_virtual_method()
                    && !sfinae::tokens(&c)
                        .iter()
                        .skip_while(|t| *t != "delete")
                        .nth(1)
                        .is_some_and(|t| t == "[")
                    && !r_spec.get_semantic_parent().is_some_and(|class| {
                        class
                            .get_definition()
                            .unwrap_or(class)
                            .get_children()
                            .iter()
                            .any(|a| a.get_kind() == EntityKind::FinalAttr)
                    })
            } else {
                c.is_dynamic_call() && !on_value_object(&c)
            };
            if !self.in_repo(&r) {
                self.tu.sites.external += 1;
                if !self.tu.c
                    && let Some(f) = algorithm_callback(&c, r)
                    && let Some(class) = f.get_type().and_then(class_of)
                {
                    self.external_template_cb |= self.in_repo(&class);
                }
                // a virtual call to a method declared outside (a generated gRPC stub interface)
                // can still reach the repository's overrides of it
                if dynamic
                    && matches!(r.get_kind(), EntityKind::Method | EntityKind::Destructor)
                    && let Some(usr) = r.get_usr()
                {
                    out.push(Call {
                        usr: usr.0,
                        dynamic: true,
                        inferred: false,
                        at,
                        recv_slot: self.poly.receiver(c, r, e),
                        pending: Vec::new(),
                        macro_name: self.macro_name_at(&c),
                        loop_depth: loop_depth(at),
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
                dynamic,
                inferred: false,
                at,
                recv_slot: dynamic.then(|| self.poly.receiver(c, r, e)).flatten(),
                pending: Vec::new(),
                macro_name: self.macro_name_at(&c),
                loop_depth: loop_depth(at),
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
        let targets = self.resolve_member_calls(&info, &fn_bindings, &cls_bindings, &arg_bindings);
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
                .or_else(|| {
                    tmc.arg_idx
                        .and_then(|i| arg_bindings.get(i).and_then(|b| b.as_ref()))
                });
            let Some(bound) = bound else { continue };
            if !self.in_repo(&bound.class) {
                continue;
            }
            let mut list = members(bound.class, &tmc.method, Some(tmc.nargs), 0);
            if tmc.static_only {
                list.retain(|k| k.is_static_method());
            }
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
                    let target = TemplateTarget { usr: u.0, dynamic };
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
            let callee = c.get_children().into_iter().next();
            let nargs = call_nargs(&c, callee.as_ref());
            // A callable parameter called (`f(x)`): its class's call operator.
            if let Some(p) = c.get_reference() {
                if p.get_kind() == EntityKind::ParmDecl
                    && let Some(t) = p.get_type().filter(|&t| is_type_param(t))
                {
                    member_calls.push(TemplateMemberCall {
                        source: peel_type_param_name(t).and_then(|n| lookup_tp(&n)),
                        arg_idx: parms.iter().position(|q| *q == p),
                        method: "operator()".into(),
                        nargs,
                        constant: is_const_object(t),
                        by_ref_or_ptr: false,
                        static_only: false,
                    });
                }
                continue;
            }
            // `T::make()`: a static method of the class bound to `T`.
            if let Some(k) = callee.filter(|k| k.get_kind() == EntityKind::DeclRefExpr)
                && let Some(t) = (k.get_children().into_iter())
                    .find(|t| t.get_kind() == EntityKind::TypeRef)
                    .and_then(|t| t.get_type())
                    .filter(|&t| is_type_param(t))
                && let Some(source) = peel_type_param_name(t).and_then(|n| lookup_tp(&n))
                && let Some(method) = sfinae::tokens(&k).last().cloned()
            {
                member_calls.push(TemplateMemberCall {
                    source: Some(source),
                    arg_idx: None,
                    method,
                    nargs,
                    constant: false,
                    by_ref_or_ptr: false,
                    static_only: true,
                });
                continue;
            }
            // Case 1: dependent member call on a template type parameter (`h.process()`, `p->f()`),
            // or through a `std::unique_ptr<T>` / `std::shared_ptr<T>` (`p->work()`).
            if let Some(mref) = callee.filter(|k| k.get_kind() == EntityKind::MemberRefExpr) {
                if let Some(base) = mref.get_children().first()
                    && let Some(t) = base.get_type()
                    && let Some((t, held)) = (class_of(t).is_none() && is_type_param(t))
                        .then_some((t, false))
                        .or_else(|| Some((smart_param(t, &mref)?, true)))
                    && let Some(method) = member_name(&mref)
                {
                    let source = peel_type_param_name(t).and_then(|n| lookup_tp(&n));
                    let arg_idx = base_param_index(base, &parms).filter(|_| !held);
                    if source.is_some() || arg_idx.is_some() {
                        member_calls.push(TemplateMemberCall {
                            source,
                            arg_idx,
                            method,
                            nargs,
                            constant: is_const_object(t),
                            by_ref_or_ptr: held || base_is_ref_or_ptr(base, t),
                            static_only: false,
                        });
                    }
                }
                continue;
            }
            // Case 2: dependent call forwarding a template type parameter to another repo template
            // function (`inner(h)`).
            let Some(mut candidates) = callee.as_ref().and_then(overload_set) else {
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
            filter_overloads(&mut candidates, &c, callee.as_ref());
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

    /// Collects implicit scope-exit destructors for automatic-storage local objects (and by-value
    /// parameters) in `e` whose construction can complete, and, when `e` is a destructor, those
    /// of its class's base and member subobjects.
    fn collect_implicit_dtors(
        &mut self,
        e: Entity<'tu>,
        out: &mut Vec<ImplicitDtor>,
        dead: &mut Vec<String>,
    ) {
        let Some(body) = function_body(&e) else {
            return;
        };
        // By-value parameters are automatic objects already constructed by the caller.
        let mut vars: Vec<_> = e
            .get_children()
            .into_iter()
            .filter(|child| child.get_kind() == EntityKind::ParmDecl)
            .collect();
        // objects handed to a smart pointer's deleter, their exact class known
        let mut handed = Vec::new();
        // handles `return` gives the caller, and class prvalues with their parents
        let (mut returned, mut prvalues, mut parents) = (Vec::new(), Vec::new(), HashMap::new());
        body.visit_children(|c, parent| {
            if c != parent {
                parents.entry(c).or_insert(parent);
            }
            if is_automatic_var(&c) {
                vars.push(c);
            } else if c.get_kind() == EntityKind::ReturnStmt {
                returned.extend(returned_var(c));
            } else if c.get_kind() == EntityKind::CallExpr {
                if let Some(class) = handed_class(&c) {
                    handed.push((class, c));
                }
                let r = c.get_reference();
                let value = r.and_then(|r| match r.get_kind() {
                    EntityKind::Constructor => c.get_type(),
                    _ => r.get_result_type(),
                });
                prvalues.extend(value.map(|t| (t, c)));
            }
            EntityVisitResult::Recurse
        });
        // a temporary destroyed at the end of its full expression here
        let temporaries = prvalues
            .into_iter()
            .filter(|&(_, c)| temporary(c, &parents))
            .flat_map(|(t, c)| owned_class(t).into_iter().map(move |class| (class, c)));
        let owned = (vars.iter()).flat_map(|&var| {
            let classes = var.get_type().map(owned_class).unwrap_or_default();
            classes.into_iter().map(move |class| (class, var))
        });
        for (class, var) in owned.chain(handed).chain(temporaries) {
            let throws = std::cell::LazyCell::new(|| {
                var.get_kind() == EntityKind::VarDecl && local_init_always_throws(&var)
            });
            let (run, handles) = self.destructors_run(vec![class]);
            for (owner, usr) in run {
                if !*throws {
                    out.push(ImplicitDtor {
                        usr,
                        at: at_of(&var),
                        base_cleanup: owner != class,
                        dynamic: false,
                        recv_slot: None,
                    });
                } else if owner == class && !dead.contains(&usr) {
                    dead.push(usr);
                }
            }
            if !*throws {
                for field in handles {
                    out.extend(self.handle_dtor(field, at_of(&var)));
                }
            }
        }
        // a polymorphic handle (variable or by-value formal) destroys what it holds unless
        // `return` hands it on; a `shared_ptr` formal shares it with the caller's handle
        let shared = |v: &Entity| {
            v.get_kind() == EntityKind::ParmDecl
                && v.get_type()
                    .and_then(|t| crate::indirect::std_class(t.get_canonical_type()))
                    .as_deref()
                    == Some("shared_ptr")
        };
        for var in vars
            .into_iter()
            .filter(|v| !returned.contains(v) && !shared(v))
        {
            out.extend(self.handle_dtor(var, at_of(&var)));
        }
        // after a destructor's body, its class's bases and members are destroyed
        if e.get_kind() == EntityKind::Destructor
            && let Some(class) = e.get_semantic_parent()
        {
            let (run, mut handles) = self.destructors_run(subobjects(class));
            for (_, usr) in run {
                out.push(ImplicitDtor {
                    usr,
                    at: at_of(&e),
                    base_cleanup: true,
                    dynamic: false,
                    recv_slot: None,
                });
            }
            handles.extend(handle_fields(class));
            for field in handles {
                out.extend(self.handle_dtor(field, at_of(&e)));
            }
        }
    }

    /// What destroying a smart pointer `decl` (variable, formal or field) runs beyond an exact
    /// class's destructor: a custom deleter's call operator, or the virtual destructor of its
    /// polymorphic pointee, dispatched on the classes `decl` holds.
    fn handle_dtor(&mut self, decl: Entity<'tu>, at: At) -> Option<ImplicitDtor> {
        let t = decl.get_type()?;
        let (dtor, dynamic) = match deleter(t) {
            Some(d) => (
                class_members(d)
                    .into_iter()
                    .find(|m| m.get_name().as_deref() == Some("operator()"))?,
                false,
            ),
            None => (
                virtual_destructor(smart_pointee(t).filter(|&b| !exact_delete(b))?)?,
                true,
            ),
        };
        let dtor = origin(dtor);
        if !self.in_repo(&dtor) {
            return None;
        }
        Some(ImplicitDtor {
            base_cleanup: false,
            dynamic,
            recv_slot: if dynamic { self.poly.held(decl) } else { None },
            usr: dtor.get_usr()?.0,
            at,
        })
    }

    /// The user-declared destructors destroying objects of the classes in `stack` runs, with the
    /// class each belongs to: a class's own, else (an implicit one) its bases' and members'; and
    /// the smart pointer fields those implicit ones destroy.
    #[allow(clippy::type_complexity)]
    fn destructors_run(
        &mut self,
        mut stack: Vec<Entity<'tu>>,
    ) -> (Vec<(Entity<'tu>, String)>, Vec<Entity<'tu>>) {
        let mut seen = HashSet::new();
        let (mut found, mut handles) = (Vec::new(), Vec::new());
        while let Some(owner) = stack.pop() {
            if !seen.insert(owner) {
                continue;
            }
            if let Some(usr) = self.user_destructor(owner) {
                found.push((owner, usr));
            } else if self.in_repo(&owner) {
                stack.extend(subobjects(owner));
                handles.extend(handle_fields(owner));
            }
        }
        (found, handles)
    }

    /// Finds the user-declared (non-defaulted, non-deleted) destructor declared directly on
    /// concrete class `class` (or its primary class template), when declared in the repository.
    fn user_destructor(&mut self, class: Entity<'tu>) -> Option<String> {
        if let Some(cached) = self.user_destructors.get(&class) {
            return cached.clone();
        }
        let def = class.get_definition().unwrap_or(class);
        let usr = find_destructor(def)
            .or_else(|| {
                let primary = origin(def);
                (primary != def).then(|| find_destructor(primary)).flatten()
            })
            .and_then(|dtor| {
                let dtor = origin(dtor);
                self.in_repo(&dtor).then(|| dtor.get_usr().map(|u| u.0))?
            });
        self.user_destructors.insert(class, usr.clone());
        usr
    }
}

/// Local AST check for an object whose construction provably cannot complete: either its
/// initializer directly executes `throw`, or its invoked constructor has a visible body in this
/// translation unit that unconditionally throws at top level before any `return`.
fn local_init_always_throws(var: &Entity) -> bool {
    var.get_children()
        .iter()
        .filter(|c| c.is_expression())
        .any(direct_init_throws)
}

fn direct_init_throws(expr: &Entity) -> bool {
    match expr.get_kind() {
        EntityKind::ThrowExpr => true,
        EntityKind::LambdaExpr | EntityKind::ConditionalOperator | EntityKind::BinaryOperator => {
            false
        }
        EntityKind::CallExpr => {
            if let Some(r) = expr.get_reference()
                && r.get_kind() == EntityKind::Constructor
            {
                let def = r.get_definition().unwrap_or(r);
                if let Some(body) = function_body(&def)
                    && compound_always_throws(&body)
                {
                    return true;
                }
            }
            expr.get_children()
                .iter()
                .filter(|c| c.is_expression())
                .any(direct_init_throws)
        }
        _ => expr
            .get_children()
            .iter()
            .filter(|c| c.is_expression())
            .any(direct_init_throws),
    }
}

/// True when a constructor's top-level block unconditionally hits `throw` before any `return`.
fn compound_always_throws(stmt: &Entity) -> bool {
    match stmt.get_kind() {
        EntityKind::ThrowExpr => true,
        EntityKind::CompoundStmt => {
            for c in stmt.get_children() {
                if c.get_kind() == EntityKind::ReturnStmt {
                    return false;
                }
                if compound_always_throws(&c) {
                    return true;
                }
            }
            false
        }
        _ => false,
    }
}

pub(crate) fn at_of(e: &Entity) -> At {
    e.get_location()
        .map(|l| l.get_expansion_location())
        .map_or(At { line: 0, col: 0 }, |l| At {
            line: l.line,
            col: l.column,
        })
}

fn function_body<'tu>(e: &Entity<'tu>) -> Option<Entity<'tu>> {
    e.get_children()
        .into_iter()
        .find(|c| matches!(c.get_kind(), EntityKind::CompoundStmt | EntityKind::TryStmt))
}

fn is_automatic_var(e: &Entity) -> bool {
    e.get_kind() == EntityKind::VarDecl
        && e.get_tls_kind().is_none()
        && matches!(
            e.get_storage_class(),
            None | Some(StorageClass::None | StorageClass::Auto | StorageClass::Register)
        )
}

/// Implicit template instantiations expose member declarations on their primary.
fn class_members(class: Entity) -> Vec<Entity> {
    let def = class.get_definition().unwrap_or(class);
    let members = def.get_children();
    if members.is_empty()
        && let Some(primary) = def.get_template()
    {
        return primary.get_children();
    }
    members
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

/// The class a `std::unique_ptr<T>` / `std::shared_ptr<T>` value (not a reference) owns.
fn smart_pointee<'tu>(t: clang::Type<'tu>) -> Option<Entity<'tu>> {
    let t = t.get_canonical_type();
    if t.get_kind() != clang::TypeKind::Record
        || !matches!(
            crate::indirect::std_class(t).as_deref(),
            Some("unique_ptr" | "shared_ptr")
        )
        || deleter(t).is_some()
    {
        return None;
    }
    owned_value_class(t.get_template_argument_types()?.into_iter().next()??)
}

/// A `std::unique_ptr<T, D>`'s deleter class `D` when it is not the standard one.
fn deleter<'tu>(t: clang::Type<'tu>) -> Option<Entity<'tu>> {
    let t = t.get_canonical_type();
    if crate::indirect::std_class(t).as_deref() != Some("unique_ptr")
        || t.get_kind() != clang::TypeKind::Record
    {
        return None;
    }
    let d = t.get_template_argument_types()?.get(1).copied()??;
    crate::indirect::std_class(d)
        .is_none()
        .then(|| owned_value_class(d))
        .flatten()
}

/// The nearest virtual destructor declared in `class` or its bases.
fn virtual_destructor(class: Entity) -> Option<Entity> {
    fn walk(class: Entity, depth: usize) -> Option<Entity> {
        if depth > TYPE_DEPTH {
            return None;
        }
        let members = class_members(class);
        let own = members
            .iter()
            .find(|m| m.get_kind() == EntityKind::Destructor && m.is_virtual_method());
        own.copied().or_else(|| {
            (members.into_iter())
                .filter(|m| m.get_kind() == EntityKind::BaseSpecifier)
                .find_map(|b| walk(class_of(b.get_type()?)?, depth + 1))
        })
    }
    walk(class, 0)
}

/// The classes whose destructors destroying a `t` value runs: its own, the elements a standard
/// container, `pair`, `tuple`, `optional` or `variant` holds (not its allocator, comparator or
/// hash, nor a `std::array<T, 0>`'s), or the one a `std::unique_ptr<T>` / `std::shared_ptr<T>`
/// owns when deleting a `T*` cannot run a subclass's.
fn owned_class(t: clang::Type) -> Vec<Entity> {
    fn walk(t: clang::Type, depth: usize) -> Vec<Entity> {
        if depth > TYPE_DEPTH {
            return Vec::new();
        }
        let mut t = t.get_canonical_type();
        for _ in 0..TYPE_DEPTH {
            let Some(element) = t
                .get_element_type()
                .filter(|_| t.get_kind() != clang::TypeKind::Record)
            else {
                break;
            };
            let next = element.get_canonical_type();
            if next == t {
                break;
            }
            t = next;
        }
        if let Some(class) = smart_pointee(t) {
            return exact_delete(class).then_some(class).into_iter().collect();
        }
        let args = || {
            t.get_template_argument_types()
                .unwrap_or_default()
                .into_iter()
                .flatten()
        };
        let indirect = matches!(
            t.get_kind(),
            clang::TypeKind::Pointer
                | clang::TypeKind::LValueReference
                | clang::TypeKind::RValueReference
        );
        let held: Vec<_> = match crate::indirect::std_class(t)
            .filter(|_| !indirect)
            .as_deref()
        {
            Some(
                "vector" | "deque" | "list" | "forward_list" | "set" | "multiset" | "unordered_set"
                | "unordered_multiset" | "optional",
            ) => args().take(1).collect(),
            Some("map" | "multimap" | "unordered_map" | "unordered_multimap") => {
                args().take(2).collect()
            }
            Some("pair" | "tuple" | "variant") => args().collect(),
            Some("array") if !t.get_display_name().trim_end_matches('>').ends_with(" 0") => {
                args().take(1).collect()
            }
            Some("array") => Vec::new(),
            _ => return owned_value_class(t).into_iter().collect(),
        };
        held.into_iter()
            .flat_map(|arg| walk(arg, depth + 1))
            .collect()
    }
    walk(t, 0)
}

/// The classes of the base and member subobjects of a `class` object ([`owned_class`]).
fn subobjects(class: Entity) -> Vec<Entity> {
    let def = class.get_definition().unwrap_or(class);
    def.get_children()
        .into_iter()
        .flat_map(|k| match k.get_kind() {
            EntityKind::BaseSpecifier => k.get_type().and_then(class_of).into_iter().collect(),
            EntityKind::FieldDecl => k.get_type().map(owned_class).unwrap_or_default(),
            _ => Vec::new(),
        })
        .collect()
}

/// A class's smart pointer fields ([`Walker::handle_dtor`]).
fn handle_fields(class: Entity) -> impl Iterator<Item = Entity> {
    let def = class.get_definition().unwrap_or(class);
    def.get_children().into_iter().filter(|k| {
        k.get_kind() == EntityKind::FieldDecl
            && k.get_type().is_some_and(|t| {
                matches!(
                    crate::indirect::std_class(t.get_canonical_type()).as_deref(),
                    Some("unique_ptr" | "shared_ptr")
                ) && t.get_canonical_type().get_kind() == clang::TypeKind::Record
            })
    })
}

/// The variable `return` hands to the caller: `return p;`, `return std::move(p);`.
fn returned_var(ret: Entity) -> Option<Entity> {
    let mut e = ret.get_children().into_iter().find(Entity::is_expression)?;
    for _ in 0..TYPE_DEPTH {
        match e.get_kind() {
            EntityKind::DeclRefExpr => return e.get_reference(),
            EntityKind::CallExpr
                if !e.get_reference().is_some_and(|r| {
                    r.get_kind() == EntityKind::Constructor
                        || crate::indirect::std_name(&r).as_deref() == Some("move")
                }) =>
            {
                return None;
            }
            EntityKind::UnexposedExpr | EntityKind::ParenExpr | EntityKind::CallExpr => {
                e = e.get_children().into_iter().rfind(Entity::is_expression)?;
            }
            _ => return None,
        }
    }
    None
}

/// Whether the object a class prvalue `e` makes is a temporary of this function: it does not go
/// on to initialize a variable (one bound by reference keeps it to the scope's end), a by-value
/// formal, a returned or thrown value, a heap object, or a member.
fn temporary<'tu>(e: Entity<'tu>, parents: &HashMap<Entity<'tu>, Entity<'tu>>) -> bool {
    let mut child = e;
    let mut seen = HashSet::new();
    while seen.insert(child)
        && let Some(&parent) = parents.get(&child)
    {
        match parent.get_kind() {
            EntityKind::UnexposedExpr | EntityKind::ParenExpr => child = parent,
            EntityKind::VarDecl => {
                return parent.get_type().is_some_and(|t| {
                    matches!(
                        t.get_kind(),
                        clang::TypeKind::LValueReference | clang::TypeKind::RValueReference
                    )
                });
            }
            EntityKind::ReturnStmt | EntityKind::ThrowExpr | EntityKind::NewExpr => return false,
            EntityKind::CallExpr => {
                let args = parent.get_arguments().unwrap_or_default();
                let Some(i) = args.iter().position(|&a| a == child) else {
                    return true;
                };
                // a by-value formal is constructed from it; a reference one borrows it
                let formal = parent
                    .get_reference()
                    .and_then(|r| r.get_arguments()?.get(i)?.get_type());
                return formal.is_none_or(|t| {
                    matches!(
                        t.get_canonical_type().get_kind(),
                        clang::TypeKind::LValueReference | clang::TypeKind::RValueReference
                    )
                });
            }
            _ => return parent.is_expression() || parent.is_statement(),
        }
    }
    false
}

/// Deleting a `T*` runs `T`'s own destructor: `T` is final, or no destructor of it or its bases
/// is virtual.
fn exact_delete(class: Entity) -> bool {
    fn virtual_dtor(class: Entity, depth: usize) -> bool {
        depth <= TYPE_DEPTH
            && class_members(class)
                .into_iter()
                .any(|m| match m.get_kind() {
                    EntityKind::Destructor => m.is_virtual_method(),
                    EntityKind::BaseSpecifier => m
                        .get_type()
                        .and_then(class_of)
                        .is_some_and(|b| virtual_dtor(b, depth + 1)),
                    _ => false,
                })
    }
    class_members(class)
        .iter()
        .any(|a| a.get_kind() == EntityKind::FinalAttr)
        || !virtual_dtor(class, 0)
}

/// The class of the object a call gives a smart pointer to destroy, its type written:
/// `std::make_shared<T>(…)`, `std::unique_ptr<B>(new T(…))`, `p.reset(new T(…))`.
fn handed_class<'tu>(c: &Entity<'tu>) -> Option<Entity<'tu>> {
    let r = c.get_reference()?;
    let name = r.get_name()?;
    if matches!(
        name.as_str(),
        "make_shared" | "make_unique" | "allocate_shared"
    ) {
        crate::indirect::std_name(&r)?;
        return smart_pointee(c.get_type()?);
    }
    if r.get_kind() != EntityKind::Constructor && name != "reset"
        || !matches!(
            crate::indirect::std_class(r.get_semantic_parent()?.get_type()?).as_deref(),
            Some("unique_ptr" | "shared_ptr")
        )
    {
        return None;
    }
    c.get_arguments()?.into_iter().find_map(|mut a| {
        for _ in 0..TYPE_DEPTH {
            match a.get_kind() {
                EntityKind::NewExpr => {
                    return owned_value_class(a.get_type()?.get_pointee_type()?);
                }
                EntityKind::UnexposedExpr | EntityKind::ParenExpr => {
                    a = a.get_children().into_iter().find(Entity::is_expression)?;
                }
                _ => return None,
            }
        }
        None
    })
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

/// `T` of a dependent `std::unique_ptr<T>` / `std::shared_ptr<T>` called through by `->`.
fn smart_param<'tu>(t: clang::Type<'tu>, mref: &Entity) -> Option<clang::Type<'tu>> {
    let tokens = sfinae::tokens(mref);
    let arrow = tokens.len() >= 2 && tokens[tokens.len() - 2] == "->";
    let smart = matches!(
        crate::indirect::std_class(t).as_deref(),
        Some("unique_ptr" | "shared_ptr")
    );
    let arg = t.get_template_argument_types()?.into_iter().next()??;
    (arrow && smart && is_type_param(arg)).then_some(arg)
}

/// The template type parameter name peeled from a dependent type (`const Handler&` -> `"Handler"`).
pub(crate) fn peel_type_param_name(mut t: clang::Type) -> Option<String> {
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
                let ident = raw.split_whitespace().find(|w| {
                    !matches!(*w, "const" | "volatile" | "typename" | "struct" | "class")
                })?;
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
        if !matches!(
            cur.get_kind(),
            EntityKind::UnexposedExpr | EntityKind::ParenExpr
        ) {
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
    if matches!(
        t.get_kind(),
        K::Pointer | K::LValueReference | K::RValueReference
    ) {
        return true;
    }
    let mut cur = *base;
    for _ in 0..4 {
        if !matches!(
            cur.get_kind(),
            EntityKind::UnexposedExpr | EntityKind::ParenExpr
        ) {
            break;
        }
        match cur.get_children().into_iter().next() {
            Some(next) => cur = next,
            None => break,
        }
    }
    if matches!(
        cur.get_kind(),
        EntityKind::DeclRefExpr | EntityKind::MemberRefExpr
    ) && let Some(r) = cur.get_reference()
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
    /// the class's methods (or constructors) of that name and number of arguments, and the
    /// object's class when a subclass may override them (a pointer, a reference, `this`)
    Candidates(Vec<Entity<'tu>>, Option<Entity<'tu>>),
    // Candidate methods and the bound class of the lambda parameter used to call each.
    Lambda(Vec<(Entity<'tu>, Entity<'tu>)>),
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

/// A standard container's methods that give an iterator.
const ITERATORS: [&str; 11] = [
    "begin",
    "end",
    "cbegin",
    "cend",
    "rbegin",
    "rend",
    "crbegin",
    "crend",
    "find",
    "lower_bound",
    "upper_bound",
];

impl<'tu> Walker<'_, 'tu> {
    fn lambda_methods(&self, callee: &Entity<'tu>, ty: clang::Type) -> Dependent<'tu> {
        let Some(classes) = lambda_receiver_param(callee).and_then(|p| self.base_arguments.get(&p))
        else {
            return Dependent::TypeParam;
        };
        let Some(name) = member_name(callee) else {
            return Dependent::Unknown;
        };
        let constant = is_const_object(ty);
        let mut targets = Vec::new();
        for &class in classes {
            for m in members(class, &name, None, 0) {
                if !constant || m.is_const_method() || m.is_static_method() {
                    targets.push((m, class));
                }
            }
        }
        Dependent::Lambda(targets)
    }

    /// A member call on an object declared `auto` in a template: the type its initializer names
    /// (`auto* p = static_cast<std::shared_ptr<T>*>(a)`), copied through `auto b = a`. A class of
    /// a system header is outside; anything else, the repository's own templates included, stays
    /// unknown. An iterator a standard container gives (`auto it = items_.begin()`) points to
    /// the container's element: a repository class's members are looked up.
    fn auto_object(
        &mut self,
        base: Entity<'tu>,
        mut t: clang::Type<'tu>,
    ) -> Result<(Entity<'tu>, bool), Dependent<'tu>> {
        use clang::TypeKind as K;
        // only pointers and references are taken off: an undeduced `auto`'s pointee is itself
        for _ in 0..TYPE_DEPTH {
            match (t.get_kind(), t.get_pointee_type()) {
                (K::Pointer | K::LValueReference | K::RValueReference, Some(p)) => t = p,
                _ => break,
            }
        }
        let is_auto = |v: &Entity| {
            v.get_kind() == EntityKind::VarDecl
                && v.get_type().is_some_and(|t| t.get_kind() == K::Auto)
        };
        let mut var = base
            .get_reference()
            .filter(|v| t.get_kind() == K::Auto && v.get_kind() == EntityKind::VarDecl);
        let mut init = None;
        for _ in 0..TYPE_DEPTH {
            init = var.and_then(|v| v.get_children().into_iter().rfind(Entity::is_expression));
            var = init.and_then(|i| i.get_reference()).filter(is_auto);
            if var.is_none() {
                break;
            }
        }
        let init = init.ok_or(Dependent::Unknown)?;
        match init.get_type().and_then(class_of) {
            Some(d)
                if d.get_location().is_some_and(|l| l.is_in_system_header())
                    && !self.in_repo(&d) =>
            {
                Err(Dependent::Outside)
            }
            Some(_) => Err(Dependent::Unknown),
            None => self.element(init).unwrap_or(Err(Dependent::Unknown)),
        }
    }

    /// The element an iterator from a standard container's `begin()` / `find(…)` call points to
    /// (`std::set<Interval<T>>` → `Interval`, const in a set or through a const container). A
    /// map's is a `std::pair`, outside.
    fn element(
        &mut self,
        call: Entity<'tu>,
    ) -> Option<Result<(Entity<'tu>, bool), Dependent<'tu>>> {
        use clang::TypeKind as K;
        let callee = call.get_children().into_iter().next()?;
        let name = member_name(&callee).filter(|_| {
            call.get_kind() == EntityKind::CallExpr
                && callee.get_kind() == EntityKind::MemberRefExpr
        })?;
        if !ITERATORS.contains(&name.as_str()) {
            return None;
        }
        let mut ct = member_base(&callee)?.get_type()?;
        for _ in 0..TYPE_DEPTH {
            match (ct.get_kind(), ct.get_pointee_type()) {
                (K::Pointer | K::LValueReference | K::RValueReference, Some(p)) => ct = p,
                _ => break,
            }
        }
        let container = class_of(ct)?;
        if !container.get_location()?.is_in_system_header() || self.in_repo(&container) {
            return None;
        }
        let set = match crate::indirect::std_name(&container)?.as_str() {
            "map" | "multimap" | "unordered_map" | "unordered_multimap" => {
                return Some(Err(Dependent::Outside));
            }
            "set" | "multiset" | "unordered_set" | "unordered_multiset" => true,
            "vector" | "deque" | "list" | "forward_list" | "array" => false,
            _ => return None,
        };
        let elem = class_of(ct.get_template_argument_types()?.first().copied()??)?;
        Some(if self.in_repo(&elem) {
            Ok((
                elem,
                set || name.starts_with('c') || ct.is_const_qualified(),
            ))
        } else {
            Err(Dependent::Outside)
        })
    }

    /// The functions a dependent call `c` in function `around` can mean, by the types written:
    /// `s.size()` on a `basic_string_view<Char>` names that template's `size` methods,
    /// `view<Char>(p, n)` its constructors.
    fn dependent(
        &mut self,
        c: &Entity<'tu>,
        callee: Option<&Entity<'tu>>,
        around: &Entity<'tu>,
    ) -> Dependent<'tu> {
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
                && operands.iter().all(|k| {
                    k.get_type().is_some_and(|t| {
                        if t.get_kind() == clang::TypeKind::Dependent {
                            dependent_field_type(**k, Some(around)).is_some_and(is_builtin_operand)
                        } else {
                            is_builtin_operand(t)
                        }
                    })
                })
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
            // a const object (`const view<Char>& s`, `this` in a const method) only takes const
            // methods
            let base = member_base(callee);
            let (class, constant) = match base {
                Some(base) => {
                    let Some(t) = base.get_type() else {
                        return Dependent::Unknown;
                    };
                    match class_of(t) {
                        Some(d) => (d, is_const_object(t)),
                        None if is_type_param(t) => return self.lambda_methods(callee, t),
                        None => match dependent_field(base, around) {
                            Some(found) => found,
                            None => match self.auto_object(base, t) {
                                Ok(found) => found,
                                Err(d) => return d,
                            },
                        },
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
            // `b->Base<T>::run()` calls the class written; through a pointer, a reference or
            // `this` the object may be a subclass overriding the method
            let (name, qualified) = member(callee).unzip();
            let qualified = qualified == Some(true);
            let lookup = written_class(callee).filter(|_| qualified).unwrap_or(class);
            let dispatch = (!qualified && base.is_none_or(by_address)).then_some(class);
            let mut list = callee
                .get_reference()
                .filter(|r| r.get_kind() == EntityKind::OverloadedDeclRef)
                .and_then(|r| r.get_overloaded_declarations())
                .filter(|list| !list.is_empty())
                .unwrap_or_else(|| {
                    name.map_or_else(Vec::new, |name| members(lookup, &name, None, 0))
                });
            if constant {
                list.retain(|k| k.is_const_method() || k.is_static_method());
            }
            return if list.is_empty() {
                Dependent::Unknown
            } else {
                Dependent::Candidates(list, dispatch)
            };
        }
        // a construction or a conversion: `T(x)`, `char(c)`, `view<Char>(p, n)`, `S<T>{a, b}`
        let Some(t) = c.get_type() else {
            return Dependent::Unknown;
        };
        if is_builtin_operand(t)
            && kids.iter().take_while(|k| !k.is_expression()).any(|k| {
                k.get_kind() == EntityKind::TypeRef
                    && k.get_type()
                        .is_some_and(|ty| ty.get_canonical_type() == t.get_canonical_type())
            })
        {
            return Dependent::Conversion;
        }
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
            return if is_type_param(t) || alias_conversion(&kids, t) {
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
            .collect();
        if list.is_empty() {
            Dependent::Unknown
        } else {
            Dependent::Candidates(list, None)
        }
    }
}

pub(crate) fn is_class(k: EntityKind) -> bool {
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
pub(crate) fn class_of<'tu>(mut t: clang::Type<'tu>) -> Option<Entity<'tu>> {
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

/// `U{1}`, `U(b)` with `using U = typename T::U`: a type nothing written says, made from one
/// builtin value, is a conversion as a type parameter's is.
fn alias_conversion(kids: &[Entity], t: clang::Type) -> bool {
    let mut args: Vec<Entity> = kids.iter().filter(|k| k.is_expression()).copied().collect();
    if let [list] = args[..]
        && list.get_kind() == EntityKind::InitListExpr
    {
        args = list.get_children();
    }
    !kids.first().is_some_and(Entity::is_expression)
        && is_type_param(t.get_canonical_type())
        && matches!(args[..], [arg] if arg.get_type().is_some_and(is_builtin_operand))
}

/// The class of the field a dependent expression names: `RelaxedAtomic<T>::v_` or `Base::v_` in
/// the class written, `this->v_` in the object's class, either or their bases declaring it.
fn dependent_field<'tu>(base: Entity<'tu>, around: &Entity<'tu>) -> Option<(Entity<'tu>, bool)> {
    let t = match base.get_kind() {
        _ if base.get_reference().is_some() => return None,
        EntityKind::DeclRefExpr => {
            let name = base.get_range()?.tokenize().last()?.get_spelling();
            field(written_class(&base)?, &name, 0)?.get_type()?
        }
        EntityKind::MemberRefExpr => dependent_field_type(base, Some(around))?,
        _ => return None,
    };
    Some((class_of(t)?, is_const_object(t)))
}

fn dependent_field_type<'tu>(
    e: Entity<'tu>,
    around: Option<&Entity<'tu>>,
) -> Option<clang::Type<'tu>> {
    if e.get_kind() != EntityKind::MemberRefExpr {
        return None;
    }
    if let Some(r) = e.get_reference() {
        return (r.get_kind() == EntityKind::FieldDecl).then(|| r.get_type())?;
    }
    let class = match member_base(&e) {
        Some(object) => class_of(object.get_type()?)?,
        None => around?
            .get_semantic_parent()
            .filter(|p| is_class(p.get_kind()))?,
    };
    field(class, &member_name(&e)?, 0)?.get_type()
}

/// The data member named `name` of `class`, else of its bases.
fn field<'tu>(class: Entity<'tu>, name: &str, depth: usize) -> Option<Entity<'tu>> {
    let all = class_members(class);
    let own = all.iter().find(|k| {
        matches!(k.get_kind(), EntityKind::FieldDecl | EntityKind::VarDecl)
            && k.get_name().as_deref() == Some(name)
    });
    own.copied().or_else(|| {
        (depth < TYPE_DEPTH).then_some(())?;
        all.iter()
            .filter(|k| k.get_kind() == EntityKind::BaseSpecifier)
            .find_map(|b| field(class_of(b.get_type()?)?, name, depth + 1))
    })
}

pub(crate) fn member_base<'tu>(callee: &Entity<'tu>) -> Option<Entity<'tu>> {
    callee
        .get_children()
        .into_iter()
        .find(Entity::is_expression)
}

fn lambda_receiver_param<'tu>(callee: &Entity<'tu>) -> Option<Entity<'tu>> {
    let decl = member_base(callee)?.get_reference()?;
    if decl.get_kind() != EntityKind::ParmDecl
        || decl.get_semantic_parent()?.get_name().as_deref() != Some("operator()")
    {
        return None;
    }
    let name = peel_type_param_name(decl.get_type()?)?;
    decl.get_children()
        .into_iter()
        .filter_map(|c| c.get_reference())
        .find(|p| {
            p.get_kind() == EntityKind::TemplateTypeParameter
                && p.get_name().as_ref() == Some(&name)
        })
}

/// The member a dependent member expression names (`s.size`, `p->template get<T>`,
/// `b->Base<T>::run`): libclang gives it no name, so it is read from the tokens after the object's.
pub(crate) fn member_name(callee: &Entity) -> Option<String> {
    member(callee).map(|(name, _)| name)
}

/// [`member_name`], and whether a class qualifies it: a `::` outside template arguments after the
/// object (`ns::p->run` is not qualified).
fn member(callee: &Entity) -> Option<(String, bool)> {
    let all = callee.get_range()?.tokenize();
    let skip = match member_base(callee) {
        Some(base) => base.get_range()?.tokenize().len(),
        None => 0,
    };
    let rest: Vec<String> = all.iter().skip(skip).map(|t| t.get_spelling()).collect();
    let (mut depth, mut start) = (0, 0);
    for (i, w) in rest.iter().enumerate() {
        match w.as_str() {
            "<" => depth += 1,
            ">" => depth -= 1,
            ">>" => depth -= 2,
            "::" if depth == 0 => start = i + 1,
            _ => {}
        }
    }
    let w = rest[start..]
        .iter()
        .find(|w| !matches!(w.as_str(), "." | "->" | "template"))?;
    (w.chars().all(|c| c.is_alphanumeric() || c == '_')
        && w.chars().next().is_some_and(|c| !c.is_ascii_digit()))
    .then(|| (w.clone(), start > 0))
}

/// The class a qualified name writes first: `Base<T>` in `b->Base<T>::run`, `Helper` in
/// `Helper::Delete`.
fn written_class<'tu>(e: &Entity<'tu>) -> Option<Entity<'tu>> {
    e.get_children()
        .into_iter()
        .find_map(|k| match k.get_kind() {
            EntityKind::TemplateRef => k.get_reference().filter(|r| is_class(r.get_kind())),
            EntityKind::TypeRef => class_of(k.get_type()?),
            _ => None,
        })
}

/// An object reached through a pointer or a reference (`b->`, `this->`, `r.` with `Base<T>& r`),
/// which may be a subclass. A dependent value's type is `Unexposed`, not a record, and an
/// expression's type is never a reference, so a reference is told by its declaration.
fn by_address(base: Entity) -> bool {
    use clang::TypeKind as K;
    let kind = |t: Option<clang::Type>| t.map(|t| t.get_canonical_type().get_kind());
    kind(base.get_type()) == Some(K::Pointer)
        || matches!(
            kind(base.get_reference().and_then(|d| d.get_type())),
            Some(K::LValueReference | K::RValueReference)
        )
}

/// An operand naming only static or free functions (`Helper::Delete` of a dependent base,
/// `fwd<T>`), not a data member of that name.
fn function_address(operand: &Entity) -> bool {
    if operand.get_kind() != EntityKind::DeclRefExpr {
        return false;
    }
    let named = match operand.get_reference() {
        Some(r) if r.get_kind() == EntityKind::OverloadedDeclRef => {
            r.get_overloaded_declarations().unwrap_or_default()
        }
        Some(r) => vec![r],
        None => {
            let (Some(class), Some(name)) = (
                written_class(operand),
                operand
                    .get_range()
                    .and_then(|r| Some(r.tokenize().last()?.get_spelling())),
            ) else {
                return false;
            };
            if field(class, &name, 0).is_some() {
                return false;
            }
            members(class, &name, None, 0)
        }
    };
    !named.is_empty()
        && named.iter().all(|f| {
            f.is_static_method()
                || (is_function(f.get_kind())
                    && !f
                        .get_semantic_parent()
                        .is_some_and(|p| is_class(p.get_kind())))
        })
}

/// The methods named `name` that take `nargs` arguments in `class`, else in its bases (a name
/// found in the class hides the bases').
fn members<'tu>(
    class: Entity<'tu>,
    name: &str,
    nargs: Option<usize>,
    depth: usize,
) -> Vec<Entity<'tu>> {
    if depth > TYPE_DEPTH {
        return Vec::new();
    }
    let mut named = Vec::new();
    let mut bases = Vec::new();
    for k in class_members(class) {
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
        return named
            .into_iter()
            .filter(|k| nargs.is_none_or(|n| takes(k, n)))
            .collect();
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

fn parameters<'tu>(f: &Entity<'tu>) -> Vec<Entity<'tu>> {
    f.get_arguments().unwrap_or_else(|| {
        f.get_children()
            .into_iter()
            .filter(|k| k.get_kind() == EntityKind::ParmDecl)
            .collect()
    })
}

fn parameter_pack(p: &Entity) -> bool {
    p.get_type()
        .is_some_and(|t| t.get_display_name().ends_with("..."))
}

/// Required and fixed parameters, plus a C vararg or template parameter pack.
fn arity(f: &Entity, params: &[Entity]) -> (usize, usize) {
    let mut min = 0;
    let mut max = 0;
    let mut variadic = f.is_variadic();
    for p in params {
        if parameter_pack(p) {
            variadic = true;
        } else {
            max += 1;
            let default = p.get_children().iter().any(|k| k.is_expression())
                && p.get_range()
                    .is_some_and(|r| r.tokenize().iter().any(|t| t.get_spelling() == "="));
            min += usize::from(!default);
        }
    }
    (min, if variadic { usize::MAX } else { max })
}

fn takes(f: &Entity, n: usize) -> bool {
    let (min, max) = arity(f, &parameters(f));
    (min..=max).contains(&n)
}

fn filter_overloads<'tu>(
    candidates: &mut Vec<Entity<'tu>>,
    call: &Entity<'tu>,
    callee: Option<&Entity<'tu>>,
) {
    let args = call.get_arguments().unwrap_or_else(|| {
        let skip = usize::from(callee.is_some_and(|k| k.is_expression()));
        call.get_children()
            .into_iter()
            .skip(skip)
            .filter(Entity::is_expression)
            .collect()
    });
    let fixed = args
        .iter()
        .filter(|arg| arg.get_kind() != EntityKind::PackExpansionExpr)
        .count();
    let callee_tokens = callee.map(sfinae::tokens).unwrap_or_default();
    let explicit = explicit_argument_count(&callee_tokens);
    let typed: Vec<_> = args.iter().map(argument_type).collect();
    let first_pack = args
        .iter()
        .position(|arg| arg.get_kind() == EntityKind::PackExpansionExpr);
    candidates.retain(|f| {
        let params = parameters(f);
        let (min, max) = arity(f, &params);
        let inputs = params
            .iter()
            .zip(&typed[..first_pack.unwrap_or(typed.len())])
            .take_while(|(param, _)| !parameter_pack(param));
        fixed <= max
            && (fixed < args.len() || fixed >= min)
            && inputs.clone().all(|(param, actual)| {
                actual.is_none_or(|actual| argument_can_bind(actual, param, f, explicit.is_some()))
            })
            && constraints_allow(f, inputs, explicit.unwrap_or(0))
    });
    if let [Some(actual)] = typed.as_slice() {
        // Prefer a viable one-argument overload for a class's own nested type over
        // an overload for an enclosing template parameter.
        let matches: HashSet<_> = candidates
            .iter()
            .filter_map(|f| {
                let [param]: [Entity<'_>; 1] = parameters(f).try_into().ok()?;
                let owner = f.get_semantic_parent()?;
                let expected = referent(param.get_type()?);
                nested_argument_matches(actual.ty, expected, owner).then_some(owner)
            })
            .collect();
        if !matches.is_empty() {
            candidates.retain(|f| {
                f.get_kind() != EntityKind::Method
                    || !f
                        .get_semantic_parent()
                        .is_some_and(|owner| matches.contains(&owner))
                    || !parameters(f)
                        .first()
                        .and_then(Entity::get_type)
                        .map(referent)
                        .is_some_and(|t| {
                            t.get_kind() == clang::TypeKind::Unexposed
                                && t.get_declaration().is_none()
                        })
            });
        }
    }
}

fn explicit_argument_count(words: &[String]) -> Option<usize> {
    let open = words.iter().position(|w| w == "<")?;
    let (end, args) = words[open + 1..].split_last()?;
    let countable = end == ">"
        && !args
            .iter()
            .any(|w| matches!(w.as_str(), "<" | ">" | ">>" | "..."));
    Some(if countable {
        usize::from(!args.is_empty()) + args.iter().filter(|w| w.as_str() == ",").count()
    } else {
        usize::MAX
    })
}

fn constraints_allow<'a, 'tu: 'a>(
    f: &Entity<'tu>,
    inputs: impl Iterator<Item = (&'a Entity<'tu>, &'a Option<ArgumentType<'tu>>)>,
    explicit: usize,
) -> bool {
    if f.get_kind() != EntityKind::FunctionTemplate {
        return true;
    }
    use EntityKind as E;
    use clang::TypeKind as K;
    let template_params: Vec<_> = f
        .get_children()
        .into_iter()
        .filter(|p| {
            matches!(
                p.get_kind(),
                E::TemplateTypeParameter
                    | E::NonTypeTemplateParameter
                    | E::TemplateTemplateParameter
            )
        })
        .collect();
    let deduced = &template_params[explicit.min(template_params.len())..];
    let bindings: Vec<_> = inputs
        .filter_map(|(p, actual)| {
            let ty = p.get_type()?.get_canonical_type();
            if ty.get_kind() == K::RValueReference {
                return None;
            }
            let expected = referent(ty);
            let tp = deduced.iter().find(|tp| {
                tp.get_kind() == E::TemplateTypeParameter
                    && tp
                        .get_type()
                        .is_some_and(|t| unqualified(t) == unqualified(expected))
            })?;
            let actual = actual.as_ref()?;
            let facts = sfinae::TypeFacts::from_type(
                actual.ty,
                actual.expr,
                ty.get_kind() == K::LValueReference && !expected.is_const_qualified(),
            );
            Some((*tp, facts))
        })
        .collect();
    template_params
        .iter()
        .filter_map(sfinae::enable_if)
        .all(|expr| {
            sfinae::evaluate(expr, &bindings, deduced, &detection_fails) != sfinae::Tribool::False
        })
}

fn detection_fails(primary: Entity) -> bool {
    use EntityKind as E;
    if primary.get_kind() != E::ClassTemplate
        || !primary.get_children().iter().any(|c| {
            c.get_kind() == E::BaseSpecifier
                && c.get_reference().is_some_and(|r| {
                    r.get_name().as_deref() == Some("false_type") && sfinae::std_decl(r)
                })
        })
    {
        return false;
    }
    let Some(scope) = primary.get_lexical_parent() else {
        return false;
    };
    let mut specializations = scope
        .get_children()
        .into_iter()
        .filter(|c| {
            matches!(
                c.get_kind(),
                E::ClassTemplatePartialSpecialization | E::StructDecl | E::ClassDecl
            ) && c
                .get_template()
                .is_some_and(|t| t.get_canonical_entity() == primary.get_canonical_entity())
        })
        .peekable();
    specializations.peek().is_some() && specializations.all(detected_call_fails)
}

fn detected_call_fails(specialization: Entity) -> bool {
    use EntityKind as E;
    let children = specialization.get_children();
    let [tp, trait_arg, ..] = children.as_slice() else {
        return false;
    };
    if tp.get_kind() != E::TemplateTypeParameter
        || trait_arg.get_reference() != Some(*tp)
        || !sfinae::tokens(&specialization)
            .windows(4)
            .any(|w| w == ["void_t", "<", "decltype", "("])
    {
        return false;
    }
    let Some(call) = children.iter().find(|c| c.get_kind() == E::CallExpr) else {
        return false;
    };
    let children = call.get_children();
    let [callee, declval] = children.as_slice() else {
        return false;
    };
    let declval_children = declval.get_children();
    let [declval_callee] = declval_children.as_slice() else {
        return false;
    };
    if declval.get_kind() != E::CallExpr
        || !standard_call(declval_callee, &["declval"])
        || !declval_callee
            .get_children()
            .iter()
            .any(|c| c.get_kind() == E::TypeRef && c.get_reference() == Some(*tp))
    {
        return false;
    }
    let overloads = referenced_overloads(callee);
    !overloads.is_empty() && overloads.iter().all(scalar_cannot_call)
}

fn scalar_cannot_call(f: &Entity) -> bool {
    use EntityKind as E;
    let params = parameters(f);
    let (min, max) = arity(f, &params);
    if !(min..=max).contains(&1) {
        return true;
    }
    let Some(expected) = params.first().and_then(Entity::get_type).map(referent) else {
        return false;
    };
    let expected = expected.get_canonical_type();
    if expected.get_kind() == clang::TypeKind::Pointer {
        return true;
    }
    let children = f.get_children();
    let template_types = children
        .iter()
        .filter(|c| c.get_kind() == E::TemplateTypeParameter)
        .filter_map(Entity::get_type);
    template_types.into_iter().any(|t| {
        let name = unqualified(t);
        if class_of(expected).is_some() && contains_type_parameter(expected, &name) {
            return true;
        }
        if unqualified(expected) != name {
            return false;
        }
        let member = format!("{name}::");
        f.get_type()
            .into_iter()
            .chain(
                children
                    .iter()
                    .filter(|c| c.get_kind() == E::NonTypeTemplateParameter)
                    .filter_map(Entity::get_type),
            )
            .any(|t| t.get_canonical_type().get_display_name().contains(&member))
    })
}

fn referenced_overloads<'tu>(callee: &Entity<'tu>) -> Vec<Entity<'tu>> {
    overload_set(callee).unwrap_or_else(|| callee.get_reference().into_iter().collect())
}

fn standard_call(callee: &Entity, names: &[&str]) -> bool {
    let overloads = referenced_overloads(callee);
    !overloads.is_empty()
        && overloads.into_iter().all(|d| {
            d.get_name().is_some_and(|n| names.contains(&n.as_str())) && sfinae::std_decl(d)
        })
}

fn referent(t: clang::Type<'_>) -> clang::Type<'_> {
    match t.get_kind() {
        clang::TypeKind::LValueReference | clang::TypeKind::RValueReference => {
            t.get_pointee_type().unwrap_or(t)
        }
        _ => t,
    }
}

#[derive(Clone, Copy)]
struct ArgumentType<'tu> {
    ty: clang::Type<'tu>,
    constant: bool,
    expr: Entity<'tu>,
}

/// Recovers a dependent auto initialized by a named value or a zero-argument member.
fn auto_initializer(e: Entity<'_>) -> Option<Entity<'_>> {
    e.get_reference()
        .filter(|d| d.get_kind() == EntityKind::VarDecl)?
        .get_children()
        .into_iter()
        .find(Entity::is_expression)
}

fn member_result(call: Entity<'_>) -> Option<(clang::Type<'_>, clang::Type<'_>)> {
    let callee = call.get_children().into_iter().next()?;
    if call.get_kind() != EntityKind::CallExpr
        || callee.get_kind() != EntityKind::MemberRefExpr
        || call_nargs(&call, Some(&callee)) != 0
    {
        return None;
    }
    let receiver = member_base(&callee)?.get_type()?;
    let class = class_of(receiver)?;
    let name = member_name(&callee)?;
    let mut overloads = members(class, &name, Some(0), 0);
    let constant = is_const_object(receiver);
    if constant || overloads.iter().any(|m| !m.is_const_method()) {
        overloads.retain(|m| m.is_const_method() == constant);
    }
    let [method] = overloads.as_slice() else {
        return None;
    };
    Some((method.get_result_type()?, referent(receiver)))
}

fn argument_type<'tu>(e: &Entity<'tu>) -> Option<ArgumentType<'tu>> {
    use clang::TypeKind as K;
    let mut ty = referent(e.get_type()?);
    if ty.get_kind() == K::Auto && ty.get_canonical_type().get_kind() == K::Auto {
        let init = auto_initializer(*e)?;
        ty = init.get_type()?;
        if ty.get_kind() == K::Dependent {
            ty = member_result(init)?.0;
        }
    }
    if ty.get_kind() == K::Dependent
        && e.get_kind() == EntityKind::CallExpr
        && let [callee, operand] = e.get_children().as_slice()
        && standard_call(callee, &["move", "forward"])
    {
        return argument_type(operand);
    }
    let mut constant = ty.is_const_qualified();
    // libclang leaves *it dependent even when it is a const T* from a class template.
    if e.get_kind() == EntityKind::UnaryOperator
        && ty.get_kind() == K::Dependent
        && e.get_range()?.tokenize().first()?.get_spelling() == "*"
    {
        let operand = *e.get_children().first()?;
        let init = auto_initializer(operand)?;
        let (result, receiver) = member_result(init)?;
        let pointee = result.get_canonical_type().get_pointee_type()?;
        constant = pointee.is_const_qualified();
        ty = class_of(receiver)
            .and_then(|class| {
                let name = unqualified(pointee);
                class_type_bindings(class, receiver)
                    .find_map(|(param, arg)| (unqualified(param) == name).then_some(arg))
            })
            .unwrap_or(pointee);
    }
    Some(ArgumentType {
        ty,
        constant,
        expr: *e,
    })
}

fn class_type_bindings<'tu>(
    class: Entity<'tu>,
    ty: clang::Type<'tu>,
) -> impl Iterator<Item = (clang::Type<'tu>, clang::Type<'tu>)> {
    class_template_arguments(class, ty).filter_map(|(p, t)| Some((p.get_type()?, t)))
}

fn class_template_arguments<'tu>(
    class: Entity<'tu>,
    ty: clang::Type<'tu>,
) -> impl Iterator<Item = (Entity<'tu>, clang::Type<'tu>)> {
    class
        .get_children()
        .into_iter()
        .filter(|p| {
            matches!(
                p.get_kind(),
                EntityKind::TemplateTypeParameter
                    | EntityKind::NonTypeTemplateParameter
                    | EntityKind::TemplateTemplateParameter
            )
        })
        .zip(ty.get_template_argument_types().unwrap_or_default())
        .filter_map(|(param, arg)| Some((param, arg?)))
}

fn unqualified(ty: clang::Type) -> String {
    let name = ty.get_canonical_type().get_display_name();
    match name.strip_prefix("const ") {
        Some(name) => name.to_owned(),
        None => name,
    }
}

fn nested_argument_matches(actual: clang::Type, expected: clang::Type, owner: Entity) -> bool {
    let nested_here =
        |ty: clang::Type| ty.get_declaration().and_then(|d| d.get_semantic_parent()) == Some(owner);
    if !nested_here(actual) || !nested_here(expected) {
        return false;
    }
    let expected = unqualified(expected);
    if unqualified(actual) == expected {
        return true;
    }
    let actual = actual.get_canonical_type();
    class_of(actual).is_some_and(|class| {
        class.get_children().iter().any(|m| {
            (m.get_kind() == EntityKind::ConversionFunction
                || m.get_template_kind() == Some(EntityKind::ConversionFunction))
                && m.get_result_type().is_some_and(|t| {
                    let name = class_type_bindings(class, actual)
                        .fold(unqualified(t), |name, (param, arg)| {
                            name.replace(&unqualified(param), &unqualified(arg))
                        });
                    name == expected
                })
        })
    })
}

/// Infix and prefix syntax put the overloaded function after the first operand.
fn operator_callee<'tu>(kids: &[Entity<'tu>], call: &Entity<'tu>) -> Option<Entity<'tu>> {
    let op = kids.iter().skip(1).copied().find(|k| {
        k.get_kind() == EntityKind::DeclRefExpr
            && k.get_reference().is_some_and(|r| {
                r.get_kind() == EntityKind::OverloadedDeclRef
                    && r.get_name().is_some_and(|n| n.starts_with("operator"))
            })
    })?;
    (!call.get_arguments()?.contains(&op)).then_some(op)
}

// Clang can leave a logical expression dependent even when both operands are
// pointers. This also occurs inside the double negation of an assert expansion.
fn scalar_operand<'tu>(e: &Entity<'tu>, around: Option<&Entity<'tu>>) -> bool {
    let scalar = |t: clang::Type| {
        is_builtin_operand(t) && t.get_canonical_type().get_kind() != clang::TypeKind::Enum
    };
    let Some(ty) = e.get_type() else { return false };
    if ty.get_kind() != clang::TypeKind::Dependent {
        return scalar(ty);
    }
    let kids = e.get_children();
    let boolean_op = |op: &str| {
        matches!(
            op,
            "!" | "&&" | "||" | "==" | "!=" | "<" | ">" | "<=" | ">="
        )
    };
    match e.get_kind() {
        EntityKind::MemberRefExpr => dependent_field_type(*e, around).is_some_and(scalar),
        EntityKind::ParenExpr | EntityKind::UnexposedExpr => {
            kids.first().is_some_and(|k| scalar_operand(k, around))
        }
        EntityKind::BinaryOperator => {
            e.get_name()
                .or_else(|| crate::indirect::binop(e))
                .is_some_and(|op| boolean_op(&op))
                && kids.iter().all(|k| scalar_operand(k, around))
        }
        EntityKind::CallExpr => {
            if let Some(op) = operator_callee(&kids, e).and_then(|k| k.get_reference()?.get_name())
            {
                return op.strip_prefix("operator").is_some_and(boolean_op)
                    && e.get_arguments()
                        .is_some_and(|args| args.iter().all(|k| scalar_operand(k, around)));
            }
            member_result(*e).is_some_and(|(ty, _)| scalar(ty))
        }
        _ => false,
    }
}

fn argument_can_bind(
    actual: ArgumentType,
    param: &Entity,
    f: &Entity,
    explicit_template_args: bool,
) -> bool {
    use clang::TypeKind as K;
    let Some(param_type) = param.get_type() else {
        return true;
    };
    let expected = referent(param_type);
    if recursive_binding(actual.ty, expected) {
        return false;
    }
    let operand = actual.ty.get_canonical_type();
    let expected_kind = expected.get_canonical_type().get_kind();
    if expected_kind == K::Enum
        && (scalar_operand(&actual.expr, None)
            || (is_builtin_operand(operand)
                && operand.get_declaration() != expected.get_canonical_type().get_declaration()))
    {
        return false;
    }
    // A class without bases or conversion members cannot supply a pointer or enum.
    if matches!(expected_kind, K::Pointer | K::Enum)
        && operand.get_kind() == K::Record
        && let Some(class) = class_of(operand)
        && let Some(class) = class.get_template().or_else(|| class.get_definition())
    {
        let can_convert = class.get_children().into_iter().any(|m| {
            matches!(
                m.get_kind(),
                EntityKind::ConversionFunction | EntityKind::BaseSpecifier
            ) || (m.get_kind() == EntityKind::FunctionTemplate
                && m.get_template_kind() == Some(EntityKind::ConversionFunction))
        });
        if !can_convert {
            return false;
        }
    }

    if actual.expr.get_kind() == EntityKind::LambdaExpr
        && crate::indirect::std_class(expected).as_deref() == Some("function")
        && let Some(inputs) = expected
            .get_template_argument_types()
            .and_then(|a| a.into_iter().next()?)
            .and_then(|sig| sig.get_argument_types())
    {
        let points_to_const = |t: clang::Type| {
            t.get_pointee_type()
                .filter(|_| t.get_kind() == K::Pointer)
                .map(|p| p.is_const_qualified())
        };
        let params = actual.expr.get_children();
        let lambda = params
            .iter()
            .filter(|p| p.get_kind() == EntityKind::ParmDecl);
        for (input, param) in inputs.into_iter().zip(lambda) {
            if points_to_const(input) == Some(true)
                && param.get_type().and_then(points_to_const) == Some(false)
            {
                return false;
            }
        }
    }

    let deduced = |ty: clang::Type| {
        let name = unqualified(ty);
        f.get_children().iter().any(|p| {
            p.get_kind() == EntityKind::TemplateTypeParameter
                && p.get_type().is_some_and(|t| unqualified(t) == name)
        })
    };
    // A scalar cannot deduce a template parameter from a class specialization.
    if !explicit_template_args
        && is_builtin_operand(actual.ty)
        && let Some(args) = expected.get_template_argument_types()
        && args.into_iter().flatten().any(deduced)
    {
        return false;
    }

    !(param_type.get_kind() == K::RValueReference
        && !expected.is_const_qualified()
        && actual.constant
        && unqualified(actual.ty) == unqualified(expected)
        && !deduced(expected))
}

fn contains_type_parameter(ty: clang::Type, parameter: &str) -> bool {
    let ty = ty.get_canonical_type();
    unqualified(ty) == parameter
        || ty
            .get_pointee_type()
            .is_some_and(|t| contains_type_parameter(t, parameter))
        || ty.get_template_argument_types().is_some_and(|args| {
            args.into_iter()
                .flatten()
                .any(|t| contains_type_parameter(t, parameter))
        })
}

fn recursive_binding(actual: clang::Type, expected: clang::Type) -> bool {
    use EntityKind as E;
    let parameter = unqualified(actual);
    let expected = expected.get_canonical_type();
    if !parameter
        .strip_prefix("type-parameter-")
        .is_some_and(|s| s.bytes().all(|c| c.is_ascii_digit() || c == b'-'))
        || !contains_type_parameter(expected, &parameter)
    {
        return false;
    }
    let Some(class) = expected
        .get_declaration()
        .filter(|c| c.get_kind() == E::ClassTemplate)
        .and_then(|c| c.get_definition())
    else {
        return false;
    };
    !class.get_children().into_iter().any(|ctor| {
        if (ctor.get_kind() != E::Constructor && ctor.get_template_kind() != Some(E::Constructor))
            || ctor.is_copy_constructor()
            || ctor.is_move_constructor()
            || !takes(&ctor, 1)
        {
            return false;
        }
        let Some(input) = parameters(&ctor)
            .first()
            .and_then(Entity::get_type)
            .map(referent)
        else {
            return false;
        };
        let name = unqualified(input);
        let accepts = class_type_bindings(class, expected)
            .any(|(p, a)| unqualified(p) == name && unqualified(a) == parameter)
            || ctor.get_children().iter().any(|c| {
                c.get_kind() == E::TemplateTypeParameter
                    && c.get_type().is_some_and(|t| unqualified(t) == name)
            });
        accepts
            && !ctor.get_children().iter().any(|p| {
                matches!(
                    p.get_kind(),
                    E::TemplateTypeParameter | E::NonTypeTemplateParameter
                ) && sfinae::enable_if(p).is_some()
            })
            && !sfinae::tokens(&ctor)
                .iter()
                .take_while(|w| w.as_str() != "{")
                .any(|w| w == "explicit" || w == "requires")
    })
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

/// The argument a standard algorithm calls back: `std::visit`'s first, `std::sort`'s,
/// `std::for_each`'s, `std::find_if`'s and `std::transform`'s last, `std::ranges::sort`'s
/// comparator after its range or iterator pair.
fn algorithm_callback<'tu>(c: &Entity<'tu>, r: Entity<'tu>) -> Option<Entity<'tu>> {
    let args = c.get_arguments()?;
    match crate::indirect::std_name(&r)?.as_str() {
        "visit" => args.first().copied(),
        "sort" | "for_each" | "find_if" | "transform" if args.len() >= 3 => args.last().copied(),
        // a niebloid: the call operator of `std::ranges::_Sort_fn` / `__sort_fn` / `__sort::__fn`
        "operator()"
            if r.get_semantic_parent()
                .and_then(|p| p.get_type())
                .is_some_and(|t| {
                    t.get_display_name().contains("ranges::")
                        && t.get_display_name().to_lowercase().contains("sort")
                }) =>
        {
            let ty = |i: usize| {
                args.get(i)
                    .and_then(|a| a.get_type())
                    .map(|t| t.get_canonical_type())
            };
            let pair = args.len() >= 3 && ty(0) == ty(1);
            args.get(if pair { 2 } else { 1 }).copied()
        }
        _ => None,
    }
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

fn pointer_callee(c: &Entity) -> bool {
    use clang::TypeKind as K;
    let Some(t) = c.get_type().map(|t| t.get_canonical_type()) else {
        return false;
    };
    if matches!(t.get_kind(), K::Pointer | K::MemberPointer) {
        return t.get_pointee_type().is_some_and(|p| {
            matches!(p.get_kind(), K::FunctionPrototype | K::FunctionNoPrototype)
        });
    }
    c.get_kind() == EntityKind::ParenExpr
        && (matches!(t.get_kind(), K::FunctionPrototype | K::FunctionNoPrototype)
            && c.get_children().iter().any(|k| {
                matches!(
                    k.get_kind(),
                    EntityKind::UnaryOperator | EntityKind::ConditionalOperator
                )
            })
            || c.get_children().iter().any(|k| {
                k.get_kind() == EntityKind::BinaryOperator
                    && k.get_children()
                        .last()
                        .and_then(Entity::get_type)
                        .is_some_and(|rhs| rhs.get_canonical_type().get_kind() == K::MemberPointer)
            }))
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
    if s.is_empty() {
        s = tokens
            .iter()
            .take(8)
            .map(|t| t.get_spelling())
            .collect::<String>()
            .chars()
            .take(80)
            .collect();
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
    let mut out: Vec<String> = e
        .get_overridden_methods()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|m| origin(m).get_usr().map(|u| u.0))
        .collect();
    // A class template's method over a dependent base (`BlockIter<T> : Base<T>`): libclang
    // names nothing it overrides, so the bases' virtual methods of the same slot are looked up.
    if out.is_empty()
        && let Some(class) = e.get_semantic_parent().filter(|p| {
            matches!(
                p.get_kind(),
                EntityKind::ClassTemplate | EntityKind::ClassTemplatePartialSpecialization
            )
        })
        && virtual_like(e)
    {
        template_overrides(e, class, 0, &mut out);
    }
    out
}

/// `virtual`, or `override` / `final` (in a template over a dependent base clang does not know
/// it is virtual).
fn virtual_like(e: &Entity) -> bool {
    e.is_virtual_method()
        || [*e, e.get_canonical_entity()]
            .into_iter()
            .flat_map(|d| d.get_children())
            .any(|a| {
                matches!(
                    a.get_kind(),
                    EntityKind::OverrideAttr | EntityKind::FinalAttr
                )
            })
}

/// The nearest bases' virtual methods with `e`'s name, arity and constness (any virtual
/// destructor for a destructor).
fn template_overrides(e: &Entity, class: Entity, depth: usize, out: &mut Vec<String>) {
    if depth > TYPE_DEPTH {
        return;
    }
    let bases = class_members(class)
        .into_iter()
        .filter(|b| b.get_kind() == EntityKind::BaseSpecifier)
        .filter_map(|b| class_of(b.get_type()?));
    for base in bases {
        let same: Vec<_> = class_members(base)
            .into_iter()
            .filter(|m| {
                m.get_kind() == e.get_kind()
                    && virtual_like(m)
                    && (e.get_kind() == EntityKind::Destructor
                        || m.get_name() == e.get_name()
                            && m.get_arguments().map(|a| a.len())
                                == e.get_arguments().map(|a| a.len())
                            && m.is_const_method() == e.is_const_method())
            })
            .collect();
        if same.is_empty() {
            template_overrides(e, base, depth + 1, out);
        }
        for m in same {
            if let Some(u) = origin(m).get_usr()
                && !out.contains(&u.0)
            {
                out.push(u.0);
            }
        }
    }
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

    /// Parses `source` as the only file of a repository, with real libclang.
    fn parse_source(name: &str, source: &str) -> Tu {
        crate::libclang_available().expect("libclang");
        let dir = std::env::temp_dir().join(format!("atlas-cpp-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let file = dir.join("a.cpp");
        std::fs::write(&file, source).expect("write source");
        let root = std::fs::canonicalize(&dir).expect("canonical");
        let scope = Scope {
            root: root.clone(),
            ..Scope::default()
        };
        let file = std::fs::canonicalize(&file).expect("canonical source");
        let u = Unit {
            args: vec![
                "clang++".into(),
                "-std=c++17".into(),
                "-c".into(),
                file.display().to_string(),
            ],
            file,
            dir: root,
            outputs: Vec::new(),
        };
        let tu = {
            let _guard = crate::lock();
            Parser::new().expect("libclang").parse(&u, &scope)
        };
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(tu.error_count, 0, "{:?}", tu.errors);
        tu
    }

    fn def<'a>(tu: &'a Tu, name: &str) -> &'a Def {
        tu.defs
            .iter()
            .find(|d| {
                [&d.scope[..], std::slice::from_ref(&d.name)]
                    .concat()
                    .join("::")
                    == name
            })
            .unwrap_or_else(|| panic!("no {name}"))
    }

    const VIRTUAL_TEMPLATES: &str = r#"
template <typename T> struct Base { virtual void run() {} };
template <typename T> struct Der : Base<T> { void run() override {} };
template <typename T> struct Mid : Base<T> { void run() override; };
template <typename T> struct Leaf : Mid<T> { void run() override {} };
namespace ns { Base<int>* p; }
void global() { ns::p->run(); }
template <typename T> struct User {
  void ptr(Base<T>* b) { b->run(); }
  void ref(Base<T>& r) { r.run(); }
  void rref(Base<T>&& r) { r.run(); }
  void val(Base<T> v) { v.run(); }
  void der(Der<T>* d) { d->run(); }
  void qual(Base<T>* b) { b->Base<T>::run(); }
  void qual_der(Der<T>* d) { d->Base<T>::run(); }
  static Base<T>* shared_;
  void stat() { User::shared_->run(); }
};
template <typename T> struct Self : Base<T> { void go() { this->run(); } };
template <typename T> struct Solo { virtual void f() {} };
template <typename T> struct Solo<T*> { virtual void g() {} };
"#;

    #[test]
    fn dependent_virtual_member_calls_dispatch_through_pointers_and_references() {
        let tu = parse_source("dependent-virtual", VIRTUAL_TEMPLATES);
        let (base, der, slf) = ("c:@ST>1#T@Base", "c:@ST>1#T@Der", "c:@ST>1#T@Self");
        let base_run = def(&tu, "Base::run").usr.as_str();
        let der_run = def(&tu, "Der::run").usr.as_str();
        let receiver = |class: &str| {
            Some(Receiver {
                origin: crate::poly::Origin::Top,
                recv_class: Some(class.to_string()),
            })
        };
        for (caller, usr, dynamic, recv) in [
            ("global", base_run, true, None),
            ("User::ptr", base_run, true, receiver(base)),
            ("User::ref", base_run, true, receiver(base)),
            ("User::rref", base_run, true, receiver(base)),
            ("User::val", base_run, false, None),
            ("User::der", der_run, true, receiver(der)),
            ("User::qual", base_run, false, None),
            ("User::qual_der", base_run, false, None),
            ("User::stat", base_run, true, receiver(base)),
            ("Self::go", base_run, true, receiver(slf)),
        ] {
            let calls = &def(&tu, caller).calls;
            assert_eq!(calls.len(), 1, "{caller}: {calls:?}");
            let call = &calls[0];
            assert_eq!(
                (call.usr.as_str(), call.dynamic),
                (usr, dynamic),
                "{caller}"
            );
            if caller != "global" {
                assert_eq!(call.recv_slot, recv, "{caller}");
            }
        }
        assert!(tu.sites.unresolved_at.is_empty(), "{:?}", tu.sites);
    }

    #[test]
    fn declared_template_override_joins_the_override_chain() {
        let tu = parse_source("declared-override", VIRTUAL_TEMPLATES);
        let mid_run = "c:@ST>1#T@Mid@F@run#";
        assert!(
            tu.virtuals.contains(&Virtual {
                usr: mid_run.to_string(),
                overrides: vec![def(&tu, "Base::run").usr.clone()],
            }),
            "{:?}",
            tu.virtuals
        );
        assert_eq!(def(&tu, "Leaf::run").overrides, [mid_run]);
    }

    #[test]
    fn class_template_definitions_record_their_virtual_methods() {
        let tu = parse_source("template-record", VIRTUAL_TEMPLATES);
        for (method, class) in [
            ("Solo::f", "c:@ST>1#T@Solo"),
            ("Solo::g", "c:@SP>1#T@Solo>#*t0.0"),
            ("Der::run", "c:@ST>1#T@Der"),
            ("Leaf::run", "c:@ST>1#T@Leaf"),
        ] {
            let usr = &def(&tu, method).usr;
            assert_eq!(
                tu.poly.methods.get(usr).map(|m| m.class.as_str()),
                Some(class),
                "{method}"
            );
        }
    }

    #[test]
    fn unary_address_of_a_function_is_builtin_and_of_an_object_stays_open() {
        let tu = parse_source(
            "unary-address",
            r#"
template <typename T> struct W { T v; };
template <typename T> bool operator&(const W<T>&, int) { return true; }
template <typename T> struct Fns { static void Delete(void*) {} };
template <typename T> struct Helper : Fns<T> {
  static void* get() { return (void*)&Helper::Delete; }
};
template <typename T> void fwd(T) {}
template <typename T> struct Box {
  static W<T> value;
  static void* fn() { return (void*)&fwd<T>; }
  static void* data() { return (void*)&Box::value; }
};
template <typename T> struct Friendly {
  friend Friendly* operator&(const Friendly&) { return nullptr; }
};
template <typename T> const void* addr(const T& x) { return &x; }
const void* uses() { Friendly<int> f; return addr(f); }
"#,
        );
        assert_eq!(tu.sites.conversions, 2, "{:?}", tu.sites);
        assert_eq!(
            tu.sites.unresolved_at,
            ["a.cpp:12 &Box::value", "a.cpp:17 &x"],
            "{:?}",
            tu.sites
        );
    }

    #[test]
    fn dependent_virtual_call_keeps_overrides_of_a_specialization() {
        use atlas_model::schema::{BaseCommit, EdgeKind, Repo};
        crate::libclang_available().expect("libclang");
        let dir =
            std::env::temp_dir().join(format!("atlas-cpp-spec-override-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let file = dir.join("a.cpp");
        std::fs::write(
            &file,
            r#"
template <typename T> struct Base { virtual int run() { return 0; } };
template <typename T> struct Der : Base<T> { int run() override { return 1; } };
struct Impl : Base<int> { int run() override { return 2; } };
template <typename T> int call(Base<T>* b) { return b->run(); }
template <typename T> int value(Base<T> v) { return v.run(); }
template <typename T> int qual(Base<T>* b) { return b->Base<T>::run(); }
int use() {
  Impl i;
  Der<int> d;
  return call<int>(&i) + call<int>(&d) + value<int>(Base<int>()) + qual<int>(&i);
}
"#,
        )
        .expect("write source");
        let entries = serde_json::json!([{
            "directory": dir,
            "file": file,
            "arguments": ["clang++", "-std=c++17", "-c", file],
        }]);
        let cc = dir.join("compile_commands.json");
        std::fs::write(&cc, serde_json::to_vec(&entries).expect("json")).expect("write cc");
        let built = crate::build(&crate::Options {
            dir: dir.clone(),
            compile_commands: Some(cc),
            jobs: 1,
            worker: None,
            repo: Repo {
                name: "spec".into(),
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
            config: &atlas_extract::config::Config::default(),
        })
        .expect("build");
        let _ = std::fs::remove_dir_all(&dir);
        let edges = &built.atlas.base.edges;
        for (caller, kind, want) in [
            (
                "call",
                EdgeKind::Dyn,
                &["Base::run", "Der::run", "Impl::run"][..],
            ),
            ("value", EdgeKind::Call, &["Base::run"][..]),
            ("qual", EdgeKind::Call, &["Base::run"][..]),
        ] {
            let mut got: Vec<_> = edges
                .iter()
                .filter(|e| e.from.ends_with(&format!("::{caller}")))
                .map(|e| (e.kind, e.to.split_once("::").map_or("", |(_, n)| n)))
                .collect();
            got.sort_by_key(|(_, n)| *n);
            let want: Vec<_> = want.iter().map(|n| (kind, *n)).collect();
            assert_eq!(got, want, "{caller}");
        }
    }

    fn unit(file: &str, args: &[&str]) -> Unit {
        Unit {
            file: PathBuf::from(file),
            dir: PathBuf::from("."),
            args: args.iter().map(|s| (*s).to_string()).collect(),
            outputs: Vec::new(),
        }
    }

    #[test]
    fn overlay_cxx_headers_follow_unit_language_and_flags() {
        let scope = Scope {
            vfs_overlay: Some("overlay.yaml".into()),
            vfs_cxx_tail: vec!["--gcc-toolchain=/host".into()],
            ..Scope::default()
        };
        for flag in [
            "-nostdinc++",
            "--sysroot",
            "-stdlib=libc++",
            "--gcc-toolchain=/sdk",
        ] {
            assert!(!uses_default_cxx_stdlib(&[flag.to_owned()]), "{flag}");
        }
        for (u, expected) in [
            (unit("main.cpp", &["clang++"]), true),
            (unit("main.cpp", &["clang++", "-nostdinc++"]), false),
            (unit("main.c", &["clang"]), false),
        ] {
            assert_eq!(
                clang_args_with_tail(&u, &scope).contains(&scope.vfs_cxx_tail[0]),
                expected
            );
        }
    }

    #[test]
    fn ir_is_only_needed_for_clean_units_with_evidence_to_resolve() {
        let scope = Scope {
            root: PathBuf::from("/repo"),
            exclude: vec!["vendor/".into()],
            ..Scope::default()
        };
        let mut tu = Tu {
            includes: vec!["/repo/main.cpp".into(), "/external/vendor/x.h".into()],
            ..Tu::default()
        };
        assert!(!tu.needs_ir(&scope, false));
        assert!(tu.needs_ir(&scope, true));
        for sites in [
            Sites {
                unresolved: 1,
                ..Sites::default()
            },
            Sites {
                dependent: 1,
                ..Sites::default()
            },
            Sites {
                indirect: 1,
                ..Sites::default()
            },
        ] {
            tu.sites = sites;
            assert!(tu.needs_ir(&scope, false));
        }
        tu.sites = Sites::default();
        tu.includes.push("/repo/vendor/adapter.hpp".into());
        assert!(tu.needs_ir(&scope, false));
        tu.missing_include = true;
        assert!(!tu.needs_ir(&scope, false));
        tu.missing_include = false;
        tu.error_count = 1;
        assert!(!tu.needs_ir(&scope, false));
        assert!(!tu.needs_ir(&scope, true));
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
            ..Scope::default()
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
            outputs: Vec::new(),
        };
        let _guard = crate::lock();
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

    #[test]
    fn cpp20_rewritten_comparison_temporary_terminates() {
        let dir =
            std::env::temp_dir().join(format!("atlas-cpp-rewritten-cmp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let source = dir.join("cmp.cpp");
        std::fs::write(
            &source,
            "#include <compare>\n\
             struct Key {\n\
               int a;\n\
               int b;\n\
               ~Key() {}\n\
               auto operator<=>(const Key&) const = default;\n\
             };\n\
             Key make_key(int a, int b) { return Key{a, b}; }\n\
             bool less_keys(int a, int b) { return make_key(a, b) < make_key(b, a); }\n",
        )
        .expect("write source");
        let root = std::fs::canonicalize(&dir).expect("canonical");
        let scope = Scope {
            root: root.clone(),
            ..Scope::default()
        };
        let u = Unit {
            file: std::fs::canonicalize(&source).expect("canonical source"),
            dir: root,
            args: vec![
                "clang++".into(),
                "-std=c++20".into(),
                "-c".into(),
                source.display().to_string(),
            ],
            outputs: Vec::new(),
        };
        let _guard = crate::lock();
        let parser = Parser::new().expect("libclang");
        let tu = parser.parse(&u, &scope);
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(tu.error_count, 0, "{:?}", tu.errors);
        let dtor = tu
            .defs
            .iter()
            .find(|d| d.name == "~Key")
            .expect("~Key definition");
        let less = tu
            .defs
            .iter()
            .find(|d| d.name == "less_keys")
            .expect("less_keys definition");
        assert!(
            less.implicit_dtors.iter().any(|d| d.usr == dtor.usr),
            "expected ~Key temporary dtor in less_keys: {:?}",
            less.implicit_dtors
        );
    }
}
