//! One translation unit through libclang: the function definitions in repository files, the calls
//! in their bodies and the virtual methods they override. What a worker process sends back.
mod args;
mod arguments;
mod calls;
mod conds;
mod decls;
mod dependent;
mod driver;
mod dtors;
mod facts;
mod forwards;
#[cfg(test)]
mod root_filter_tests;
mod templates;
#[cfg(test)]
mod tests;

pub use args::*;
pub(crate) use conds::{guards_at, intersect_guards, join_guards, settle_guards};
pub(crate) use decls::{is_container, is_function, origin, visit_decls};
pub(crate) use dependent::{class_of, is_class, member_base, member_name};
pub(crate) use driver::driver;
pub use facts::*;
pub(crate) use templates::peel_type_param_name;

use atlas_clang_ext::LoadedPpMode;
use atlas_common::mono_ir::UnitIr;
use clang::{Clang, Entity, EntityKind, EntityVisitResult, Index};
use driver::{Profile, emit_ir, includes};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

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
            d.override_refs.shrink_to_fit();
            d.unresolved_at.shrink_to_fit();
            d.external_at.shrink_to_fit();
            d.cond_at.shrink_to_fit();
            d.refs.shrink_to_fit();
        }
        self.ref_symbols.shrink_to_fit();
        self.virtuals.shrink_to_fit();
        for v in &mut self.virtuals {
            v.overrides.shrink_to_fit();
        }
        self.sites.unresolved_at.shrink_to_fit();
        self.http.shrink();
        self.cli.shrink();
        self.tcl.shrink();
        self.py.shrink();
        self.tests_api.shrink();
        self.indirect.shrink();
        self.member_ptr.shrink_to_fit();
        self.poly.shrink();
        self.vendored.shrink_to_fit();
    }
}

const ERRORS_KEPT: usize = 5;

/// Per-parse options passed to [`Parser::parse_with_opts`].
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ParseOpts {
    pub exclude_pch: bool,
    pub loaded_pp: LoadedPpMode,
    /// Fast-fail speculative PCH parse: caller discards and retries original args on any error.
    pub speculative: bool,
}

/// libclang loaded in this process, kept for every unit it parses.
pub struct Parser {
    clang: Clang,
    atlas_ext: Option<atlas_clang_ext::AtlasClangExt>,
    c_driver: Option<PathBuf>,
    cpp_driver: Option<PathBuf>,
}

impl Parser {
    /// Loads libclang. Only one may exist in a process at a time, and it must stay on the thread
    /// that made it.
    pub fn new() -> Result<Self, String> {
        let clang = Clang::new()?;
        let atlas_ext = atlas_clang_ext::AtlasClangExt::from_loaded();
        Ok(Self {
            clang,
            atlas_ext,
            c_driver: driver("clang"),
            cpp_driver: driver("clang++"),
        })
    }

    pub fn parse(&self, unit: &Unit, scope: &Scope) -> Tu {
        self.parse_with_pch(unit, scope, false)
    }

    pub(crate) fn parse_with_pch(&self, unit: &Unit, scope: &Scope, exclude_pch: bool) -> Tu {
        self.parse_with_pch_mode(unit, scope, exclude_pch, LoadedPpMode::Full)
    }

    /// `loaded_pp`: what the unit's PCH lets the root visit skip ([`crate::pch::Pch`]).
    pub(crate) fn parse_with_pch_mode(
        &self,
        unit: &Unit,
        scope: &Scope,
        exclude_pch: bool,
        loaded_pp: LoadedPpMode,
    ) -> Tu {
        self.parse_with_opts(
            unit,
            scope,
            ParseOpts {
                exclude_pch,
                loaded_pp,
                speculative: false,
            },
        )
    }

    /// Parses one unit using [`ParseOpts`].
    pub(crate) fn parse_with_opts(&self, unit: &Unit, scope: &Scope, opts: ParseOpts) -> Tu {
        let filter = Some(opts.loaded_pp);
        self.parse_filtered(unit, scope, opts.exclude_pch, filter, opts.speculative)
    }

