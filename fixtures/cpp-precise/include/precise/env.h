// An environment interface, a wrapper that forwards through a member pointer and two
// implementations (synthetic test code).
#pragma once

namespace precise {

class Env {
 public:
  virtual ~Env();
  virtual int Open(const char* name) = 0;
  // Removes a file; the base does nothing.
  virtual int Remove(const char* name);
  // The old name of Remove.
  int Delete(const char* name);
};

// Forwards every call to another Env.
class Wrapper : public Env {
 public:
  explicit Wrapper(Env* target) : target_(target) {}
  int Open(const char* name) override { return target_->Open(name); }
  int Remove(const char* name) override { return target_->Remove(name); }

 private:
  Env* target_;
};

class DiskEnv : public Env {
 public:
  int Open(const char* name) override;
  int Remove(const char* name) override;
};

// Keeps files in memory; removing uses the base's.
class MemEnv : public Env {
 public:
  int Open(const char* name) override;
};

// Uses an Env through a pointer and a value.
int use_envs(Env* env);

}  // namespace precise
