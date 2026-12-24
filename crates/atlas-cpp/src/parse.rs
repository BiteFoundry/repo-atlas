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
pub(crate) mod file_cache;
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
pub(crate) use driver::{
    driver, forced_include_entries, has_forwarded_forced_include, has_relative_forced_include,
};
pub use facts::*;
pub(crate) use templates::peel_type_param_name;

use atlas_clang_ext::{AtlasClangExt, DeclFilter, FileClass, IrEngine, LoadedPpMode};
use atlas_common::mono_ir::{Lang, UnitIr, parse_air1, parse_unit_ir_json};
use atlas_model::fx::{FxHashMap, FxHashSet};
use clang::{Clang, Entity, EntityKind, EntityVisitResult, Index};
use driver::{Profile, emit_ir, includes};
use serde::{Deserialize, Serialize};
use std::cell::OnceCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// Deserializes a `Vec<T>` pre-sized to the deserializer's exact length hint (capped at 1M to
/// bound corrupt input), avoiding serde's 4 KiB cautious cap (~9 `Def`s) and ~10 doublings per TU.
fn de_exact_vec<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct ExactVecVisitor<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for ExactVecVisitor<T> {
        type Value = Vec<T>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a sequence")
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<T>, A::Error> {
            let cap = seq.size_hint().unwrap_or(0).min(1_000_000);
            let mut out = Vec::with_capacity(cap);
            while let Some(item) = seq.next_element()? {
                out.push(item);
            }
            Ok(out)
        }
    }
    deserializer.deserialize_seq(ExactVecVisitor(std::marker::PhantomData))
}

/// Bytes written and read whole, where serde takes a `Vec<u8>` a byte at a time.
mod whole_bytes {
    use serde::{Deserializer, Serializer, de};

    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_bytes(bytes)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        struct Bytes;
        impl de::Visitor<'_> for Bytes {
            type Value = Vec<u8>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("bytes")
            }
            fn visit_bytes<E: de::Error>(self, v: &[u8]) -> Result<Vec<u8>, E> {
                Ok(v.to_vec())
            }
        }
        d.deserialize_byte_buf(Bytes)
    }
}

/// Compiled IR for a translation unit, kept live or LZ4-compressed postcard so `Gather` and
/// early `assemble` phases do not hold hundreds of megabytes of decoded `UnitIr` heap at once.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum StoredIr {
    Live(Box<UnitIr>),
    Compressed {
        #[serde(with = "whole_bytes")]
        bytes: Vec<u8>,
        has_body_debug: bool,
    },
}

impl StoredIr {
    pub fn live(ir: UnitIr) -> Self {
        Self::Live(Box::new(ir))
    }

    pub fn compress(ir: &UnitIr) -> Result<Self, String> {
        let raw = postcard::to_allocvec(ir).map_err(|e| format!("UnitIr encode: {e}"))?;
        let bytes = lz4_flex::compress_prepend_size(&raw);
        Ok(Self::Compressed {
            bytes,
            has_body_debug: ir.has_body_debug(),
        })
    }

    /// Converts `Live` to `Compressed` in place; no-op if already `Compressed`.
    pub fn compress_in_place(&mut self) {
        if let Self::Live(ir) = self
            && let Ok(compressed) = Self::compress(ir)
        {
            *self = compressed;
        }
    }

    pub fn has_body_debug(&self) -> bool {
        match self {
            Self::Live(ir) => ir.has_body_debug(),
            Self::Compressed { has_body_debug, .. } => *has_body_debug,
        }
    }

    pub fn into_ir(self) -> UnitIr {
        match self {
            Self::Live(ir) => *ir,
            Self::Compressed { bytes, .. } => {
                let raw = lz4_flex::decompress_size_prepended(&bytes)
                    .expect("StoredIr LZ4 payload valid");
                postcard::from_bytes(&raw).expect("StoredIr postcard payload valid")
            }
        }
    }

    pub fn to_ir(&self) -> UnitIr {
        match self {
            Self::Live(ir) => (**ir).clone(),
            Self::Compressed { bytes, .. } => {
                let raw =
                    lz4_flex::decompress_size_prepended(bytes).expect("StoredIr LZ4 payload valid");
                postcard::from_bytes(&raw).expect("StoredIr postcard payload valid")
            }
        }
    }
}

impl PartialEq for StoredIr {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Live(a), Self::Live(b)) => a == b,
            (Self::Compressed { bytes: a, .. }, Self::Compressed { bytes: b, .. }) if a == b => {
                true
            }
            // the same maps may be written in another order
            _ => self.to_ir() == other.to_ir(),
        }
    }
}

