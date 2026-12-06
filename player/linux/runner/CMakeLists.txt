cmake_minimum_required(VERSION 3.13)
# C for the wayland-scanner generated protocol code.
project(runner LANGUAGES C CXX)

# Wayland, EGL and libmpv's render API for the mpv video surface
# (mpv_surface/). No GL library: mpv resolves GL through eglGetProcAddress.
# libmpv is the one media_kit_video already links (pkg-config `mpv`).
# color-management-v1 is in wayland-protocols' staging tree from 1.41.
pkg_check_modules(MPV_SURFACE_DEPS REQUIRED IMPORTED_TARGET
  wayland-client wayland-egl egl mpv)
pkg_check_modules(WAYLAND_PROTOCOLS REQUIRED wayland-protocols>=1.41)
pkg_get_variable(WAYLAND_PROTOCOLS_DIR wayland-protocols pkgdatadir)

pkg_get_variable(WAYLAND_SCANNER_FROM_PKGCONFIG wayland-scanner wayland_scanner)
if(WAYLAND_SCANNER_FROM_PKGCONFIG AND EXISTS "${WAYLAND_SCANNER_FROM_PKGCONFIG}")
  set(WAYLAND_SCANNER "${WAYLAND_SCANNER_FROM_PKGCONFIG}")
else()
  find_program(WAYLAND_SCANNER NAMES wayland-scanner)
  if(NOT WAYLAND_SCANNER)
    message(FATAL_ERROR "wayland-scanner not found")
  endif()
endif()

# Generated into the build tree, and regenerated only when the XML changes;
# never committed.
set(COLOR_MANAGEMENT_XML
  "${WAYLAND_PROTOCOLS_DIR}/staging/color-management/color-management-v1.xml")
set(PROTOCOL_GEN_DIR "${CMAKE_CURRENT_BINARY_DIR}/protocols")
set(COLOR_MANAGEMENT_HEADER "${PROTOCOL_GEN_DIR}/color-management-v1-client.h")
set(COLOR_MANAGEMENT_CODE "${PROTOCOL_GEN_DIR}/color-management-v1-protocol.c")
add_custom_command(
  OUTPUT "${COLOR_MANAGEMENT_HEADER}" "${COLOR_MANAGEMENT_CODE}"
  COMMAND ${CMAKE_COMMAND} -E make_directory "${PROTOCOL_GEN_DIR}"
  COMMAND "${WAYLAND_SCANNER}" client-header
    "${COLOR_MANAGEMENT_XML}" "${COLOR_MANAGEMENT_HEADER}"
  COMMAND "${WAYLAND_SCANNER}" private-code
    "${COLOR_MANAGEMENT_XML}" "${COLOR_MANAGEMENT_CODE}"
  DEPENDS "${COLOR_MANAGEMENT_XML}"
  COMMENT "Generating color-management-v1 protocol code"
  VERBATIM
)
# Every target that compiles against the generated header depends on this, so
# the generation runs once, before any of them, even in parallel builds.
add_custom_target(color_management_protocol
  DEPENDS "${COLOR_MANAGEMENT_HEADER}" "${COLOR_MANAGEMENT_CODE}")

# Define the application target. To change its name, change BINARY_NAME in the
# top-level CMakeLists.txt, not the value here, or `flutter run` will no longer
# work.
#
# Any new source files that you add to the application should be added here.
add_executable(${BINARY_NAME}
  "main.cc"
  "my_application.cc"
  "mpv_surface/color_target.cc"
  "mpv_surface/mpv_surface_plugin.cc"
  "mpv_surface/mpv_wayland_surface.cc"
  "mpv_surface/output_description.cc"
  "mpv_surface/wayland_display.cc"
  "${COLOR_MANAGEMENT_HEADER}"
  "${COLOR_MANAGEMENT_CODE}"
  "${FLUTTER_MANAGED_DIR}/generated_plugin_registrant.cc"
)
add_dependencies(${BINARY_NAME} color_management_protocol)

# Apply the standard set of build settings. This can be removed for applications
# that need different build settings.
apply_standard_settings(${BINARY_NAME})

# mpv_surface/color_target.cc uses std::to_chars(double), which needs C++17.
target_compile_features(${BINARY_NAME} PRIVATE cxx_std_17)

# Add preprocessor definitions for the application ID.
add_definitions(-DAPPLICATION_ID="${APPLICATION_ID}")

# Add dependency libraries. Add any application-specific dependencies here.
target_link_libraries(${BINARY_NAME} PRIVATE flutter)
target_link_libraries(${BINARY_NAME} PRIVATE PkgConfig::GTK)
target_link_libraries(${BINARY_NAME} PRIVATE PkgConfig::MPV_SURFACE_DEPS)

# Flutter 3.50's libflutter_linux_gtk.so exports libunwind's _Unwind_* symbols
# (flutter/flutter#196402). The runner listed it ahead of libgcc_s, so the
# dynamic linker bound every C++ throw to the engine's unwinder, which cannot
# find libstdc++ catch handlers: a plugin catching its own exception aborted
# the app instead (flutter_secure_storage_linux with no keyring died at launch
# with "terminate called after throwing an instance of 'LibsecretError'"), and
# so does a Rust panic in the p2p library. Linking libgcc_s first puts its
# unwinder ahead in symbol lookup. Remove this once .fvmrc pins a Flutter that
# includes flutter/flutter#196451, which hides those symbols in the engine.
target_link_options(${BINARY_NAME} PRIVATE
  "LINKER:--push-state,--no-as-needed,-lgcc_s,--pop-state")

target_include_directories(${BINARY_NAME} PRIVATE
  "${CMAKE_SOURCE_DIR}" "${PROTOCOL_GEN_DIR}")

# Pure C++ unit tests (no Flutter or GTK). Enable with -DBUILD_TESTING=ON.
if(BUILD_TESTING)
  add_executable(color_target_test
    "mpv_surface/color_target.cc"
    "mpv_surface/test/color_target_test.cc"
  )
  target_include_directories(color_target_test PRIVATE "mpv_surface")
  target_compile_features(color_target_test PRIVATE cxx_std_17)
  add_test(NAME color_target_test COMMAND color_target_test)

  # Uses the generated header for the protocol's enum values, so it needs the
  # wayland-client headers, but links nothing from Wayland.
  add_executable(output_description_test
    "mpv_surface/color_target.cc"
    "mpv_surface/output_description.cc"
    "mpv_surface/test/output_description_test.cc"
    "${COLOR_MANAGEMENT_HEADER}"
  )
  target_include_directories(output_description_test PRIVATE
    "mpv_surface" "${PROTOCOL_GEN_DIR}" ${MPV_SURFACE_DEPS_INCLUDE_DIRS})
  target_compile_features(output_description_test PRIVATE cxx_std_17)
  add_dependencies(output_description_test color_management_protocol)
  add_test(NAME output_description_test COMMAND output_description_test)
endif()
