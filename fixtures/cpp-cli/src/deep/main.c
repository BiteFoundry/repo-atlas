/* deep: words after argv[1] (argv[2] in && chains and in nested chains), a word variable
   assigned after its declaration, branches that end in a noreturn function of the repository. */
#include <string.h>

#include "cli/util.h"
#include "deep.h"

static int usage(void) { return cli_say("usage: deep net up|down, disk mount|eject DEV, check, help") + 2; }

int main(int argc, char **argv) {
  const char *cmd;
  if (argc < 2) {
    return usage();
  }
  cmd = argv[1];
  if (strcmp(cmd, "net") == 0 && argc > 2 && strcmp(argv[2], "up") == 0) {
    return net_up();
  }
  if (strcmp(cmd, "net") == 0 && argc > 2 && strcmp(argv[2], "down") == 0) {
    return net_down();
  }
  if (strcmp(cmd, "disk") == 0) {
    if (argc < 4) {
      deep_die("disk needs a command and a device");
    }
    const char *sub = argv[2];
    if (strcmp(sub, "mount") == 0) {
      return disk_mount(argv[3]);
    }
    if (strcmp(sub, "eject") == 0) {
      return disk_eject(argv[3]);
    }
    deep_die("unknown disk command");
  }
  if (strcmp(cmd, "check") == 0) {
    run_check(argc - 2, argv + 2);
    deep_die("check finished");
  }
  if (strcmp(cmd, "help") == 0) {
    deep_die("usage: deep net|disk|check|help");
  }
  /* argv[3] with nothing compared at argv[2]: no path to name it by */
  if (argc > 3 && strcmp(argv[3], "force") == 0) {
    return run_default(argv[3]);
  }
  return run_default(cmd);
}