/// An error or fatal diagnostic of a unit, as `--diagnostics-out` lists it.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagRecord {
    /// relative to the root (or absolute when outside); empty when clang gives no place
    pub file: String,
    pub line: u32,
    pub column: u32,
    /// `error` or `fatal`
    pub severity: String,
    /// `missing_header`, `undeclared` or `other`
    pub category: String,
    pub message: String,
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
    /// every error diagnostic libclang gave; `errors` is made from the first ones
    pub diagnostics: Vec<DiagRecord>,
    #[serde(deserialize_with = "de_exact_vec")]
    pub defs: Vec<Def>,
    pub virtuals: Vec<Virtual>,
    pub sites: Sites,
    /// C (not C++) by the language clang parsed it in
    pub c: bool,
    /// Compiled definitions and call evidence, with checkout-relative debug paths.
    #[serde(default)]
    pub ir: Option<StoredIr>,
    /// A qualified unit has either IR or the driver/read error.
    #[serde(default)]
    pub ir_error: Option<String>,
    /// routes, gRPC services and client requests (C2-4)
    #[serde(default)]
    pub http: crate::http::TuHttp,
    /// what the CLI commands are made from (C2-3)
    #[serde(default)]
    pub cli: crate::cli::Facts,
    #[serde(default)]
    pub tcl: crate::tcl_bridge::Facts,
    #[serde(default)]
    pub py: crate::py_bridge::Facts,
    /// tests, API and signal handlers (C2-2)
    #[serde(default)]
    pub tests_api: crate::tests_api::Facts,
    /// what C2-1 reads for indirect edges
    #[serde(default)]
    pub indirect: crate::indirect::Facts,
    #[serde(default)]
    pub member_ptr: Vec<crate::member_ptr::Fact>,
    #[serde(default)]
    pub poly: crate::poly::Facts,
    #[serde(default)]
    pub tpl_inst: crate::tpl_inst::Facts,
    /// every file the unit read: the source file, the files of `-include` and what they include,
    /// as clang names them; what the parse cache checks (C3-1, `cache.rs`)
    #[serde(default)]
    pub includes: Vec<PathBuf>,
    /// an `#include` clang did not find: a later file of that name would change the result, so
    /// the unit is not cached
    #[serde(default)]
    pub missing_include: bool,
    /// header-only libraries the unit has a copy of in the repository, by namespace (C3-5,
    /// `vendored.rs`): their functions are left out
    #[serde(default)]
    pub vendored: Vec<String>,
    /// True when the unit needed IR (or could not evaluate eligibility) but IR emission was
    /// skipped because of AST errors or missing includes (A6).
    #[serde(default)]
    pub ir_skipped: bool,
    /// Counts of error/fatal diagnostics classified by root cause (A6).
    #[serde(default)]
    pub error_categories: ErrorCategories,
    /// Repository non-call symbols referenced by definitions in this TU (C1).
    #[serde(default)]
    pub ref_symbols: Vec<RawRefSymbol>,
    /// Operator expressions whose read/write kind could not be resolved even via spelling fallback.
    #[serde(default)]
    pub refs_op_unknown: usize,
}

impl Tu {
    /// Compresses the IR, as the cache and the worker processes' replies hold it.
    pub(crate) fn compress_ir(&mut self) {
        if let Some(ir) = &mut self.ir {
            ir.compress_in_place();
        }
    }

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
        self.diagnostics.shrink_to_fit();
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

/// How many of a unit's diagnostics [`Tu::errors`] shows as text.
const ERRORS_KEPT: usize = 5;

/// Per-parse options passed to [`Parser::parse_with_opts`].
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ParseOpts {
    pub exclude_pch: bool,
    pub loaded_pp: LoadedPpMode,
    /// Fast-fail speculative PCH parse: caller discards and retries original args on any error.
    pub speculative: bool,
    /// The unit's IR is not wanted ([`crate::tests_api::Project::ir_skip_units`]).
    pub skip_ir: bool,
    /// The unit's PCH read a file the scope excludes: the unit wants IR as if it had.
    pub pch_has_excluded: bool,
}

impl ParseOpts {
    /// Whether libclang records the unit's IR: not with `--no-ir`, nor for a unit only tests
    /// compile.
    fn records_ir(&self, scope: &Scope) -> bool {
        !(scope.no_ir || self.skip_ir)
    }

