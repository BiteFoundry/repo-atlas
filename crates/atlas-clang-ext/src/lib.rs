//! Safe runtime wrapper for optional `libatlas_clang` C ABI extensions.
//!
//! When the active `libclang` library exports `atlas_clang_abi_version()` in [`MIN_ABI_VERSION`]..=[`ABI_VERSION`], this crate
//! exposes single-pass LLVM IR emission (`emit_active_ir`, and from ABI v3 the binary
//! `emit_active_ir_bin`), in-process PCH generation (`build_pch`), and bundled Clang
//! resource-directory discovery (`resource_dir`).
//! Standard upstream `libclang` libraries simply return `None` from [`AtlasClangExt::open`] and
//! [`AtlasClangExt::from_loaded`], keeping the existing fallback path intact.

#![deny(unsafe_code)]

use serde::{Deserialize, Serialize};
use std::any::Any;
use std::cell::Cell;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::{Path, PathBuf};

/// Minimum supported C ABI version exported by `atlas_clang_abi_version`.
pub const MIN_ABI_VERSION: u32 = 1;
/// Current C ABI version exported by `atlas_clang_abi_version` (v2 fixes PCH `UnitIr` emission;
/// v3 adds parse options, the decl filter and `AIR1` emission).
pub const ABI_VERSION: u32 = 3;

type AbiVersionFn = unsafe extern "C" fn() -> u32;
type ResourceDirFn = unsafe extern "C" fn() -> *const c_char;
type SetRecordIrFn = unsafe extern "C" fn(c_int) -> c_int;
type EmitActiveIrFn = unsafe extern "C" fn(*mut *mut c_char, *mut usize, *mut *mut c_char) -> c_int;
type BuildPchFn = unsafe extern "C" fn(
    c_int,
    *const *const c_char,
    *const c_char,
    c_int,
    *const c_char,
    *mut *mut c_char,
    *mut usize,
    *mut *mut c_char,
) -> c_int;
type FreeStringFn = unsafe extern "C" fn(*mut c_char);
type ClassifyFn = unsafe extern "C" fn(*const c_char, *mut c_void) -> c_int;
type SetRootFilterFn = unsafe extern "C" fn(*const RawRootFilter, *mut RawRootFilter);
type SetParseOptsFn = unsafe extern "C" fn(*const RawParseOpts, *mut RawParseOpts);
type SetDeclFilterFn = unsafe extern "C" fn(*const RawDeclFilter, *mut RawDeclFilter);
type BytesCallback = unsafe extern "C" fn(*const u8, usize, *mut c_void) -> c_int;
type EmitActiveIrBinFn = unsafe extern "C" fn(
    *const RawIrEmitOpts,
    Option<BytesCallback>,
    *mut c_void,
    *mut *mut c_char,
) -> c_int;

/// `AtlasRootFilter` of `AtlasExt.h`.
#[repr(C)]
#[derive(Clone, Copy)]
struct RawRootFilter {
    classify: Option<ClassifyFn>,
    user_data: *mut c_void,
    loaded_pp_mode: c_int,
}

/// `AtlasParseOpts` of `AtlasExt.h`.
#[repr(C)]
#[derive(Clone, Copy)]
struct RawParseOpts {
    skip_file_decls: c_int,
}

/// `AtlasDeclFilter` of `AtlasExt.h`.
#[repr(C)]
#[derive(Clone, Copy)]
struct RawDeclFilter {
    classify: Option<ClassifyFn>,
    user_data: *mut c_void,
    loaded_pp_mode: c_int,
    flags: u32,
    pinned_namespaces: *const *const c_char,
    pinned_namespace_count: usize,
}

/// `AtlasIrEmitOpts` of `AtlasExt.h`.
#[repr(C)]
struct RawIrEmitOpts {
    engine: c_int,
    keep_events: c_int,
}

/// The ABI v3 functions, all exported from `abi_version >= 3`.
#[derive(Clone, Copy)]
struct V3Fns {
    set_parse_opts: SetParseOptsFn,
    set_decl_filter: SetDeclFilterFn,
    emit_active_ir_bin: EmitActiveIrBinFn,
}

/// Options read once when a parse starts, for every thread (`AtlasParseOpts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ParseOpts {
    /// No `ASTUnit` file-level declaration index and no macro definition tracking.
    pub skip_file_decls: bool,
}

/// What a decl filter's `classify` says about a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum FileClass {
    Outside = 0,
    Repo = 1,
    /// A repository file whose declarations read from a PCH are left out (with
    /// [`DeclFilter::skip_pch_files`]).
    SkipPch = 2,
}

