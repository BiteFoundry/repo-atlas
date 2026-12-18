// PGO training corpus header: train.py precompiles it on train_hdr.h's PCH, a chained PCH.
#pragma once

#include "train_hdr.h"

#include <array>
#include <deque>
#include <set>
#include <tuple>

namespace train {

/// The distinct values of v, in order.
template <typename T> std::set<T> unique_of(const std::vector<T> &v) { return {v.begin(), v.end()}; }

template <typename T, std::size_t N> struct Ring {
  std::array<T, N> slots{};
  std::size_t head = 0;
  void push(T v) { slots[head++ % N] = std::move(v); }
};

using Window = std::deque<std::tuple<int, double, std::string>>;

inline std::size_t distinct_count(const std::vector<int> &v) { return unique_of(v).size(); }
inline Ring<Window, 4> make_ring() { return {}; }

} // namespace train
