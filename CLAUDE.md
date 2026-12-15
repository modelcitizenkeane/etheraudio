# EtherAudio: notes for Claude sessions

Open AES67 virtual soundcard and network audio router for macOS, copyright
Friday Night Light Ministries, Inc. and given away freely under MPL-2.0. Read `README.md` (release model) and
`docs/SPEC.md` (the contract) before changing anything.

## Branches and releases
- `main` = latest build that passed `docs/FIRST-MAC-TEST.md` on real hardware, tagged `vX.Y.Z-alpha.N` / `-beta.N` / `vX.Y.Z`.
- Development happens on version branches (`v0.0.2` now, builds report `0.0.2-alpha.N`). Merge `main` into the development branch after every fix on `main`.
- A development branch merges into `main` only after the Mac checklist passes. Update `CHANGELOG.md` with every release.

## Layout
- `crates/ea-core`: shared memory layout, clock, RTP/L24, SDP, SAP, PTP, Mach IPC (macOS).
- `crates/ea-engine`: `etheraudiod` daemon, HTTP API on 127.0.0.1:47800, web UI in `ui/` (embedded in the binary).
- `crates/ea-cli`: `etheraudio` command-line tool.
- `macos/driver`: Core Audio AudioServerPlugIn (C++17, libASPL v3.1.2 via FetchContent).
- `macos/app`: menu bar app (Swift, built by `build-app.sh`, no Xcode project).
- `macos/packaging`: `build.sh`, `install-dev.sh`, `uninstall.sh`, launchd plist, pkg scripts.
- `EtherAudio-Brand-Kit/`: brand masters and `brand-guide.md` (how assets are used). Never resize or regenerate the icons; use the files.

## Build and test on the Mac (macOS 15+, tested on macOS 27, Apple silicon)
```bash
cargo test --workspace --no-fail-fast
cmake -S macos/driver -B macos/driver/build -DCMAKE_BUILD_TYPE=Release && cmake --build macos/driver/build -j && ctest --test-dir macos/driver/build --output-on-failure
macos/app/run-tests.sh
macos/packaging/install-dev.sh --build      # builds, installs, restarts coreaudiod (asks for sudo)
etheraudio status                           # CLI; install: cargo build --release -p ea-cli, copy to /usr/local/bin
```
Rust comes from Homebrew `rustup` (keg-only): `/opt/homebrew/opt/rustup/bin` must be on PATH.

## Rules
- Real-time paths (engine tx/rx threads, driver IO callbacks) never allocate, lock, log or block.
- Every source file starts with the MPL-2.0 header.
- Never invent Apple or libASPL APIs; check the headers.
- The engine must run under launchd for the driver to connect (Mach service `church.thebarn.etheraudio.engine.shm`).
- Restart Core Audio with `sudo killall coreaudiod`, never `launchctl kickstart` on coreaudiod.
- Ad-hoc signing (`SIGN_ID=-`) works for local installs. Never put certificates, passwords or API keys in the repo, chat or email.
- Interfaces: macOS loopback is `lo0`; built-in Ethernet on the Mac mini is `en0`. Prefer wired Ethernet; never route audio over Wi-Fi.
- User-facing text: plain words, no em dashes.
