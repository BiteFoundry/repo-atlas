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

#define ATLAS_CLANG_ABI_VERSION 3u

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

/* What the TU root visit does with the preprocessing record loaded from a PCH. */
typedef enum AtlasLoadedPpMode {
  /* Every loaded inclusion directive; macro definitions and macro expansions outside the
   * repository are left out. Right for any -include-pch. */
  ATLAS_LOADED_PP_FULL = 0,
  /* Loaded entries that begin in a system header outside the repository are not read. */
  ATLAS_LOADED_PP_SKIP_SYSTEM = 1,
  /* No loaded entry is read. */
  ATLAS_LOADED_PP_SKIP_ALL = 2,
} AtlasLoadedPpMode;

/* Asked once per SourceManager FileID the root visit meets.
 * 1: a repository file, 0: outside, <0: stop the visit. A decl filter also takes
 * 2: a repository file whose declarations read from a PCH are left out. */
typedef int (*AtlasClassifyFileFn)(const char *path, void *user_data);

typedef struct AtlasRootFilter {
  AtlasClassifyFileFn classify;
  void *user_data;
  int loaded_pp_mode; /* AtlasLoadedPpMode */
} AtlasRootFilter;

/* Replaces this thread's filter for clang_visitChildren on a translation unit cursor and
 * writes the one before it to *out_prev (if non-NULL). next == NULL or a NULL classify
 * clears it. */
ATLAS_CLANG_API void atlas_clang_set_root_filter(const AtlasRootFilter *next,
                                                 AtlasRootFilter *out_prev);

typedef struct AtlasParseOpts {
  int skip_file_decls; /* 1: omit ASTUnit::FileDecls sorted insert & MacroDefinitionTrackerPPCallbacks */
} AtlasParseOpts;

/* Replaces the process-wide options read once when a parse starts and writes the ones before
 * it to *out_prev (if non-NULL). next == NULL resets them to zero. */
ATLAS_CLANG_API void atlas_clang_set_parse_opts(const AtlasParseOpts *next,
                                                AtlasParseOpts *out_prev);

typedef enum AtlasDeclFilterFlags {
  ATLAS_DF_SKIP_NON_ANCESTOR_SYS_NS = 1 << 0, /* skip system NS/LinkageSpec outside pinned_namespaces & not a RepoFile ancestor */
  ATLAS_DF_PEEK_PP_DETAIL = 1 << 1,           /* PreprocessorDetailCursor saved-cursor pre-peek */
  ATLAS_DF_SKIP_PCH_FILES = 1 << 2,           /* skip PCH-loaded file decls where classify returns 2 (incl. VisitDeclContext) */
} AtlasDeclFilterFlags;

/* classify: 0 = Outside, 1 = Repo, 2 = SkipPchFile, <0 = Abort.
 * Stored in thread_local across collect_facts; cleared on re-walk.
 * pinned_namespaces: top-level namespace names never skipped; the strings must outlive
 * the filter. */
typedef struct AtlasDeclFilter {
  AtlasClassifyFileFn classify;
  void *user_data;
  int loaded_pp_mode; /* AtlasLoadedPpMode */
  uint32_t flags;     /* AtlasDeclFilterFlags */
  const char *const *pinned_namespaces;
  size_t pinned_namespace_count;
} AtlasDeclFilter;

/* Replaces this thread's decl filter and writes the one before it to *out_prev (if
 * non-NULL). next == NULL or a NULL classify clears it. While it is set it takes the place
 * of the root filter. */
ATLAS_CLANG_API void atlas_clang_set_decl_filter(const AtlasDeclFilter *next,
                                                 AtlasDeclFilter *out_prev);

typedef enum AtlasIrEngine {
  ATLAS_IR_ENGINE_CODEGEN = 0,
  ATLAS_IR_ENGINE_DIRECT_AST = 1,
} AtlasIrEngine;

typedef struct AtlasIrEmitOpts {
  int engine;      /* AtlasIrEngine */
  int keep_events; /* 1: keep g_unitEvents[Unit] for same-ASTUnit shadow diff */
} AtlasIrEmitOpts;

/* Receives the whole payload once; a non-zero return fails the call. */
typedef int (*AtlasBytesCallback)(const uint8_t *data, size_t len, void *user_data);

/* Emits the UnitIr of the currently live ASTUnit on this thread as one little-endian AIR1
 * payload passed to cb (0 on success). Caller must release *out_err via
 * atlas_clang_free_string. */
ATLAS_CLANG_API int atlas_clang_emit_active_ir_bin(const AtlasIrEmitOpts *opts,
                                                   AtlasBytesCallback cb, void *user_data,
                                                   char **out_err);

#ifdef __cplusplus
}
#endif

#endif /* ATLAS_CLANG_EXT_H */
