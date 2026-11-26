#include "cli/util.h"

#include <stdio.h>
#include <string.h>

static int quiet;

const char *cli_base_name(const char *path) {
  const char *slash = strrchr(path, '/');
  return slash ? slash + 1 : path;
}

int cli_say(const char *line) {
  if (!quiet) {
    puts(line);
  }
  return 0;
}

void cli_set_quiet(void) { quiet = 1; }