impl From<FileClass> for c_int {
    fn from(class: FileClass) -> Self {
        class as c_int
    }
}

/// The decl filter of [`AtlasClangExt::with_decl_filter`] (`AtlasDeclFilter`).
#[derive(Debug, Clone, Copy, Default)]
pub struct DeclFilter<'a> {
    pub loaded_pp_mode: LoadedPpMode,
    /// Top-level system namespaces and linkage specifications outside the repository are
    /// left out unless a repository file is included from their file.
    pub skip_non_ancestor_sys_ns: bool,
    /// A PCH's macro definitions and outside macro expansions are passed over unread.
    pub peek_pp_detail: bool,
    /// Declarations read from a PCH in [`FileClass::SkipPch`] files are left out, in every
    /// declaration context.
    pub skip_pch_files: bool,
    /// Top-level namespaces kept in every redeclaration.
    pub pinned_namespaces: &'a [&'a str],
}

impl DeclFilter<'_> {
    fn flags(&self) -> u32 {
        u32::from(self.skip_non_ancestor_sys_ns)
            | u32::from(self.peek_pp_detail) << 1
            | u32::from(self.skip_pch_files) << 2
    }
}

/// How `atlas_clang_emit_active_ir_bin` builds the `UnitIr` (`AtlasIrEngine`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(i32)]
pub enum IrEngine {
    #[default]
    CodeGen = 0,
    /// Not implemented by the library yet: the call fails.
    DirectAst = 1,
}

/// What the root visit of a translation unit does with the preprocessing record loaded from a
/// PCH (`AtlasLoadedPpMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(i32)]
pub enum LoadedPpMode {
    /// Every loaded inclusion directive: right for any `-include-pch`.
    #[default]
    Full = 0,
    /// Loaded entries in system headers outside the repository are not read.
    SkipSystem = 1,
    /// No loaded entry is read.
    SkipAll = 2,
}

impl LoadedPpMode {
    pub fn is_full(&self) -> bool {
        *self == Self::Full
    }
}

/// What the classifying callback of [`with_filter`] reads through `user_data`.
struct FilterContext<'a, F> {
    classify: &'a F,
    /// the first panic of `classify`, raised again once the visit has ended
    panic: Cell<Option<Box<dyn Any + Send + 'static>>>,
}

/// Runs `classify` for libatlas_clang: its answer, or -1 (stop the visit) when it panicked.
/// A panic must not leave through an `extern "C"` function.
#[allow(unsafe_code)]
unsafe extern "C" fn classify_trampoline<T: Into<c_int>, F: Fn(&Path) -> T>(
    path: *const c_char,
    user_data: *mut c_void,
) -> c_int {
    // SAFETY: `user_data` is the `FilterContext<F>` of the `with_filter` call that set this
    // callback, alive until that call has restored the filter before it.
    let ctx = unsafe { &*user_data.cast::<FilterContext<'_, F>>() };
    let answer = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `path` is a NUL-terminated file name owned by the caller for this call.
        let raw = unsafe { CStr::from_ptr(path) }.to_string_lossy();
        (ctx.classify)(Path::new(raw.as_ref()))
    }));
    match answer {
        Ok(answer) => answer.into(),
        Err(payload) => {
            let first = ctx.panic.take().unwrap_or(payload);
            ctx.panic.set(Some(first));
            -1
        }
    }
}

/// Puts the setting before it back, however the call ends.
struct Restore<T: Copy> {
    set: unsafe extern "C" fn(*const T, *mut T),
    prev: T,
}

impl<T: Copy> Drop for Restore<T> {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: `prev` is what `set` wrote when this guard's setting was installed.
        unsafe { (self.set)(&self.prev, std::ptr::null_mut()) };
    }
}

/// Runs `f` with `next` set; the setting before it is back afterwards.
#[allow(unsafe_code)]
fn with_set<T: Copy, R>(
    set: unsafe extern "C" fn(*const T, *mut T),
    next: T,
    f: impl FnOnce() -> R,
) -> R {
    let mut prev = next;
    // SAFETY: both pointers are valid for the call; what `next` points to outlives the guard.
    unsafe { set(&next, &mut prev) };
    let _guard = Restore { set, prev };
    f()
}

