<!--
  This Source Code Form is subject to the terms of the Mozilla Public
  License, v. 2.0. If a copy of the MPL was not distributed with this
  file, You can obtain one at https://mozilla.org/MPL/2.0/.
-->

# EtherAudio 0.1.1: build plan and builder instructions

For the build session on the Mac mini (Claude Code, `~/etheraudio`) and
for the owner. Read `CLAUDE.md`, `README.md` and `docs/SPEC.md` first.

## 0. Starting point

- 0.1.1 is a **patch release on top of 0.1.0**: performance and
  reliability only, no new features. It starts from the `v0.1.0` tag (or
  `main` once 0.1.0 is merged). If 0.1.0 is not tagged yet, finish and tag
  it first; do not start 0.1.1 from `v0.0.2`.
- Development builds are `0.1.1-alpha.N`, then `0.1.1-beta.N` once every
  gate below passes on the Mac mini, then `0.1.1` once it has run a
  service.
- **The driver and the shared-memory layout do not change in 0.1.1.**
  Every change is in the engine (`crates/ea-engine`), its tests, the CLI,
  the web UI and the docs. If a fix turns out to need a driver or
  shared-memory change, stop and write it up for the owner instead: that is
  a 0.2.0 change (shared memory needs `EA_SHM_VERSION` + 1 and a driver
  update on every Mac).

## 1. Why: the evidence

