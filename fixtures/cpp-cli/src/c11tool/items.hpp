#pragma once

#include <string>

namespace c11 {

void add_item(const std::string &name, int count);
int list_items(bool all);
void remote_add();
int remote_rm(const std::string &name);
int gc();

}  // namespace c11
