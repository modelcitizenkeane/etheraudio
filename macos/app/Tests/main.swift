// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Unit tests for the Foundation-only parts of the app: status JSON decoding
// (SPEC section 7), poll result interpretation, and menu text presentation.
//
// No XCTest dependency: this is a small executable that runs every test and
// exits non-zero on failure, so it works with a bare `swiftc` on macOS and on
// Linux. Run with `macos/app/run-tests.sh`.

import Foundation
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif

// MARK: - Minimal test harness

var failures = 0
var checks = 0
var currentTest = ""

func check(_ condition: @autoclosure () -> Bool, _ message: String,
           file: StaticString = #file, line: UInt = #line) {
    checks += 1
    if !condition() {
        failures += 1
        print("FAIL [\(currentTest)] \(file):\(line): \(message)")
    }
}

func checkEqual<T: Equatable>(_ actual: T, _ expected: T, _ message: String = "",
                              file: StaticString = #file, line: UInt = #line) {
    check(actual == expected, "\(message) expected <\(expected)>, got <\(actual)>", file: file, line: line)
}

func test(_ name: String, _ body: () throws -> Void) {
    currentTest = name
    do {
        try body()
    } catch {
        failures += 1
        print("FAIL [\(name)] threw \(error)")
    }
}

func decode(_ json: String) throws -> EngineStatus {
    try JSONDecoder().decode(EngineStatus.self, from: Data(json.utf8))
}

// MARK: - Fixtures

/// A full status document with every field from SPEC section 7.
let fullStatusJSON = """
{
  "version": "0.0.1",
  "hostname": "studio-mac",
  "interface": "en0",
  "ip": "192.168.1.20",
  "engine_state": 2,
  "sample_rate": 48000,
  "channels_play": 64,
  "channels_rec": 64,
  "uptime_s": 3725.4,
  "clock": {
    "mode": "auto",
    "role": "follower",
    "locked": true,
    "gm_identity": "00-1D-C1-FF-FE-12-34-56",
    "offset_ns": -1234,
    "mean_path_delay_ns": 25000.5,
    "epoch": 3
  },
  "driver": { "connected": true, "io_running": true },
  "tx": [
    { "id": "tx-1", "name": "studio-mac 1-8", "enabled": true, "dest": "239.69.1.1", "port": 5004,
      "channels": 8, "first_channel": 1, "packets": 123456, "bytes": 3555532800, "underruns": 2 }
  ],
  "rx": [
    { "id": "rx-1", "name": "Stage box", "enabled": true, "first_channel": 1, "channels": 16,
      "source": "239.69.2.1:5004", "packets": 1000, "lost": 1, "late": 2, "early": 3,
      "malformed": 4, "receiving": true },
    { "id": "rx-2", "name": "Spare", "enabled": true, "first_channel": 17, "channels": 2,
      "source": "", "packets": 0, "lost": 0, "late": 0, "early": 0, "malformed": 0, "receiving": false }
  ]
}
"""

// MARK: - Decoding tests

test("decodes full status document") {
    let s = try decode(fullStatusJSON)
    checkEqual(s.version, "0.0.1")
    checkEqual(s.hostname, "studio-mac")
    checkEqual(s.interface, "en0")
    checkEqual(s.ip, "192.168.1.20")
    checkEqual(s.engineState, .ptpLocked)
    checkEqual(s.sampleRate, 48000)
    checkEqual(s.channelsPlay, 64)
    checkEqual(s.channelsRec, 64)
    checkEqual(s.uptimeS, 3725.4)
    checkEqual(s.clock.mode, "auto")
    checkEqual(s.clock.role, "follower")
    checkEqual(s.clock.locked, true)
    checkEqual(s.clock.gmIdentity, "00-1D-C1-FF-FE-12-34-56")
    checkEqual(s.clock.offsetNs, -1234)
    checkEqual(s.clock.meanPathDelayNs, 25000.5)
    checkEqual(s.clock.epoch, 3)
    checkEqual(s.driver, DriverStatus(connected: true, ioRunning: true))
    checkEqual(s.tx.count, 1)
    checkEqual(s.tx[0].id, "tx-1")
    checkEqual(s.tx[0].dest, "239.69.1.1")
    checkEqual(s.tx[0].port, 5004)
    checkEqual(s.tx[0].channels, 8)
    checkEqual(s.tx[0].firstChannel, 1)
    checkEqual(s.tx[0].packets, 123456)
    checkEqual(s.tx[0].bytes, 3555532800)
    checkEqual(s.tx[0].underruns, 2)
    checkEqual(s.rx.count, 2)
    checkEqual(s.rx[0].source, "239.69.2.1:5004")
    checkEqual(s.rx[0].lost, 1)
    checkEqual(s.rx[0].late, 2)
    checkEqual(s.rx[0].early, 3)
    checkEqual(s.rx[0].malformed, 4)
    checkEqual(s.rx[0].receiving, true)
    checkEqual(s.rx[1].firstChannel, 17)
    checkEqual(s.rx[1].receiving, false)
}

