// Function pointers: a local, a struct member, a global, a parameter.
#include <algorithm>
#include <cstdlib>
#include <vector>

#include "ind/demos.hpp"

namespace ind::fp {

int twice(int x) { return x * 2; }

int triple(int x) { return x * 3; }

int negate(int x) { return -x; }

namespace {

int g_events = 0;
int g_logged = 0;

struct Handler {
  const char *name;
  void (*on_event)(int);
};

// Same field name in another struct: its targets stay apart.
struct Alarm {
  void (*on_event)(int);
};

void count_event(int v) { g_events += v; }

void ignore_event(int) {}

void ring_alarm(int v) { g_events += 100 * v; }

void default_logger(const char *msg) { g_logged += msg[0] != '\0' ? 1 : 0; }

void quiet_logger(const char *) { g_logged += 10; }

// A global function pointer that set_logger assigns again.
void (*g_logger)(const char *) = default_logger;

// Only ever null: calls through it have no target.
void (*g_hook)(int) = nullptr;

bool less_abs(int a, int b) { return std::abs(a) < std::abs(b); }

}  // namespace

// Local function pointer with two candidates.
int pick_local(bool big, int x) {
  int (*fp)(int) = big ? triple : twice;
  return fp(x);
}

int fire_handler(int v) {
  Handler h{"count", count_event};
  h.on_event(v);
  Handler quiet{"ignore", ignore_event};
  quiet.on_event(v);
  if (g_hook != nullptr) {
    g_hook(v);
  }
  return g_events;
}

int ring(int v) {
  Alarm a{ring_alarm};
  a.on_event(v);
  return g_events;
}

void set_logger(void (*f)(const char *)) { g_logger = f; }

void log_msg(const char *msg) { g_logger(msg); }

// Called through its parameter.
int apply(int (*op)(int), int x) { return op(x); }

// Compares a pointer, never calls it.
bool is_negate(int (*f)(int)) { return f == negate; }

int run_fnptr() {
  int a = pick_local(true, 2) + pick_local(false, 2);
  int b = fire_handler(3) + ring(1);
  log_msg("x");
  set_logger(quiet_logger);
  log_msg("y");
  int c = apply(twice, 4) + apply(&triple, 5);
  std::vector<int> v{3, -1, 2};
  std::sort(v.begin(), v.end(), less_abs);
  int n = is_negate(negate) ? 1 : 0;
  return a + b + c + v[0] + n + g_logged;
}

}  // namespace ind::fp
