<!--
  This Source Code Form is subject to the terms of the Mozilla Public
  License, v. 2.0. If a copy of the MPL was not distributed with this
  file, You can obtain one at https://mozilla.org/MPL/2.0/.
-->

# EtherAudio.driver

The macOS AudioServerPlugIn that provides the **EtherAudio** virtual
soundcard (1 to 256 outputs and 1 to 256 inputs, set separately, default
64 x 64; float32, 48 kHz). It moves audio between Core Audio and the
`etheraudiod` engine through shared memory; the engine does all networking
(AES67/RTP, PTP, SAP). Contract: [`docs/SPEC.md`](../../docs/SPEC.md)
sections 3, 4 and 9. Build and install steps:
[`docs/BUILDING-macOS.md`](../../docs/BUILDING-macOS.md).

## Layout

| Path | What |
| --- | --- |
| `include/etheraudio_shm.h` | Shared memory layout version 2 (C11, also valid C++17), asserted against the SPEC: geometry functions `ea_shm_ring_bytes`, `ea_shm_rec_ring_offset`, `ea_shm_total_size`, the latency fields the engine publishes (228..239) and the fields the driver reports (240..259). Mirror of `crates/ea-core/src/shm.rs`, whose tests compare every constant and offset with this file. |
| `include/etheraudio_ipc.h` | Mach IPC constants (service name, message ids, reply status 0 ok / 1 NOT_READY / 2 BAD_VERSION; usable on any platform) and the message structs for handing the region to the driver (Apple only). Mirror of `crates/ea-core/src/mach_ipc.rs`, whose tests compare the constants with this file. |
| `src/DriverCore.hpp` | Platform-independent core: clock anchor math, HAL zero time stamps, seqlock read, header validation and the immutable `Mapping` (with P, R and the rec ring offset), ring IO with the stride passed explicitly and the play timeline protocol (SPEC 3.1: `play_valid_from` / `play_epoch` mark which play frames the engine may send, so stale frames are never sent and the IO callback does no large memset), the IO rule for variable channel counts (`IoWriteOutput` / `IoReadInput`, SPEC 9.2), Mach reply status classification, `DeviceClock` state machine, and the device settings logic of SPEC 9.3 (`DeviceSettings`, `SettingsFromHeader`, `ClampStored`, `WriteApplied`, `PreferredChannelLabels`, `PreferredStereoPair`, `SettingsSync`). Unit tested on Linux. |
| `src/EngineLink.{hpp,cpp}` | Connector thread: `bootstrap_look_up`, request/reply, `mach_vm_map`, validation, atomic publication, remap on engine restart, deferred unmapping; hands the current mapping to the device right after publishing it and every 500 ms. |
| `src/EtherAudioDevice.{hpp,cpp}` | libASPL `Device` subclass and `IORequestHandler`: StartIO/StopIO, GetZeroTimeStamp, play/rec ring IO, the configuration change that applies channel counts and latencies, per-direction preferred channel layout and stereo pair, plug-in storage of the applied settings, device icon URL. |
| `src/Platform.hpp` | `mach_absolute_time` host clock and `os_log` logging. |
| `src/Driver.cpp` | CFPlugIn factory `EtherAudio_Create` and the libASPL object graph; the device is created in `OnInitialize` with the settings stored by the last run. |
| `Info.plist.in` | Bundle Info.plist template (factory UUID, plug-in type, Mach services). |
| `tests/` | `test_driver_core.cpp` (C++17; the ring and playback tests run for 64 x 64, 3 x 5 and 256 x 2 regions), `test_shm_header.c` (C11), `check_play_publish_fence.cmake` (source check of the SPEC 3.1 release fence), and `zero_ts_vectors.inc`, reference values produced by the Rust clock implementation. |

## Design notes

- **libASPL v3.1.2** (MIT) is fetched by CMake `FetchContent`. It
  serialises `StartIO`, `StopIO`, `GetZeroTimeStamp` and `DoIOOperation` with
  its internal IO mutex, so the device clock state needs no locking of its own.
- **Real-time paths** (`GetZeroTimeStampImpl`, `OnWriteMixedOutput`,
  `OnReadClientInput`) do no allocation, take no locks, make no system calls
  or IPC, and do not log. They use one acquire load of the current mapping
  pointer, a seqlock read with at most 4 retries, `memcpy` into or out of the
  rings, and a few atomics.
- **Clock** (SPEC 3.2): device sample time = media time − `origin`, where
  `origin` is chosen at the first StartIO (rounded down to 16384). Zero time
  stamps follow the engine's anchor. A new origin and seed are chosen when
  `clock_epoch` or `engine_instance` changes. If the engine goes away, the
  driver free-runs at the nominal rate from the last zero time stamp boundary:
  the timeline continues, output is discarded and input is silent.
- **Mappings** are never unmapped while IO runs. A mapping replaced during IO
  (engine restart) is queued and unmapped at StopIO.
- **Channel counts** (SPEC 3.3, 9.2, 9.3): each engine region has fixed
  counts P (outputs) and R (inputs); a count change restarts the engine,
  which creates a new region. The driver keeps the counts of the current
  Core Audio stream formats in `ioChannelsPlay_` / `ioChannelsRec_` and uses
  a region for output only when P matches, for input only when R matches;
  otherwise output is discarded and input is silent until the device has
  been reconfigured. The connector thread compares the region's counts and
  latencies with what the device has, reports the device's state into the
  region (header 240..259) on every tick, and requests one HAL
  configuration change (`RequestConfigurationChange`) when they differ. The
  HAL stops IO, the change sets the stream formats, stream latencies and the
  safety offset, and the HAL restarts IO. No reinstall and no coreaudiod
  restart are needed.
- **Latency** (SPEC 3.4): device latency 0, safety offset 48 frames (one
  value for both scopes in libASPL), input stream latency = the receive
  buffer, output stream latency = the playout delay at the receiving device.
- **Stored settings** (SPEC 9.4): the applied counts and latencies are kept
  in the plug-in storage (`ChannelsPlay`, `ChannelsRec`, `RecLatencyFrames`,
  `PlayLatencyFrames`), so the device comes up at boot with the last size.
- **Version**: read from the workspace `Cargo.toml` by CMake
  (`CFBundleShortVersionString` and the device firmware version carry the
  full string, `CFBundleVersion` the numeric part).

## Tests (any platform)

```sh
cmake -S macos/driver -B build/driver-tests
cmake --build build/driver-tests -j
ctest --test-dir build/driver-tests --output-on-failure
```

On Linux only the tests are built. On macOS the same commands also build the
driver bundle, with `DeviceIcon.icns` made from `EtherAudio-Icon-Package/`
by `cmake/make-device-icon.cmake`: with Xcode 26 or later, `actool`
compiles `EtherAudio.icon` (the rounded macOS icon, the same as the app's
`AppIcon.icns`); with only the command line tools, `iconutil` makes it from
`AppIcon.appiconset` (a square icon) and a note says so. `-DEA_ACTOOL=`
(empty) forces the fallback. Two tests, `driver_device_icon_fallback` and
(with `actool`) `driver_device_icon_actool`, run the script on its own.

Warnings: EtherAudio's own targets build with `-Wall -Wextra -Wshadow`;
`-DEA_WARNINGS_AS_ERRORS=ON` adds `-Werror` to them (not to libASPL).
libASPL's own warnings are silenced for that target only (CMake policy
CMP0175 set to OLD for the fetched project, `-Wno-reorder-init-list`).