test("engine_state accepts numbers and strings") {
    func state(_ raw: String) throws -> EngineState {
        try decode("{\"engine_state\": \(raw)}").engineState
    }
    checkEqual(try state("0"), .stopped)
    checkEqual(try state("1"), .freeRun)
    checkEqual(try state("2"), .ptpLocked)
    checkEqual(try state("7"), .other("7"))
    checkEqual(try state("\"stopped\""), .stopped)
    checkEqual(try state("\"running\""), .freeRun)
    checkEqual(try state("\"free-run\""), .freeRun)
    checkEqual(try state("\"ptp_locked\""), .ptpLocked)
    checkEqual(try state("\"locked\""), .ptpLocked)
    checkEqual(try state("\"warming\""), .other("warming"))
    checkEqual(try state("null"), .other("unknown"))
}

test("missing and mistyped fields fall back to defaults") {
    let s = try decode("""
    { "version": 1, "sample_rate": 48000.0, "uptime_s": 12, "clock": { "gm_identity": null,
      "offset_ns": null, "locked": "yes" }, "driver": "bogus", "tx": [ { "packets": 1.5e3 } ],
      "rx": "nope" }
    """)
    checkEqual(s.version, "")
    checkEqual(s.sampleRate, 48000)
    checkEqual(s.uptimeS, 12)
    checkEqual(s.clock.gmIdentity, nil)
    checkEqual(s.clock.offsetNs, nil)
    checkEqual(s.clock.locked, false)
    checkEqual(s.driver, DriverStatus())
    checkEqual(s.tx.count, 1)
    checkEqual(s.tx[0].packets, 1500)
    checkEqual(s.rx.count, 0)
}

test("empty object decodes") {
    let s = try decode("{}")
    checkEqual(s.engineState, .other("unknown"))
    checkEqual(s.tx, [])
    checkEqual(s.rx, [])
}

test("non-object body is rejected") {
    switch StatusClient.decodeStatus(Data("[1,2,3]".utf8)) {
    case .success: check(false, "array must not decode as status")
    case .failure(let e): checkEqual(e.message, "Unexpected response from engine API")
    }
}

test("round trip encode/decode preserves values") {
    let s = try decode(fullStatusJSON)
    let data = try JSONEncoder().encode(s)
    let again = try JSONDecoder().decode(EngineStatus.self, from: data)
    checkEqual(again, s)
    // Encoded keys are the SPEC's snake_case names.
    let object = try JSONSerialization.jsonObject(with: data) as? [String: Any] ?? [:]
    for key in ["version", "hostname", "interface", "ip", "engine_state", "sample_rate",
                "channels_play", "channels_rec", "uptime_s", "clock", "driver", "tx", "rx"] {
        check(object[key] != nil, "missing key \(key)")
    }
    let clock = object["clock"] as? [String: Any] ?? [:]
    for key in ["mode", "role", "locked", "gm_identity", "offset_ns", "mean_path_delay_ns", "epoch"] {
        check(clock[key] != nil, "missing clock key \(key)")
    }
    let driver = object["driver"] as? [String: Any] ?? [:]
    check(driver["io_running"] != nil, "missing driver.io_running")
    let tx = (object["tx"] as? [[String: Any]])?.first ?? [:]
    for key in ["id", "name", "enabled", "dest", "port", "channels", "first_channel",
                "packets", "bytes", "underruns"] {
        check(tx[key] != nil, "missing tx key \(key)")
    }
    let rx = (object["rx"] as? [[String: Any]])?.first ?? [:]
    for key in ["id", "name", "enabled", "first_channel", "channels", "source", "packets",
                "lost", "late", "early", "malformed", "receiving"] {
        check(rx[key] != nil, "missing rx key \(key)")
    }
}

