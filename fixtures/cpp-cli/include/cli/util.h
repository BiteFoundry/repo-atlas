#pragma once

#ifdef __cplusplus
extern "C" {
#endif

/* The last part of a path ("/usr/bin/mhello" -> "mhello"). */
const char *cli_base_name(const char *path);

/* Prints one line unless quiet mode is on. Returns 0. */
int cli_say(const char *line);

/* Turns quiet mode on. */
void cli_set_quiet(void);

#ifdef __cplusplus
}
#endif
