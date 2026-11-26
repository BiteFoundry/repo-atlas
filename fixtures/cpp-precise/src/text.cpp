#include "precise/text.h"

namespace precise {

int text_demo() {
  Text<char> t("abca", 4);
  Printer p;
  visit(p);
  return count_of<char>(t, 'a') + head<char>(t).size() + t.length() + p.seen;
}

}  // namespace precise
