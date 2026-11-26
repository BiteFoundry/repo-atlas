#include "tkc/tkc.h"

static int clampi(int v, int lo, int hi) { return v < lo ? lo : v > hi ? hi : v; }

int tkc_unlisted(int v);

int tkc_unlisted(int v) { return clampi(v, -1000, 1000); }

int tkc_sum(const int *values, int n) {
  int s = 0;
  for (int i = 0; i < n; i++) s += tkc_unlisted(values[i]);
  return s;
}

int tkc_max(const int *values, int n) {
  int m = n > 0 ? tkc_unlisted(values[0]) : 0;
  for (int i = 1; i < n; i++) {
    int v = tkc_unlisted(values[i]);
    if (v > m) m = v;
  }
  return m;
}