    /// The same parse with libclang's own root visit, to compare the filtered one with.
    #[cfg(test)]
    fn parse_with_options(
        &self,
        unit: &Unit,
        scope: &Scope,
        exclude_pch: bool,
        loaded_pp: LoadedPpMode,
        use_root_filter: bool,
    ) -> Tu {
        self.parse_filtered(
            unit,
            scope,
            exclude_pch,
            use_root_filter.then_some(loaded_pp),
            false,
        )
    }

    fn parse_filtered(
        &self,
        unit: &Unit,
        scope: &Scope,
        exclude_pch: bool,
        loaded_pp: Option<LoadedPpMode>,
        speculative: bool,
    ) -> Tu {
        let mut prof = Profile::start(unit);
        let index = Index::new(&self.clang, exclude_pch, false);
        let shown = scope
            .relative(&unit.file)
            .unwrap_or_else(|| unit.file.to_string_lossy().into_owned());
        let args = unit_args(unit, scope, speculative);
        let mut tu = Tu {
            file: shown,
            c: is_c(&unit.file, &args),
            ..Tu::default()
        };
        let driver = if tu.c {
            &self.c_driver
        } else {
            &self.cpp_driver
        };
        if let Some(ext) = &self.atlas_ext {
            ext.set_record_ir(!scope.no_ir);
        }
        // relative paths in the arguments and #include are relative to the command's folder;
        // libclang reads them against the process's, so the unit is parsed by absolute paths
        let parsed = index
            .parser(&unit.file)
            .ignore_non_errors_from_included_files(true)
            .arguments(&args)
            .keep_going(!speculative)
            .detailed_preprocessing_record(true)
            .parse();
        prof.lap("libclang");
        let parsed = match parsed {
            Ok(p) => p,
            Err(e) => {
                tu.failed = Some(failure(unit, &args, driver.as_deref(), e));
                return tu;
            }
        };
        collect_diagnostics(&parsed, scope, &mut tu);
        prof.lap("diagnostics");
        if speculative && tu.error_count > 0 {
            return tu;
        }
        let filter = self.atlas_ext.as_ref().zip(loaded_pp);
        let callback = collect_facts(&parsed, unit, scope, &args, filter, &mut tu, &mut prof);
        if !tu.needs_ir(scope, callback) {
            drop(parsed);
            prof.lap("dispose");
            // eligibility is not known to be false when the unit did not compile cleanly
            tu.ir_skipped = tu.missing_include || tu.error_count > 0;
            prof.lap("mono_ir");
        } else if let Some(ext) = &self.atlas_ext {
            match ext.emit_active_ir().and_then(|json| {
                atlas_common::mono_ir::parse_unit_ir_json(&json, &scope.root)
                    .map_err(|e| e.to_string())
            }) {
                Ok(ir) => tu.ir = Some(ir),
                Err(reason) => tu.ir_error = Some(format!("libatlas_clang: {reason}")),
            }
            prof.lap("mono_ir");
            drop(parsed);
            prof.lap("dispose");
        } else {
            drop(parsed);
            prof.lap("dispose");
            let name = if tu.c { "clang" } else { "clang++" };
            match driver
                .as_ref()
                .ok_or_else(|| format!("{name} driver missing"))
                .and_then(|d| emit_ir(unit, scope, &args, d).map_err(|e| format!("{name}: {e}")))
            {
                Ok(ir) => tu.ir = Some(ir),
                Err(reason) => tu.ir_error = Some(reason),
            }
            prof.lap("mono_ir");
        }
        prof.finish(&tu);
        tu
    }
}

/// Why libclang could not parse `unit`: its error, with the language and the driver.
fn failure(
    unit: &Unit,
    args: &[String],
    driver: Option<&std::path::Path>,
    e: impl std::fmt::Display,
) -> String {
    let lang = effective_lang(&unit.file, args);
    let drv = unit
        .args
        .first()
        .and_then(|s| s.rsplit(['/', '\\']).next())
        .unwrap_or_default();
    match driver.and_then(|d| driver::diagnose_failure(unit, args, d)) {
        Some(diag) => format!("{e} (lang={lang}, driver={drv}; {diag})"),
        None => format!("{e} (lang={lang}, driver={drv})"),
    }
}

