#pragma once

namespace split {

/* Stores a value. */
void put();
/* Drops a value. */
void drop();
/* Adds a remote. */
void remote_add();
/* Removes a remote. Returns 0. */
int remote_rm();
/* Never reached: its subcommand is defined in a function nothing calls. */
void ghost();

}  // namespace split
