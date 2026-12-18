/* PGO training corpus, C11: train.py parses it as repo-atlas parses a C unit. */
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#define COUNT_OF(a) (sizeof(a) / sizeof((a)[0]))
#define KIND_NAME(x) _Generic((x), int: "int", double: "double", default: "other")

/** A tagged value. */
struct value {
  enum { V_INT, V_REAL, V_TEXT } tag;
  union {
    int64_t i;
    double d;
    const char *s;
  } as;
};

typedef int (*visit_fn)(const struct value *v, void *ctx);

static inline int is_number(const struct value *v) { return v->tag != V_TEXT; }

/* Counts the numbers; ctx is a size_t. */
static int count_numbers(const struct value *v, void *ctx) {
  if (is_number(v))
    ++*(size_t *)ctx;
  return 0;
}

int each_value(const struct value *vs, size_t n, visit_fn fn, void *ctx) {
  for (size_t i = 0; i < n; ++i)
    if (fn(&vs[i], ctx))
      return 1;
  return 0;
}

int main(void) {
  struct value vs[] = {{.tag = V_INT, .as.i = 4}, {.tag = V_REAL, .as.d = 2.5}, {.tag = V_TEXT, .as.s = "pgo"}};
  size_t numbers = 0;
  char *copy = malloc(strlen(vs[2].as.s) + 1);
  each_value(vs, COUNT_OF(vs), count_numbers, &numbers);
  strcpy(copy, vs[2].as.s);
  free(copy);
  return numbers == 2 && strcmp(KIND_NAME(numbers), "other") == 0 ? 0 : 1;
}