| Evidence | Source |
| --- | --- |
| 64 x 64 costs 20 to 25% of one M4 core on an idle Mac, 6.2% on a busy one: the cost is waking idle cores, not audio work | Mac mini stress tests, 0.0.2-alpha.1 |
| Send and receive each wake every 1 ms on their own threads (`ea-tx`, `ea-rx`), one system call per packet | `crates/ea-engine/src/main.rs`, A8 profile |
| On a MacBook Pro, sending stalls 2 to 6 ms about 45 times a minute; the X32's X-DANTE card silences anything more than about 1.75 ms late, so each stall is a click | Aaron's field captures |
| About 2,490 packets per stream dropped as "early" on all four streams at once (the Mac's clock about 10 ms behind the X32) over 48 minutes | Aaron's field captures |
| `late_sends` missed almost all of those stalls | Aaron's field captures |
| Heavy routing churn gave untouched streams late packets; engine memory grew from 18 to 30 MB under churn | Mac mini stress test 4 |
| A sender with large sequence jumps inflated `lost` to 304,087 in 3 s | Mac mini stress test 5 |

## 2. Gates (all must pass before 0.1.1 goes to `main`)

| # | Gate | Where | Pass |
| --- | --- | --- | --- |
| G1 | Every test suite | Linux and Mac mini | `cargo test --workspace`, clippy `-D warnings` (host and both Apple targets), `cargo fmt --check`, driver ctest, app `run-tests.sh`, packaging `tests/run-all.sh`, UI tests: all green |
| G2 | CPU, idle Mac, 64 x 64 routed 1:1 on `lo0` (the A8 standalone method) | Mac mini M4 | at most 7% of one core (today 20.2%) |
| G3 | CPU, nothing routed, no sends | Mac mini M4 | under 1% of one core, no 1 ms timer running |
| G4 | Send stalls | MacBook (the church's M1 Pro, or Aaron's) | worst send lateness under 1 ms over 1 hour on battery and on power, `late_sends` 0 |
| G5 | Receive with the X32 (X-DANTE, AES67 mode) | Field | 1 hour, 4 streams: `early` 0, `late` 0, `lost` at most 1 per million, no audible clicks either way |
| G6 | Churn | Mac mini | stress test 4 for 30 minutes: untouched streams 0 late, engine memory flat (within 2 MB after the first 5 minutes) |
| G7 | Soak | Mac mini | 12 hours at 64 x 64: 0 lost, 0 late outside planned restarts, memory flat, no crash |

## 3. Workstreams

Do them in this order. One commit per workstream (several are fine),
each with its tests, on branch `v0.1.1`.

### W1. One real-time I/O thread with send-ahead (gates G2, G3, G4)

Files: `crates/ea-engine/src/main.rs`, `tx.rs`, `rx.rs`, new `io.rs`,
`crates/ea-core/src/hostclock.rs` (only if a helper is needed), tests.

1. Replace `ea-tx` and `ea-rx` with one thread, `ea-io`, on the same
   time-constraint policy (period 1 ms, computation about 0.2 ms,
   constraint about 0.5 ms; measure and adjust). PTP stays on its own
   thread.
2. Each wake, in this order:
   - **Send** every due packet of every stream. A packet is due as soon as
     its 48 frames are complete in the play window (SPEC 3.1 rules
     unchanged) and its timestamp is no more than `tx.send_ahead_ms` ahead
     of the media clock. Timestamps stay exactly as today (RTP time = media
     time of the first frame). Default `tx.send_ahead_ms` = 1.0, range 0 to
     4, applied live, in config, API, CLI and Settings. 0 gives today's
     behaviour. Why: a packet already on the wire cannot be delayed by a
     stall; this is the fix for Aaron's clicks.
   - **Receive**: drain every receive socket until it would block (one
     `poll` or `kqueue` over all sockets with a zero timeout, then
     non-blocking `recvmsg` per ready socket). No per-stream wake.
   - **Rec ring**: the existing zeroing step.
3. Wake schedule: absolute deadlines on the network clock every 1 ms, as
   tx does today. Measure lateness on every wake (actual minus scheduled)
   and keep the worst per second for W4.
4. **Idle means idle**: with no enabled send and no subscription, the
   thread blocks on a wake-up event (condition variable or pipe) until the
   stream table changes. No timer runs.
5. Real-time rules stay: no allocation, lock, log or blocking call on
   this thread except the idle wait.
6. Tests: unit tests for the due rule (send-ahead 0, 1, 4 ms; a stalled
   wake sends everything due at once, in order; never a frame outside the
   play window); the existing tx and rx tests pass unchanged; engine
   integration tests pass; the load test reports per-wake lateness.
7. Measure on the Mac mini (G2, G3) and write the numbers in the commit
   message.

### W2. Receive "early" drops against the X32 (gate G5)

Files: `crates/ea-engine/src/rx.rs`, `clock.rs`, `crates/ea-core/src/ptp/`
(only if the cause is in the servo), tests.

1. Reproduce with `tools/ptp-leader-sim`: a leader whose time jumps, a
   leader that answers delay requests late, the 4-minute relock seen in the
   field. Find what puts this Mac's media clock about 10 ms behind the
   sender.
2. Fix the cause. Do not just widen the early window. If the window must
   change, make it follow the receive buffer and say why in SPEC 7.6.
3. Count each kind of drop separately in the status (`early_clock` when
   the clock is not locked, `early` otherwise) so the field can tell them
   apart.
4. Tests: simulator cases for each cause found, asserting 0 early drops
   while locked.

### W3. Routing churn and memory (gate G6)

Files: `crates/ea-engine/src/engine.rs`, `streams.rs`, `net.rs`, tests.

1. Reuse transmit and receive sockets: keep closed sockets in a small pool
   per port and reuse them for the next stream instead of closing and
   opening.
2. Group membership changes: apply joins and leaves at most once per
   100 ms in one batch; never leave and rejoin the same group in one batch.
3. Memory: find what grows under churn (retired streams, undo, tombstones,
   discovery). Cap each with a documented limit; nothing grows without
   bound.
4. Tests: a churn test (thousands of send create/delete and route changes)
   that checks an untouched stream stays at 0 late and the engine's
   resident memory stays flat.

### W4. Counters and history (supports every gate)

Files: `crates/ea-engine/src/heartbeat.rs`, `api.rs`, `views.rs`,
`crates/ea-cli/src/main.rs`, `crates/ea-engine/ui/*`, tests.

1. `lost`: a sequence jump larger than 1,000 packets (or an SSRC or
   timestamp jump) is a resync, counted in `resyncs`, not lost packets.
2. Per-minute history for the last 60 minutes, per stream and for the
   engine: lost, late, early, late sends, worst send lateness, worst wake
   lateness, clock offset range, CPU. API `GET /api/v1/history`, CLI
   `etheraudio history`, and a small per-stream sparkline in the routing
   page. This is the "a spike every 40 minutes" view from
   `docs/NETWORK-SETUP.md`.
3. `late_sends` uses the real send time (time after the send call returns
   minus the packet's due time), so stalls like Aaron's are counted.
4. Tests: history ring wraps at 60, counters add up across minutes, API
   and CLI show the same numbers.

### W5. Docs and release

1. `docs/SPEC.md`: the I/O thread, send-ahead, the early-drop rule, the
   history API.
2. `docs/FIRST-MAC-TEST.md`: a new Part C "0.1.1 checks" with G2 to G7 as
   steps, each with the exact commands and what to record.
3. `docs/NETWORK-SETUP.md`: send-ahead in the symptom table (clicks at a
   Dante receiver).
4. `CHANGELOG.md` and the README release table.

## 4. Not in 0.1.1 (planned for 0.2.0)

Receiver-driven routing with unicast between EtherAudio Macs, network
redundancy (SMPTE ST 2022-7), NMOS IS-04/IS-05, signed PTP and encrypted
audio for VPN links, 2 ms send batching between EtherAudio Macs, the
per-input list view next to the grid, and anything that changes the
driver or the shared-memory layout.

## 5. Builder rules

- Real-time paths never allocate, lock, log or block. Every source file
  starts with the MPL-2.0 header. No em dashes in user-facing text.
- Every performance claim needs a Mac mini number in the commit message
  or the CHANGELOG. Linux numbers are only a smoke test.
- Commit and push to `v0.1.1` only. Never push to `main`; never move a
  tag. Run the usage-heavy steps one workstream at a time (the session
  limit has stopped parallel builds before).
- If anything in this plan turns out to be wrong, write down why in
  `docs/SPEC.md` and tell the owner, rather than working around it.

## 6. Exact commands (Mac mini)

Start the branch (once 0.1.0 is tagged):

```bash
cd ~/etheraudio && git fetch --tags && git switch -c v0.1.1 v0.1.0
```

Set the version (workspace `Cargo.toml`, `version = "0.1.1-alpha.1"`),
then check every place agrees:

```bash
grep -rn "0\.1\.0" --include=*.toml --include=*.plist --include=*.xml --include=*.txt . | grep -v target
```

```bash
macos/packaging/tests/run-all.sh
```

All tests (G1), with the Pillow tools on the path:

```bash
PATH="$HOME/.venvs/etheraudio-tools/bin:$PATH" cargo test --workspace --no-fail-fast
```

```bash
cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all --check
```

```bash
cmake -S macos/driver -B macos/driver/build-werror -DCMAKE_BUILD_TYPE=Release -DEA_WARNINGS_AS_ERRORS=ON && cmake --build macos/driver/build-werror -j && ctest --test-dir macos/driver/build-werror --output-on-failure
```

```bash
PATH="$HOME/.venvs/etheraudio-tools/bin:$PATH" macos/app/run-tests.sh && PATH="$HOME/.venvs/etheraudio-tools/bin:$PATH" macos/packaging/tests/run-all.sh
```

Build the installer and disk image (ad-hoc signed for testing):

```bash
EA_WARNINGS_AS_ERRORS=ON macos/packaging/build.sh
```

Output: `dist/EtherAudio-0.1.1-alpha.1.pkg` and
`dist/EtherAudio-0.1.1-alpha.1.dmg`. For a build other Macs can open
without Gatekeeper steps, sign and notarize with the church's Apple
Developer account (identities in this Mac's keychain only, never in the
repo or chat):

```bash
SIGN_ID="Developer ID Application: <name> (<team>)" INSTALLER_SIGN_ID="Developer ID Installer: <name> (<team>)" NOTARY_PROFILE=etheraudio-notary EA_WARNINGS_AS_ERRORS=ON macos/packaging/build.sh
```

Install on the test Mac (asks for the password):

```bash
macos/packaging/install-dev.sh --build
```

Then run Part C of `docs/FIRST-MAC-TEST.md` (G2 to G7).

Release, after every gate passes:

1. Set the version to `0.1.1`, update `CHANGELOG.md` and the README
   table, rebuild, rerun G1.
2. Merge `v0.1.1` into `main` (the cloud session can do this, or):

```bash
git switch main && git pull && git merge --no-ff v0.1.1 -m "Release EtherAudio 0.1.1" && git push
```

3. Tag from the Mac (the cloud session cannot push tags):

```bash
git tag -a v0.1.1 -m "EtherAudio 0.1.1" && git push origin v0.1.1
```

4. Attach the pkg and the dmg to a GitHub release for the tag.