    /// Whether the parsed unit's IR is emitted; `callback` as [`Tu::needs_ir`] takes it, with
    /// what the PCH read of the excluded files, which is not among the unit's includes.
    fn wants_ir(&self, tu: &Tu, scope: &Scope, callback: bool) -> bool {
        !self.skip_ir && tu.needs_ir(scope, callback || self.pch_has_excluded)
    }
}

/// libclang loaded in this process, kept for every unit it parses.
pub struct Parser {
    clang: Clang,
    atlas_ext: Option<atlas_clang_ext::AtlasClangExt>,
    drivers: Drivers,
}

impl Parser {
    /// Loads libclang. Only one may exist in a process at a time, and it must stay on the thread
    /// that made it.
    pub fn new() -> Result<Self, String> {
        let clang = Clang::new()?;
        Ok(Self {
            clang,
            atlas_ext: atlas_clang_ext::AtlasClangExt::from_loaded(),
            drivers: Drivers::default(),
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
                ..ParseOpts::default()
            },
        )
    }

    /// Parses one unit using [`ParseOpts`].
    pub(crate) fn parse_with_opts(&self, unit: &Unit, scope: &Scope, opts: ParseOpts) -> Tu {
        self.parse_filtered(unit, scope, Some(opts.loaded_pp), opts)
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
        let opts = ParseOpts {
            exclude_pch,
            ..ParseOpts::default()
        };
        self.parse_filtered(unit, scope, use_root_filter.then_some(loaded_pp), opts)
    }

    fn parse_filtered(
        &self,
        unit: &Unit,
        scope: &Scope,
        loaded_pp: Option<LoadedPpMode>,
        opts: ParseOpts,
    ) -> Tu {
        let index = Index::new(&self.clang, opts.exclude_pch, false);
        let engine = Engine {
            atlas_ext: self.atlas_ext.as_ref(),
            drivers: &self.drivers,
        };
        engine.parse(&index, unit, scope, loaded_pp, opts)
    }
}

/// libclang's two indexes (`exclude_pch` false and true) for the units of one thread, borrowed
/// from the [`Clang`] that thread owns: an [`Index`] borrows it, so a [`Parser`] cannot keep one.
/// A unit parses as with [`Parser::parse_with_opts`].
pub(crate) struct ParseSession<'c> {
    atlas_ext: Option<atlas_clang_ext::AtlasClangExt>,
    drivers: Drivers,
    indexes: [Index<'c>; 2],
}

impl<'c> ParseSession<'c> {
    pub(crate) fn new(clang: &'c Clang) -> Self {
        Self {
            atlas_ext: atlas_clang_ext::AtlasClangExt::from_loaded(),
            drivers: Drivers::default(),
            indexes: [
                Index::new(clang, false, false),
                Index::new(clang, true, false),
            ],
        }
    }

    pub(crate) fn parse_with_opts(&self, unit: &Unit, scope: &Scope, opts: ParseOpts) -> Tu {
        let index = &self.indexes[usize::from(opts.exclude_pch)];
        let engine = Engine {
            atlas_ext: self.atlas_ext.as_ref(),
            drivers: &self.drivers,
        };
        engine.parse(index, unit, scope, Some(opts.loaded_pp), opts)
    }
}

/// The `clang++` and `clang` drivers, looked for when a unit first needs one: its IR without
/// `libatlas_clang`, or why libclang could not parse it.
#[derive(Default)]
struct Drivers([OnceCell<Option<PathBuf>>; 2]);

impl Drivers {
    /// The driver for C (`c`) or C++.
    fn get(&self, c: bool) -> Option<&std::path::Path> {
        let name = if c { "clang" } else { "clang++" };
        self.0[usize::from(c)]
            .get_or_init(|| driver(name))
            .as_deref()
    }
}

/// What a parse uses besides its index, from a [`Parser`] or a [`ParseSession`].
struct Engine<'e> {
    atlas_ext: Option<&'e atlas_clang_ext::AtlasClangExt>,
    drivers: &'e Drivers,
}

