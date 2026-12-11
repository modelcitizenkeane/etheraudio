<!--
  This Source Code Form is subject to the terms of the Mozilla Public
  License, v. 2.0. If a copy of the MPL was not distributed with this
  file, You can obtain one at https://mozilla.org/MPL/2.0/.
-->

# EtherAudio.driver

The macOS AudioServerPlugIn that provides the **EtherAudio** virtual
soundcard (64 outputs, 64 inputs, float32, 48 kHz). It moves audio between
Core Audio and the `etheraudiod` engine through shared memory; the engine does
all networking (AES67/RTP, PTP, SAP). Contract: [`docs/SPEC.md`](../../docs/SPEC.md)
sections 3, 4 and 9. Build and install steps:
[`docs/BUILDING-macOS.md`](../../docs/BUILDING-macOS.md).

## Layout

| Path | What |
| --- | --- |
| `include/etheraudio_shm.h` | Shared memory layout (C11, also valid C++17), asserted against the SPEC. Mirror of `crates/ea-core/src/shm.rs`. |
| `include/etheraudio_ipc.h` | Mach IPC constants (service name, message ids, reply status 0 ok / 1 NOT_READY / 2 BAD_VERSION; usable on any platform) and the message structs for handing the region to the driver (Apple only). Mirror of `crates/ea-core/src/mach_ipc.rs`, whose tests compare the constants with this file. |
| `src/DriverCore.hpp` | Platform-independent core: clock anchor math, HAL zero time stamps, seqlock read, header validation, ring IO and the play timeline protocol (SPEC 3.1: `play_valid_from` / `play_epoch` mark which play frames the engine may send, so stale frames are never sent and the IO callback does no large memset), Mach reply status classification, `DeviceClock` state machine. Unit tested on Linux. |
| `src/EngineLink.{hpp,cpp}` | Connector thread: `bootstrap_look_up`, request/reply, `mach_vm_map`, validation, atomic publication, remap on engine restart, deferred unmapping. |
| `src/EtherAudioDevice.{hpp,cpp}` | libASPL `Device` subclass and `IORequestHandler`: StartIO/StopIO, GetZeroTimeStamp, play/rec ring IO. |
| `src/Platform.hpp` | `mach_absolute_time` host clock and `os_log` logging. |
| `src/Driver.cpp` | CFPlugIn factory `EtherAudio_Create` and the libASPL object graph. |
| `Info.plist.in` | Bundle Info.plist template (factory UUID, plug-in type, Mach services). |
| `tests/` | `test_driver_core.cpp` (C++17), `test_shm_header.c` (C11), and `zero_ts_vectors.inc`, reference values produced by the Rust clock implementation. |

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

## Tests (any platform)

```sh
cmake -S macos/driver -B build/driver-tests
cmake --build build/driver-tests -j
ctest --test-dir build/driver-tests --output-on-failure
```

On Linux only the tests are built. On macOS the same commands also build the
driver bundle.
