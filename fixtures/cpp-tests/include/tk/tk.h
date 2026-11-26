/* The toolkit's C API (installed). Every function here is exported from the tkapi shared library. */
#ifndef TK_TK_H
#define TK_TK_H

#if defined(_WIN32)
#define TK_API __declspec(dllexport)
#else
#define TK_API __attribute__((visibility("default")))
#endif

#ifdef __cplusplus
extern "C" {
#endif

typedef struct tk_ring tk_ring;
typedef void (*tk_visit_fn)(int value, void *ctx);

TK_API tk_ring *tk_ring_new(int capacity);
TK_API int tk_ring_push(tk_ring *r, int value);
TK_API int tk_ring_count(const tk_ring *r);
TK_API int tk_ring_sum(const tk_ring *r);
TK_API void tk_ring_free(tk_ring *r);
TK_API int tk_version(void);
TK_API int tk_reserved(int flags);

extern TK_API int tk_build_number;

static inline int tk_ring_empty(const tk_ring *r) { return tk_ring_count(r) == 0; }

#ifdef __cplusplus
}
#endif

#endif