impl Engine<'_> {
    fn parse(
        &self,
        index: &Index,
        unit: &Unit,
        scope: &Scope,
        loaded_pp: Option<LoadedPpMode>,
        opts: ParseOpts,
    ) -> Tu {
        let speculative = opts.speculative;
        let mut prof = Profile::start(unit);
        let shown = scope
            .relative(&unit.file)
            .unwrap_or_else(|| unit.file.to_string_lossy().into_owned());
        let mut args = unit_args(unit, scope, speculative);
        let c = is_c(&unit.file, &args);
        let mut tu = Tu {
            file: shown,
            c,
            ..Tu::default()
        };
        // Row 4 fallback (in-process parse when both a CWD-shadowed relative forced include AND a
        // relative search env var exist so `-working-directory` cannot be passed): hide the
        // shadowed process-CWD files via an ephemeral `-ivfsoverlay`, alias legitimate search-dir,
        // resource-dir, and `CPATH=.`/`C*_INCLUDE_PATH=.` references at native precedence (A14),
        // and parse source files located under `env_cwd` through the alias directory so ordinary
        // source-relative `#include "..."` directives still find sibling files (A33).
        let mut parse_file = unit.file.clone();
        let _cwd_guard = if !has_explicit_working_directory(&args) && has_relative_search_env(&args)
        {
            let env_cwd = std::env::current_dir().unwrap_or_else(|_| unit.dir.clone());
            let shadowed = cwd_shadowed_forced_includes(unit, &args, &env_cwd, scope.symlinks_keep);
            if shadowed.is_empty() {
                None
            } else {
                let guard = match crate::vfs::CwdGuardVfs::create(&shadowed, &env_cwd) {
                    Ok(g) => g,
                    Err(e) => {
                        tu.failed = Some(format!("CWD guard overlay failed: {e}"));
                        return tu;
                    }
                };
                if let Some(rel) = crate::paths::relative_to(&env_cwd, &unit.file)
                    && !rel.is_empty()
                {
                    parse_file = guard.alias().join(rel);
                }
                let base_args = args.clone();
                apply_cwd_alias(
                    &mut args,
                    &env_cwd,
                    guard.alias(),
                    guard.alias_resource_dir(),
                    c,
                    scope.symlinks_keep,
                );
                args.push("-ivfsoverlay".into());
                args.push(guard.path().to_string_lossy().into_owned());
                if !c && scope.vfs_overlay.is_none() && uses_default_cxx_stdlib(&args) {
                    args.extend(probe_vfs_cxx_tail_with(index, unit, &base_args, &args));
                }
                Some(guard)
            }
        } else {
            None
        };
        if let Some(ext) = self.atlas_ext {
            ext.set_record_ir(opts.records_ir(scope));
        }
        // relative paths in the arguments and #include are relative to the command's folder;
        // libclang reads them against the process's, so the unit is parsed by absolute paths
        let parsed = self.parse_file(|| {
            index
                .parser(&parse_file)
                .ignore_non_errors_from_included_files(true)
                .arguments(&args)
                .keep_going(!speculative)
                .detailed_preprocessing_record(true)
                .parse()
        });
        prof.lap("libclang");
        let parsed = match parsed {
            Ok(p) => p,
            Err(e) => {
                tu.failed = Some(failure(unit, &args, self.drivers.get(tu.c), e));
                return tu;
            }
        };
        collect_diagnostics(&parsed, scope, &mut tu);
        prof.lap("diagnostics");
        if speculative && tu.error_count > 0 {
            return tu;
        }
        let filter = self.atlas_ext.zip(loaded_pp);
        let callback = collect_facts(&parsed, (unit, scope, &args), filter, &mut tu, &mut prof);
        if !opts.wants_ir(&tu, scope, callback) {
            drop(parsed);
            prof.lap("dispose");
            // eligibility is not known to be false when the unit did not compile cleanly
            tu.ir_skipped = tu.missing_include || tu.error_count > 0;
            prof.lap("mono_ir");
        } else if let Some(ext) = self.atlas_ext {
            match active_ir(ext, &scope.root) {
                Ok(ir) => tu.ir = Some(StoredIr::live(ir)),
                Err(reason) => tu.ir_error = Some(format!("libatlas_clang: {reason}")),
            }
            prof.lap("mono_ir");
            drop(parsed);
            prof.lap("dispose");
        } else {
            drop(parsed);
            prof.lap("dispose");
            let name = if tu.c { "clang" } else { "clang++" };
            match (self.drivers.get(tu.c))
                .ok_or_else(|| format!("{name} driver missing"))
                .and_then(|d| emit_ir(unit, scope, &args, d).map_err(|e| format!("{name}: {e}")))
            {
                Ok(ir) => tu.ir = Some(StoredIr::live(ir)),
                Err(reason) => tu.ir_error = Some(reason),
            }
            prof.lap("mono_ir");
        }
        prof.finish(&tu);
        tu
    }

    /// `parse` with libatlas_clang's parse options: no file-level declaration index, which no
    /// visit here reads.
    fn parse_file<T>(&self, parse: impl Fn() -> T) -> T {
        let opts = atlas_clang_ext::ParseOpts {
            skip_file_decls: true,
        };
        (self.atlas_ext)
            .and_then(|ext| ext.with_parse_opts(opts, &parse))
            .unwrap_or_else(parse)
    }
}