/// Runs `f` with the C callback and context of `classify`; a panic in `classify` is raised
/// again once `f` has returned.
fn with_classify<R, T: Into<c_int>, F: Fn(&Path) -> T>(
    classify: F,
    f: impl FnOnce(ClassifyFn, *mut c_void) -> R,
) -> R {
    let ctx = FilterContext {
        classify: &classify,
        panic: Cell::new(None),
    };
    let out = f(
        classify_trampoline::<T, F>,
        (&raw const ctx).cast_mut().cast(),
    );
    if let Some(payload) = ctx.panic.take() {
        resume_unwind(payload);
    }
    out
}

fn with_filter<R, F: Fn(&Path) -> bool>(
    set: SetRootFilterFn,
    loaded_pp_mode: LoadedPpMode,
    classify: F,
    f: impl FnOnce() -> R,
) -> R {
    with_classify(classify, |classify, user_data| {
        let next = RawRootFilter {
            classify: Some(classify),
            user_data,
            loaded_pp_mode: loaded_pp_mode as c_int,
        };
        with_set(set, next, f)
    })
}

fn with_decl_filter<R, F: Fn(&Path) -> FileClass>(
    set: SetDeclFilterFn,
    filter: &DeclFilter<'_>,
    classify: F,
    f: impl FnOnce() -> R,
) -> R {
    // a name with a NUL names no namespace
    let names: Vec<CString> = filter
        .pinned_namespaces
        .iter()
        .filter_map(|name| CString::new(*name).ok())
        .collect();
    let pinned: Vec<*const c_char> = names.iter().map(|name| name.as_ptr()).collect();
    with_classify(classify, |classify, user_data| {
        let next = RawDeclFilter {
            classify: Some(classify),
            user_data,
            loaded_pp_mode: filter.loaded_pp_mode as c_int,
            flags: filter.flags(),
            pinned_namespaces: pinned.as_ptr(),
            pinned_namespace_count: pinned.len(),
        };
        with_set(set, next, f)
    })
}

/// Appends the payload of `atlas_clang_emit_active_ir_bin` to the `Vec<u8>` at `user_data`.
#[allow(unsafe_code)]
unsafe extern "C" fn extend_bytes(data: *const u8, len: usize, user_data: *mut c_void) -> c_int {
    // SAFETY: `user_data` is the `Vec<u8>` of the running `emit_bin` call and `data` holds
    // `len` bytes for this call.
    unsafe {
        (*user_data.cast::<Vec<u8>>()).extend_from_slice(std::slice::from_raw_parts(data, len));
    }
    0
}

/// Result of compiling a PCH in-process via `atlas_clang_build_pch`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct BuiltPch {
    #[serde(default)]
    pub resource: Option<String>,
    #[serde(default)]
    pub deps: Vec<PathBuf>,
}

/// Handle to optional `libatlas_clang` C ABI extensions on a loaded `libclang` shared library.
pub struct AtlasClangExt {
    _library: libloading::Library,
    abi_version: u32,
    resource_dir_fn: ResourceDirFn,
    set_record_ir_fn: SetRecordIrFn,
    emit_active_ir_fn: EmitActiveIrFn,
    build_pch_fn: BuildPchFn,
    free_string_fn: FreeStringFn,
    /// absent in a library built before the root filter: the visit is then libclang's own
    set_root_filter_fn: Option<SetRootFilterFn>,
    /// present from ABI v3
    v3: Option<V3Fns>,
}

impl AtlasClangExt {
    /// Connects to the `libclang` shared library already loaded by `clang-sys` on this thread.
    /// Returns `None` if no library is loaded or if it is standard upstream `libclang`.
    pub fn from_loaded() -> Option<Self> {
        let lib = clang_sys::get_library()?;
        Self::open(lib.path())
    }

    /// Path of the `libclang` shared library currently loaded by `clang-sys`, if any.
    pub fn loaded_library_path() -> Option<std::path::PathBuf> {
        Some(clang_sys::get_library()?.path().to_path_buf())
    }