// MARK: - Poll interpretation

test("interpret maps HTTP errors and transport errors") {
    let url = URL(string: "http://127.0.0.1:47800/api/v1/status")!
    let ok = HTTPURLResponse(url: url, statusCode: 200, httpVersion: "HTTP/1.1", headerFields: nil)
    let bad = HTTPURLResponse(url: url, statusCode: 503, httpVersion: "HTTP/1.1", headerFields: nil)

    if case .success(let s) = StatusClient.interpret(data: Data(fullStatusJSON.utf8), response: ok, error: nil) {
        checkEqual(s.hostname, "studio-mac")
    } else {
        check(false, "200 with valid JSON must succeed")
    }

    if case .failure(let e) = StatusClient.interpret(data: Data("{}".utf8), response: bad, error: nil) {
        checkEqual(e.message, "Engine API returned HTTP 503")
    } else {
        check(false, "503 must fail")
    }

    if case .failure(let e) = StatusClient.interpret(data: nil, response: ok, error: nil) {
        checkEqual(e.message, "Empty response from engine API")
    } else {
        check(false, "empty body must fail")
    }

    let refused = URLError(.cannotConnectToHost)
    if case .failure(let e) = StatusClient.interpret(data: nil, response: nil, error: refused) {
        checkEqual(e.message, "Engine is not running (connection refused)")
    } else {
        check(false, "connection refused must fail")
    }

    let timeout = URLError(.timedOut)
    if case .failure(let e) = StatusClient.interpret(data: nil, response: nil, error: timeout) {
        checkEqual(e.message, "Engine did not answer in time")
    } else {
        check(false, "timeout must fail")
    }
}

test("status URL is built from base URL") {
    let client = StatusClient()
    checkEqual(client.statusURL.absoluteString, "http://127.0.0.1:47800/api/v1/status")
    checkEqual(client.baseURL.absoluteString, "http://127.0.0.1:47800/")
    checkEqual(client.interval, 2.0)
    checkEqual(client.current, .connecting)
}

// MARK: - Presentation

test("present online, locked follower") {
    let s = try decode(fullStatusJSON)
    let p = StatusPresenter.present(.online(s, at: Date()))
    checkEqual(p.health, .ok)
    checkEqual(p.symbolName, "waveform")
    checkEqual(p.lines, [
        "Engine: running · v0.0.1 · up 1h 02m",
        "Clock: PTP locked · GM 00-1D-C1-FF-FE-12-34-56 · offset -1.2 µs",
        "Driver: running",
        "Network: en0 · 192.168.1.20",
        "Streams: 1 of 1 sending · 2 of 2 receiving (1 silent)",
    ])
}

test("present online, leader, driver idle") {
    var s = try decode(fullStatusJSON)
    s.clock.role = "leader"
    s.engineState = .freeRun
    s.driver = DriverStatus(connected: true, ioRunning: false)
    s.rx = []
    let p = StatusPresenter.present(.online(s, at: Date()))
    checkEqual(p.health, .ok)
    checkEqual(p.lines[1], "Clock: PTP leader (this Mac)")
    checkEqual(p.lines[2], "Driver: idle")
    checkEqual(p.lines[4], "Streams: 1 of 1 sending · 0 of 0 receiving")
}

test("present online, driver not loaded is not degraded") {
    // Regression (APP-1): a driver that is not loaded (or an older driver
    // that only sent its heartbeat during IO) reports
    // driver {connected:false, io_running:false}. That is shown as text and
    // must not turn the menu bar icon into a warning.
    let json = fullStatusJSON.replacingOccurrences(
        of: "\"driver\": { \"connected\": true, \"io_running\": true }",
        with: "\"driver\": { \"connected\": false, \"io_running\": false }")
    check(json != fullStatusJSON, "fixture replacement must apply")
    let s = try decode(json)
    checkEqual(s.engineState, .ptpLocked)
    checkEqual(s.driver, DriverStatus(connected: false, ioRunning: false))
    let p = StatusPresenter.present(.online(s, at: Date()))
    checkEqual(p.health, .ok)
    checkEqual(p.symbolName, "waveform")
    checkEqual(p.tooltip, "EtherAudio: running")
    checkEqual(p.lines[2], "Driver: not loaded")
}