/// The unit's IR, in libatlas_clang's binary form where it has one.
fn active_ir(ext: &AtlasClangExt, root: &Path) -> Result<UnitIr, String> {
    match ext.emit_active_ir_bin(IrEngine::CodeGen, false) {
        Some(bin) => bin.and_then(|b| parse_air1(&b, root, Lang::Cpp).map_err(|e| e.to_string())),
        None => ext
            .emit_active_ir()
            .and_then(|json| parse_unit_ir_json(&json, root).map_err(|e| e.to_string())),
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
        let severity = match d.get_severity() {
            Severity::Error => "error",
            Severity::Fatal => "fatal",
            _ => continue,
        };
        tu.error_count += 1;
        let message = d.get_text();
        let text = message.to_lowercase();
        let has = |words: &[&str]| words.iter().any(|w| text.contains(w));
        let cats = &mut tu.error_categories;
        let (category, count) = if has(&["file not found", "cannot open", "no such file"]) {
            ("missing_header", &mut cats.missing_header)
        } else if has(&[
            "undeclared",
            "not declared",
            "unknown type name",
            "does not name a type",
        ]) {
            ("undeclared", &mut cats.undeclared)
        } else {
            ("other", &mut cats.other)
        };
        *count += 1;
        let loc = d.get_location().get_file_location();
        let file = loc.file.map(|f| {
            let p = scope.normalize(&f.get_path());
            scope
                .relative(&p)
                .unwrap_or_else(|| p.to_string_lossy().into_owned())
        });
        if tu.errors.len() < ERRORS_KEPT {
            tu.errors.push(match &file {
                Some(shown) => format!("{shown}:{}: {message}", loc.line),
                None => message.clone(),
            });
        }
        tu.diagnostics.push(DiagRecord {
            file: file.unwrap_or_default(),
            line: loc.line,
            column: loc.column,
            severity: severity.into(),
            category: category.into(),
            message,
        });
    }
}

/// libatlas_clang and what it does with a PCH's preprocessing record: the root visit leaves out
/// what [`RootChildren::add`] drops anyway, before it is deserialized and handed over.
type RootFilter<'a> = (&'a AtlasClangExt, LoadedPpMode);

/// The children of a translation unit that the facts are made from.
#[derive(Default)]
struct RootChildren<'tu> {
    decls: Vec<Entity<'tu>>,
    /// a file → what its `#include` directives name (none: not found)
    directives: HashMap<PathBuf, Vec<Option<PathBuf>>>,
    /// synthetic `<command line>` forced inclusions (`-include`/`-imacros` direct or forwarded)
    forced_includes: Vec<Option<PathBuf>>,
    /// where a macro written in a repository file starts expanding → its name (A5); the
    /// outermost of nested expansions comes first and is kept
    macro_expansions: FxHashMap<(FileId, u32, u32), String>,
    /// file → whether it is a repository file
    macro_files: FxHashMap<FileId, bool>,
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
                } else {
                    self.forced_includes
                        .push(child.get_file().map(|f| f.get_path()));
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
    let Some((ext, mode)) = filter else {
        visit();
        return out;
    };
    let decl_filter = DeclFilter {
        loaded_pp_mode: mode,
        skip_non_ancestor_sys_ns: true,
        peek_pp_detail: true,
        skip_pch_files: false,
        pinned_namespaces: crate::vendored::marker_namespaces(),
    };
    let classify = |p: &Path| {
        if scope.relative(p).is_some() {
            FileClass::Repo
        } else {
            FileClass::Outside
        }
    };
    if ext
        .with_decl_filter(&decl_filter, classify, &mut visit)
        .is_none()
    {
        ext.with_root_filter(mode, |p| scope.relative(p).is_some(), visit);
    }
    out
}

fn collect_facts(
    parsed: &clang::TranslationUnit,
    (unit, scope, args): (&Unit, &Scope, &[String]),
    filter: Option<RootFilter<'_>>,
    tu: &mut Tu,
    prof: &mut Profile,
) -> bool {
    let root = parsed.get_entity();
    let RootChildren {
        decls,
        directives,
        forced_includes,
        macro_expansions,
        expansions,
        ..
    } = collect_root_children(root, scope, filter);
    tu.vendored = crate::vendored::libraries_in(&decls, scope);
    let walker = Walker {
        scope,
        files: FxHashMap::default(),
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
        user_destructors: FxHashMap::default(),
        frames: conds::Frames::default(),
        builtins: FxHashMap::default(),
        cli_tables: HashMap::new(),
        tpl_usrs: FxHashMap::default(),
        tpl_classes: FxHashSet::default(),
        class_parts: FxHashMap::default(),
        cache: Default::default(),
        found: Default::default(),
        bridges: BridgeHints::default(),
    };
    let (callback, mut bridges) = walker.walk(root, &decls);
    prof.lap("walk");
    tu.http = crate::http::collect_children(&decls, scope, &tu.vendored);
    prof.lap("http");
    tu.indirect = crate::indirect::collect_children(&decls, scope, &mut tu.defs);
    keep_site_guards(&mut tu.defs, &tu.indirect);
    prof.lap("indirect");
    tu.tests_api = crate::tests_api::scan_children(&decls, scope, tu.c);
    prof.lap("tests_api");
    // what the bridges read of the unit, in the order they would find it from `decls`
    let mut items = Vec::new();
    visit_decls(&decls, scope, |e| {
        let k = e.get_kind();
        if k == EntityKind::VarDecl || (is_function(k) && e.is_definition()) {
            items.push(e);
        }
    });
    // a configured registrar, app variable or message can be any call
    let configured = !scope.command_registrars.is_empty()
        || scope.app_vars.is_some()
        || scope.messages.is_some();
    let tcl: Vec<Entity> = (items.iter().copied())
        .filter(|e| e.get_kind() != EntityKind::VarDecl)
        .filter(|e| configured || bridges.may_have(e, BridgeHints::TCL))
        .collect();
    tu.tcl = crate::tcl_bridge::collect(&tcl, scope);
    prof.lap("tcl");
    tu.py = crate::py_bridge::collect(&items, scope, &mut bridges);
    prof.lap("py");
    (tu.includes, tu.missing_include) = includes(parsed, unit, args, directives, &forced_includes);
    prof.lap("includes");
    callback
}

