# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

# EtherAudio.driver - AudioServerPlugIn (docs/SPEC.md §9).
#
# macOS:  builds the universal (arm64 + x86_64) CFPlugIn bundle
#         EtherAudio.driver plus the unit tests.
# Other:  only the platform-independent unit tests (tests/) are built, so the
#         driver core can be tested on Linux CI.
#
#   cmake -S macos/driver -B build/driver -DCMAKE_BUILD_TYPE=Release
#   cmake --build build/driver -j
#   ctest --test-dir build/driver --output-on-failure
#
# Use the default "Unix Makefiles" or Ninja generator (libASPL's build copies
# compile_commands.json, which the Xcode generator does not produce).
# See docs/BUILDING-macOS.md.

cmake_minimum_required(VERSION 3.20)

# These must be set before project(). They are ignored on non-Apple hosts.
set(CMAKE_OSX_DEPLOYMENT_TARGET "15.0" CACHE STRING "Minimum macOS version")
set(CMAKE_OSX_ARCHITECTURES "arm64;x86_64" CACHE STRING "Target architectures (universal by default)")

# The workspace version (Cargo.toml [workspace.package] version) is the
# single source of the version string; project() only takes the numeric part.
file(STRINGS "${CMAKE_CURRENT_LIST_DIR}/../../Cargo.toml" _ea_cargo_version
     REGEX "^version = \"[^\"]+\"$" LIMIT_COUNT 1)
string(REGEX REPLACE "^version = \"([^\"]+)\"$" "\\1" EA_VERSION_STRING "${_ea_cargo_version}")
if(NOT EA_VERSION_STRING MATCHES "^[0-9]+\\.[0-9]+\\.[0-9]+")
  message(FATAL_ERROR "could not read the workspace version from Cargo.toml")
endif()
string(REGEX MATCH "^[0-9]+\\.[0-9]+\\.[0-9]+" EA_VERSION_NUMERIC "${EA_VERSION_STRING}")

project(EtherAudioDriver VERSION ${EA_VERSION_NUMERIC} LANGUAGES C CXX)

option(EA_DRIVER_BUILD_TESTS "Build the platform-independent unit tests" ON)
option(EA_WARNINGS_AS_ERRORS "Treat warnings in EtherAudio's own sources as errors" OFF)
option(EA_DRIVER_TRACE "Build with libASPL syslog tracing of every HAL call (very verbose)" OFF)
set(EA_CODESIGN_ID "" CACHE STRING
    "codesign identity for the bundle (empty: do not sign, '-': ad-hoc)")
set(EA_LIBASPL_TAG "v3.1.2" CACHE STRING "libASPL git tag to build against")
set(EA_HAL_PLUGIN_DIR "/Library/Audio/Plug-Ins/HAL" CACHE PATH "Install directory for 'cmake --install'")

if(NOT CMAKE_BUILD_TYPE AND NOT CMAKE_CONFIGURATION_TYPES)
  set(CMAKE_BUILD_TYPE "Release" CACHE STRING "Build type" FORCE)
endif()

set(CMAKE_C_STANDARD 11)
set(CMAKE_C_STANDARD_REQUIRED ON)
set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)
set(CMAKE_EXPORT_COMPILE_COMMANDS ON)
# -O2 for release builds (CMake's default would be -O3).
set(CMAKE_C_FLAGS_RELEASE "-O2 -DNDEBUG")
set(CMAKE_CXX_FLAGS_RELEASE "-O2 -DNDEBUG")
set(CMAKE_CXX_FLAGS_RELWITHDEBINFO "-O2 -g -DNDEBUG")

# Warnings for EtherAudio's own targets only (libASPL gets its own below).
set(EA_WARNINGS -Wall -Wextra -Wshadow -Wno-unused-parameter)
if(EA_WARNINGS_AS_ERRORS)
  list(APPEND EA_WARNINGS -Werror)
endif()

