cmake_minimum_required(VERSION 3.16)
project(cpp_mini LANGUAGES C CXX)

set(CMAKE_C_STANDARD 11)
set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_EXPORT_COMPILE_COMMANDS ON)
add_compile_options(-Wall -Wextra)

find_package(Threads REQUIRED)

# C library with an extern "C" API (include/mini/clib.h)
add_library(mini_clib STATIC src/clib/counter.c src/clib/names.c)
target_include_directories(mini_clib PUBLIC include)

add_library(mini_core STATIC src/util.cpp src/shapes.cpp src/jobs.cpp src/commands.cpp)
target_include_directories(mini_core PUBLIC include)
target_link_libraries(mini_core PUBLIC mini_clib Threads::Threads)

add_executable(mini src/main.cpp)
target_link_libraries(mini PRIVATE mini_core)

add_executable(mini_tests tests/test_main.cpp)
target_link_libraries(mini_tests PRIVATE mini_core)