    /// Opens `path` and checks whether it exports compatible `libatlas_clang` symbols.
    #[allow(unsafe_code)]
    pub fn open(path: &Path) -> Option<Self> {
        // SAFETY: `path` points to a native shared library; symbols are verified by ABI version
        // before any extension function is invoked.
        unsafe {
            let library = libloading::Library::new(path).ok()?;
            let abi_fn: AbiVersionFn = *library.get(b"atlas_clang_abi_version\0").ok()?;
            let abi_version = abi_fn();
            if !(MIN_ABI_VERSION..=ABI_VERSION).contains(&abi_version) {
                return None;
            }
            let resource_dir_fn: ResourceDirFn =
                *library.get(b"atlas_clang_resource_dir\0").ok()?;
            let set_record_ir_fn: SetRecordIrFn =
                *library.get(b"atlas_clang_set_record_ir\0").ok()?;
            let emit_active_ir_fn: EmitActiveIrFn =
                *library.get(b"atlas_clang_emit_active_ir\0").ok()?;
            let build_pch_fn: BuildPchFn = *library.get(b"atlas_clang_build_pch\0").ok()?;
            let free_string_fn: FreeStringFn = *library.get(b"atlas_clang_free_string\0").ok()?;
            let set_root_filter_fn = library
                .get::<SetRootFilterFn>(b"atlas_clang_set_root_filter\0")
                .ok()
                .map(|f| *f);
            let v3 = if abi_version >= 3 {
                Some(V3Fns {
                    set_parse_opts: *library.get(b"atlas_clang_set_parse_opts\0").ok()?,
                    set_decl_filter: *library.get(b"atlas_clang_set_decl_filter\0").ok()?,
                    emit_active_ir_bin: *library.get(b"atlas_clang_emit_active_ir_bin\0").ok()?,
                })
            } else {
                None
            };
            Some(Self {
                _library: library,
                abi_version,
                resource_dir_fn,
                set_record_ir_fn,
                emit_active_ir_fn,
                build_pch_fn,
                free_string_fn,
                set_root_filter_fn,
                v3,
            })
        }
    }

    /// Reported `atlas_clang_abi_version()` of the loaded sidecar (`1` to `3`).
    pub fn abi_version(&self) -> u32 {
        self.abi_version
    }

    /// Whether the loaded sidecar forwards PCH free/template functions to `CodeGen` during
    /// single-pass `UnitIr` emission (`abi_version >= 2`).
    pub fn supports_pch_ir_fix(&self) -> bool {
        self.abi_version >= 2
    }

    /// The library filters the children of a translation unit ([`Self::with_root_filter`]).
    pub fn has_root_filter(&self) -> bool {
        self.set_root_filter_fn.is_some()
    }

    /// Runs `f` with this thread's visits of a translation unit's children filtered: no macro
    /// definition, no macro expansion outside the files `classify` accepts, no declaration of
    /// a system header among the files it rejects (namespaces, linkage specifications and
    /// unexposed declarations are kept), and of a PCH's preprocessing record what
    /// `loaded_pp_mode` says. `classify` is asked once per file of a visit; a panic in it stops
    /// the visit and is raised again here, after the filter before this one is back.
    pub fn with_root_filter<R>(
        &self,
        loaded_pp_mode: LoadedPpMode,
        classify: impl Fn(&Path) -> bool,
        f: impl FnOnce() -> R,
    ) -> R {
        match self.set_root_filter_fn {
            Some(set) => with_filter(set, loaded_pp_mode, classify, f),
            None => f(),
        }
    }

    /// Runs `f` with `opts` set for the parses that start meanwhile on any thread; the options
    /// before them are back afterwards, also after a panic. `None` before ABI v3, without
    /// running `f`.
    pub fn with_parse_opts<R>(&self, opts: ParseOpts, f: impl FnOnce() -> R) -> Option<R> {
        let next = RawParseOpts {
            skip_file_decls: c_int::from(opts.skip_file_decls),
        };
        Some(with_set(self.v3?.set_parse_opts, next, f))
    }

    /// Runs `f` with this thread's visits filtered by `filter` in place of the root filter
    /// ([`Self::with_root_filter`]): `classify` is asked once per file of a visit, and a
    /// panic in it stops the visit and is raised again here, after the filter before this one
    /// is back. `None` before ABI v3, without running `f`.
    pub fn with_decl_filter<R>(
        &self,
        filter: &DeclFilter<'_>,
        classify: impl Fn(&Path) -> FileClass,
        f: impl FnOnce() -> R,
    ) -> Option<R> {
        Some(with_decl_filter(
            self.v3?.set_decl_filter,
            filter,
            classify,
            f,
        ))
    }

    /// Emits the `UnitIr` of the currently live `ASTUnit` on this thread as one `AIR1`
    /// payload; `keep_events` keeps the recorded events for another emission. `None` before
    /// ABI v3.
    pub fn emit_active_ir_bin(
        &self,
        engine: IrEngine,
        keep_events: bool,
    ) -> Option<Result<Vec<u8>, String>> {
        Some(self.emit_bin(self.v3?.emit_active_ir_bin, engine, keep_events))
    }

