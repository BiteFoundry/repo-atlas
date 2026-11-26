cmake_minimum_required(VERSION 3.16)
project(cpp_precise LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
add_compile_options(-Wall -Wextra)

# C3-2: virtual calls through a member pointer, a friend operator, dependent calls in
# templates, calls in macro bodies and destructors (synthetic test code)
add_library(precise_core STATIC src/env.cpp src/text.cpp src/scope.cpp)
target_include_directories(precise_core PUBLIC include)

add_executable(precise src/precise.cpp)
target_link_libraries(precise PRIVATE precise_core)
