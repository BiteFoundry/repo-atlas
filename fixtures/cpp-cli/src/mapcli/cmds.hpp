#pragma once

#include <string>
#include <vector>

namespace mapcli {

using Args = std::vector<std::string>;

/* Prints the usage. Returns 2. */
int usage();
/* Pushes the words. */
int push(const Args &args);
/* Pops one word. */
int pop(const Args &args);
/* mapcli config get|set: a second table looked up with the next word. */
int config(const Args &args);
int config_get(const Args &args);
int config_set(const Args &args);
/* Sets the log level by name. */
int set_level(const Args &args);
/* Ends the program with a message. */
[[noreturn]] void fail(const std::string &why);

}  // namespace mapcli
