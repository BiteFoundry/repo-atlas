#ifndef ATLAS_CLANG_EXT_H
#define ATLAS_CLANG_EXT_H

#include <stddef.h>
#include <stdint.h>

#ifdef _WIN32
#  ifdef _CINDEX_LIB_
#    define ATLAS_CLANG_API __declspec(dllexport)
#  else
#    define ATLAS_CLANG_API __declspec(dllimport)
#  endif
#else
#  define ATLAS_CLANG_API __attribute__((visibility("default")))
#endif

#ifdef __cplusplus
extern "C" {
#endif

#define ATLAS_CLANG_ABI_VERSION 1u

/* Returns ATLAS_CLANG_ABI_VERSION so callers can verify symbol compatibility. */
ATLAS_CLANG_API uint32_t atlas_clang_abi_version(void);

/* Returns the Clang builtin resource directory bundled beside this library (static storage). */
ATLAS_CLANG_API const char *atlas_clang_resource_dir(void);

/* Enables or disables recording Sema callbacks during clang_parseTranslationUnit2 on this thread. */
ATLAS_CLANG_API int atlas_clang_set_record_ir(int enable);

/* Emits raw UnitIr JSON from the currently live ASTUnit on this thread (0 on success).
 * Caller must release *out_json via atlas_clang_free_string. */
ATLAS_CLANG_API int atlas_clang_emit_active_ir(char **out_json, size_t *out_len,
                                               char **out_err);

/* Compiles a PCH in-process using the exact same Clang version and resource directory.
 * Returns 0 on success and populates *out_json with {"resource":"...","deps":[...]}.
 * Caller must release *out_json / *out_err via atlas_clang_free_string. */
ATLAS_CLANG_API int atlas_clang_build_pch(int argc, const char *const *argv,
                                          const char *cwd, int allow_project,
                                          const char *temp_dir,
                                          char **out_json, size_t *out_len,
                                          char **out_err);

/* Frees a string allocated by atlas_clang_emit_active_ir or atlas_clang_build_pch. */
ATLAS_CLANG_API void atlas_clang_free_string(char *ptr);

#ifdef __cplusplus
}
#endif

#endif /* ATLAS_CLANG_EXT_H */
