cmake_minimum_required(VERSION 3.16)
project(cpp_cli LANGUAGES C CXX)

set(CMAKE_C_STANDARD 11)
set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_EXPORT_COMPILE_COMMANDS ON)
add_compile_options(-Wall -Wextra)

# The CLI11 and cxxopts stand-ins (shim/) are their own CMake project, built here with
# ExternalProject. Their sources are not in this project's compile_commands.json, the way an
# installed library's code is not. Only their headers are read.
include(ExternalProject)
set(SHIM_BUILD ${CMAKE_BINARY_DIR}/shim-build)
ExternalProject_Add(cli_shims_build
  SOURCE_DIR ${CMAKE_CURRENT_SOURCE_DIR}/shim
  BINARY_DIR ${SHIM_BUILD}
  CMAKE_ARGS -DCMAKE_CXX_COMPILER=${CMAKE_CXX_COMPILER} -DCMAKE_BUILD_TYPE=${CMAKE_BUILD_TYPE}
  BUILD_BYPRODUCTS ${SHIM_BUILD}/libcli_shims.a
  INSTALL_COMMAND "")
add_library(cli_shims STATIC IMPORTED)
set_target_properties(cli_shims PROPERTIES IMPORTED_LOCATION ${SHIM_BUILD}/libcli_shims.a)
target_include_directories(cli_shims INTERFACE ${CMAKE_CURRENT_SOURCE_DIR}/shim/include)
add_dependencies(cli_shims cli_shims_build)

add_library(cli_util STATIC src/util.c)
target_include_directories(cli_util PUBLIC include)

# getopt_long, a -t tool table, strcmp chains (C)
add_executable(optc src/optc/main.c src/optc/tools.c)
target_link_libraries(optc PRIVATE cli_util)

# applets picked by argv[0] or argv[1] from a table (C)
add_executable(mbox src/mbox/main.c)
target_link_libraries(mbox PRIVATE cli_util)

# std::string and std::string_view comparisons, a member function pointer table
add_executable(cpptool src/cpptool/main.cpp src/cpptool/ops.cpp src/cpptool/remote.cpp)
target_link_libraries(cpptool PRIVATE cli_util)

# CLI11 (stand-in)
add_executable(c11tool src/c11tool/main.cpp src/c11tool/items.cpp)
target_link_libraries(c11tool PRIVATE cli_util cli_shims)

# cxxopts (stand-in)
add_executable(cxtool src/cxtool/main.cpp)
target_link_libraries(cxtool PRIVATE cli_util cli_shims)

# C3-5: commands in std::map and std::unordered_map tables, a word assigned after its declaration,
# a branch that ends in a [[noreturn]] function
add_executable(mapcli src/mapcli/main.cpp src/mapcli/cmds.cpp)
target_link_libraries(mapcli PRIVATE cli_util)

# C3-5: command tables built by macros (X-macro list, .def file) (C)
add_executable(xtool src/xtool/main.c)
target_link_libraries(xtool PRIVATE cli_util)

# C3-5: CLI11 (stand-in) subcommands defined in several functions
add_executable(c11split src/c11split/main.cpp src/c11split/jobs.cpp)
target_link_libraries(c11split PRIVATE cli_util cli_shims)

# C3-5: a header-only CLI11 stand-in kept inside the repository
add_executable(c11v src/c11v/main.cpp src/c11v/show.cpp)
target_link_libraries(c11v PRIVATE cli_util)

# C3-5: argv[2] and later, a word assigned after its declaration, noreturn branch ends (C)
add_executable(deep src/deep/main.c src/deep/ops.c)
target_link_libraries(deep PRIVATE cli_util)
