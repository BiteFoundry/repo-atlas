//! Safe runtime wrapper for optional `libatlas_clang` C ABI extensions.
//!
//! When the active `libclang` library exports `atlas_clang_abi_version() == 1`, this crate
//! exposes single-pass LLVM IR emission (`emit_active_ir`), in-process PCH generation
//! (`build_pch`), and bundled Clang resource-directory discovery (`resource_dir`).
//! Standard upstream `libclang` libraries simply return `None` from [`AtlasClangExt::open`] and
//! [`AtlasClangExt::from_loaded`], keeping the existing fallback path intact.

#![deny(unsafe_code)]

use serde::Deserialize;
use std::ffi::{CStr, CString, c_char, c_int};
use std::path::{Path, PathBuf};

/// Expected C ABI version exported by `atlas_clang_abi_version`.
pub const ABI_VERSION: u32 = 1;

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
    resource_dir_fn: ResourceDirFn,
    set_record_ir_fn: SetRecordIrFn,
    emit_active_ir_fn: EmitActiveIrFn,
    build_pch_fn: BuildPchFn,
    free_string_fn: FreeStringFn,
}

impl AtlasClangExt {
    /// Connects to the `libclang` shared library already loaded by `clang-sys` on this thread.
    /// Returns `None` if no library is loaded or if it is standard upstream `libclang`.
    pub fn from_loaded() -> Option<Self> {
        let lib = clang_sys::get_library()?;
        Self::open(lib.path())
    }

    /// Opens `path` and checks whether it exports compatible `libatlas_clang` symbols.
    #[allow(unsafe_code)]
    pub fn open(path: &Path) -> Option<Self> {
        // SAFETY: `path` points to a native shared library; symbols are verified by ABI version
        // before any extension function is invoked.
        unsafe {
            let library = libloading::Library::new(path).ok()?;
            let abi_fn: AbiVersionFn = *library.get(b"atlas_clang_abi_version\0").ok()?;
            if abi_fn() != ABI_VERSION {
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
            Some(Self {
                _library: library,
                resource_dir_fn,
                set_record_ir_fn,
                emit_active_ir_fn,
                build_pch_fn,
                free_string_fn,
            })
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
}
