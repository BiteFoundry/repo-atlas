cmake_minimum_required(VERSION 3.16)
project(cpp_tests LANGUAGES C CXX)

set(CMAKE_C_STANDARD 11)
set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_EXPORT_COMPILE_COMMANDS ON)
add_compile_options(-Wall -Wextra)

option(TK_EXTRA_TESTS "Register the slow self-check" OFF)

# Self-written stand-ins for the test frameworks (shim/README.md). Not library code.
add_library(gtest_shim INTERFACE)
target_include_directories(gtest_shim INTERFACE shim/gtest/include)
add_library(gtest_main_shim STATIC shim/gtest/src/gtest_main.cc)
target_link_libraries(gtest_main_shim PUBLIC gtest_shim)
add_library(catch2_main_shim STATIC shim/catch2/src/catch_main.cpp)
target_include_directories(catch2_main_shim PUBLIC shim/catch2/include)
add_library(doctest_shim INTERFACE)
target_include_directories(doctest_shim INTERFACE shim/doctest/include)

# C++ core, linked into the shared C API and the programs
add_library(tkcore STATIC src/core/ring.cpp src/core/stats.cpp src/core/signals.cpp)
target_include_directories(tkcore PUBLIC include)
target_link_libraries(tkcore PRIVATE doctest_shim)
set_target_properties(tkcore PROPERTIES POSITION_INDEPENDENT_CODE ON
                                        CXX_VISIBILITY_PRESET hidden VISIBILITY_INLINES_HIDDEN ON)

# The C API (include/tk/tk.h) as a shared library: only what is marked TK_API is exported
add_library(tkapi SHARED src/api/tk_api.cpp src/api/counter.cpp)
target_include_directories(tkapi PUBLIC include)
target_link_libraries(tkapi PRIVATE tkcore)
set_target_properties(tkapi PROPERTIES CXX_VISIBILITY_PRESET hidden VISIBILITY_INLINES_HIDDEN ON)

# A C library with a plain public header (include/tkc/tkc.h)
add_library(tkc STATIC src/c/tkc.c)
target_include_directories(tkc PUBLIC include)

add_executable(tkcli src/cli/main.cpp)
target_link_libraries(tkcli PRIVATE tkcore tkapi tkc)

add_executable(tk_selfcheck tools/selfcheck.c)
target_link_libraries(tk_selfcheck PRIVATE tkc)

add_executable(tests_gtest tests/gtest/ring_test.cpp tests/gtest/param_test.cpp tests/gtest/helpers.cpp)
target_link_libraries(tests_gtest PRIVATE tkcore tkapi tkc gtest_main_shim)

add_executable(tests_catch tests/catch/catch_test.cpp)
target_link_libraries(tests_catch PRIVATE tkcore catch2_main_shim)

add_executable(tests_doctest tests/doctest/main.cpp tests/doctest/api_test.cpp tests/doctest/suite_test.cpp)
target_link_libraries(tests_doctest PRIVATE tkcore tkapi doctest_shim)

install(TARGETS tkapi tkc tkcli)
install(FILES include/tk/tk.h include/tk/ring.hpp include/tk/signals.hpp include/tk/counter.hpp
        DESTINATION include/tk)
install(DIRECTORY include/tkc DESTINATION include)

enable_testing()
add_test(NAME gtest_all COMMAND tests_gtest)
add_test(NAME catch_all COMMAND tests_catch)
add_test(NAME doctest_all COMMAND tests_doctest)
add_test(NAME selfcheck COMMAND tk_selfcheck)
add_test(NAME cli_sum COMMAND tkcli 1 2 3)
add_test(NAME cli_empty COMMAND $<TARGET_FILE:tkcli>)
add_test(NAME cmake_echo COMMAND ${CMAKE_COMMAND} -E echo ok)
if(TK_EXTRA_TESTS)
  add_test(NAME selfcheck_slow COMMAND tk_selfcheck --slow)
endif()

# C3-5: typed and value-parameterized tests split over files, run through gtest_discover_tests
# (CMake's GoogleTest module asks the program for its tests with --gtest_list_tests after the build)
add_executable(tests_gtest2 tests/gtest2/stack_narrow.cpp tests/gtest2/stack_wide.cpp
                            tests/gtest2/fill_test.cpp tests/gtest2/fill_values.cpp)
target_link_libraries(tests_gtest2 PRIVATE tkcore gtest_main_shim)
include(GoogleTest)
gtest_discover_tests(tests_gtest2)
