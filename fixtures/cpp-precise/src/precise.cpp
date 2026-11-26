#include <cstring>

#include "precise/env.h"
#include "precise/scope.h"
#include "precise/text.h"

namespace {

int run_envs() {
  precise::DiskEnv disk;
  precise::Wrapper wrap(&disk);
  return precise::use_envs(&wrap);
}

int run_scope() {
  int slot = 3;
  precise::drop(new precise::Guard{&slot});
  return precise::scoped(&slot) + precise::named("a", "b");
}

}  // namespace

int main(int argc, char** argv) {
  if (argc < 2) return 2;
  if (std::strcmp(argv[1], "envs") == 0) return run_envs();
  if (std::strcmp(argv[1], "scope") == 0) return run_scope();
  if (std::strcmp(argv[1], "text") == 0) return precise::text_demo();
  return 2;
}
