// A string view template, a derived text template and code that uses them only through
// template parameters (synthetic test code).
#pragma once

namespace precise {

template <typename Char>
class View {
 public:
  View(const Char* p, int n) : p_(p), n_(n) {}
  int size() const { return n_; }
  const Char* data() const { return p_; }
  Char at(int i) const { return p_[i]; }
  Char at(int i, Char fallback) const { return i < n_ ? p_[i] : fallback; }
  Char& front() { return const_cast<Char&>(p_[0]); }
  const Char& front() const { return p_[0]; }

 private:
  const Char* p_;
  int n_;
};

template <typename Char>
class Text : public View<Char> {
 public:
  Text(const Char* p, int n) : View<Char>(p, n) {}
  int length() const { return this->size(); }
};

// Counts the characters equal to c.
template <typename Char>
int count_of(const View<Char>& v, Char c) {
  int n = 0;
  for (int i = 0; i < v.size(); ++i) {
    if (v.at(i) == c) ++n;
  }
  return n + int(v.front()) * 0;
}

// The first character as a view.
template <typename Char>
View<Char> head(View<Char> v) {
  return View<Char>(v.data(), 1);
}

// Calls the handler's on_item: which one depends on the instantiation.
template <typename H>
void visit(H& h) {
  h.on_item(1);
}

struct Printer {
  int seen = 0;
  void on_item(int n) { seen += n; }
};

int text_demo();

}  // namespace precise
