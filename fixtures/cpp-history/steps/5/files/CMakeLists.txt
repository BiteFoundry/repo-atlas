cmake_minimum_required(VERSION 3.16)
project(cpp_history LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
add_compile_options(-Wall -Wextra)

add_library(calc_core STATIC src/calc.cpp src/parse.cpp src/stats.cpp)
target_include_directories(calc_core PUBLIC include)

add_executable(calc src/main.cpp)
target_link_libraries(calc PRIVATE calc_core)

add_executable(calc_tests tests/test_main.cpp)
target_link_libraries(calc_tests PRIVATE calc_core)

enable_testing()
add_test(NAME calc_tests COMMAND calc_tests)