/// Keeps of each function's `Def::cond_at` the places of its indirect sites, the only places
/// `mono` reads guards at. An unguarded place stays: merging units keeps only shared guards.
fn keep_site_guards(defs: &mut [Def], indirect: &crate::indirect::Facts) {
    let mut places: HashMap<(&str, &str, u32), Vec<At>> = HashMap::new();
    for s in &indirect.sites {
        let o = indirect.owner(s.owner);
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

/// What the walk of the calls saw in each function body that the Tcl and Python readers after it
/// could make a fact of: they leave the other bodies out.
#[derive(Default)]
pub(crate) struct BridgeHints<'tu> {
    /// function → the bits seen in its body; a function not here was not read
    read: FxHashMap<Entity<'tu>, u8>,
    /// function called → its bits
    callees: FxHashMap<Entity<'tu>, u8>,
    /// a variable type's declaration → whether [`crate::py_bridge::cpython_type`] takes its name
    pub(crate) types: FxHashMap<Entity<'tu>, bool>,
    /// the bits of the body being read
    seen: u8,
}

impl BridgeHints<'_> {
    /// A Tcl API by name, a call libclang names no function for, or one of a repository function
    /// with two arguments or more (a registration wrapper, whatever the unit knows of Tcl).
    pub(crate) const TCL: u8 = 1;
    /// An embedded Python call, or a variable that can be a CPython module or type.
    pub(crate) const PY: u8 = 2;
    /// (of a function called) in a repository file
    const REPO: u8 = 4;

    /// Whether the body of `f` can have what `bit` stands for: true when it was not read.
    pub(crate) fn may_have(&self, f: &Entity, bit: u8) -> bool {
        self.read.get(f).is_none_or(|seen| seen & bit != 0)
    }
}

struct Walker<'a, 'tu> {
    scope: &'a Scope,
    /// clang file unique ID → relative path (None: outside or excluded)
    files: FxHashMap<FileId, Option<String>>,
    tu: &'a mut Tu,
    /// cached template receiver/forwarding metadata per primary template USR
    template_infos: HashMap<String, Rc<TemplateInfo<'tu>>>,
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
    macro_expansions: FxHashMap<(FileId, u32, u32), String>,
    /// the repository symbols the functions name, and their semantic hashes (C1, C5)
    refs: crate::refs::Refs<'a, 'tu>,
    /// cached user-declared destructor USR per class entity
    user_destructors: FxHashMap<Entity<'tu>, Option<String>>,
    /// the branches around the calls of the function being read
    frames: conds::Frames<'tu>,
    /// whether a function the units call is a compiler builtin
    builtins: FxHashMap<Entity<'tu>, bool>,
    /// the `{"name", function}` table of each array variable the functions name (canonical)
    cli_tables: HashMap<Entity<'tu>, Option<crate::tables::Table>>,
    /// the USR of each repository class template a specialization's type names
    tpl_usrs: FxHashMap<Entity<'tu>, Option<String>>,
    /// the classes whose template arguments `Tu::tpl_inst` has
    tpl_classes: FxHashSet<Entity<'tu>>,
    /// a class's base and member subobject classes and its smart pointer fields
    #[allow(clippy::type_complexity)]
    class_parts: FxHashMap<Entity<'tu>, (Vec<Entity<'tu>>, Vec<Entity<'tu>>)>,
    cache: file_cache::TuCache<'tu>,
    /// the call expressions of the function being read: a buffer kept from one to the next
    found: calls::CallExpressions<'tu>,
    /// what the bodies have for the Tcl and Python readers
    bridges: BridgeHints<'tu>,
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