/// The unit's arguments to libclang. A speculative parse stops at its first error: the caller
/// parses the unit again without the PCH.
fn unit_args(unit: &Unit, scope: &Scope, speculative: bool) -> Vec<String> {
    let mut args = clang_args_with_tail(unit, scope);
    if speculative {
        args.push("-ferror-limit=1".into());
    }
    args
}

fn collect_diagnostics(parsed: &clang::TranslationUnit, scope: &Scope, tu: &mut Tu) {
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
}

/// libatlas_clang and what it does with a PCH's preprocessing record: the root visit leaves out
/// what [`RootChildren::add`] drops anyway, before it is deserialized and handed over.
type RootFilter<'a> = (&'a atlas_clang_ext::AtlasClangExt, LoadedPpMode);

/// The children of a translation unit that the facts are made from.
#[derive(Default)]
struct RootChildren<'tu> {
    decls: Vec<Entity<'tu>>,
    /// a file → what its `#include` directives name (none: not found)
    directives: HashMap<PathBuf, Vec<Option<PathBuf>>>,
    /// where a macro written in a repository file starts expanding → its name (A5); the
    /// outermost of nested expansions comes first and is kept
    macro_expansions: HashMap<(FileId, u32, u32), String>,
    /// file → whether it is a repository file
    macro_files: HashMap<FileId, bool>,
    /// every macro expansion written in a repository file, for the references (C1)
    expansions: Vec<(FileId, u32, Entity<'tu>)>,
}

impl<'tu> RootChildren<'tu> {
    fn add(&mut self, child: Entity<'tu>, scope: &Scope) {
        match child.get_kind() {
            EntityKind::InclusionDirective => {
                if let Some(source) = child
                    .get_location()
                    .and_then(|l| l.get_expansion_location().file)
                {
                    let targets = self.directives.entry(source.get_path()).or_default();
                    targets.push(child.get_file().map(|f| f.get_path()));
                }
            }
            EntityKind::MacroExpansion => self.add_expansion(child, scope),
            EntityKind::MacroDefinition => {}
            k => {
                let open = matches!(
                    k,
                    EntityKind::Namespace | EntityKind::LinkageSpec | EntityKind::UnexposedDecl
                );
                if open || !self.external_system(&child, scope) {
                    self.decls.push(child);
                }
            }
        }
    }

    fn add_expansion(&mut self, child: Entity<'tu>, scope: &Scope) {
        if let Some(exp) = child.get_location().map(|l| l.get_expansion_location())
            && let Some(file) = exp.file
            && let id = file.get_id()
            && *self
                .macro_files
                .entry(id)
                .or_insert_with(|| scope.relative(&file.get_path()).is_some())
            && let Some(name) = child.get_name()
        {
            self.expansions.push((id, exp.line, child));
            self.macro_expansions
                .entry((id, exp.line, exp.column))
                .or_insert(name);
        }
    }

    /// In a system header that is not a repository file.
    fn external_system(&mut self, child: &Entity<'tu>, scope: &Scope) -> bool {
        child.get_location().is_some_and(|l| {
            l.is_in_system_header()
                && l.get_expansion_location().file.is_some_and(|f| {
                    !*self
                        .macro_files
                        .entry(f.get_id())
                        .or_insert_with(|| scope.relative(&f.get_path()).is_some())
                })
        })
    }
}

fn collect_root_children<'tu>(
    root: Entity<'tu>,
    scope: &Scope,
    filter: Option<RootFilter<'_>>,
) -> RootChildren<'tu> {
    let mut out = RootChildren::default();
    let mut visit = || {
        root.visit_children(|child, _| {
            out.add(child, scope);
            EntityVisitResult::Continue
        });
    };
    match filter {
        Some((ext, mode)) => ext.with_root_filter(mode, |p| scope.relative(p).is_some(), visit),
        None => visit(),
    }
    out
}

