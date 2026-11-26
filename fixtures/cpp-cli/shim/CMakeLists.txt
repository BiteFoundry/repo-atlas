# The CLI11 and cxxopts stand-ins, built as their own CMake project by ../CMakeLists.txt
# (ExternalProject), so that their code is not in the fixture's compile_commands.json.
cmake_minimum_required(VERSION 3.16)
project(cli_shims LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
add_compile_options(-Wall -Wextra)

add_library(cli_shims STATIC src/cli11.cpp src/cxxopts.cpp)
target_include_directories(cli_shims PUBLIC include)
