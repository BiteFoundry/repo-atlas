cmake_minimum_required(VERSION 3.16)
project(cpp_http LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_EXPORT_COMPILE_COMMANDS ON)
add_compile_options(-Wall -Wextra)

# The shop all fronts serve
add_library(shop_core STATIC src/store.cpp)
target_include_directories(shop_core PUBLIC src)

# shim/: stand-ins for cpp-httplib, Crow, Drogon, Boost.Beast, gRPC and the code protoc would
# generate, included as system headers the way an installed library is
add_library(shop_shims INTERFACE)
target_include_directories(shop_shims SYSTEM INTERFACE shim shim/gen)

add_executable(shop_httplib src/httplib_main.cpp)
target_link_libraries(shop_httplib PRIVATE shop_core shop_shims)

add_executable(shop_crow src/crow_main.cpp)
target_link_libraries(shop_crow PRIVATE shop_core shop_shims)

add_executable(shop_drogon src/drogon_main.cpp)
target_link_libraries(shop_drogon PRIVATE shop_core shop_shims)

add_executable(shop_beast src/beast_main.cpp)
target_link_libraries(shop_beast PRIVATE shop_core shop_shims)

add_executable(shop_grpc src/grpc_main.cpp)
target_link_libraries(shop_grpc PRIVATE shop_core shop_shims)

enable_testing()
add_executable(shop_route_test tests/route_test.cpp)
target_link_libraries(shop_route_test PRIVATE shop_core shop_shims)
add_test(NAME route_test COMMAND shop_route_test)

# C3-5: Beast || and early returns, route tables; fallbacks given functions; a gRPC async server;
# a Crow blueprint written as a class
add_executable(shop_beast2 src/beast2_main.cpp)
target_link_libraries(shop_beast2 PRIVATE shop_core shop_shims)

add_executable(shop_fallback src/fallback_main.cpp)
target_link_libraries(shop_fallback PRIVATE shop_core shop_shims)

add_executable(shop_grpc_async src/grpc_async_main.cpp)
target_link_libraries(shop_grpc_async PRIVATE shop_core shop_shims)

add_executable(shop_crowbp src/crow_bp_main.cpp)
target_link_libraries(shop_crowbp PRIVATE shop_core shop_shims)
