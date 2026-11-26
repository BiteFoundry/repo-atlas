// Function pointer tables: a plain array, a {name, fn} table, member function pointers.
#include <cstring>

#include "ind/demos.hpp"

namespace ind::tab {

namespace {

int add(int a, int b) { return a + b; }

int sub(int a, int b) { return a - b; }

int mul(int a, int b) { return a * b; }

int op_help(int, int) { return 0; }

using BinOp = int (*)(int, int);

// A plain array of function pointers.
const BinOp kOps[] = {add, sub, mul};

struct NamedOp {
  const char *name;
  BinOp fn;
};

// A {name, fn} table.
const NamedOp kNamed[] = {
    {"add", add},
    {"mul", mul},
    {"help", op_help},
};

// Only the names are read here.
const char *const kNames[] = {"add", "sub", "mul"};

BinOp find_op(const char *name) {
  for (const NamedOp &op : kNamed) {
    if (std::strcmp(op.name, name) == 0) {
      return op.fn;
    }
  }
  return nullptr;
}

}  // namespace

int apply_index(int i, int a, int b) { return kOps[i](a, b); }

int apply_named(const char *name, int a, int b) {
  BinOp f = find_op(name);
  return f != nullptr ? f(a, b) : -1;
}

// Reads the table without calling it.
int count_named() {
  int n = 0;
  for (const NamedOp &op : kNamed) {
    n += op.fn != nullptr ? 1 : 0;
  }
  for (const char *name : kNames) {
    n += name[0] == 'm' ? 1 : 0;
  }
  return n;
}

// A table of member function pointers.
class Machine {
 public:
  int fire(const char *event);
  void reset();
  int state = 0;

 private:
  void on_start();
  void on_stop();
  void on_reset();

  using Handler = void (Machine::*)();
  struct Transition {
    const char *event;
    Handler handler;
  };
  static const Transition kTransitions[];
};

const Machine::Transition Machine::kTransitions[] = {
    {"start", &Machine::on_start},
    {"stop", &Machine::on_stop},
};

void Machine::on_start() { state = 1; }

void Machine::on_stop() { state = 2; }

void Machine::on_reset() { state = 0; }

int Machine::fire(const char *event) {
  for (const Transition &t : kTransitions) {
    if (std::strcmp(t.event, event) == 0) {
      (this->*t.handler)();
      return state;
    }
  }
  return -1;
}

void Machine::reset() {
  Handler h = &Machine::on_reset;
  (this->*h)();
  // A pointer to a data member, not a function.
  int Machine::*slot = &Machine::state;
  this->*slot += 10;
}

int run_tables() {
  Machine m;
  int s = m.fire("start") + m.fire("stop");
  m.reset();
  return apply_index(0, 2, 3) + apply_index(2, 2, 3) + apply_named("mul", 4, 5) + count_named() + s +
         m.state;
}

}  // namespace ind::tab
