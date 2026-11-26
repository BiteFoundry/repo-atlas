#include "jobs.hpp"

#include "cli/util.h"

namespace split {

void put() { cli_say("put"); }

void drop() { cli_say("drop"); }

void remote_add() { cli_say("remote added"); }

int remote_rm() { return cli_say("remote removed"); }

void ghost() { cli_say("ghost"); }

}  // namespace split
