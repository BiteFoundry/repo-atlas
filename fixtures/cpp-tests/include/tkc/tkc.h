/* A small C library (installed). Plain declarations, no export attribute. */
#ifndef TKC_TKC_H
#define TKC_TKC_H

#ifdef __cplusplus
extern "C" {
#endif

int tkc_sum(const int *values, int n);
int tkc_max(const int *values, int n);

#ifdef __cplusplus
}
#endif

#endif