test("driver line and health for each driver state") {
    // Engine reachable: the driver never raises a warning, only the text
    // changes. Engine unreachable: warning.
    let cases: [(DriverStatus, String)] = [
        (DriverStatus(connected: false, ioRunning: false), "Driver: not loaded"),
        (DriverStatus(connected: true, ioRunning: false), "Driver: idle"),
        (DriverStatus(connected: true, ioRunning: true), "Driver: running"),
    ]
    for (driver, line) in cases {
        var s = try decode(fullStatusJSON)
        s.driver = driver
        let p = StatusPresenter.present(.online(s, at: Date()))
        checkEqual(p.lines[2], line)
        checkEqual(p.health, .ok)
        checkEqual(p.symbolName, StatusPresenter.okSymbol)
    }
    let down = StatusPresenter.present(.offline(reason: "Connection refused", since: Date()))
    checkEqual(down.health, .unreachable)
    checkEqual(down.symbolName, StatusPresenter.warningSymbol)
}

test("present online, free-run with driver missing is ok") {
    var s = try decode(fullStatusJSON)
    s.driver = DriverStatus()
    s.engineState = .freeRun
    s.clock.role = "freerun"
    s.clock.locked = false
    let p = StatusPresenter.present(.online(s, at: Date()))
    checkEqual(p.health, .ok)
    checkEqual(p.symbolName, "waveform")
    checkEqual(p.lines[1], "Clock: free-running (no PTP leader)")
    checkEqual(p.lines[2], "Driver: not loaded")
}

test("present stopped engine with idle driver is degraded") {
    var s = try decode(fullStatusJSON)
    s.engineState = .stopped
    s.driver = DriverStatus()
    let p = StatusPresenter.present(.online(s, at: Date()))
    checkEqual(p.health, .degraded)
    checkEqual(p.symbolName, "exclamationmark.triangle")
    checkEqual(p.tooltip, "EtherAudio: needs attention")
}

test("present follower acquiring lock") {
    var s = try decode(fullStatusJSON)
    s.clock.locked = false
    let p = StatusPresenter.present(.online(s, at: Date()))
    checkEqual(p.lines[1], "Clock: PTP acquiring lock…")
}

test("present stopped engine is degraded and omits uptime") {
    var s = try decode(fullStatusJSON)
    s.engineState = .stopped
    s.interface = ""
    s.ip = ""
    let p = StatusPresenter.present(.online(s, at: Date()))
    checkEqual(p.health, .degraded)
    checkEqual(p.lines[0], "Engine: stopped · v0.0.1")
    // No network line when both interface and ip are empty.
    checkEqual(p.lines.count, 4)
}

// MARK: - Engine-reported problems (interface_error, stream error)

test("decodes interface_error and per-stream error; older engines decode to nil") {
    let s0 = try decode(fullStatusJSON)
    checkEqual(s0.interfaceError, nil)
    checkEqual(s0.tx[0].error, nil)
    checkEqual(s0.rx[0].error, nil)
    let json = """
    {"engine_state": 1, "interface_error": "no usable network interface; using loopback lo0",
     "tx": [{"id": "t", "name": "Mains", "enabled": true, "error": "bind: Address already in use"},
            {"id": "u", "name": "B", "enabled": true, "error": null}],
     "rx": [{"id": "r", "name": "Stage", "enabled": true, "error": "join: No such device"},
            {"id": "q", "name": "Odd", "enabled": true, "error": 42}]}
    """
    let s = try decode(json)
    checkEqual(s.interfaceError, "no usable network interface; using loopback lo0")
    checkEqual(s.tx[0].error, "bind: Address already in use")
    checkEqual(s.tx[1].error, nil)
    checkEqual(s.rx[0].error, "join: No such device")
    checkEqual(s.rx[1].error, nil, "mistyped error falls back to nil")
    let again = try JSONDecoder().decode(EngineStatus.self, from: JSONEncoder().encode(s))
    checkEqual(again, s)
    let object = try JSONSerialization.jsonObject(with: JSONEncoder().encode(s)) as? [String: Any] ?? [:]
    check(object["interface_error"] as? String != nil, "interface_error encoded under its SPEC name")
}

