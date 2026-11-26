#include "fill_cases.hpp"

#include "tk/ring.hpp"

TEST_P(FillTest, MeanOfSame) {
  tk::Ring r(4);
  r.push(GetParam());
  r.push(GetParam());
  EXPECT_EQ(tk::mean(r), GetParam());
}
