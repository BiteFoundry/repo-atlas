#include "show.hpp"

#include "cli/util.h"

namespace vend {

int show(const std::string &program) { return cli_say(program.c_str()); }

void clear() { cli_say("cleared"); }

}  // namespace vend
