# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.

# Source check for SPEC 3.1 (play lap check): the driver must issue a release
# fence after every publication of play_written_until on a running timeline,
# before it writes further ring frames. The missing fence only shows on arm64
# (a release CAS does not order later plain stores), so the unit tests on
# x86 Linux cannot observe it. This script fails if
#   - PublishPlayWrittenUntil no longer ends with a release fence, or
#   - WritePlayback publishes play_written_until other than through it, or
#   - any other driver source CAS-maxes play_written_until directly.
#
#   cmake -DSRC=<macos/driver/src> -P tests/check_play_publish_fence.cmake

if(NOT SRC)
  message(FATAL_ERROR "pass -DSRC=<macos/driver/src>")
endif()

file(READ "${SRC}/DriverCore.hpp" core)

# Body of PublishPlayWrittenUntil (up to the next "\n}\n").
string(FIND "${core}" "inline void PublishPlayWrittenUntil(" pos)
if(pos EQUAL -1)
  message(FATAL_ERROR "PublishPlayWrittenUntil not found in DriverCore.hpp")
endif()
string(SUBSTRING "${core}" ${pos} -1 rest)
string(FIND "${rest}" "\n}\n" end)
string(SUBSTRING "${rest}" 0 ${end} publish)
string(FIND "${publish}" "StoreMaxRelease(h->play_written_until, end);" cas)
string(FIND "${publish}" "std::atomic_thread_fence(std::memory_order_release);" fence)
if(cas EQUAL -1 OR fence EQUAL -1 OR NOT fence GREATER cas)
  message(FATAL_ERROR
    "PublishPlayWrittenUntil must do StoreMaxRelease and then a release fence "
    "(SPEC 3.1):\n${publish}")
endif()

# Body of WritePlayback.
string(FIND "${core}" "inline void WritePlayback(" pos)
if(pos EQUAL -1)
  message(FATAL_ERROR "WritePlayback not found in DriverCore.hpp")
endif()
string(SUBSTRING "${core}" ${pos} -1 rest)
string(FIND "${rest}" "\n}\n" end)
string(SUBSTRING "${rest}" 0 ${end} write)
string(FIND "${write}" "PublishPlayWrittenUntil(h, plan.end);" uses)
if(uses EQUAL -1)
  message(FATAL_ERROR "WritePlayback must publish through PublishPlayWrittenUntil")
endif()

# No other direct CAS-max of play_written_until anywhere in the driver.
file(GLOB sources "${SRC}/*.hpp" "${SRC}/*.cpp")
set(direct 0)
foreach(f IN LISTS sources)
  file(STRINGS "${f}" hits REGEX "StoreMaxRelease\\([^,]*play_written_until")
  list(LENGTH hits n)
  math(EXPR direct "${direct} + ${n}")
endforeach()
if(NOT direct EQUAL 1)
  message(FATAL_ERROR
    "expected exactly one StoreMaxRelease(...play_written_until...) "
    "(inside PublishPlayWrittenUntil), found ${direct}")
endif()

message(STATUS "play_written_until publication keeps its release fence")