# Identifiers (docs/SPEC.md §2, §4). EA_VERSION is the full version string
# (e.g. 0.0.2-alpha.2: CFBundleShortVersionString, kVersion); CFBundleVersion
# takes the numeric part.
set(EA_VERSION "${EA_VERSION_STRING}")
set(EA_BUNDLE_VERSION "${PROJECT_VERSION}")
set(EA_DRIVER_NAME "EtherAudio")
set(EA_DRIVER_EXECUTABLE "EtherAudio")
set(EA_DRIVER_BUNDLE_ID "church.thebarn.etheraudio.driver")
set(EA_MACH_SERVICE "church.thebarn.etheraudio.engine.shm")
# Fixed CFPlugIn factory UUID of EtherAudio.driver. Never change it: the HAL
# and users' Audio MIDI Setup state are keyed on it.
set(EA_DRIVER_FACTORY_UUID "0F05E42C-4E7C-4DCD-97DA-3C1459AB0BEA")
set(EA_DRIVER_FACTORY_FUNCTION "EtherAudio_Create")

# --------------------------------------------------------------------------
# Platform-independent unit tests (run on Linux and macOS)
# --------------------------------------------------------------------------

if(EA_DRIVER_BUILD_TESTS)
  enable_testing()
  find_package(Threads REQUIRED)

  add_executable(ea_driver_core_tests tests/test_driver_core.cpp)
  target_include_directories(ea_driver_core_tests PRIVATE include src tests)
  target_compile_options(ea_driver_core_tests PRIVATE ${EA_WARNINGS})
  target_link_libraries(ea_driver_core_tests PRIVATE Threads::Threads)
  add_test(NAME driver_core COMMAND ea_driver_core_tests)

  add_executable(ea_shm_header_c_tests tests/test_shm_header.c)
  target_include_directories(ea_shm_header_c_tests PRIVATE include)
  target_compile_options(ea_shm_header_c_tests PRIVATE ${EA_WARNINGS} -pedantic)
  add_test(NAME shm_header_c COMMAND ea_shm_header_c_tests)

  # SPEC 3.1: the release fence after publishing play_written_until (only
  # observable on arm64, so checked in the source).
  add_test(NAME driver_play_publish_fence
    COMMAND ${CMAKE_COMMAND} -DSRC=${CMAKE_CURRENT_SOURCE_DIR}/src
            -P ${CMAKE_CURRENT_SOURCE_DIR}/tests/check_play_publish_fence.cmake)
endif()

if(NOT APPLE)
  message(STATUS "EtherAudio driver: not building on macOS, only unit tests are configured")
  return()
endif()

# --------------------------------------------------------------------------
# libASPL (MIT), fetched at a pinned tag
# --------------------------------------------------------------------------

include(FetchContent)
# libASPL's own tests (googletest) and docs stay off.
set(BUILD_TESTING OFF)
set(BUILD_DOCUMENTATION OFF CACHE BOOL "" FORCE)
# Full clone (no GIT_SHALLOW): libASPL's CMakeLists runs `git describe --tags`
# in its source tree to derive its version.
FetchContent_Declare(libASPL
  GIT_REPOSITORY https://github.com/gavv/libASPL.git
  GIT_TAG ${EA_LIBASPL_TAG}
)
# SPEC 9.6: silence third-party warnings for libASPL only.
if(POLICY CMP0175)
  set(CMAKE_POLICY_DEFAULT_CMP0175 OLD)   # libASPL's add_custom_command calls predate CMP0175; OLD keeps their behaviour
endif()
FetchContent_MakeAvailable(libASPL)
target_compile_options(libASPL PRIVATE -Wno-reorder-init-list)

# Treat libASPL headers as system headers (no warnings from them).
get_target_property(_ea_aspl_inc libASPL INTERFACE_INCLUDE_DIRECTORIES)
set_target_properties(libASPL PROPERTIES INTERFACE_SYSTEM_INCLUDE_DIRECTORIES "${_ea_aspl_inc}")

find_library(EA_COREFOUNDATION CoreFoundation REQUIRED)

# --------------------------------------------------------------------------
# EtherAudio.driver
# --------------------------------------------------------------------------

configure_file(Info.plist.in "${CMAKE_CURRENT_BINARY_DIR}/Info.plist" @ONLY)

# MODULE = Mach-O bundle (-bundle), packed into EtherAudio.driver/.
add_library(EtherAudio MODULE
  src/Driver.cpp
  src/EngineLink.cpp
  src/EngineLink.hpp
  src/EtherAudioDevice.cpp
  src/EtherAudioDevice.hpp
  src/DriverCore.hpp
  src/Platform.hpp
  include/etheraudio_shm.h
  include/etheraudio_ipc.h
)
target_include_directories(EtherAudio PRIVATE include src)
target_compile_definitions(EtherAudio PRIVATE
  EA_DRIVER_TRACE=$<IF:$<BOOL:${EA_DRIVER_TRACE}>,1,0>
  EA_DRIVER_VERSION="${EA_VERSION}")
