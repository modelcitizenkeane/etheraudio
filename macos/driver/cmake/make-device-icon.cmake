# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Makes DeviceIcon.icns for the driver bundle (docs/SPEC.md 9.1, 12.9).
# Run by the driver build in script mode:
#
#   cmake -DICON=<EtherAudio.icon> -DAPPICONSET=<AppIcon.appiconset>
#         -DOUT=<DeviceIcon.icns> -DWORK=<scratch dir> -DACTOOL=<actool or "">
#         -DICONUTIL=<iconutil> -DMIN_MACOS=15.0 [-DREQUIRE_ACTOOL=ON]
#         -P make-device-icon.cmake
#
# With actool (Xcode 26 or later) the Icon Composer file is compiled the way
# macos/app/build-app.sh compiles it (an unchanged copy named AppIcon.icon,
# --standalone-icon-behavior all), and the AppIcon.icns it generates, the
# rounded macOS icon in all 10 sizes, becomes DeviceIcon.icns. Without
# actool, or when actool cannot read the .icon file, iconutil makes the icns
# from the icon set's PNGs (a square without the rounded shape) and a note
# is printed (REQUIRE_ACTOOL=ON makes that an error, for the tests). The
# delivered files are never resized or edited.

cmake_minimum_required(VERSION 3.20)

foreach(_var OUT WORK ICONUTIL)
  if("${${_var}}" STREQUAL "")
    message(FATAL_ERROR "make-device-icon.cmake: ${_var} is not set")
  endif()
endforeach()
if("${MIN_MACOS}" STREQUAL "")
  set(MIN_MACOS "15.0")
endif()

file(REMOVE_RECURSE "${WORK}")
file(MAKE_DIRECTORY "${WORK}")
file(REMOVE "${OUT}")

set(_done FALSE)
if(NOT "${ACTOOL}" STREQUAL "" AND IS_DIRECTORY "${ICON}")
  file(MAKE_DIRECTORY "${WORK}/src" "${WORK}/out")
  # file(COPY) keeps the folder name; copy_directory gives it the new one.
  execute_process(COMMAND "${CMAKE_COMMAND}" -E copy_directory "${ICON}" "${WORK}/src/AppIcon.icon"
                  RESULT_VARIABLE _rc)
  if(_rc EQUAL 0)
    execute_process(
      COMMAND "${ACTOOL}" "${WORK}/src/AppIcon.icon"
              --compile "${WORK}/out"
              --app-icon AppIcon
              --standalone-icon-behavior all
              --platform macosx
              --minimum-deployment-target "${MIN_MACOS}"
              --output-partial-info-plist "${WORK}/partial.plist"
              --output-format human-readable-text
              --errors --warnings
      RESULT_VARIABLE _rc
      OUTPUT_VARIABLE _log
      ERROR_VARIABLE _log)
  endif()
  if(_rc EQUAL 0 AND EXISTS "${WORK}/out/AppIcon.icns")
    execute_process(COMMAND "${CMAKE_COMMAND}" -E copy "${WORK}/out/AppIcon.icns" "${OUT}"
                    RESULT_VARIABLE _rc)
  endif()
  if(_rc EQUAL 0 AND EXISTS "${OUT}")
    set(_done TRUE)
    message(STATUS "DeviceIcon.icns from EtherAudio.icon (actool, macOS ${MIN_MACOS} and later)")
  else()
    message(NOTICE "note: actool could not compile ${ICON} (Xcode 26 or later is needed for "
                   ".icon files); DeviceIcon.icns is made with iconutil from AppIcon.appiconset, "
                   "a square without the rounded macOS shape.\n${_log}")
  endif()
elseif(IS_DIRECTORY "${ICON}")
  message(NOTICE "note: actool not found (Xcode is not installed, only the command line tools); "
                 "DeviceIcon.icns is made with iconutil from AppIcon.appiconset, a square "
                 "without the rounded macOS shape. Install Xcode 26 or later for the layered icon.")
endif()

if(NOT _done AND REQUIRE_ACTOOL)
  message(FATAL_ERROR "make-device-icon.cmake: actool did not make the icon and REQUIRE_ACTOOL is set")
endif()

if(NOT _done)
  file(GLOB _pngs "${APPICONSET}/*.png")
  if(NOT _pngs)
    message(FATAL_ERROR "make-device-icon.cmake: no PNGs in ${APPICONSET}")
  endif()
  set(_iconset "${WORK}/DeviceIcon.iconset")
  file(MAKE_DIRECTORY "${_iconset}")
  file(COPY ${_pngs} DESTINATION "${_iconset}")
  execute_process(COMMAND "${ICONUTIL}" -c icns "${_iconset}" -o "${OUT}" RESULT_VARIABLE _rc)
  if(NOT _rc EQUAL 0 OR NOT EXISTS "${OUT}")
    message(FATAL_ERROR "iconutil could not build ${OUT} from ${APPICONSET}")
  endif()
  message(STATUS "DeviceIcon.icns from the icon set (iconutil fallback)")
endif()
