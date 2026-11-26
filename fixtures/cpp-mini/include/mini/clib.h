#ifndef MINI_CLIB_H
#define MINI_CLIB_H

#ifdef __cplusplus
extern "C" {
#endif

struct mini_counter;

struct mini_counter *counter_new(const char *name);
int counter_add(struct mini_counter *c, int n);
int counter_get(const struct mini_counter *c);
void counter_free(struct mini_counter *c);
int names_lookup(const char *name);

#ifdef __cplusplus
}
#endif

#endif
