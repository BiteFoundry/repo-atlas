/* The C library's self-check: a plain program that ctest runs. TEST_CASE here is its own macro,
   not Catch2 or doctest. */
#include <stdio.h>

#include "tkc/tkc.h"

static int failures = 0;

#define TEST_CASE(name) static void name(void)
#define EXPECT(cond)                                           \
  do {                                                         \
    if (!(cond)) {                                             \
      printf("%s:%d: %s\n", __FILE__, __LINE__, #cond);        \
      failures++;                                              \
    }                                                          \
  } while (0)

TEST_CASE(sum_of_three) {
  int v[3] = {1, 2, 3};
  EXPECT(tkc_sum(v, 3) == 6);
}

TEST_CASE(max_of_two) {
  int v[2] = {4, -1};
  EXPECT(tkc_max(v, 2) == 4);
}

int main(void) {
  sum_of_three();
  max_of_two();
  printf("selfcheck: %d failures\n", failures);
  return failures == 0 ? 0 : 1;
}
