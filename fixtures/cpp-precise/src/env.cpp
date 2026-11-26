#include "precise/env.h"

#include <cstring>

namespace precise {

Env::~Env() {}

int Env::Remove(const char* name) { return name ? 0 : 1; }

int Env::Delete(const char* name) { return Remove(name); }

int DiskEnv::Open(const char* name) { return static_cast<int>(std::strlen(name)); }

int DiskEnv::Remove(const char* name) { return Open(name) > 0 ? 0 : 1; }

int MemEnv::Open(const char* name) { return name[0] == 'm' ? 0 : 1; }

int use_envs(Env* env) {
  MemEnv mem;
  int n = mem.Remove("a");
  n += env->Open("b");
  return n + env->Delete("c");
}

}  // namespace precise
