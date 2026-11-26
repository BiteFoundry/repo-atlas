#include <stdio.h>
#include <stdlib.h>

#include "cli/util.h"
#include "deep.h"

void deep_die(const char *why) {
  cli_say(why);
  exit(1);
}

int net_up(void) { return cli_say("up"); }

int net_down(void) { return cli_say("down"); }

int disk_mount(const char *dev) { return cli_say(dev); }

int disk_eject(const char *dev) { return cli_say(dev); }

void run_check(int argc, char **argv) {
  for (int i = 0; i < argc; i++) {
    cli_say(argv[i]);
  }
}

int run_default(const char *word) {
  printf("no command %s\n", word);
  return 2;
}