fn collect_facts(
    parsed: &clang::TranslationUnit,
    unit: &Unit,
    scope: &Scope,
    args: &[String],
    filter: Option<RootFilter<'_>>,
    tu: &mut Tu,
    prof: &mut Profile,
) -> bool {
    let root = parsed.get_entity();
    let RootChildren {
        decls,
        directives,
        macro_expansions,
        expansions,
        ..
    } = collect_root_children(root, scope, filter);
    tu.vendored = crate::vendored::libraries_in(&decls, scope);
    let walker = Walker {
        scope,
        files: HashMap::new(),
        tu,
        template_infos: HashMap::new(),
        base_arguments: HashMap::new(),
        poly: crate::poly::Collect::new(scope),
        external_template_cb: false,
        unresolved: Vec::new(),
        external_at: Vec::new(),
        cond_at: Vec::new(),
        macro_expansions,
        refs: crate::refs::Refs::new(scope, expansions),
        user_destructors: HashMap::new(),
        frames: conds::Frames::default(),
        builtins: HashMap::new(),
        cli_tables: HashMap::new(),
        tpl_usrs: HashMap::new(),
        class_parts: HashMap::new(),
    };
    let callback = walker.walk(root, &decls);
    prof.lap("walk");
    tu.http = crate::http::collect_children(&decls, scope, &tu.vendored);
    prof.lap("http");
    tu.indirect = crate::indirect::collect_children(&decls, scope, &mut tu.defs);
    keep_site_guards(&mut tu.defs, &tu.indirect.sites);
    prof.lap("indirect");
    tu.tests_api = crate::tests_api::scan_children(&decls, scope, tu.c);
    prof.lap("tests_api");
    tu.tcl = crate::tcl_bridge::collect(&decls, scope);
    prof.lap("tcl");
    tu.py = crate::py_bridge::collect(&decls, scope);
    prof.lap("py");
    (tu.includes, tu.missing_include) = includes(parsed, unit, args, directives);
    prof.lap("includes");
    callback
}

/// Keeps of each function's `Def::cond_at` the places of its indirect sites, the only places
/// `mono` reads guards at. An unguarded place stays: merging units keeps only shared guards.
fn keep_site_guards(defs: &mut [Def], sites: &[crate::indirect::Site]) {
    let mut places: HashMap<(&str, &str, u32), Vec<At>> = HashMap::new();
    for s in sites {
        let o = &s.owner;
        places
            .entry((&o.usr, &o.file, o.line))
            .or_default()
            .push(s.at);
    }
    for d in defs {
        match places.get(&(d.usr.as_str(), d.file.as_str(), d.start.line)) {
            Some(at) => d.cond_at.retain(|(a, _)| at.contains(a)),
            None => d.cond_at = Vec::new(),
        }
    }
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
    /// where it calls functions declared outside (`Def::external_at`)
    external_at: Vec<At>,
    /// the guards of its calls that make no `Call` (`Def::cond_at`)
    cond_at: Vec<(At, Vec<String>)>,
    /// (file unique ID, line, column) where a macro written in the repository expands → its name (A5)
    macro_expansions: HashMap<(FileId, u32, u32), String>,
    /// the repository symbols the functions name, and their semantic hashes (C1, C5)
    refs: crate::refs::Refs<'a, 'tu>,
    /// cached user-declared destructor USR per class entity
    user_destructors: HashMap<Entity<'tu>, Option<String>>,
    /// the branches around the calls of the function being read
    frames: conds::Frames<'tu>,
    /// whether a function the units call is a compiler builtin
    builtins: HashMap<Entity<'tu>, bool>,
    /// the `{"name", function}` table of each array variable the functions name (canonical)
    cli_tables: HashMap<Entity<'tu>, Option<crate::tables::Table>>,
    /// the USR of each repository class template a specialization's type names
    tpl_usrs: HashMap<Entity<'tu>, Option<String>>,
    /// a class's base and member subobject classes and its smart pointer fields
    #[allow(clippy::type_complexity)]
    class_parts: HashMap<Entity<'tu>, (Vec<Entity<'tu>>, Vec<Entity<'tu>>)>,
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

    fn collect_tpl_inst(&mut self, e: Entity<'tu>) {
        let mut facts = std::mem::take(&mut self.tu.tpl_inst);
        let mut usrs = std::mem::take(&mut self.tpl_usrs);
        facts.collect(e, &mut |primary| {
            let usr = usrs.entry(primary).or_insert_with(|| {
                let repo =
                    primary.get_kind() == EntityKind::ClassTemplate && self.in_repo(&primary);
                repo.then(|| primary.get_usr().map(|u| u.0)).flatten()
            });
            usr.clone()
        });
        self.tpl_usrs = usrs;
        self.tu.tpl_inst = facts;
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
