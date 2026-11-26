#include <string.h>

#include "mini/clib.h"

static const char *const known[] = {"alpha", "beta", "gamma"};

/* Same name as the static check() in counter.c. */
static int check(const char *name) { return name != NULL && name[0] != '\0'; }

int names_lookup(const char *name) {
  if (!check(name)) {
    return -1;
  }
  for (int i = 0; i < 3; i++) {
    if (strcmp(known[i], name) == 0) {
      return i;
    }
  }
  return -1;
}
