use serde::{Deserialize, Serialize};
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
    /// Parse .c inputs as C++ unless the command sets the language.
    #[serde(default)]
    pub force_cpp: bool,
    /// skip second-pass Clang LLVM IR (`mono_ir`) compilation for faster AST-only indexing
    #[serde(default)]
    pub no_ir: bool,
    /// opt-in macro-isolated cluster PCH for faster cold C/C++ indexing (`--fast-pch`)
    #[serde(default)]
    pub fast_pch: bool,
    /// optional comment labels prioritized for function summaries
    #[serde(default)]
    pub summary_labels: Option<Vec<String>>,
    /// custom C/C++ command registrar patterns (C8)
    #[serde(default)]
    pub command_registrars: Vec<atlas_common::config::CommandRegistrar>,
    /// application variable definition/read patterns (C8)
    #[serde(default)]
    pub app_vars: Option<atlas_common::config::AppVarConfig>,
    /// message emission patterns (C8)
    #[serde(default)]
    pub messages: Option<atlas_common::config::MessageConfig>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recv_slot: Option<Receiver>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) pending: Vec<crate::tpl_inst::PendingConstraint>,
    /// Name of the top-level macro whose expansion produced this call (A5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub macro_name: Option<String>,
    /// How many `for` / range-`for` / `while` / `do` statements of the body enclose the call.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub loop_depth: u32,
    /// the static branch guards around the call, outermost first (`[c]`, `[!(c)]`, `[x == A]`)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cond: Vec<String>,
    /// a virtual call to a method declared outside the repository, for its repository overrides
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub external: bool,
    /// the compiler writes the callee: a defaulted special member or a builtin, with no
    /// definition to index
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub generated: bool,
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

pub(super) fn is_zero_usize(v: &usize) -> bool {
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
    /// Access bitmask for fields/globals: `REF_READ | REF_WRITE | REF_MAY_WRITE` (0 = none).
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
    /// calls to functions declared outside the repository, by place
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub external_at: Vec<At>,
    /// the guards of the calls made through values, outside the repository and unresolved, by
    /// place in order (unguarded ones too: one TU's unguarded place clears another's guard)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cond_at: Vec<(At, Vec<String>)>,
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
