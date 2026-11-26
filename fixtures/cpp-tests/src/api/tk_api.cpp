// The C API over tk::Ring, built as the shared library tkapi with hidden default visibility.
#include <cstdio>
#include <new>

#include "bridge.h"
#include "tk/detail.h"
#include "tk/ring.hpp"
#include "tk/tk.h"

struct tk_ring {
  explicit tk_ring(int capacity) : impl(static_cast<std::size_t>(capacity)) {}
  tk::Ring impl;
};

extern "C" {

tk_ring *tk_ring_new(int capacity) { return capacity > 0 ? new (std::nothrow) tk_ring(capacity) : nullptr; }

int tk_ring_push(tk_ring *r, int value) { return r && r->impl.push(value) ? 1 : 0; }

int tk_ring_count(const tk_ring *r) { return r ? static_cast<int>(r->impl.size()) : 0; }

int tk_ring_sum(const tk_ring *r) { return tk_bridge_sum(r); }

void tk_ring_free(tk_ring *r) { delete r; }

int tk_version(void) { return tk::version(); }

int tk_debug_dump(const tk_ring *r) { return std::printf("ring of %d\n", tk_ring_count(r)); }

int tk_bridge_sum(const tk_ring *r) { return r ? tk::sum(r->impl) : 0; }

}  // extern "C"

int tk_build_number = 42;

namespace tk {

__attribute__((visibility("hidden"))) int hidden_offset() { return 1; }

__attribute__((visibility("default"))) int plugin_abi() { return tk_version() * 100 + hidden_offset(); }

}  // namespace tk

extern "C" TK_API int tk_plugin_entry(void) { return tk::plugin_abi(); }