test("present interface_error: degraded with a network problem line") {
    var s = try decode(fullStatusJSON)
    s.interfaceError = "network interface \"en7\" not found; using automatic selection"
    let p = StatusPresenter.present(.online(s, at: Date()))
    checkEqual(p.health, .degraded)
    checkEqual(p.symbolName, StatusPresenter.warningSymbol)
    checkEqual(p.tooltip, "EtherAudio: needs attention")
    checkEqual(p.lines[3], "Network: en0 · 192.168.1.20")
    checkEqual(p.lines[4], "Network problem: network interface \"en7\" not found; using automatic selection")
    checkEqual(p.lines[5], "Streams: 1 of 1 sending · 2 of 2 receiving (1 silent)")
    // An empty or whitespace-only message is not a problem.
    s.interfaceError = "  "
    checkEqual(StatusPresenter.present(.online(s, at: Date())).health, .ok)
}

test("present stream errors: degraded, one line per failed stream") {
    var s = try decode(fullStatusJSON)
    s.tx[0].error = "bind 0.0.0.0:5004: Address already in use"
    s.rx[1].error = "join 239.69.2.9 on en0:\nNo such device"
    let p = StatusPresenter.present(.online(s, at: Date()))
    checkEqual(p.health, .degraded)
    checkEqual(p.symbolName, StatusPresenter.warningSymbol)
    checkEqual(p.lines, [
        "Engine: running · v0.0.1 · up 1h 02m",
        "Clock: PTP locked · GM 00-1D-C1-FF-FE-12-34-56 · offset -1.2 µs",
        "Driver: running",
        "Network: en0 · 192.168.1.20",
        "Streams: 0 of 1 sending · 2 of 2 receiving (1 silent)",
        "Send stream \"studio-mac 1-8\": bind 0.0.0.0:5004: Address already in use",
        "Receive stream \"Spare\": join 239.69.2.9 on en0: No such device",
    ])
}

test("present many stream errors: bounded lines") {
    var s = try decode(fullStatusJSON)
    s.tx = (1...5).map { i in
        var t = TxStreamStatus()
        t.name = "T\(i)"
        t.enabled = true
        t.error = String(repeating: "x", count: 500)
        return t
    }
    let p = StatusPresenter.present(.online(s, at: Date()))
    checkEqual(p.health, .degraded)
    let errorLines = Array(p.lines.dropFirst(5))
    checkEqual(errorLines.count, StatusPresenter.maxStreamErrorLines)
    checkEqual(errorLines.last, "3 more streams failed to start")
    check(errorLines[0].hasSuffix("…"), "long message is truncated")
    check(errorLines[0].count <= StatusPresenter.maxProblemLength + 20, "line length bounded")
}

test("present offline shows warning and outage duration") {
    let since = Date(timeIntervalSince1970: 1_000)
    let p1 = StatusPresenter.present(.offline(reason: "Engine is not running (connection refused)", since: since),
                                     now: since.addingTimeInterval(4))
    checkEqual(p1.health, .unreachable)
    checkEqual(p1.symbolName, "exclamationmark.triangle")
    checkEqual(p1.lines, ["Engine: not reachable", "Engine is not running (connection refused)"])

    let p2 = StatusPresenter.present(.offline(reason: "x", since: since), now: since.addingTimeInterval(75))
    checkEqual(p2.lines.last, "Unreachable for 1m 15s")
}

test("present connecting") {
    let p = StatusPresenter.present(.connecting)
    checkEqual(p.lines, ["Engine: connecting…"])
    checkEqual(p.symbolName, "waveform")
}

test("duration formatting") {
    checkEqual(StatusPresenter.formatDuration(0), "0s")
    checkEqual(StatusPresenter.formatDuration(-5), "0s")
    checkEqual(StatusPresenter.formatDuration(.nan), "0s")
    checkEqual(StatusPresenter.formatDuration(59.9), "59s")
    checkEqual(StatusPresenter.formatDuration(60), "1m 00s")
    checkEqual(StatusPresenter.formatDuration(3_599), "59m 59s")
    checkEqual(StatusPresenter.formatDuration(3_600), "1h 00m")
    checkEqual(StatusPresenter.formatDuration(86_399), "23h 59m")
    checkEqual(StatusPresenter.formatDuration(90_000), "1d 01h")
}

