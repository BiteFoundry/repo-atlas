/* mbox: one binary with applets picked by the name it runs as (argv[0]) or by argv[1], like busybox. */
#include <stddef.h>
#include <stdio.h>
#include <string.h>

#include "cli/util.h"

static int hello_main(int argc, char **argv) {
  (void)argc;
  return cli_say(argv[0]);
}

static int count_main(int argc, char **argv) {
  (void)argv;
  printf("%d\n", argc - 1);
  return 0;
}

static int mver_main(void) { return cli_say("mbox 1.0"); }

/* The applet table: {"name", main function}. */
struct applet {
  const char *name;
  int (*main)(int argc, char **argv);
};

static const struct applet kApplets[] = {
    {"mhello", hello_main},
    {"mcount", count_main},
};

static const struct applet *find_applet(const char *name) {
  for (size_t i = 0; i < sizeof kApplets / sizeof kApplets[0]; i++) {
    if (strcmp(name, kApplets[i].name) == 0) {
      return &kApplets[i];
    }
  }
  return NULL;
}

static int log_ready;

static void init_log(void) { log_ready = 1; }

static void init_env(void) { log_ready = log_ready ? 2 : 0; }

/* Start-up hooks: {"name", function} too, but run in order and never looked up by a word. */
struct hook {
  const char *name;
  void (*init)(void);
};

static const struct hook kHooks[] = {
    {"log", init_log},
    {"env", init_env},
};

static int usage(void) { return cli_say("usage: mbox <applet> [args], or run as mhello, mcount, mver") + 2; }

int main(int argc, char **argv) {
  for (size_t i = 0; i < sizeof kHooks / sizeof kHooks[0]; i++) {
    kHooks[i].init();
  }
  const char *base = cli_base_name(argv[0]);
  if (strcmp(base, "mquiet") == 0) {
    cli_set_quiet();
  }
  if (strcmp(base, "mver") == 0) {
    return mver_main();
  }
  const struct applet *a = find_applet(base);
  if (a) {
    return a->main(argc, argv);
  }
  if (argc > 1 && (a = find_applet(argv[1])) != NULL) {
    return a->main(argc - 1, argv + 1);
  }
  return usage();
}
