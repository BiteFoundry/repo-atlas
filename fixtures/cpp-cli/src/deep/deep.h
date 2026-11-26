#ifndef DEEP_H
#define DEEP_H

#define DEEP_NORETURN __attribute__((noreturn))

/* Prints the message and ends the program. */
DEEP_NORETURN void deep_die(const char *why);

int net_up(void);
int net_down(void);
int disk_mount(const char *dev);
int disk_eject(const char *dev);
/* Checks the store. */
void run_check(int argc, char **argv);
int run_default(const char *word);

#endif