test("nanosecond formatting") {
    checkEqual(StatusPresenter.formatNanoseconds(0), "0 ns")
    checkEqual(StatusPresenter.formatNanoseconds(-999), "-999 ns")
    checkEqual(StatusPresenter.formatNanoseconds(1_500), "1.5 µs")
    checkEqual(StatusPresenter.formatNanoseconds(-2_500_000), "-2.50 ms")
    checkEqual(StatusPresenter.formatNanoseconds(.infinity), "–")
}

// MARK: - Open at Login (APP-2)

test("login item: first launch of installed copy registers once") {
    let installed = "/Applications/EtherAudio.app"
    checkEqual(LoginItemPolicy.firstLaunchAction(defaultApplied: false, status: .notRegistered,
                                                 bundlePath: installed), .register)
    checkEqual(LoginItemPolicy.firstLaunchAction(defaultApplied: false, status: .notFound,
                                                 bundlePath: installed + "/"), .register)
    // Already registered (reinstall): only record the flag.
    checkEqual(LoginItemPolicy.firstLaunchAction(defaultApplied: false, status: .enabled,
                                                 bundlePath: installed), .markApplied)
    checkEqual(LoginItemPolicy.firstLaunchAction(defaultApplied: false, status: .requiresApproval,
                                                 bundlePath: installed), .markApplied)
    // Default applied before: a later opt-out is respected.
    for st in [LoginItemStatus.notRegistered, .notFound, .enabled, .requiresApproval] {
        checkEqual(LoginItemPolicy.firstLaunchAction(defaultApplied: true, status: st,
                                                     bundlePath: installed), .none)
    }
}

test("login item: copies outside /Applications never auto-register") {
    for path in ["", "/Users/me/etheraudio/macos/app/build/EtherAudio.app",
                 "/Applications/Utilities/EtherAudio.app", "/Applications/EtherAudio 2.app",
                 "/Volumes/X/Applications/EtherAudio.app"] {
        checkEqual(LoginItemPolicy.firstLaunchAction(defaultApplied: false, status: .notRegistered,
                                                     bundlePath: path), .none, path)
    }
    check(LoginItemPolicy.isInstalledCopy("/Applications/./EtherAudio.app"), "dot component")
    check(LoginItemPolicy.isInstalledCopy("/Applications/EtherAudio.app/"), "trailing slash")
}

test("login item: failed registration is retried next launch") {
    check(!LoginItemPolicy.registrationApplied(statusAfter: .notRegistered), "notRegistered")
    check(!LoginItemPolicy.registrationApplied(statusAfter: .notFound), "notFound")
    check(LoginItemPolicy.registrationApplied(statusAfter: .enabled), "enabled")
    check(LoginItemPolicy.registrationApplied(statusAfter: .requiresApproval), "requiresApproval")
}

test("login item: menu toggle and state") {
    checkEqual(LoginItemPolicy.toggleAction(for: .enabled), .unregister)
    checkEqual(LoginItemPolicy.toggleAction(for: .notRegistered), .register)
    checkEqual(LoginItemPolicy.toggleAction(for: .notFound), .register)
    checkEqual(LoginItemPolicy.toggleAction(for: .requiresApproval), .openSystemSettings)
    check(LoginItemPolicy.shouldOpenSystemSettings(afterRegister: .requiresApproval), "approval")
    check(!LoginItemPolicy.shouldOpenSystemSettings(afterRegister: .enabled), "enabled")
    checkEqual(LoginItemPolicy.menuState(for: .enabled), .on)
    checkEqual(LoginItemPolicy.menuState(for: .requiresApproval), .mixed)
    checkEqual(LoginItemPolicy.menuState(for: .notRegistered), .off)
    checkEqual(LoginItemPolicy.menuState(for: .notFound), .off)
    checkEqual(LoginItemPolicy.menuTitle, "Open at Login")
    check(LoginItemPolicy.menuToolTip(for: .requiresApproval).contains("Login Items"), "tooltip")
}

// MARK: - Summary

print("\(checks) checks, \(failures) failures")
exit(failures == 0 ? 0 : 1)
