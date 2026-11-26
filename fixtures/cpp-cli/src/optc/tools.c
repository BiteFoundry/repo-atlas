#include <stdio.h>
#include <string.h>

#include "cli/util.h"
#include "optc.h"

static int tool_stats(int argc, char **argv) {
  (void)argv;
  printf("%d items\n", argc);
  return 0;
}

static int tool_dump(int argc, char **argv) {
  for (int i = 0; i < argc; i++) {
    cli_say(argv[i]);
  }
  return 0;
}

/* The -t table: looked up by the option's value. */
static const struct optc_tool kTools[] = {
    {"stats", "count the items", tool_stats},
    {"dump", "print the items", tool_dump},
    {NULL, NULL, NULL},
};

const struct optc_tool *optc_find_tool(const char *name) {
  for (const struct optc_tool *t = kTools; t->name; ++t) {
    if (strcmp(t->name, name) == 0) {
      return t;
    }
  }
  return NULL;
}