target_compile_options(EtherAudio PRIVATE ${EA_WARNINGS})
target_link_libraries(EtherAudio PRIVATE libASPL ${EA_COREFOUNDATION})
# Export only the CFPlugIn factory; strip dead code.
target_link_options(EtherAudio PRIVATE
  "LINKER:-exported_symbol,_${EA_DRIVER_FACTORY_FUNCTION}"
  "LINKER:-dead_strip"
)
set_target_properties(EtherAudio PROPERTIES
  OUTPUT_NAME "${EA_DRIVER_EXECUTABLE}"
  PREFIX ""
  SUFFIX ""
  BUNDLE TRUE
  BUNDLE_EXTENSION "driver"
  MACOSX_BUNDLE_INFO_PLIST "${CMAKE_CURRENT_BINARY_DIR}/Info.plist"
  CXX_VISIBILITY_PRESET hidden
  VISIBILITY_INLINES_HIDDEN ON
)

# Device icon (SPEC 9.1, 12.9): DeviceIcon.icns from the brand kit's
# AppIcon.appiconset (finished PNGs, iconutil names; Contents.json left out),
# copied into EtherAudio.driver/Contents/Resources/. Without the kit the
# bundle has no icon and the build still succeeds.
set(EA_APPICONSET "${CMAKE_CURRENT_LIST_DIR}/../../EtherAudio-Brand-Kit/AppIcon.appiconset")
if(EXISTS "${EA_APPICONSET}")
  find_program(EA_ICONUTIL iconutil)
  if(EA_ICONUTIL)
    file(GLOB _ea_icon_pngs "${EA_APPICONSET}/*.png")
    set(_ea_iconset "${CMAKE_CURRENT_BINARY_DIR}/DeviceIcon.iconset")
    set(_ea_icns "${CMAKE_CURRENT_BINARY_DIR}/DeviceIcon.icns")
    add_custom_command(OUTPUT "${_ea_icns}"
      COMMAND ${CMAKE_COMMAND} -E rm -rf "${_ea_iconset}"
      COMMAND ${CMAKE_COMMAND} -E make_directory "${_ea_iconset}"
      COMMAND ${CMAKE_COMMAND} -E copy ${_ea_icon_pngs} "${_ea_iconset}/"
      COMMAND "${EA_ICONUTIL}" -c icns "${_ea_iconset}" -o "${_ea_icns}"
      DEPENDS ${_ea_icon_pngs}
      COMMENT "Building DeviceIcon.icns from the brand kit"
      VERBATIM
    )
    target_sources(EtherAudio PRIVATE "${_ea_icns}")
    set_source_files_properties("${_ea_icns}" PROPERTIES MACOSX_PACKAGE_LOCATION Resources)
  else()
    message(WARNING "iconutil not found: EtherAudio.driver is built without a device icon")
  endif()
else()
  message(STATUS "EtherAudio driver: no brand kit iconset, building without a device icon")
endif()

if(NOT EA_CODESIGN_ID STREQUAL "")
  if(EA_CODESIGN_ID STREQUAL "-")
    set(_ea_sign_opts "")
  else()
    # Developer ID: hardened runtime + secure timestamp (needed for notarization).
    set(_ea_sign_opts --options runtime --timestamp)
  endif()
  add_custom_command(TARGET EtherAudio POST_BUILD
    COMMAND codesign --force --sign "${EA_CODESIGN_ID}" ${_ea_sign_opts}
            "$<TARGET_BUNDLE_DIR:EtherAudio>"
    COMMENT "Signing EtherAudio.driver with '${EA_CODESIGN_ID}'"
    VERBATIM
  )
endif()

install(TARGETS EtherAudio LIBRARY DESTINATION "${EA_HAL_PLUGIN_DIR}")

message(STATUS "EtherAudio driver ${EA_VERSION} (bundle version ${EA_BUNDLE_VERSION}): archs '${CMAKE_OSX_ARCHITECTURES}', "
               "deployment target ${CMAKE_OSX_DEPLOYMENT_TARGET}, libASPL ${EA_LIBASPL_TAG}")
