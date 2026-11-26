/* xtool: command tables built by macros (an X-macro list and a .def file). */
#include <stddef.h>
#include <string.h>

#include "cli/util.h"

struct command {
  const char *name;
  const char *desc;
  int (*run)(int argc, char **argv);
};

#define XTOOL_COMMANDS(X)          \
  X(init, "create an empty store") \
  X(stat, "print the store size")  \
  X(admin, "administer the store")

#define XTOOL_DECLARE(name, desc) static int cmd_##name(int argc, char **argv);
XTOOL_COMMANDS(XTOOL_DECLARE)

#define XTOOL_ENTRY(name, desc) {#name, desc, cmd_##name},
static const struct command kCommands[] = {XTOOL_COMMANDS(XTOOL_ENTRY){NULL, NULL, NULL}};

struct admin_command {
  const char *name;
  const char *desc;
  int (*run)(int argc, char **argv);
};

static int admin_gc(int argc, char **argv);
static int admin_check(int argc, char **argv);

static const struct admin_command kAdmin[] = {
#define ADMIN(name, desc) {#name, desc, admin_##name},
#include "admin.def"
#undef ADMIN
    {NULL, NULL, NULL}};

static int usage(void) { return cli_say("usage: xtool init|stat|admin gc|admin check") + 2; }

static int cmd_init(int argc, char **argv) {
  (void)argv;
  return argc > 1 ? usage() : cli_say("initialized");
}

static int cmd_stat(int argc, char **argv) {
  (void)argc;
  (void)argv;
  return cli_say("0 items");
}

/* the second word is looked up in the table admin.def builds */
static int cmd_admin(int argc, char **argv) {
  if (argc < 2) {
    return usage();
  }
  for (const struct admin_command *c = kAdmin; c->name != NULL; c++) {
    if (strcmp(c->name, argv[1]) == 0) {
      return c->run(argc - 1, argv + 1);
    }
  }
  return usage();
}

static int admin_gc(int argc, char **argv) {
  (void)argc;
  (void)argv;
  return cli_say("collected");
}

static int admin_check(int argc, char **argv) {
  (void)argv;
  return argc > 1 ? usage() : cli_say("ok");
}

int main(int argc, char **argv) {
  if (argc < 2) {
    return usage();
  }
  for (const struct command *c = kCommands; c->name != NULL; c++) {
    if (strcmp(argv[1], c->name) == 0) {
      return c->run(argc - 1, argv + 1);
    }
  }
  return usage();
}