    /// What a node of a C++ unit, of kind `k`, adds beside its calls: a registration row, or
    /// the template arguments its type names.
    fn cpp_node(&mut self, e: Entity<'tu>, k: EntityKind) {
        if k == EntityKind::InitListExpr {
            crate::member_ptr::row(e, &mut self.tu.member_ptr);
        } else {
            self.collect_tpl_inst(e, k);
        }
    }

    /// Whether [`crate::tpl_inst::Facts::collect`] has nothing new to say of `t`: a class
    /// collected before (its declaration has all its arguments), a number or an enum, or a
    /// pointer or reference to one. A class not collected yet counts as collected from here on.
    fn tpl_collected(&mut self, t: clang::Type<'tu>) -> bool {
        use clang::TypeKind as T;
        let mut t = t.get_canonical_type();
        loop {
            match t.get_kind() {
                T::Pointer | T::LValueReference | T::RValueReference => {
                    match t.get_pointee_type() {
                        Some(p) => t = p.get_canonical_type(),
                        None => return false,
                    }
                }
                T::Record => {
                    return (t.get_declaration()).is_some_and(|d| !self.tpl_classes.insert(d));
                }
                T::Void
                | T::Bool
                | T::CharS
                | T::SChar
                | T::UChar
                | T::Short
                | T::UShort
                | T::Int
                | T::UInt
                | T::Long
                | T::ULong
                | T::LongLong
                | T::ULongLong
                | T::Float
                | T::Double
                | T::Enum => return true,
                _ => return false,
            }
        }
    }

    fn collect_tpl_inst(&mut self, e: Entity<'tu>, k: EntityKind) {
        let collected = match k {
            EntityKind::TypeAliasDecl
            | EntityKind::TypedefDecl
            | EntityKind::ClassDecl
            | EntityKind::StructDecl
            | EntityKind::UnionDecl => false,
            EntityKind::VarDecl | EntityKind::FieldDecl | EntityKind::ParmDecl => {
                e.get_type().is_none_or(|t| self.tpl_collected(t))
            }
            EntityKind::CallExpr => {
                let receiver = e
                    .get_reference()
                    .and_then(|r| r.get_semantic_parent()?.get_type());
                // both, as `collect` reads both
                let value = e.get_type().is_none_or(|t| self.tpl_collected(t));
                receiver.is_none_or(|t| self.tpl_collected(t)) && value
            }
            _ => return,
        };
        if collected {
            return;
        }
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

/// The first child of `e` that `want` takes; those after it are not visited.
pub(crate) fn find_child<'tu>(
    e: &Entity<'tu>,
    mut want: impl FnMut(&Entity<'tu>) -> bool,
) -> Option<Entity<'tu>> {
    let mut found = None;
    e.visit_children(|c, _| {
        if want(&c) {
            found = Some(c);
            return EntityVisitResult::Break;
        }
        EntityVisitResult::Continue
    });
    found
}

pub(crate) fn first_child<'tu>(e: &Entity<'tu>) -> Option<Entity<'tu>> {
    find_child(e, |_| true)
}

/// A node libclang visits no child of: a reference (by definition), a literal, `this`.
pub(crate) fn childless(k: EntityKind) -> bool {
    matches!(
        k,
        EntityKind::TypeRef
            | EntityKind::TemplateRef
            | EntityKind::NamespaceRef
            | EntityKind::MemberRef
            | EntityKind::LabelRef
            | EntityKind::OverloadedDeclRef
            | EntityKind::VariableRef
            | EntityKind::IntegerLiteral
            | EntityKind::FloatingLiteral
            | EntityKind::StringLiteral
            | EntityKind::CharacterLiteral
            | EntityKind::BoolLiteralExpr
            | EntityKind::NullPtrLiteralExpr
            | EntityKind::ThisExpr
    )
}

fn function_body<'tu>(e: &Entity<'tu>) -> Option<Entity<'tu>> {
    find_child(e, |c| {
        matches!(c.get_kind(), EntityKind::CompoundStmt | EntityKind::TryStmt)
    })
}

#[cfg(test)]
mod session_tests {
    use super::*;

