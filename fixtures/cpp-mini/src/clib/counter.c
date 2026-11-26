#include <stdlib.h>
#include <string.h>

#include "mini/clib.h"

struct mini_counter {
  char name[16];
  int value;
};

/* Same name as the static check() in names.c. */
static int check(const struct mini_counter *c) { return c != NULL && c->value >= 0; }

struct mini_counter *counter_new(const char *name) {
  struct mini_counter *c = calloc(1, sizeof *c);
  if (c != NULL) {
    strncpy(c->name, name, sizeof c->name - 1);
    c->value = names_lookup(name) > 0 ? 1 : 0;
  }
  return c;
}

int counter_add(struct mini_counter *c, int n) {
  if (!check(c)) {
    return -1;
  }
  c->value += n;
  return c->value;
}

int counter_get(const struct mini_counter *c) { return check(c) ? c->value : -1; }

void counter_free(struct mini_counter *c) { free(c); }
