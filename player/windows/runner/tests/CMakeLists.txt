# Unit tests for the runner's platform-independent code. Configured on its own
# (cmake -S player/windows/runner/tests) so it builds on any host, or from
# player/windows/CMakeLists.txt when MYDIA_RUNNER_TESTS=ON.
cmake_minimum_required(VERSION 3.14)
project(mydia_runner_tests LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

include(FetchContent)
FetchContent_Declare(
  googletest
  URL https://github.com/google/googletest/archive/refs/tags/v1.15.2.tar.gz
  DOWNLOAD_EXTRACT_TIMESTAMP TRUE
)
# Match the runner's dynamic CRT on MSVC.
set(gtest_force_shared_crt ON CACHE BOOL "" FORCE)
set(INSTALL_GTEST OFF CACHE BOOL "" FORCE)
FetchContent_MakeAvailable(googletest)

set(RUNNER_DIR "${CMAKE_CURRENT_SOURCE_DIR}/..")

add_executable(mydia_runner_tests
  "${RUNNER_DIR}/mpv_surface/attach_sequence.cpp"
  "${RUNNER_DIR}/mpv_surface/display_headroom.cpp"
  "${RUNNER_DIR}/mpv_surface/host_geometry.cpp"
  "${RUNNER_DIR}/mpv_surface/mpv_worker.cpp"
  "attach_order_test.cpp"
  "display_headroom_test.cpp"
  "host_geometry_test.cpp"
  "mpv_worker_test.cpp"
  "video_output_test.cpp"
)
target_include_directories(mydia_runner_tests PRIVATE "${RUNNER_DIR}")
find_package(Threads REQUIRED)
target_link_libraries(mydia_runner_tests PRIVATE GTest::gtest_main Threads::Threads)

enable_testing()
include(GoogleTest)
gtest_discover_tests(mydia_runner_tests)
