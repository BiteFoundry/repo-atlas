cmake_minimum_required(VERSION 3.16)
project(cpp_indirect LANGUAGES C CXX)

set(CMAKE_C_STANDARD 11)
set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_EXPORT_COMPILE_COMMANDS ON)
add_compile_options(-Wall -Wextra)

find_package(Threads REQUIRED)

# C: a pthread pool with a ring-buffer queue and a {name, fn} task table
add_library(ind_cpool STATIC src/cpool.c)
target_include_directories(ind_cpool PUBLIC include)
target_link_libraries(ind_cpool PUBLIC Threads::Threads)

# C++: function pointers, tables, callbacks, threads, queues, periodic threads
add_library(ind_core STATIC src/fnptr.cpp src/tables.cpp src/callbacks.cpp src/spawn.cpp src/chan.cpp
            src/timer.cpp)
target_include_directories(ind_core PUBLIC include)
target_link_libraries(ind_core PUBLIC ind_cpool Threads::Threads)

add_executable(indirect src/main.cpp)
target_link_libraries(indirect PRIVATE ind_core)
