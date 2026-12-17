//! Safe runtime wrapper for optional `libatlas_clang` C ABI extensions.
//!
//! When the active `libclang` library exports `atlas_clang_abi_version()` in [`MIN_ABI_VERSION`]..=[`ABI_VERSION`], this crate
//! exposes single-pass LLVM IR emission (`emit_active_ir`), in-process PCH generation
//! (`build_pch`), and bundled Clang resource-directory discovery (`resource_dir`).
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
/// Current C ABI version exported by `atlas_clang_abi_version` (v2 fixes PCH `UnitIr` emission).
pub const ABI_VERSION: u32 = 2;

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

/// `AtlasRootFilter` of `AtlasExt.h`.
#[repr(C)]
#[derive(Clone, Copy)]
struct RawRootFilter {
    classify: Option<ClassifyFn>,
    user_data: *mut c_void,
    loaded_pp_mode: c_int,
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

/// Runs `classify` for libatlas_clang: 1 in the repository, 0 outside, -1 (stop the visit) when
/// it panicked. A panic must not leave through an `extern "C"` function.
#[allow(unsafe_code)]
unsafe extern "C" fn classify_trampoline<F: Fn(&Path) -> bool>(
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
        Ok(in_repo) => c_int::from(in_repo),
        Err(payload) => {
            let first = ctx.panic.take().unwrap_or(payload);
            ctx.panic.set(Some(first));
            -1
        }
    }
}

/// Puts the filter before it back, however the visit ends.
struct RestoreFilter {
    set: SetRootFilterFn,
    prev: RawRootFilter,
}

impl Drop for RestoreFilter {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: `prev` is what `set` wrote when this guard's filter was installed.
        unsafe { (self.set)(&self.prev, std::ptr::null_mut()) };
    }
}

#[allow(unsafe_code)]
fn with_filter<R, F: Fn(&Path) -> bool>(
    set: SetRootFilterFn,
    loaded_pp_mode: LoadedPpMode,
    classify: F,
    f: impl FnOnce() -> R,
) -> R {
    let ctx = FilterContext {
        classify: &classify,
        panic: Cell::new(None),
    };
    let next = RawRootFilter {
        classify: Some(classify_trampoline::<F>),
        user_data: (&raw const ctx).cast_mut().cast(),
        loaded_pp_mode: loaded_pp_mode as c_int,
    };
    let mut prev = RawRootFilter {
        classify: None,
        user_data: std::ptr::null_mut(),
        loaded_pp_mode: 0,
    };
    // SAFETY: both pointers are valid for the call; `ctx` outlives the guard that removes it.
    unsafe { set(&next, &mut prev) };
    let guard = RestoreFilter { set, prev };
    let out = f();
    drop(guard);
    if let Some(payload) = ctx.panic.take() {
        resume_unwind(payload);
    }
    out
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
            Some(Self {
                _library: library,
                abi_version,
                resource_dir_fn,
                set_record_ir_fn,
                emit_active_ir_fn,
                build_pch_fn,
                free_string_fn,
                set_root_filter_fn,
            })
        }
    }

    /// Reported `atlas_clang_abi_version()` of the loaded sidecar (`1` or `2`).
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
