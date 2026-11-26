// Self-written stand-in for Catch2WithMain (shim/README.md).
#include <catch2/catch_test_macros.hpp>

int main(int argc, char **argv) { return Catch::Session().run(argc, argv); }
