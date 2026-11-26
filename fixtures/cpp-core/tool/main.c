#include <stdio.h>
#include <string.h>

static void usage(void) {
    puts("usage: tool [run]");
}

/* Runs the tool. */
int run(int argc, char** argv) {
    if (argc < 2 || strcmp(argv[1], "run") != 0) {
        usage();
        return 1;
    }
    return 0;
}

int main(int argc, char** argv) {
    return run(argc, argv);
}
