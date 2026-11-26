cmake_minimum_required(VERSION 3.16)
project(cpp_core C CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

add_library(shapes STATIC shapes/shape.cpp shapes/util.cpp)
target_include_directories(shapes PUBLIC shapes)

add_executable(app app/main.cpp)
target_link_libraries(app PRIVATE shapes)

add_executable(tool tool/main.c)
