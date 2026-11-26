/* optc: a getopt_long option loop, a -t tool table and a strcmp chain on the word after the options. */
#include <getopt.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#include "cli/util.h"
#include "optc.h"

enum { OPT_COLOR = 256 };

static int verbose;
static int color = -1;
static const char *output = "-";

static int usage(void) {
  return cli_say("usage: optc [-hvV] [-o file] [-t tool] [--color when] add|rm|remote|version") + 2;
}

static int print_version(void) { return cli_say("optc 1.0"); }

/* --color takes a value compared with strcmp; it only sets a number. */
static int parse_color(const char *when) {
  if (strcmp(when, "always") == 0) {
    return 1;
  }
  if (strcmp(when, "never") == 0) {
    return 0;
  }
  return -1;
}

static void enable_debug(void) { verbose = 2; }

static int cmd_add(int argc, char **argv) {
  for (int i = 1; i < argc; i++) {
    cli_say(argv[i]);
  }
  return verbose > 1;
}

/* rm has a getopt loop of its own: -f is an option of rm, not a command. */
static int cmd_rm(int argc, char **argv) {
  int force = 0;
  int c;
  optind = 1;
  while ((c = getopt(argc, argv, "f")) != -1) {
    switch (c) {
      case 'f':
        force = 1;
        break;
      default:
        return usage();
    }
  }
  return force ? 0 : cli_say(output);
}

static int remote_add(int argc, char **argv) { return argc > 1 ? cli_say(argv[1]) : usage(); }

static int remote_show(int argc, char **argv) {
  (void)argv;
  printf("%d remotes\n", argc - 1);
  return 0;
}

/* optc remote add|show: a second word compared in the function the first word picked. */
static int cmd_remote(int argc, char **argv) {
  if (argc < 2) {
    return usage();
  }
  if (strcmp(argv[1], "add") == 0) {
    return remote_add(argc - 1, argv + 1);
  }
  if (strcmp(argv[1], "show") == 0) {
    return remote_show(argc - 1, argv + 1);
  }
  return usage();
}

int main(int argc, char **argv) {
  static const struct option kLong[] = {
      {"help", no_argument, NULL, 'h'},
      {"version", no_argument, NULL, 'V'},
      {"verbose", no_argument, &verbose, 1},
      {"output", required_argument, NULL, 'o'},
      {"tool", required_argument, NULL, 't'},
      {"color", required_argument, NULL, OPT_COLOR},
      {NULL, 0, NULL, 0},
  };
  const struct optc_tool *tool = NULL;
  const char *env = getenv("OPTC_LOG");
  if (env && strcmp(env, "debug") == 0) {
    enable_debug();
  }
  int c;
  while ((c = getopt_long(argc, argv, "+hvVo:t:", kLong, NULL)) != -1) {
    switch (c) {
      case 'h':
        return usage();
      case 'V':
        return print_version();
      case 'v':
        verbose = 1;
        break;
      case 'o':
        output = optarg;
        break;
      case 't':
        tool = optc_find_tool(optarg);
        if (!tool) {
          return usage();
        }
        break;
      case OPT_COLOR:
        color = parse_color(optarg);
        break;
      case 0:
        break;
      default:
        return usage();
    }
  }
  if (tool) {
    return tool->run(argc - optind, argv + optind);
  }
  if (optind >= argc) {
    return usage();
  }
  const char *word = argv[optind];
  if (strcmp(word, "add") == 0) {
    return cmd_add(argc - optind, argv + optind);
  }
  if (strcmp(word, "rm") == 0) {
    return cmd_rm(argc - optind, argv + optind);
  }
  if (strcmp(word, "remote") == 0) {
    return cmd_remote(argc - optind, argv + optind);
  }
  if (strcmp(word, "version") == 0) {
    printf("optc 1.0 color %d\n", color);
    return 0;
  }
  if (strncmp(word, "x-", 2) == 0) {
    return cmd_add(argc - optind, argv + optind);
  }
  return usage();
}