    /// The bodies left out by [`BridgeHints`] have no bridge fact: the readers find the same in
    /// every body. No header names Tcl or Python here, and `forward` and `caller` name neither.
    #[test]
    fn bridge_hints_leave_out_no_fact() {
        const SOURCE: &str = r#"
struct PyModuleDef { const char *m_name; };
struct PyObject;
extern "C" PyObject *PyImport_ImportModule(const char *);
extern "C" PyObject *PyObject_GetAttrString(PyObject *, const char *);
extern "C" PyObject *PyObject_CallObject(PyObject *, PyObject *);
typedef int (*Handler)(int);
extern "C" void Tcl_CreateObjCommand(void *, const char *, Handler, void *, void *);
extern "C" int Tcl_Eval(void *, const char *);
int handler(int x) { return x; }
void add(void *i, const char *name, Handler h) { Tcl_CreateObjCommand(i, name, h, 0, 0); }
void forward(void *i, const char *name, Handler h) { add(i, name, h); }
void caller(void *i) { if (i) { forward(i, "cmd", handler); } }
int _wrap_handler(int x) { return handler(x); }
void script(void *i) { Tcl_Eval(i, "puts hi"); }
void embed() {
  PyObject_CallObject(PyObject_GetAttrString(PyImport_ImportModule("m"), "f"), nullptr);
}
void module() { static PyModuleDef def = {"local"}; (void)def; }
template <class T> void dependent(T t, void *i) { t.add(i, "cmd", handler); }
struct Quiet { int n; int get() const { return handler(n); } };
extern "C" int exported(int a) { return Quiet{a}.get(); }
"#;
        crate::libclang_available().expect("libclang");
        let dir = std::env::temp_dir().join(format!("atlas-cpp-hints-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let root = std::fs::canonicalize(&dir).expect("canonical");
        let file = root.join("a.cpp");
        std::fs::write(&file, SOURCE).expect("write source");
        let scope = Scope {
            root: root.clone(),
            no_ir: true,
            ..Scope::default()
        };
        let unit = Unit {
            args: vec!["clang++".into(), "-c".into(), file.display().to_string()],
            file: file.clone(),
            dir: root,
            outputs: Vec::new(),
        };
        let _guard = crate::lock();
        let parser = Parser::new().expect("libclang");
        let tu = parser.parse(&unit, &scope);
        assert_eq!(tu.error_count, 0, "{:?}", tu.errors);
        let index = Index::new(&parser.clang, false, false);
        let parsed = (index
            .parser(&file)
            .arguments(&unit_args(&unit, &scope, false)))
        .parse()
        .expect("parse");
        let decls = parsed.get_entity().get_children();
        let every = &mut BridgeHints::default();
        assert_eq!(tu.tcl, crate::tcl_bridge::collect(&decls, &scope));
        assert_eq!(tu.py, crate::py_bridge::collect(&decls, &scope, every));
        assert_eq!(tu.tcl.wrappers.len(), 2, "{:?}", tu.tcl.wrappers);
        assert_eq!(tu.tcl.wrapper_calls.len(), 1, "{:?}", tu.tcl.wrapper_calls);
        assert_eq!(tu.tcl.swig_targets.len(), 1, "{:?}", tu.tcl.swig_targets);
        assert_eq!(tu.tcl.evals.len(), 1, "{:?}", tu.tcl.evals);
        assert_eq!(tu.py.embeds.len(), 1, "{:?}", tu.py.embeds);
        assert!(tu.py.c_exports.iter().any(|e| e.symbol_name == "exported"));
        drop(parsed);
        drop(index);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_session_parses_units_with_either_index() {
        crate::libclang_available().expect("libclang");
        let dir = std::env::temp_dir().join(format!("atlas-cpp-session-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let root = std::fs::canonicalize(&dir).expect("canonical");
        let scope = Scope {
            root: root.clone(),
            ..Scope::default()
        };
        let units: Vec<_> = ["a", "b"]
            .map(|n| {
                let file = root.join(format!("{n}.cpp"));
                let source = format!(
                    "int {n}_callee() {{ return 1; }}\nint {n}() {{ return {n}_callee(); }}\n"
                );
                std::fs::write(&file, source).expect("write source");
                let args = vec!["clang++".into(), "-c".into(), file.display().to_string()];
                let dir = root.clone();
                (
                    n,
                    Unit {
                        args,
                        file,
                        dir,
                        outputs: Vec::new(),
                    },
                )
            })
            .into();
        let _guard = crate::lock();
        let clang = Clang::new().expect("libclang");
        let session = ParseSession::new(&clang);
        for exclude_pch in [false, true] {
            for (n, unit) in &units {
                let opts = ParseOpts {
                    exclude_pch,
                    ..ParseOpts::default()
                };
                let tu = session.parse_with_opts(unit, &scope, opts);
                assert_eq!(tu.error_count, 0, "{:?}", tu.errors);
                let def = tu.defs.iter().find(|d| d.name == *n).expect("definition");
                let callee = format!("c:@F@{n}_callee#");
                assert!(def.calls.iter().any(|c| c.usr == callee), "{:?}", def.calls);
            }
        }
        drop(session);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