    #[allow(unsafe_code)]
    fn emit_bin(
        &self,
        emit: EmitActiveIrBinFn,
        engine: IrEngine,
        keep_events: bool,
    ) -> Result<Vec<u8>, String> {
        let opts = RawIrEmitOpts {
            engine: engine as c_int,
            keep_events: c_int::from(keep_events),
        };
        let mut bytes: Vec<u8> = Vec::new();
        let mut err_ptr: *mut c_char = std::ptr::null_mut();
        // SAFETY: `opts`, `bytes` and `err_ptr` are valid for the call; `extend_bytes` reads
        // `bytes` through the context pointer; the error string is freed.
        let rc = unsafe {
            emit(
                &opts,
                Some(extend_bytes),
                (&raw mut bytes).cast(),
                &mut err_ptr,
            )
        };
        let err = self.take_c_string(err_ptr, None);
        if rc == 0 {
            Ok(bytes)
        } else {
            Err(err.unwrap_or_else(|| format!("atlas_clang_emit_active_ir_bin failed ({rc})")))
        }
    }

    /// Returns the Clang builtin resource directory bundled beside this library.
    #[allow(unsafe_code)]
    pub fn resource_dir(&self) -> Option<PathBuf> {
        // SAFETY: `atlas_clang_resource_dir` returns a static NUL-terminated UTF-8 path or null.
        let ptr = unsafe { (self.resource_dir_fn)() };
        if ptr.is_null() {
            return None;
        }
        let s = unsafe { CStr::from_ptr(ptr) }.to_string_lossy();
        let trimmed = s.trim();
        (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
    }

    /// Enables or disables Sema callback recording for subsequent parses on this thread.
    #[allow(unsafe_code)]
    pub fn set_record_ir(&self, enable: bool) -> bool {
        // SAFETY: pure thread-local boolean toggle in `libatlas_clang`.
        unsafe { (self.set_record_ir_fn)(c_int::from(enable)) != 0 }
    }

    /// Emits raw `UnitIr` JSON from the currently live `ASTUnit` on this thread.
    #[allow(unsafe_code)]
    pub fn emit_active_ir(&self) -> Result<String, String> {
        let mut out_ptr: *mut c_char = std::ptr::null_mut();
        let mut out_len: usize = 0;
        let mut err_ptr: *mut c_char = std::ptr::null_mut();
        // SAFETY: out pointers are valid stack locations; returned heap strings are freed via
        // `self.free_string_fn`.
        let rc = unsafe { (self.emit_active_ir_fn)(&mut out_ptr, &mut out_len, &mut err_ptr) };
        let err = self.take_c_string(err_ptr, None);
        let json = self.take_c_string(out_ptr, Some(out_len));
        if rc == 0 {
            json.ok_or_else(|| "libatlas_clang returned empty IR JSON".to_owned())
        } else {
            Err(err.unwrap_or_else(|| format!("atlas_clang_emit_active_ir failed ({rc})")))
        }
    }

    /// Compiles a PCH in-process using the bundled Clang version and resource directory.
    #[allow(unsafe_code)]
    pub fn build_pch(
        &self,
        args: &[String],
        cwd: &Path,
        allow_project: bool,
        temp_dir: &Path,
    ) -> Result<BuiltPch, String> {
        let c_args: Vec<CString> = args
            .iter()
            .map(|a| CString::new(a.as_str()).map_err(|_| "NUL byte in PCH arg".to_owned()))
            .collect::<Result<_, _>>()?;
        let ptrs: Vec<*const c_char> = c_args.iter().map(|s| s.as_ptr()).collect();
        let c_cwd = CString::new(cwd.to_string_lossy().as_ref())
            .map_err(|_| "NUL byte in PCH cwd".to_owned())?;
        let c_tmp = CString::new(temp_dir.to_string_lossy().as_ref())
            .map_err(|_| "NUL byte in PCH temp_dir".to_owned())?;
        let mut out_ptr: *mut c_char = std::ptr::null_mut();
        let mut out_len: usize = 0;
        let mut err_ptr: *mut c_char = std::ptr::null_mut();
        // SAFETY: `ptrs`, `c_cwd`, `c_tmp` stay alive across the call; returned strings are freed.
        let rc = unsafe {
            (self.build_pch_fn)(
                ptrs.len() as c_int,
                ptrs.as_ptr(),
                c_cwd.as_ptr(),
                c_int::from(allow_project),
                c_tmp.as_ptr(),
                &mut out_ptr,
                &mut out_len,
                &mut err_ptr,
            )
        };
        let err = self.take_c_string(err_ptr, None);
        let json = self.take_c_string(out_ptr, Some(out_len));
        if rc != 0 {
            return Err(err.unwrap_or_else(|| format!("atlas_clang_build_pch failed ({rc})")));
        }
        let json = json.ok_or_else(|| "libatlas_clang returned empty PCH metadata".to_owned())?;
        serde_json::from_str(&json).map_err(|e| format!("invalid PCH metadata JSON: {e}"))
    }

    #[allow(unsafe_code)]
    fn take_c_string(&self, ptr: *mut c_char, len: Option<usize>) -> Option<String> {
        if ptr.is_null() {
            return None;
        }
        // SAFETY: `ptr` was allocated by `dupString` inside `libatlas_clang` with `len` bytes + NUL.
        let s = unsafe {
            match len {
                Some(n) => {
                    let slice = std::slice::from_raw_parts(ptr.cast::<u8>(), n);
                    String::from_utf8_lossy(slice).into_owned()
                }
                None => CStr::from_ptr(ptr).to_string_lossy().into_owned(),
            }
        };
        unsafe { (self.free_string_fn)(ptr) };
        Some(s)
    }
}

/// Convenience helper returning the bundled resource directory of the loaded `libatlas_clang`.
pub fn loaded_resource_dir() -> Option<PathBuf> {
    AtlasClangExt::from_loaded()?.resource_dir()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_nonexistent_library_returns_none() {
        assert!(AtlasClangExt::open(Path::new("/nonexistent/libatlas_clang.so")).is_none());
    }

    thread_local! {
        static SLOT: Cell<RawRootFilter> = const {
            Cell::new(RawRootFilter {
                classify: None,
                user_data: std::ptr::null_mut(),
                loaded_pp_mode: 0,
            })
        };
    }

    /// `atlas_clang_set_root_filter` without the library.
    #[allow(unsafe_code)]
    unsafe extern "C" fn fake_set(next: *const RawRootFilter, out_prev: *mut RawRootFilter) {
        // SAFETY: the callers pass a valid `next` and a valid or null `out_prev`.
        unsafe {
            if !out_prev.is_null() {
                *out_prev = SLOT.get();
            }
            SLOT.set(*next);
        }
    }

    /// The installed filter's answer for `path`, as the library asks for it.
    #[allow(unsafe_code)]
    fn ask(path: &str) -> c_int {
        let filter = SLOT.get();
        let path = CString::new(path).unwrap();
        // SAFETY: the callback and its context belong to a `with_filter` call still running.
        unsafe { (filter.classify.unwrap())(path.as_ptr(), filter.user_data) }
    }

    #[test]
    fn loaded_pp_mode_is_left_out_of_json_only_when_full() {
        assert!(LoadedPpMode::default().is_full());
        assert_eq!(
            serde_json::to_string(&LoadedPpMode::SkipSystem).unwrap(),
            "\"skip_system\""
        );
        let mode: LoadedPpMode = serde_json::from_str("\"skip_all\"").unwrap();
        assert_eq!(mode as i32, 2);
    }

    #[test]
    fn nested_filters_restore_the_one_before() {
        let out = with_filter(
            fake_set,
            LoadedPpMode::SkipSystem,
            |p| p.starts_with("repo"),
            || {
                assert_eq!((ask("repo/a.h"), ask("usr/a.h")), (1, 0));
                with_filter(
                    fake_set,
                    LoadedPpMode::SkipAll,
                    |_| false,
                    || {
                        assert_eq!(SLOT.get().loaded_pp_mode, 2);
                        assert_eq!(ask("repo/a.h"), 0);
                    },
                );
                assert_eq!(SLOT.get().loaded_pp_mode, 1);
                ask("repo/a.h")
            },
        );
        assert_eq!(out, 1);
        assert!(SLOT.get().classify.is_none());
    }

    #[test]
    fn a_panic_in_classify_stops_the_visit_and_is_raised_after_the_restore() {
        let caught = catch_unwind(|| {
            with_filter(
                fake_set,
                LoadedPpMode::Full,
                |p: &Path| -> bool { panic!("classify {}", p.display()) },
                || (ask("first"), ask("second")),
            )
        });
        let payload = caught.expect_err("the panic of classify");
        assert_eq!(
            payload.downcast_ref::<String>().map(String::as_str),
            Some("classify first")
        );
        assert!(SLOT.get().classify.is_none());
    }

    const NO_DECL_FILTER: RawDeclFilter = RawDeclFilter {
        classify: None,
        user_data: std::ptr::null_mut(),
        loaded_pp_mode: 0,
        flags: 0,
        pinned_namespaces: std::ptr::null(),
        pinned_namespace_count: 0,
    };

    thread_local! {
        static PARSE: Cell<c_int> = const { Cell::new(0) };
        static DECL: Cell<RawDeclFilter> = const { Cell::new(NO_DECL_FILTER) };
    }

    /// `atlas_clang_set_parse_opts` without the library.
    #[allow(unsafe_code)]
    unsafe extern "C" fn fake_parse_opts(next: *const RawParseOpts, out_prev: *mut RawParseOpts) {
        // SAFETY: the callers pass a valid `next` and a valid or null `out_prev`.
        unsafe {
            if !out_prev.is_null() {
                (*out_prev).skip_file_decls = PARSE.get();
            }
            PARSE.set((*next).skip_file_decls);
        }
    }

    /// `atlas_clang_set_decl_filter` without the library.
    #[allow(unsafe_code)]
    unsafe extern "C" fn fake_decl_filter(
        next: *const RawDeclFilter,
        out_prev: *mut RawDeclFilter,
    ) {
        // SAFETY: the callers pass a valid `next` and a valid or null `out_prev`.
        unsafe {
            if !out_prev.is_null() {
                *out_prev = DECL.get();
            }
            DECL.set(*next);
        }
    }

    /// `atlas_clang_emit_active_ir_bin` without the library: a payload of the magic and
    /// `keep_events`.
    #[allow(unsafe_code)]
    unsafe extern "C" fn fake_emit_bin(
        opts: *const RawIrEmitOpts,
        cb: Option<BytesCallback>,
        user_data: *mut c_void,
        out_err: *mut *mut c_char,
    ) -> c_int {
        // SAFETY: the callers pass valid options, callback and error pointer.
        unsafe {
            if (*opts).engine != 0 {
                *out_err = c"direct-ast engine not implemented".as_ptr().cast_mut();
                return 5;
            }
            let payload = [b'A', b'I', b'R', b'1', (*opts).keep_events as u8];
            (cb.unwrap())(payload.as_ptr(), payload.len(), user_data)
        }
    }

    /// An extension over this process with the given ABI v3 functions; its strings are static.
    #[allow(unsafe_code)]
    fn fake_ext(v3: Option<V3Fns>) -> AtlasClangExt {
        unsafe extern "C" fn no_dir() -> *const c_char {
            std::ptr::null()
        }
        unsafe extern "C" fn no_record(_: c_int) -> c_int {
            0
        }
        unsafe extern "C" fn no_ir(
            _: *mut *mut c_char,
            _: *mut usize,
            _: *mut *mut c_char,
        ) -> c_int {
            1
        }
        #[allow(clippy::too_many_arguments)]
        unsafe extern "C" fn no_pch(
            _: c_int,
            _: *const *const c_char,
            _: *const c_char,
            _: c_int,
            _: *const c_char,
            _: *mut *mut c_char,
            _: *mut usize,
            _: *mut *mut c_char,
        ) -> c_int {
            1
        }
        unsafe extern "C" fn static_string(_: *mut c_char) {}
        #[cfg(unix)]
        let library = libloading::Library::from(libloading::os::unix::Library::this());
        #[cfg(windows)]
        let library = libloading::Library::from(libloading::os::windows::Library::this().unwrap());
        AtlasClangExt {
            _library: library,
            abi_version: if v3.is_some() { 3 } else { 2 },
            resource_dir_fn: no_dir,
            set_record_ir_fn: no_record,
            emit_active_ir_fn: no_ir,
            build_pch_fn: no_pch,
            free_string_fn: static_string,
            set_root_filter_fn: None,
            v3,
        }
    }

    fn fake_v3() -> Option<V3Fns> {
        Some(V3Fns {
            set_parse_opts: fake_parse_opts,
            set_decl_filter: fake_decl_filter,
            emit_active_ir_bin: fake_emit_bin,
        })
    }

    /// The installed decl filter's answer for `path` and its pinned namespaces.
    #[allow(unsafe_code)]
    fn ask_decl(path: &str) -> (c_int, Vec<String>) {
        let filter = DECL.get();
        let path = CString::new(path).unwrap();
        // SAFETY: the callback, its context and the names belong to a running `with_decl_filter`.
        unsafe {
            let names = (0..filter.pinned_namespace_count)
                .map(|i| {
                    CStr::from_ptr(*filter.pinned_namespaces.add(i))
                        .to_string_lossy()
                        .into_owned()
                })
                .collect();
            (
                (filter.classify.unwrap())(path.as_ptr(), filter.user_data),
                names,
            )
        }
    }

    #[test]
    fn v3_calls_are_none_before_abi_3() {
        let ext = fake_ext(None);
        let ran = Cell::new(false);
        assert!(
            ext.with_parse_opts(ParseOpts::default(), || ran.set(true))
                .is_none()
        );
        let filter = DeclFilter::default();
        assert!(
            ext.with_decl_filter(&filter, |_| FileClass::Repo, || ran.set(true))
                .is_none()
        );
        assert!(ext.emit_active_ir_bin(IrEngine::CodeGen, true).is_none());
        assert!(!ran.get());
    }

    #[test]
    fn decl_filter_passes_flags_pins_and_file_classes_then_restores() {
        let ext = fake_ext(fake_v3());
        let pins = ["CLI", "bad\0name", "crow"];
        let filter = DeclFilter {
            loaded_pp_mode: LoadedPpMode::SkipAll,
            peek_pp_detail: true,
            skip_pch_files: true,
            pinned_namespaces: &pins,
            ..DeclFilter::default()
        };
        let classify = |p: &Path| match p.to_str() {
            Some("repo/pch.h") => FileClass::SkipPch,
            Some("repo/a.h") => FileClass::Repo,
            _ => FileClass::Outside,
        };
        let out = ext.with_decl_filter(&filter, classify, || {
            let inner = DeclFilter {
                skip_non_ancestor_sys_ns: true,
                ..DeclFilter::default()
            };
            ext.with_decl_filter(
                &inner,
                |_| FileClass::Repo,
                || {
                    assert_eq!((DECL.get().flags, DECL.get().loaded_pp_mode), (1, 0));
                },
            );
            assert_eq!((DECL.get().flags, DECL.get().loaded_pp_mode), (0b110, 2));
            let pinned = ask_decl("repo/pch.h").1;
            (
                ask_decl("repo/pch.h").0,
                ask_decl("repo/a.h").0,
                ask_decl("usr/a.h").0,
                pinned,
            )
        });
        assert_eq!(
            out,
            Some((2, 1, 0, vec!["CLI".to_owned(), "crow".to_owned()]))
        );
        assert!(DECL.get().classify.is_none());
    }

    #[test]
    fn a_panic_restores_the_decl_filter_and_the_parse_opts() {
        let ext = fake_ext(fake_v3());
        let caught = catch_unwind(AssertUnwindSafe(|| {
            ext.with_parse_opts(
                ParseOpts {
                    skip_file_decls: true,
                },
                || {
                    ext.with_decl_filter(
                        &DeclFilter::default(),
                        |_| FileClass::Repo,
                        || {
                            assert_eq!((PARSE.get(), ask_decl("a.h").0), (1, 1));
                            panic!("visit")
                        },
                    )
                },
            )
        }));
        assert!(caught.is_err());
        assert_eq!(PARSE.get(), 0);
        assert!(DECL.get().classify.is_none());
        let caught = catch_unwind(AssertUnwindSafe(|| {
            ext.with_decl_filter(
                &DeclFilter::default(),
                |p: &Path| -> FileClass { panic!("classify {}", p.display()) },
                || ask_decl("first").0,
            )
        }));
        let payload = caught.expect_err("the panic of classify");
        assert_eq!(
            payload.downcast_ref::<String>().map(String::as_str),
            Some("classify first")
        );
        assert!(DECL.get().classify.is_none());
    }

    #[test]
    fn emit_active_ir_bin_returns_the_payload_or_the_error() {
        let ext = fake_ext(fake_v3());
        assert_eq!(
            ext.emit_active_ir_bin(IrEngine::CodeGen, true),
            Some(Ok(b"AIR1\x01".to_vec()))
        );
        assert_eq!(
            ext.emit_active_ir_bin(IrEngine::DirectAst, false),
            Some(Err("direct-ast engine not implemented".to_owned()))
        );
    }

    #[test]
    fn a_panic_in_the_visit_restores_the_filter() {
        let caught = catch_unwind(|| {
            with_filter(
                fake_set,
                LoadedPpMode::Full,
                |_| true,
                || -> () { panic!("visit") },
            )
        });
        assert!(caught.is_err());
        assert!(SLOT.get().classify.is_none());
    }
}
